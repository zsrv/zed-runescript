//! Workspace scan and incremental rebuild — `src/core/manager.ts`.
//!
//! Three entry points, and one piece of shared state:
//!
//! * [`World`] — everything the server knows: the open documents, the caches,
//!   the project-file set, the word-exception trie and the settings. The
//!   reference keeps each as a module-level singleton; a server has to hand
//!   one `&mut` around instead.
//! * [`full_scan`] — `rebuildAllFiles` (`manager.ts:74-111`) with the
//!   project-files rebuild that `processAllFiles` (`:46-59`) runs in front of
//!   it.
//! * [`rebuild_file`] — `rebuildFile` (`manager.ts:119-139`).
//! * [`delete_file`] — `onDeleteFile` (`eventHandlers.ts:162-169`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tower_lsp::lsp_types::Url;

use crate::cache::{
    Caches, FileIdentifiers, IdentifierCache, IdentifierKey, ProjectFiles, EXCLUDED_DIRS,
};
use crate::config::Settings;
use crate::features::diagnostics::RawDiagnostic;
use crate::filetype::FileKind;
use crate::gating::advanced_features_enabled_for_type;
use crate::maps::{MapModel, MapStore};
use crate::matching::{match_file, FileMatch, MatchResult};
use crate::text::{split_lines, DocumentStore};
use crate::tokenizer::{find_file_exception_words, parse_file, ExceptionTrie, Mode, Trie};
use crate::types::{all_match_types, MatchTypeId};

/// `debounceTimeMs` — `eventHandlers.ts:23`.
pub const DEBOUNCE_MS: u64 = 150;

// ---------------------------------------------------------------------------
// File-type sets
// ---------------------------------------------------------------------------

/// `monitoredFileTypes` — `manager.ts:209-218`: `pack` plus the file types of
/// every match type that is **not** `referenceOnly`.
///
/// This is what the scan walks and what `isValidFile` (`fileUtils.ts:10-13`)
/// tests, and it is a *different* set from the one
/// [`crate::cache::project_files::monitored_suffixes`] walks
/// (`projectFilesCache.ts:14`) — that one adds `ob2` and drops everything a
/// `fileNamePostProcessor` does not name. Both are kept, each sourced from its
/// own table.
pub fn monitored_file_types() -> Vec<&'static str> {
    file_types(false)
}

/// `allFileTypes` — `manager.ts:223-232`: `pack` plus *every* match type's file
/// types. Used for the file-watcher glob only (`eventHandlers.ts:26`).
pub fn all_file_types() -> Vec<&'static str> {
    file_types(true)
}

fn file_types(include_reference_only: bool) -> Vec<&'static str> {
    let mut types: BTreeSet<&'static str> = BTreeSet::new();
    types.insert("pack");
    for match_type in all_match_types() {
        if !include_reference_only && match_type.reference_only {
            continue;
        }
        types.extend(match_type.file_types.iter().copied());
    }
    // Every match type that can be declared in a script says `fileTypes:
    // ['rs2']` (`matchType.ts:20-58, 147, 177`). Per the controller's family
    // ruling — and exactly as [`crate::matching::Engine::for_file`] already
    // decides — the other four script languages are RuneScript too, so a
    // `.cs2` file is scanned and watched like a `.rs2` one. The reference
    // never scans them because it registered no providers for them.
    if types.contains("rs2") {
        types.extend(
            crate::filetype::ALL_FILE_KINDS
                .iter()
                .filter(|kind| kind.is_rs2_family())
                .map(|kind| kind.suffix()),
        );
    }
    types.into_iter().collect()
}

/// `isValidFile` — `fileUtils.ts:10-13`: the **last** dot segment of the path
/// is a monitored file type.
pub fn is_monitored(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::trim)
        .is_some_and(|ext| monitored_file_types().contains(&ext))
}

/// Every monitored file under `root`, in a deterministic (sorted) order.
///
/// The reference gets this from `workspace.findFiles`, whose order is
/// unspecified; sorting is what makes a rebuild reproducible, and therefore
/// what makes [`full_scan`] comparable with an incremental rebuild.
pub fn workspace_files(root: &Path) -> Vec<PathBuf> {
    let monitored = monitored_file_types();
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                // `findFiles` excludes these by configuration
                // (`projectFilesCache.ts:16`); `.git` is excluded because
                // `files.exclude` hides it by default and nothing in it is
                // RuneScript.
                if !EXCLUDED_DIRS.contains(&name) && name != ".git" {
                    stack.push(path);
                }
                continue;
            }
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| monitored.contains(&ext))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

// ---------------------------------------------------------------------------
// Observers
// ---------------------------------------------------------------------------

/// What an observer may read while the world's write lock is held.
///
/// **A Task 8 extension of the Task 6 seam.** Both diagnostic checks are
/// questions about workspace state — "is this identifier declared anywhere?"
/// (`unknownIdentifierDiagnostic.ts:25`), "does this file exist?"
/// (`unknownFileDiagnostic.ts:18`) — and the injection path has to walk a
/// removed declaration's references (`diagnostics.ts:134`). The reference asks
/// its module-level singletons; an observer that is handed only a path and a
/// match list cannot ask anything, so the caches come with the call.
///
/// Nothing here may be stored: it borrows the world for the duration of the
/// hook, which is exactly how long the reference's questions are asked.
pub struct RebuildContext<'a> {
    pub identifiers: &'a IdentifierCache,
    pub project_files: &'a ProjectFiles,
    /// `getSettingValue(Settings.ShowDiagnostics)` — `diagnostics.ts:71`.
    pub diagnostics_enabled: bool,
    /// `isAdvancedFeaturesEnabled(uri)` for the file the hook names —
    /// `diagnostics.ts:72`.
    pub features_enabled: bool,
}

/// The hooks Task 8 (diagnostics) consumes.
///
/// `on_file_matched` is `rebuildFileDiagnostics` (`manager.ts:107, 129`); the
/// two declaration hooks are the `handleFileUpdate` diff
/// (`diagnostics.ts:99-116`), which is what lets a new declaration clear the
/// "unknown identifier" diagnostics its references were carrying, and a
/// removed one re-raise them.
///
/// **Task 8 extended the surface** with the three file-lifecycle hooks the
/// reference has and Task 6 had no caller for: `handleFileCreated`
/// (`diagnostics.ts:172-178`), `handleFileDeleted` (`:180-204`) and the
/// `clearFileDiagnostics`/`clearAllDiagnostics` halves of `clearFile`/
/// `clearAll` (`manager.ts:174-186, 200-204`). See [`delete_file`] and
/// [`create_file`] for the *ordering* those hooks are fired in, which the
/// reference fixes at `eventHandlers.ts:162-178` and which Task 6's delete
/// path did not follow.
pub trait RebuildObserver: Send + Sync {
    fn on_file_matched(&self, _path: &Path, _matches: &[MatchResult], _cx: &RebuildContext<'_>) {}
    fn on_declaration_added(&self, _key: &IdentifierKey, _cx: &RebuildContext<'_>) {}
    fn on_declaration_removed(&self, _key: &IdentifierKey, _cx: &RebuildContext<'_>) {}
    /// `handleFileCreated` — `diagnostics.ts:172-178`.
    fn on_file_created(&self, _path: &Path, _cx: &RebuildContext<'_>) {}
    /// `handleFileDeleted` — `diagnostics.ts:180-204`.
    fn on_file_deleted(&self, _path: &Path, _cx: &RebuildContext<'_>) {}
    /// `clearFileDiagnostics` — `diagnostics.ts:44-47`, the diagnostics half of
    /// `clearFile` (`manager.ts:200-204`).
    fn on_file_cleared(&self, _path: &Path) {}
    /// `clearAllDiagnostics` — `diagnostics.ts:39-42`, from `clearAll`
    /// (`manager.ts:174-186`).
    fn on_clear_all(&self) {}
}

/// The published diagnostics, as far as the *features* and the publisher need
/// to see them — `getFileDiagnostics` (`src/core/diagnostics.ts`).
///
/// Hover's first bail-out is "a diagnostic already covers this position, so
/// let the client show that instead" (`hoverProvider.ts:50-53`).
///
/// **Task 8 extension**: [`DiagnosticsStore::drain`], the publish list. VS Code
/// owns a `DiagnosticCollection` and repaints itself; an LSP server has to send
/// `textDocument/publishDiagnostics`, so the store has to be able to say which
/// files changed since it was last asked.
pub trait DiagnosticsStore: Send + Sync {
    /// Whether any diagnostic published for `path` covers `(line, col)` —
    /// `diagnostics.find(d => d.range.contains(position))`. `col` is a byte
    /// offset, like every column inside this server.
    fn covers(&self, path: &Path, line: u32, col: u32) -> bool;

    /// Every file whose diagnostics changed since the last drain, with the set
    /// that is now current — empty for a file whose warnings were all
    /// retracted, which is how a client is told to clear it.
    fn drain(&self) -> Vec<(PathBuf, Vec<RawDiagnostic>)>;

    /// `beginRenameSuppression` — `renameTracking.ts:45-49, 114-123`: while a
    /// rename is in flight, hold back the diagnostics of every file whose
    /// matches mention one of `match_ids`.
    ///
    /// **A Task 10 extension of the Task 8 seam.** A rename hands the client a
    /// `WorkspaceEdit` that arrives back as one `didChange` per file, and
    /// between the first and the last of those the workspace genuinely does
    /// contain a half-renamed identifier. The reference suppresses that window
    /// for 15 seconds; `paths` is the file set it also records
    /// (`registerRenameWorkspaceEdit`, `:16-26`), which is what lets the
    /// window close as soon as the last of those files has been rebuilt
    /// instead of waiting the timer out.
    fn suppress_rename(&self, _match_ids: &[MatchTypeId], _paths: &[PathBuf]) {}

    /// `applyDiagnostics` for a `.jm2` file — `mapManager.ts:88-124` (V§13).
    ///
    /// **A Task 11 extension of the Task 8 seam**, and the one that module
    /// anticipated: map warnings are not produced by matching a file — nothing
    /// matches a `.jm2` — so they arrive here directly, and they carry their
    /// own source. The store's per-file replace is all that is needed, because
    /// a map file's *only* diagnostics are these.
    fn set_map_diagnostics(&self, _path: &Path, _diagnostics: Vec<RawDiagnostic>) {}
}

/// The `handleFileUpdate` diff — `diagnostics.ts:102-116`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileUpdate {
    pub added: Vec<IdentifierKey>,
    pub removed: Vec<IdentifierKey>,
}

impl FileUpdate {
    /// The declaration keys `after` gained and lost relative to `before`.
    pub fn diff(before: &FileIdentifiers, after: &FileIdentifiers) -> FileUpdate {
        FileUpdate {
            added: after
                .declarations
                .difference(&before.declarations)
                .cloned()
                .collect(),
            removed: before
                .declarations
                .difference(&after.declarations)
                .cloned()
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// What a full scan did, for the startup log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub files: usize,
    pub identifiers: usize,
}

// ---------------------------------------------------------------------------
// World
// ---------------------------------------------------------------------------

/// Everything the server knows about the workspace.
pub struct World {
    /// The workspace folders the client gave us.
    pub roots: Vec<PathBuf>,
    pub docs: DocumentStore,
    pub caches: Caches,
    /// The parsed `.jm2` map of every open map document — V§13, Task 11.
    pub maps: MapStore,
    pub project_files: ProjectFiles,
    pub exceptions: ExceptionTrie,
    pub settings: Settings,
    /// The document the user is looking at — `window.activeTextEditor`
    /// (`fileUtils.ts:22-26`), which is what `rebuildFile` compares against
    /// when it decides whether to preserve the active-file cache
    /// (`manager.ts:121-123`).
    ///
    /// It has to be tracked explicitly. Asking the active-file *cache* which
    /// file it currently holds instead would be self-fulfilling: the first
    /// document opened after a scan would answer "me" forever, and every later
    /// document's rebuild would snapshot-and-restore that first file, so the
    /// cache would never come to hold the document the user is actually in.
    ///
    /// LSP has no "active editor" notification, so `didOpen` and `didChange`
    /// stand in for `onDidChangeActiveTextEditor` (`eventHandlers.ts:120-160`):
    /// the document the client last opened or typed in is the active one.
    pub active_document: Option<PathBuf>,
    /// Whether a full scan has completed at least once.
    pub scanned: bool,
    /// The diagnostics hook Task 8 installs.
    pub observer: Option<Arc<dyn RebuildObserver>>,
    /// The diagnostics store Task 8 installs; see [`DiagnosticsStore`].
    pub diagnostics: Option<Arc<dyn DiagnosticsStore>>,
}

impl Default for World {
    fn default() -> World {
        World {
            roots: Vec::new(),
            docs: DocumentStore::new(),
            caches: Caches::new(),
            maps: MapStore::new(),
            project_files: ProjectFiles::new(),
            exceptions: Trie::new(),
            settings: Settings::default(),
            active_document: None,
            scanned: false,
            observer: None,
            diagnostics: None,
        }
    }
}

impl std::fmt::Debug for World {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("World")
            .field("roots", &self.roots)
            .field("docs", &self.docs.len())
            .field("project_files", &self.project_files.len())
            .field("scanned", &self.scanned)
            .finish_non_exhaustive()
    }
}

impl World {
    pub fn new() -> World {
        World::default()
    }

    /// The first workspace root, if the client gave us one.
    pub fn primary_root(&self) -> Option<&Path> {
        self.roots.first().map(PathBuf::as_path)
    }

    /// `:32` of `featureAvailability.ts` — is the file inside a workspace
    /// folder at all?
    pub fn in_workspace(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
    }

    /// `isAdvancedFeaturesEnabled` for a path — the gate every feature asks
    /// first.
    pub fn features_enabled(&self, path: &Path) -> bool {
        let file_type = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        advanced_features_enabled_for_type(file_type, &self.project_files, self.in_workspace(path))
    }

    /// What an observer may read during a hook that names `path`.
    pub fn rebuild_context(&self, path: &Path) -> RebuildContext<'_> {
        RebuildContext {
            identifiers: &self.caches.identifiers,
            project_files: &self.project_files,
            diagnostics_enabled: self.settings.diagnostics_enabled,
            features_enabled: self.features_enabled(path),
        }
    }

    /// `getFileDiagnostics(uri).find(d => d.range.contains(position))` —
    /// `hoverProvider.ts:50-53`, against whatever store Task 8 installed.
    pub fn diagnostic_at(&self, path: &Path, line: u32, col: u32) -> bool {
        self.diagnostics
            .as_ref()
            .is_some_and(|store| store.covers(path, line, col))
    }

    /// The text of a file: the open buffer if there is one, the file on disk
    /// otherwise.
    ///
    /// **Correction to the reference**, whose `getFileText`
    /// (`fileUtils.ts:29-31`) always reads from disk: an LSP server's client
    /// holds unsaved edits that never reach the filesystem, so the buffer must
    /// win. The reference gets away with it because its rebuild path for an
    /// edited document is handed the document's text directly.
    pub fn text_of(&self, path: &Path) -> Option<String> {
        if let Ok(uri) = Url::from_file_path(path) {
            if let Some(doc) = self.docs.borrow(&uri) {
                return Some(doc.text.clone());
            }
        }
        std::fs::read_to_string(path).ok()
    }
}

// ---------------------------------------------------------------------------
// The scan
// ---------------------------------------------------------------------------

/// `processAllFiles` + `rebuildAllFiles` — `manager.ts:46-59, 74-111`.
///
/// Pass ordering, and why each pass has to be where it is:
///
/// 0. `clearAll` (`:53`, `manager.ts:174-186`) — the caches and the
///    word-exception trie.
/// 1. `rebuildProjectFilesCache` (`:54`) — **before any matching**, because
///    the project-file set is what `splitLocModelReference`
///    (`modelUtils.ts:19-24`) consults to decide whether a MODEL reference's
///    `_a` suffix is a shape suffix, and because it is what feeds the
///    file-name word exceptions the tokenizer needs.
/// 2. exception words (`:83-85`) — the trie must be complete before a single
///    line is tokenized, since a word exception changes how a line splits.
/// 3. declarations only (`:91-97`) — so pass 4 resolves references to scripts
///    declared in files it has not reached yet.
/// 4. full matching + diagnostics (`:102-108`).
pub fn full_scan(root: &Path, world: &mut World) -> ScanStats {
    full_scan_roots(std::slice::from_ref(&root.to_path_buf()), world)
}

/// [`full_scan`] over every workspace folder at once.
///
/// A per-root `full_scan` would not do: each one starts by clearing the
/// caches, so the second root would erase the first. `workspace.findFiles`
/// searches every folder in one pass, and so does this.
pub fn full_scan_roots(roots: &[PathBuf], world: &mut World) -> ScanStats {
    let observer = world.observer.clone();

    // 0 — `clearAll`, `clearAllDiagnostics` (`manager.ts:174-186`) included.
    world.caches.clear();
    world.exceptions.clear();
    world.project_files.clear();
    if let Some(observer) = &observer {
        observer.on_clear_all();
    }

    // 1 — the project-file set, and the file-name word exceptions with it.
    for root in roots {
        world.project_files.add_tree(root, &mut world.exceptions);
    }

    let mut files: Vec<PathBuf> = roots
        .iter()
        .flat_map(|root| workspace_files(root))
        .collect();
    files.sort();
    files.dedup();

    // 2 — word exceptions from every `[header]` line.
    for path in &files {
        let Some(text) = world.text_of(path) else {
            continue;
        };
        for word in find_file_exception_words(&text) {
            world.exceptions.add_exception_word(&word);
        }
    }

    // 3 and 4 — declarations, then everything.
    for declarations_only in [true, false] {
        for path in &files {
            let Some(text) = world.text_of(path) else {
                continue;
            };
            let lines = split_lines(&text);
            let mode = FileKind::from_path(path).map_or(Mode::Config, Mode::for_kind);
            let (tokens, states) = parse_file(&lines, mode, &world.exceptions);
            let matches = match_file(
                FileMatch {
                    path,
                    lines: &lines,
                    tokens: &tokens,
                    declarations_only,
                    engine: None,
                },
                &mut world.caches,
                &world.project_files,
            );
            if !declarations_only {
                remember_parser_states(&mut world.docs, path, states);
                if let Some(observer) = &observer {
                    observer.on_file_matched(path, &matches, &world.rebuild_context(path));
                }
            }
        }
    }

    // `rebuildActiveFile` — `:56`, `manager.ts:144-169`: the scan finishes by
    // re-pointing the active-file cache at the document the user is in. With
    // no active document there is nothing to point at, and the cache is left
    // empty rather than holding whichever file happened to be scanned last —
    // which also makes the scan's end state deterministic.
    match world.active_document.clone() {
        Some(active) => {
            rebuild_file(&active, world);
        }
        None => world.caches.active.clear(),
    }
    world.scanned = true;

    // `clearAll` retracted every published diagnostic, an open map's included,
    // and nothing re-matches a `.jm2` to put them back — the models are not
    // rebuilt by a scan, they are owned by the open documents. Re-publish from
    // the models still held, which also picks up the id cache the scan just
    // refilled.
    //
    // **A departure from the reference**, which keeps one map model for the
    // active editor and simply loses its warnings until the file is
    // re-activated.
    for path in world.maps.paths() {
        publish_map_diagnostics(&path, world);
    }

    ScanStats {
        files: files.len(),
        identifiers: world.caches.identifiers.len(),
    }
}

/// `rebuildFile` — `manager.ts:119-139`.
///
/// Returns `None` for a file this server does not track (`isValidFile`,
/// `eventHandlers.ts:183`) or cannot read.
pub fn rebuild_file(path: &Path, world: &mut World) -> Option<FileUpdate> {
    if !is_monitored(path) {
        return None;
    }
    let text = world.text_of(path)?;
    let observer = world.observer.clone();
    let lines = split_lines(&text);

    // `:121-123` — `shouldPreserveActiveCache = activeFile && activeFile !==
    // uri`: rebuilding a file that is *not* the one the user is in destroys
    // the active-file cache, because `matchFile` re-initialises it for
    // whatever file it is matching (`matchingEngine.ts:87`,
    // `matching/mod.rs:253`). Snapshot it and put it back.
    //
    // The comparison is against [`World::active_document`] — the editor's
    // file — and not against the cache's own current file, which would make
    // whatever happened to be cached first permanently active.
    let preserve = world
        .active_document
        .as_deref()
        .is_some_and(|active| active != path);
    let snapshot = preserve.then(|| world.caches.active.snapshot());

    // `:125` — taken *before* `clearFile`. The reference gets away with
    // reading it afterwards because JavaScript hands out a live object that
    // survives its removal from the map; this clones it instead.
    let before = world
        .caches
        .identifiers
        .file_identifiers(path)
        .cloned()
        .unwrap_or_default();

    // `:126` — `clearFile`: identifier cache + id cache (+ diagnostics, Task 8).
    world.caches.clear_file(path);

    let mode = FileKind::from_path(path).map_or(Mode::Config, Mode::for_kind);
    let (tokens, states) = parse_file(&lines, mode, &world.exceptions);
    let matches = match_file(
        FileMatch {
            path,
            lines: &lines,
            tokens: &tokens,
            declarations_only: false,
            engine: None,
        },
        &mut world.caches,
        &world.project_files,
    );
    remember_parser_states(&mut world.docs, path, states);

    let after = world
        .caches
        .identifiers
        .file_identifiers(path)
        .cloned()
        .unwrap_or_default();
    let update = FileUpdate::diff(&before, &after);

    // `:130-131` — diagnostics for the file first, then the declaration diff
    // against what the file used to declare. That order is what lets the diff
    // see the fresh per-file set: a reference in *this* file to something this
    // file no longer declares is already warned about by the rebuild, and the
    // injection below then skips it as a duplicate.
    if let Some(observer) = &observer {
        let cx = world.rebuild_context(path);
        observer.on_file_matched(path, &matches, &cx);
        for key in &update.added {
            observer.on_declaration_added(key, &cx);
        }
        for key in &update.removed {
            observer.on_declaration_removed(key, &cx);
        }
    }

    // `:135-137`.
    if let Some(snapshot) = snapshot {
        world.caches.active.restore(snapshot);
    }

    Some(update)
}

/// `onDeleteFile` — `eventHandlers.ts:162-169`.
///
/// **Task 8 corrected the ordering Task 6 shipped**, which ran the observer
/// *after* `clearFile` and never told it the file itself was gone. The
/// reference's four steps happen in this exact order, and every one of them
/// depends on it:
///
/// 1. `handleFileDeletedDiagnostics` (`:164`) — before `removeUris`, so it can
///    still find the identifier that named the file;
/// 2. `removeUris` (`:165`) — the file leaves the project-file set;
/// 3. `handleFileUpdateDiagnostics(getFileIdentifiers(uri), undefined)`
///    (`:167`) — **before** `clearFile`, so the declaration's identifier still
///    carries every reference the injection has to warn on;
/// 4. `clearFile` (`:168`), which drops the caches *and* the file's own
///    diagnostics (`manager.ts:200-204`).
pub fn delete_file(path: &Path, world: &mut World) -> Option<FileUpdate> {
    let observer = world.observer.clone();

    // 1 — `:164`.
    if let Some(observer) = &observer {
        observer.on_file_deleted(path, &world.rebuild_context(path));
    }
    // 2 — `:165`.
    world.project_files.remove_path(path);
    // `:166` — everything below is for tracked files only.
    if !is_monitored(path) {
        return None;
    }
    let before = world
        .caches
        .identifiers
        .file_identifiers(path)
        .cloned()
        .unwrap_or_default();
    let update = FileUpdate::diff(&before, &FileIdentifiers::default());
    // 3 — `:167`.
    if let Some(observer) = &observer {
        let cx = world.rebuild_context(path);
        for key in &update.removed {
            observer.on_declaration_removed(key, &cx);
        }
    }
    // 4 — `:168`.
    world.caches.clear_file(path);
    if let Some(observer) = &observer {
        observer.on_file_cleared(path);
    }
    if world.caches.active.is_for(path) {
        world.caches.active.clear();
    }
    Some(update)
}

/// `onCreateFile` — `eventHandlers.ts:171-178`.
///
/// `handleFileCreatedDiagnostics` (`:173`) runs before `addUris` (`:174`), and
/// so does the hook: the retraction is keyed by the file's name, not by the
/// project-file set, so the set's state at that moment is irrelevant — but the
/// order is the reference's and there is no reason to differ.
pub fn create_file(path: &Path, world: &mut World) -> Option<FileUpdate> {
    if let Some(observer) = &world.observer.clone() {
        observer.on_file_created(path, &world.rebuild_context(path));
    }
    world.project_files.add_path(path);
    rebuild_file(path, world)
}

/// `textDocument/didOpen`, standing in for `onDidChangeActiveTextEditor`
/// (`eventHandlers.ts:120-160`): the opened document becomes the active one
/// and is rebuilt from its buffer (`:158-159`).
///
/// The caller stores the text in [`World::docs`] first; this makes it active
/// and indexes it, which — because it *is* the active document — leaves the
/// active-file cache holding it.
pub fn open_document(path: &Path, world: &mut World) -> Option<FileUpdate> {
    world.active_document = Some(path.to_path_buf());
    // `onActiveDocumentChange` — `eventHandlers.ts:121-128`: a map file is
    // handled by the map manager and *returns*; nothing else runs for it.
    if is_map_file(path) {
        open_map_document(path, world);
        return None;
    }
    rebuild_file(path, world)
}

/// Whether this is a `.jm2` map — `isMapFile` (`mapManager.ts:13-15`).
pub fn is_map_file(path: &Path) -> bool {
    FileKind::from_path(path) == Some(FileKind::Jm2)
}

/// `handleMapFileOpened` — `mapManager.ts:63-77`: the full parse, and the
/// diagnostics that follow it.
pub fn open_map_document(path: &Path, world: &mut World) {
    let Some(text) = world.text_of(path) else {
        return;
    };
    world.maps.insert(path, MapModel::for_file(path, &text));
    publish_map_diagnostics(path, world);
}

/// `flushPendingEdits` → `applyIncrementalParse` — `mapManager.ts:181-209`.
///
/// `edit` is the `(first, last)` line the accumulated changes touched, in the
/// current document's coordinates.
///
/// `:129-132` — an edit to a map with no model yet is a full open.
pub fn edit_map_document(path: &Path, world: &mut World, edit: (u32, u32)) {
    let Some(text) = world.text_of(path) else {
        return;
    };
    if world.maps.get(path).is_none() {
        open_map_document(path, world);
        return;
    }
    let lines = split_lines(&text);
    if let Some(model) = world.maps.get_mut(path) {
        model.update_section(&lines, edit);
    }
    publish_map_diagnostics(path, world);
}

/// `handleMapFileClosed` — `mapManager.ts:146-149`: the model goes, and the
/// warnings it published go with it.
pub fn close_map_document(path: &Path, world: &mut World) {
    if world.maps.remove(path).is_none() {
        return;
    }
    if let Some(observer) = world.observer.clone() {
        observer.on_file_cleared(path);
    }
}

/// Replace a map file's warnings with what its model now says.
fn publish_map_diagnostics(path: &Path, world: &mut World) {
    let Some(store) = world.diagnostics.clone() else {
        return;
    };
    // **Correction to the reference**, whose `applyDiagnostics`
    // (`mapManager.ts:88-124`) consults no setting at all, so
    // `runescript.diagnostics.enabled = false` silences every warning in the
    // workspace *except* a map's. Every path into this store honours the
    // setting — the same correction Task 8 made for `handleFileUpdate` — and
    // the file is cleared rather than left carrying stale warnings.
    let diagnostics = match world.settings.diagnostics_enabled {
        true => world
            .maps
            .get(path)
            .map(|model| model.diagnostics(&world.caches.ids))
            .unwrap_or_default(),
        false => Vec::new(),
    };
    store.set_map_diagnostics(path, diagnostics);
}

/// The active document changed — the user typed in `path`.
pub fn set_active_document(path: &Path, world: &mut World) {
    world.active_document = Some(path.to_path_buf());
}

/// `textDocument/didClose`. The caller drops the buffer from [`World::docs`]
/// first, so this re-indexes from what is on disk.
///
/// **A departure from the reference, which has no close path at all.** VS Code
/// keeps `activeTextEditor` pointing at whatever editor is now focused;
/// `onDidChangeActiveTextEditor` then rebuilds *that* file
/// (`eventHandlers.ts:120-160`). LSP sends no such notification, and guessing
/// which of the remaining open documents the user moved to would be wrong as
/// often as right — so a close simply leaves no active document, and the next
/// `didOpen`/`didChange` names the new one. The active-file cache is dropped
/// with it rather than left holding a file whose buffer no longer exists; the
/// `is_for` guard turns any stale read into a miss anyway.
pub fn close_document(path: &Path, world: &mut World) {
    if world.active_document.as_deref() == Some(path) {
        world.active_document = None;
    }
    // `handleMapFileClosed` — `eventHandlers.ts:129`, `mapManager.ts:146-149`.
    // A no-op for anything that is not an open map; the rest of the close path
    // still runs, so a `.jm2` that has *also* been deleted leaves the
    // project-file set and re-raises the unknown-file warnings like any other
    // resource.
    close_map_document(path, world);
    // The buffer is gone, so whatever is on disk is the truth again.
    if path.exists() {
        rebuild_file(path, world);
    } else {
        delete_file(path, world);
    }
    if world.caches.active.is_for(path) {
        world.caches.active.clear();
    }
}

/// Keep the tokenizer's per-line end-states for **open** documents.
///
/// Tasks 8 and 9 need them: they are what lets a single line be re-tokenized
/// from the right start state (`parse_line_with_state_snapshot`) without
/// re-parsing the file. Files that are not open are not kept, matching the
/// reference's `endStateByLine`, which only ever holds the parsed document.
fn remember_parser_states(
    docs: &mut DocumentStore,
    path: &Path,
    states: Vec<crate::tokenizer::ParserState>,
) {
    if let Ok(uri) = Url::from_file_path(path) {
        if docs.contains(&uri) {
            docs.set_parser_states(&uri, states);
        }
    }
}

#[cfg(test)]
mod tests;
