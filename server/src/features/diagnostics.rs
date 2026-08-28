//! `textDocument/publishDiagnostics` — `src/core/diagnostics.ts` plus
//! `src/diagnostics/unknownIdentifierDiagnostic.ts` and
//! `src/diagnostics/unknownFileDiagnostic.ts` (V§9).
//!
//! Two checks run over every match of every rebuilt file:
//!
//! * **unknown identifier** — the word resolved to a cached identifier that
//!   nothing ever declared (`unknownIdentifierDiagnostic.ts:24-28`);
//! * **unknown file** — the word names a file (`fileNamePostProcessor` types:
//!   INTERFACE, MAPFILE, SYNTH, MIDI) that is not in the project-file set
//!   (`unknownFileDiagnostic.ts:15-19`).
//!
//! What makes this more than a per-file pass is that both are **keyed**. A
//! declaration appearing in `a.rs2` has to retract the warnings `b.rs2` is
//! carrying, and `b.rs2` is not going to be re-matched; a declaration
//! disappearing has to inject them back into every file that references it. So
//! each published warning is filed under the identifier key (or file key) that
//! would make it go away, and the file-lifecycle hooks work from those indexes
//! rather than from a re-scan (`diagnostics.ts:99-204`).
//!
//! **No IO and no UTF-16 conversion happen under the world lock.** The store
//! holds [`RawDiagnostic`]s in the byte columns the caches speak; a publish
//! copies out what the open buffers already hold and defers everything else to
//! [`PendingDiagnostics::resolve`], exactly as [`super::PendingLocations`] does
//! for locations.
//!
//! Not here, deliberately:
//!
//! * the jm2 map diagnostics, which carry source `'map'` and come from the map
//!   manager (V§13). **Task 11 landed them** exactly where this said they
//!   would go: [`RawDiagnostic::source`] became a field, and they reach the
//!   store through [`DiagnosticsStore::set_map_diagnostics`] — a per-file
//!   replace, since a `.jm2` file is never matched and so carries no others.
//! * the suspend/flush machinery (`diagnostics.ts:25-26, 59-68, 100, 118,
//!   151-170`). Every one of its guards asks `renameTracking` whether a rename
//!   is mid-flight, so that the intermediate states of a multi-file rename do
//!   not flash warnings at the user. Task 10 landed the rename half of it —
//!   see [`DiagnosticsStore::suppress_rename`] and [`Inner::held`] — but not
//!   the `suspendDiagnosticsUpdates` depth counter, which in the reference
//!   exists only to batch the rename-driven rebuilds it drives itself.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tower_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, Position, Range, Url};

use crate::cache::{Identifier, IdentifierKey, RefRange};
use crate::matching::{FileInfo, MatchResult};
use crate::scan::{DiagnosticsStore, RebuildContext, RebuildObserver, World};
use crate::text::{self, split_lines};
use crate::types::{all_match_types, match_type, MatchTypeId};

/// `newDiagnostic.source = 'runescript'` — `diagnostics.ts:91`.
pub const SOURCE: &str = "runescript";

/// `diag.source = 'map'` — `mapManager.ts:100, 109, 117`: the jm2 map
/// diagnostics (V§13) travel through this same store under their own source.
pub const MAP_SOURCE: &str = "map";

/// `diagnosticsSuppressionMs` — `renameTracking.ts:14`.
pub const SUPPRESSION_WINDOW: Duration = Duration::from_millis(15_000);

/// One diagnostic in the coordinates the caches speak: `(line, start, end)`
/// with `end` **inclusive**, byte columns.
///
/// The reference builds a `vscode.Range` immediately (`diagnostics.ts:85`);
/// this keeps the raw form so the store can be compared, retracted and
/// republished without ever touching a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDiagnostic {
    pub range: RefRange,
    pub message: String,
    /// **The Task 11 extension this module anticipated**: the two checks below
    /// publish under [`SOURCE`], the map manager under [`MAP_SOURCE`], and the
    /// store carries whichever the producer chose through to the wire.
    pub source: &'static str,
}

impl RawDiagnostic {
    /// One of this module's own warnings — source `runescript`.
    pub fn new(range: RefRange, message: String) -> RawDiagnostic {
        RawDiagnostic {
            range,
            message,
            source: SOURCE,
        }
    }

    /// One of the map manager's — source `map` (V§13).
    pub fn map(range: RefRange, message: String) -> RawDiagnostic {
        RawDiagnostic {
            range,
            message,
            source: MAP_SOURCE,
        }
    }
}

// ---------------------------------------------------------------------------
// The two checks
// ---------------------------------------------------------------------------

/// `Unknown {matchtypeid_lowercase}: {name}` —
/// `unknownIdentifierDiagnostic.ts:40-42`.
fn unknown_identifier_message(match_id: MatchTypeId, name: &str) -> String {
    format!("Unknown {}: {name}", match_id.as_str().to_lowercase())
}

/// `Refers to file {fileKey}, but it doesn't exist` —
/// `unknownFileDiagnostic.ts:31-33`.
fn unknown_file_message(file_key: &str) -> String {
    format!("Refers to file {file_key}, but it doesn't exist")
}

/// `resultToFileKey` — `unknownFileDiagnostic.ts:54-62`.
///
/// `{word}.{fileTypes[0] ?? 'rs2'}`, except that a MAPFILE written in its `l`
/// form names the `m` file beside it: `l50_50` → `m50_50.jm2`.
fn file_key_of(word: &str, match_id: MatchTypeId) -> String {
    let file_type = match_type(match_id)
        .file_types
        .first()
        .copied()
        .unwrap_or("rs2");
    if match_id == MatchTypeId::Mapfile && word.starts_with(['l', 'L']) {
        return format!("m{}.{file_type}", &word[1..]);
    }
    format!("{word}.{file_type}")
}

/// `getFileName(uri)` — `fileUtils.ts:37-40`: the first two dot segments of the
/// basename, which is the form [`file_key_of`] produces.
fn file_key_of_path(path: &Path) -> String {
    let info = FileInfo::from_path(path);
    format!("{}.{}", info.name, info.file_type)
}

/// The match type an unknown-file warning for a deleted file would belong to —
/// `diagnostics.ts:187`.
///
/// **Correction to the reference**, which searches *every* match type for one
/// whose `fileTypes` contains the deleted suffix. For `bones.obj` that finds
/// OBJ, and the deletion then injects `Refers to file bones.obj, but it doesn't
/// exist` onto every obj reference in the workspace — a warning the per-file
/// check could never produce, because OBJ has no `fileNamePostProcessor`, and
/// one that duplicates the `Unknown obj: bones` the same deletion already
/// injects. Only a type the *check* can warn about may have a warning injected
/// for it, so the search is restricted to the file-named types.
fn file_named_type(file_type: &str) -> Option<MatchTypeId> {
    all_match_types()
        .iter()
        .find(|match_type| {
            match_type.file_name_post() && match_type.file_types.contains(&file_type)
        })
        .map(|match_type| match_type.id)
}

/// Everything one file's matches produce: the diagnostics themselves, and the
/// key each one is filed under so it can be retracted later.
#[derive(Debug, Default)]
struct Built {
    diagnostics: Vec<RawDiagnostic>,
    identifier_keys: Vec<(IdentifierKey, RefRange)>,
    file_keys: Vec<(String, RefRange)>,
}

/// `rebuildFileDiagnosticsNow`'s loop — `diagnostics.ts:76-95`.
fn build(matches: &[MatchResult], cx: &RebuildContext<'_>) -> Built {
    let mut built = Built::default();
    for result in matches {
        let match_type = match_type(result.context.match_type);

        // `:78-81` — V§9's exemption set, verbatim: the noop types (UNKNOWN,
        // SKIP, NUMBER, KEYWORD, TYPE, BOOLEAN, NULL) and the uncached ones
        // (LOCAL_VAR, COORDINATES, CONFIG_KEY, TRIGGER, STAT, NPC_STAT,
        // NPC_MODE, LOCSHAPE, FONTMETRICS).
        if match_type.noop || !match_type.cache {
            continue;
        }
        let range = result.range();

        // `:88-94` — both checks run, in registration order
        // (`diagnostics.ts:20-23`), and a single word may produce both.

        // `unknownIdentifierDiagnostic.ts:24-28`.
        let known = cx.identifiers.get(&result.word, result.context.match_type);
        if let Some(identifier) = known {
            if !match_type.reference_only
                && !result.context.declaration
                && identifier.declaration.is_none()
            {
                built.diagnostics.push(RawDiagnostic::new(
                    range,
                    unknown_identifier_message(result.context.match_type, &result.word),
                ));
                // `:31` — keyed by `resolveIdentifierKey(context.word.value,
                // matchType)`, which is the word after normalization: the same
                // key the identifier cache is keyed by.
                built
                    .identifier_keys
                    .push(((result.word.clone(), result.context.match_type), range));
            }
        }

        // `unknownFileDiagnostic.ts:15-19`.
        if match_type.file_name_post() {
            let file_key = file_key_of(&result.word, result.context.match_type);
            if !cx.project_files.exists(&file_key) {
                built
                    .diagnostics
                    .push(RawDiagnostic::new(range, unknown_file_message(&file_key)));
                built.file_keys.push((file_key, range));
            }
        }
    }
    built
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

/// One key's warnings: which file they are in, and where.
type ByFile = HashMap<PathBuf, Vec<RefRange>>;

#[derive(Debug, Default)]
struct Inner {
    /// The `DiagnosticCollection` — `diagnostics.ts:15`. Only non-empty
    /// entries are kept; a file drops out when its last warning is retracted.
    published: HashMap<PathBuf, Vec<RawDiagnostic>>,
    /// `UnknownIdentifierDiagnostic.cache` —
    /// `unknownIdentifierDiagnostic.ts:11`.
    unknown_identifiers: HashMap<IdentifierKey, ByFile>,
    /// `UnknownFileDiagnostic.cache` — `unknownFileDiagnostic.ts:13`.
    unknown_files: HashMap<String, ByFile>,
    /// Files whose published set changed since the last drain.
    dirty: BTreeSet<PathBuf>,
    /// `pendingDiagnostics` — `diagnostics.ts:26`: what a rebuild produced
    /// while a rename was in flight, held back until the window closes.
    ///
    /// **Adaptation.** The reference holds the *match results* and re-runs the
    /// whole check when the window closes (`:60, :151-170`); it can, because it
    /// drives those rebuilds itself. Nothing drives a rebuild here, so what is
    /// held is the finished diagnostics — built from those very matches, so the
    /// flush publishes exactly what the reference's re-run would.
    held: HashMap<PathBuf, Vec<RawDiagnostic>>,
    /// `suppressedMatchTypeIds` — `renameTracking.ts:11`.
    suppressed: BTreeSet<MatchTypeId>,
    /// When [`Inner::suppressed`] lapses — `renameTracking.ts:118-122`.
    suppress_until: Option<Instant>,
    /// The files the in-flight rename edited and has not seen rebuilt yet
    /// (`pendingRenameFiles`, `renameTracking.ts:5`).
    awaiting: BTreeSet<PathBuf>,
}

impl Inner {
    /// Replace a file's published set, marking it for republication only if it
    /// actually changed. VS Code repaints a `DiagnosticCollection` itself;
    /// publishing an identical list to every file in the workspace on every
    /// rebuild would be pure noise on the wire.
    fn publish(&mut self, path: &Path, diagnostics: Vec<RawDiagnostic>) {
        let current = self.published.get(path);
        if diagnostics.is_empty() {
            if current.is_some() {
                self.published.remove(path);
                self.dirty.insert(path.to_path_buf());
            }
            return;
        }
        if current == Some(&diagnostics) {
            return;
        }
        self.published.insert(path.to_path_buf(), diagnostics);
        self.dirty.insert(path.to_path_buf());
    }

    /// `removeDiagnostics` — `diagnostics.ts:206-213`: drop every published
    /// warning whose range is one of `ranges`.
    fn remove_ranges(&mut self, path: &Path, ranges: &[RefRange]) {
        // A held set is a publish that has not happened yet, so a retraction
        // has to reach it too or it would surface stale on the flush.
        if let Some(held) = self.held.get_mut(path) {
            held.retain(|diagnostic| !ranges.contains(&diagnostic.range));
        }
        let Some(list) = self.published.get_mut(path) else {
            return;
        };
        let before = list.len();
        list.retain(|diagnostic| !ranges.contains(&diagnostic.range));
        if list.len() == before {
            return;
        }
        if list.is_empty() {
            self.published.remove(path);
        }
        self.dirty.insert(path.to_path_buf());
    }

    /// Whether a warning already sits on this exact range —
    /// `diagnostics.ts:141, 197`.
    fn has_range(&self, path: &Path, range: RefRange) -> bool {
        self.published
            .get(path)
            .is_some_and(|list| list.iter().any(|diagnostic| diagnostic.range == range))
    }

    fn add(&mut self, path: &Path, diagnostic: RawDiagnostic) {
        self.published
            .entry(path.to_path_buf())
            .or_default()
            .push(diagnostic);
        self.dirty.insert(path.to_path_buf());
    }

    /// `clearFile` on both keyed caches —
    /// `unknownIdentifierDiagnostic.ts:17-22`.
    fn forget_keys_for(&mut self, path: &Path) {
        forget_file(&mut self.unknown_identifiers, path);
        forget_file(&mut self.unknown_files, path);
    }

    /// `beginRenameSuppression` — `renameTracking.ts:114-123`.
    fn suppress_rename(&mut self, match_ids: &[MatchTypeId], paths: &[PathBuf]) {
        if match_ids.is_empty() {
            return;
        }
        self.suppressed.extend(match_ids.iter().copied());
        self.awaiting.extend(paths.iter().cloned());
        self.suppress_until = Some(Instant::now() + SUPPRESSION_WINDOW);
    }

    /// Whether the window is still open, closing it if the timer has run out.
    fn suppressing(&mut self) -> bool {
        match self.suppress_until {
            Some(deadline) if deadline > Instant::now() => true,
            Some(_) => {
                self.end_suppression();
                false
            }
            None => false,
        }
    }

    /// `shouldSuppressDiagnosticsForKey` — `renameTracking.ts:90-96`.
    ///
    /// **Correction.** The reference tests `identifierKey.endsWith(matchTypeId)`
    /// on the concatenated key, which also matches an identifier whose *name*
    /// happens to end in the id (`my_procPROC` vs a key for a name literally
    /// called `my_proc`… and, less absurdly, `LABEL` inside `WALKTRIGGER`-free
    /// ids). This port's keys keep the two halves apart, so the test is exact.
    fn suppressing_key(&mut self, key: &IdentifierKey) -> bool {
        self.suppressing() && self.suppressed.contains(&key.1)
    }

    /// `endRenameSuppression` — `renameTracking.ts:98-108`, plus the flush of
    /// everything the window held back (`diagnostics.ts:151-170`).
    fn end_suppression(&mut self) {
        self.suppressed.clear();
        self.suppress_until = None;
        self.awaiting.clear();
        for (path, diagnostics) in std::mem::take(&mut self.held) {
            self.publish(&path, diagnostics);
        }
    }

    /// One of the rename's files came back rebuilt. Once the last one has, the
    /// workspace is consistent again and the window closes early — the
    /// reference does the same at the end of `rebuildRenamedFiles`
    /// (`eventHandlers.ts:281-283`).
    fn note_rebuilt(&mut self, path: &Path) {
        if !self.suppressing() {
            return;
        }
        self.awaiting.remove(path);
        if self.awaiting.is_empty() {
            self.end_suppression();
        }
    }

    /// Hold a file's diagnostics back instead of publishing them.
    fn hold(&mut self, path: &Path, diagnostics: Vec<RawDiagnostic>) {
        self.held.insert(path.to_path_buf(), diagnostics);
    }
}

fn forget_file<K: std::hash::Hash + Eq>(cache: &mut HashMap<K, ByFile>, path: &Path) {
    cache.retain(|_, files| {
        files.remove(path);
        !files.is_empty()
    });
}

fn cache_range<K: std::hash::Hash + Eq>(
    cache: &mut HashMap<K, ByFile>,
    key: K,
    path: &Path,
    range: RefRange,
) {
    cache
        .entry(key)
        .or_default()
        .entry(path.to_path_buf())
        .or_default()
        .push(range);
}

/// The diagnostics the server has published, and the indexes that let a
/// declaration or a file appearing anywhere retract them.
///
/// Installed into the [`World`] as both halves of the Task 6/7 seam: it is the
/// [`RebuildObserver`] the scan drives *and* the [`DiagnosticsStore`] hover
/// asks. One object, because the retraction indexes and the published set have
/// to move together.
#[derive(Debug, Default)]
pub struct Diagnostics {
    inner: Mutex<Inner>,
}

impl Diagnostics {
    pub fn new() -> Diagnostics {
        Diagnostics::default()
    }

    /// Create a store and plug it into both seam slots.
    pub fn install(world: &mut World) -> Arc<Diagnostics> {
        let store = Arc::new(Diagnostics::new());
        world.observer = Some(Arc::clone(&store) as Arc<dyn RebuildObserver>);
        world.diagnostics = Some(Arc::clone(&store) as Arc<dyn DiagnosticsStore>);
        store
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `getFileDiagnostics(uri)` — `diagnostics.ts:49-51`.
    pub fn published_for(&self, path: &Path) -> Vec<RawDiagnostic> {
        self.lock().published.get(path).cloned().unwrap_or_default()
    }

    /// Which files carry an unknown-identifier warning for this key, sorted.
    pub fn unknown_identifier_files(&self, key: &IdentifierKey) -> Vec<PathBuf> {
        sorted_keys(self.lock().unknown_identifiers.get(key))
    }

    /// Which files carry an unknown-file warning for this file key, sorted.
    pub fn unknown_file_files(&self, file_key: &str) -> Vec<PathBuf> {
        sorted_keys(self.lock().unknown_files.get(file_key))
    }

    /// `handleFileUpdate`'s retraction half — `diagnostics.ts:122-129`.
    fn retract_identifier(&self, key: &IdentifierKey) {
        let mut inner = self.lock();
        let Some(cleared) = inner.unknown_identifiers.remove(key) else {
            return;
        };
        for (path, ranges) in cleared {
            inner.remove_ranges(&path, &ranges);
        }
    }

    /// The shared body of the two injection paths (`diagnostics.ts:132-148`
    /// and `:191-203`): put `message` on every reference of `identifier` that
    /// is not already warned about, and file each one under `key`.
    fn inject(
        &self,
        identifier: &Identifier,
        message: &str,
        file: impl Fn(&mut Inner, &Path, RefRange),
    ) {
        let mut inner = self.lock();
        // `Object.entries` order is insertion order in the reference; a
        // `HashMap`'s is not an order at all, so the files are sorted to keep a
        // rebuild reproducible.
        let mut paths: Vec<&PathBuf> = identifier.references.keys().collect();
        paths.sort();
        for path in paths {
            for range in &identifier.references[path] {
                if inner.has_range(path, *range) {
                    continue;
                }
                inner.add(path, RawDiagnostic::new(*range, message.to_string()));
                file(&mut inner, path, *range);
            }
        }
    }
}

fn sorted_keys(files: Option<&ByFile>) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = files
        .map(|files| files.keys().cloned().collect())
        .unwrap_or_default();
    paths.sort();
    paths
}

impl RebuildObserver for Diagnostics {
    /// `rebuildFileDiagnostics` — `diagnostics.ts:58-97`.
    ///
    /// The reference reaches this only after `clearFile` has already dropped
    /// the file from both keyed caches (`manager.ts:126, 200-204`), which the
    /// full scan's second pass does *not* do — so its caches accumulate a
    /// duplicate range per file per scan. Clearing here instead makes the
    /// rebuild idempotent, which it has to be: a full scan matches the active
    /// file twice (`manager.ts:107` then `rebuildActiveFile`), and every
    /// keystroke matches it again.
    fn on_file_matched(&self, path: &Path, matches: &[MatchResult], cx: &RebuildContext<'_>) {
        let mut inner = self.lock();
        inner.forget_keys_for(path);

        // `:71` — the setting, and `:72-75` — the per-file gate. Both clear
        // the file rather than leaving stale warnings behind.
        if !cx.diagnostics_enabled || !cx.features_enabled {
            inner.publish(path, Vec::new());
            return;
        }
        // `shouldSuppressDiagnostics` — `renameTracking.ts:85-88`, asked
        // before the rebuild so that this file's own arrival cannot close the
        // window it is being judged against.
        let suppressed = inner.suppressing()
            && matches
                .iter()
                .any(|result| inner.suppressed.contains(&result.context.match_type));
        drop(inner);

        let built = build(matches, cx);
        let mut inner = self.lock();
        for (key, range) in built.identifier_keys {
            cache_range(&mut inner.unknown_identifiers, key, path, range);
        }
        for (key, range) in built.file_keys {
            cache_range(&mut inner.unknown_files, key, path, range);
        }
        // This file is one the rename edited; with the last of them rebuilt,
        // the window closes and everything it held goes out.
        inner.note_rebuilt(path);
        if suppressed && inner.suppressing() {
            inner.hold(path, built.diagnostics);
        } else {
            inner.publish(path, built.diagnostics);
        }
    }

    /// `handleFileUpdate`'s added half — `diagnostics.ts:122-129`.
    fn on_declaration_added(&self, key: &IdentifierKey, cx: &RebuildContext<'_>) {
        // **Correction**: the reference's `handleFileUpdate` checks neither the
        // setting nor the gate (`:99-101`), so with diagnostics disabled it
        // still writes into a collection nothing else is maintaining. Every
        // path into the store honours the setting here.
        if !cx.diagnostics_enabled || self.lock().suppressing_key(key) {
            return;
        }
        self.retract_identifier(key);
    }

    /// `handleFileUpdate`'s removed half — `diagnostics.ts:131-148`.
    fn on_declaration_removed(&self, key: &IdentifierKey, cx: &RebuildContext<'_>) {
        // `:118-120` — a rename's own added/removed declarations are exactly
        // the churn the window exists to hide.
        if !cx.diagnostics_enabled || self.lock().suppressing_key(key) {
            return;
        }
        // `:133-134` — the identifier survives its declaration as long as
        // something still references it; if it does not, there is nothing to
        // warn on.
        let Some(identifier) = cx.identifiers.get_by_key(key) else {
            return;
        };
        // `:143` — the name is `getFullName(iden)`, the pre-post-processor
        // name the identifier is keyed by, not `identifier.name`.
        let message = unknown_identifier_message(identifier.match_id, identifier.full_name());
        let key = key.clone();
        self.inject(identifier, &message, |inner, path, range| {
            cache_range(&mut inner.unknown_identifiers, key.clone(), path, range);
        });
    }

    /// `handleFileCreated` — `diagnostics.ts:172-178`.
    fn on_file_created(&self, path: &Path, cx: &RebuildContext<'_>) {
        if !cx.diagnostics_enabled {
            return;
        }
        let file_key = file_key_of_path(path);
        let mut inner = self.lock();
        let Some(cleared) = inner.unknown_files.remove(&file_key) else {
            return;
        };
        for (path, ranges) in cleared {
            inner.remove_ranges(&path, &ranges);
        }
    }

    /// `handleFileDeleted` — `diagnostics.ts:180-204`.
    fn on_file_deleted(&self, path: &Path, cx: &RebuildContext<'_>) {
        if !cx.diagnostics_enabled {
            return;
        }
        let info = FileInfo::from_path(path);
        // `:185` — a script names no resource, so nothing referenced it *as a
        // file*. The reference tests `type === 'rs2'`; per this port's family
        // ruling the other four script suffixes go the same way.
        if info.is_rs2_family() {
            return;
        }
        let file_key = format!("{}.{}", info.name, info.file_type);
        // `:187-190` — see [`file_named_type`] for the correction here.
        let Some(match_id) = file_named_type(&info.file_type) else {
            return;
        };
        let Some(identifier) = cx.identifiers.get(&info.name, match_id) else {
            return;
        };
        let message = unknown_file_message(&file_key);
        self.inject(identifier, &message, |inner, path, range| {
            cache_range(&mut inner.unknown_files, file_key.clone(), path, range);
        });
    }

    /// `clearFileDiagnostics` — `diagnostics.ts:44-47`.
    fn on_file_cleared(&self, path: &Path) {
        let mut inner = self.lock();
        inner.forget_keys_for(path);
        inner.publish(path, Vec::new());
    }

    /// `clearAllDiagnostics` — `diagnostics.ts:39-42`.
    ///
    /// VS Code's `collection.clear()` repaints every editor; an LSP client has
    /// to be *told*, so every file that had warnings is marked for a
    /// republication that will now be empty.
    fn on_clear_all(&self) {
        let mut inner = self.lock();
        let published: Vec<PathBuf> = inner.published.keys().cloned().collect();
        inner.dirty.extend(published);
        inner.published.clear();
        inner.unknown_identifiers.clear();
        inner.unknown_files.clear();
    }
}

impl DiagnosticsStore for Diagnostics {
    /// Whether a published diagnostic covers `(line, col)` — the test hover
    /// makes at `hoverProvider.ts:50-53`.
    ///
    /// **Deliberately one column narrower than the reference.** [`RefRange`]'s
    /// `end` is inclusive, and `diagnostics.ts:85` turns it into
    /// `new Range(line, start, line, end + 1)`; VS Code's `Range.contains` is
    /// inclusive at *both* ends, so the reference's test is satisfied by
    /// `start ..= end + 1` — the column just past the flagged word as well as
    /// the word itself. That extra column is an artefact of composing an
    /// exclusive end with an inclusive `contains`, not an intent: it is the
    /// gap or delimiter after the token, and nothing there is part of what was
    /// flagged. This covers `start ..= end`, the word and only the word.
    ///
    /// The one observable difference is hovering exactly one column past a
    /// flagged word: the reference suppresses the hover in favour of the
    /// diagnostic, and this answers the hover. Suppressing it there would be
    /// the worse of the two.
    fn covers(&self, path: &Path, line: u32, col: u32) -> bool {
        self.lock().published.get(path).is_some_and(|list| {
            list.iter()
                .any(|d| d.range.0 == line && col >= d.range.1 && col <= d.range.2)
        })
    }

    fn drain(&self) -> Vec<(PathBuf, Vec<RawDiagnostic>)> {
        let mut inner = self.lock();
        // The window has no timer of its own: it is closed by the next thing
        // that asks, which is either a rebuild or this. Nothing here may block
        // or spawn, and a background timer would need the world lock to be of
        // any use.
        inner.suppressing();
        let dirty = std::mem::take(&mut inner.dirty);
        dirty
            .into_iter()
            .map(|path| {
                let list = inner.published.get(&path).cloned().unwrap_or_default();
                (path, list)
            })
            .collect()
    }

    fn suppress_rename(&self, match_ids: &[MatchTypeId], paths: &[PathBuf]) {
        self.lock().suppress_rename(match_ids, paths);
    }

    /// The map manager's `setCustomDiagnostics(uri, list)` —
    /// `mapManager.ts:123`. A `.jm2` file is never matched, so its published
    /// set is exactly what the map model produced, and replacing it wholesale
    /// is both the retraction and the update.
    fn set_map_diagnostics(&self, path: &Path, diagnostics: Vec<RawDiagnostic>) {
        self.lock().publish(path, diagnostics);
    }
}

// ---------------------------------------------------------------------------
// Publishing
// ---------------------------------------------------------------------------

/// The diagnostics waiting to go out, still in byte columns.
///
/// The same split as [`super::PendingLocations`], and for the same reason: the
/// world's read guard is where the store is drained and the open buffers are
/// copied, and [`PendingDiagnostics::resolve`] — which may have to read a file
/// that is not open, to convert its byte columns into the UTF-16 ones a client
/// speaks — runs after the guard is gone.
#[derive(Debug, Default)]
pub struct PendingDiagnostics {
    files: Vec<PendingFile>,
}

#[derive(Debug)]
struct PendingFile {
    path: PathBuf,
    uri: Url,
    diagnostics: Vec<RawDiagnostic>,
    /// The text of each line a diagnostic names, from the open buffer. `None`
    /// means the file was not open and `resolve` must read it.
    lines: Option<HashMap<u32, String>>,
}

impl PendingDiagnostics {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// **Outside the world lock:** convert every range and hand back one
    /// `publishDiagnostics` payload per file.
    pub fn resolve(self) -> Vec<(Url, Vec<Diagnostic>)> {
        self.files
            .into_iter()
            .map(|file| {
                let lines = file
                    .lines
                    .unwrap_or_else(|| read_lines(&file.path, &file.diagnostics));
                let diagnostics = file
                    .diagnostics
                    .iter()
                    .map(|raw| to_lsp(raw, lines.get(&raw.range.0).map(String::as_str)))
                    .collect();
                (file.uri, diagnostics)
            })
            .collect()
    }
}

/// Drain the store into a publishable list — call with the world's read guard
/// held, and [`PendingDiagnostics::resolve`] once it is not.
pub fn take_pending(world: &World) -> PendingDiagnostics {
    let Some(store) = &world.diagnostics else {
        return PendingDiagnostics::default();
    };
    let files = store
        .drain()
        .into_iter()
        .filter_map(|(path, diagnostics)| {
            let uri = Url::from_file_path(&path).ok()?;
            // The one place an open buffer is read: no IO, and it is the
            // current text, which a disk read after the guard would not be for
            // a file with unsaved edits.
            let lines = world.docs.borrow(&uri).map(|doc| {
                diagnostics
                    .iter()
                    .map(|raw| (raw.range.0, doc.line(raw.range.0).to_string()))
                    .collect()
            });
            Some(PendingFile {
                path,
                uri,
                diagnostics,
                lines,
            })
        })
        .collect();
    PendingDiagnostics { files }
}

/// One raw diagnostic in LSP terms — `diagnostics.ts:85, 90-91`: the word's
/// range with its end pushed one column past, Warning, source `runescript`.
fn to_lsp(raw: &RawDiagnostic, line_text: Option<&str>) -> Diagnostic {
    let (line, start, end) = raw.range;
    let (start, end) = match line_text {
        Some(text) => (
            text::byte_to_utf16(text, start as usize),
            text::byte_to_utf16(text, end as usize + 1),
        ),
        // Without the line's text there is nothing to convert against, so the
        // byte columns go out as they are: correct for the ASCII that
        // RuneScript source almost entirely is, and better than dropping the
        // warning.
        None => (start, end + 1),
    };
    Diagnostic {
        range: Range {
            start: Position {
                line,
                character: start,
            },
            end: Position {
                line,
                character: end,
            },
        },
        severity: Some(DiagnosticSeverity::WARNING),
        source: Some(raw.source.to_string()),
        message: raw.message.clone(),
        ..Diagnostic::default()
    }
}

/// The text of just the lines the diagnostics name, read from disk. Called only
/// from [`PendingDiagnostics::resolve`], i.e. never under the world lock.
fn read_lines(path: &Path, diagnostics: &[RawDiagnostic]) -> HashMap<u32, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let lines = split_lines(&text);
    diagnostics
        .iter()
        .filter_map(|raw| {
            lines
                .get(raw.range.0 as usize)
                .map(|text| (raw.range.0, text.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests;
