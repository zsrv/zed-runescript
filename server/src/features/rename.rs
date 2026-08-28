//! `textDocument/prepareRename`, `textDocument/rename` and
//! `workspace/willRenameFiles` — `src/provider/renameProvider.ts` (V§8), plus
//! the reverse direction the reference drives from its own file-rename event
//! (`eventHandlers.ts:188-204`, `commands.ts:106-137`).
//!
//! # The three phases
//!
//! A rename is the only feature that both reads files and writes to the
//! caches, so it is split into three explicitly ordered pieces and the handler
//! in [`crate::backend`] runs them in that order:
//!
//! 1. [`plan`] / [`plan_file_rename`] — **under the world's read guard.** Pure
//!    cache reads: the match at the cursor, the collision checks, and the
//!    ranges every reference occupies, still in the cache's byte columns. No
//!    file is opened and nothing is converted, for the reason
//!    [`super::PendingLocations`] documents.
//! 2. [`RenamePlan::resolve`] — **guard dropped.** Reads the lines it needs
//!    from files that are not open, converts every range to UTF-16, globs the
//!    workspace for the files a `renameFile` match type backs, and builds the
//!    `WorkspaceEdit`.
//! 3. [`commit`] — **under the write guard, and IO-free.** The rename fast
//!    path (`renameTracking.ts`): re-key the identifier and shift the encoded
//!    references of every edited line, so the caches are already correct when
//!    the client's `didChange` arrives.
//!
//! # Deliberate deviations from the reference
//!
//! * **The `.if` file rename is a resource operation.** `renameInterfaceFiles`
//!   (`:333-349`) calls `workspace.fs.rename` directly, outside the
//!   `WorkspaceEdit`. A language server has no filesystem of its own, so the
//!   rename has to travel to the client as a `ResourceOp::Rename` inside the
//!   edit's `documentChanges` — which is also how the SYNTH/MIDI/MODEL renames
//!   already travel. Zed executes these (Z§B).
//! * **Ordering.** Zed applies `documentChanges` strictly in array order and
//!   opens each edited file by the URI its edit names
//!   (`lsp_store.rs:3513-3700`), so an edit addressed to a file that an
//!   earlier operation has already moved would fail the whole transaction.
//!   Every text edit therefore precedes every resource operation, and the
//!   edits keep the *old* URIs. Zed saves a dirty buffer before renaming its
//!   file and lets the open buffer follow the file, so no edit is lost.
//! * **`willRenameFiles` answers with references only.** Zed performs the file
//!   rename itself after the request resolves, so the returned edit must not
//!   contain a rename of that same file.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, OptionalVersionedTextDocumentIdentifier,
    Position, PrepareRenameResponse, Range, RenameFile, ResourceOp, TextDocumentEdit, TextEdit,
    Url, WorkspaceEdit,
};

use crate::cache::{Identifier, IdentifierKey, Item, LineEdit, RefRange};
use crate::filetype::FileKind;
use crate::matching::{has_shape_file, MatchContext};
use crate::scan::World;
use crate::text::{self, split_lines, Document};
use crate::types::{match_type, MatchTypeId};

/// The error strings, verbatim from `renameProvider.ts:18-27, 56, 218`.
///
/// [`CANNOT_RENAME`] is public because it is also a *signal*: it is what
/// [`locate`] finding nothing looks like from outside, which is the case the
/// reference retries after a rebuild (`:71-74`).
pub const CANNOT_RENAME: &str = "Cannot rename";
const OUTSIDE_PROJECT: &str = "Cannot rename outside of a project";
const NO_REFERENCES: &str = "Cannot find any references to rename";
const TARGET_EXISTS: &str = "Target name already exists.";

/// The suffixes whose renames the reverse direction handles —
/// `eventHandlers.ts:189`.
const FILE_RENAME_SUFFIXES: [&str; 4] = ["if", "synth", "mid", "ob2"];

/// `MODEL_SUFFIXES` — `modelUtils.ts:3`, as a predicate.
fn is_shape_suffix(suffix: &str) -> bool {
    suffix.len() == 1
        && suffix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

// ---------------------------------------------------------------------------
// The plan
// ---------------------------------------------------------------------------

/// One rename of one cached identifier — `registerIdentifierRename`
/// (`renameTracking.ts:45-49`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameOp {
    pub match_id: MatchTypeId,
    pub old: String,
    pub new: String,
}

/// How a reference's replacement text is worked out once its current text is
/// known.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EditKind {
    /// Replace the whole reference range — `renameReferences` (`:138-152`).
    Plain(String),
    /// `renameModelReferences` (`:154-182`): only if the current text's base
    /// still is the old name, and with its `_x` shape suffix re-appended.
    Model {
        old: String,
        new: String,
        /// Whether the old name really has shape files, i.e. whether
        /// `splitLocModelReference` would split a reference to it at all.
        shapes: bool,
    },
    /// `addComponentInterfacePrefixRename` (`:302-331`): replace only the
    /// `"oldName:"` prefix, found by `indexOf` on the reference's line.
    Prefix { old: String, new: String },
}

#[derive(Debug, Clone)]
struct PendingEdit {
    range: RefRange,
    kind: EditKind,
}

/// The edits for one file, before anything has been read or converted.
#[derive(Debug)]
struct PendingFile {
    path: PathBuf,
    uri: Url,
    edits: Vec<PendingEdit>,
    /// The text of each line an edit names, copied out of the open buffer.
    /// `None` means the file is not open and [`RenamePlan::resolve`] must read
    /// it — after the world guard has been dropped.
    lines: Option<HashMap<u32, String>>,
}

/// A `workspace.findFiles` that has not run yet — `addRenameFiles`
/// (`:221-252`) and `findInterfaceFiles` (`:351-353`).
#[derive(Debug, Clone)]
struct FileGlob {
    roots: Vec<PathBuf>,
    /// `matchType.fileTypes[0]`.
    ext: String,
    old: String,
    new: String,
    /// MODEL globs `**/{old}*.{ext}` and keeps every shape variant
    /// (`:228-232`); everything else globs `**/{old}.{ext}` (`:234`).
    shapes: bool,
}

/// The read phase's answer — see the module docs.
#[derive(Debug, Default)]
pub struct RenamePlan {
    files: Vec<PendingFile>,
    globs: Vec<FileGlob>,
    ops: Vec<RenameOp>,
}

/// What [`commit`] applies to the caches once the client has the edit.
#[derive(Debug, Default)]
pub struct RenameCommit {
    ops: Vec<RenameOp>,
    edits: Vec<(PathBuf, Vec<LineEdit>)>,
}

impl RenameCommit {
    /// The match types this rename touched — the ids whose diagnostics are
    /// suppressed while the client applies the edit
    /// (`renameTracking.ts:114-123`).
    pub fn match_ids(&self) -> Vec<MatchTypeId> {
        let ids: BTreeSet<MatchTypeId> = self.ops.iter().map(|op| op.match_id).collect();
        ids.into_iter().collect()
    }

    /// The files the edit touches — `registerRenameWorkspaceEdit`
    /// (`renameTracking.ts:16-26`).
    pub fn paths(&self) -> Vec<PathBuf> {
        self.edits.iter().map(|(path, _)| path.clone()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty() && self.edits.is_empty()
    }
}

// ---------------------------------------------------------------------------
// prepareRename
// ---------------------------------------------------------------------------

/// A resolved cursor: the file, its buffer and the match under it.
struct Located<'a> {
    path: PathBuf,
    doc: &'a Document,
    item: Item<'a>,
}

impl Located<'_> {
    fn context(&self) -> &MatchContext {
        &self.item.result.context
    }

    /// `item.word` — the normalized word (`matchingEngine.ts:208`).
    fn word(&self) -> &str {
        &self.item.result.word
    }
}

/// `getItemAtPosition` — `renameProvider.ts:76-79`.
///
/// **This can be stale, and the caller has to deal with it.** `didChange`
/// writes the new text into the document store immediately but schedules the
/// rebuild 150ms later ([`crate::scan::DEBOUNCE_MS`],
/// `backend.rs::did_change`), so inside that window the active-file cache still
/// describes the *previous* text while the position below is interpreted
/// against the *current* buffer. A cursor whose identifier has moved therefore
/// resolves to nothing — or, worse, to a match whose stored ranges no longer
/// say where anything is.
///
/// That window is exactly what `getRenameItem` (`:71-74`) covers by retrying
/// after `waitForActiveFileRebuildWithTimeout` (`:81-86`). This port's
/// equivalent is `Backend::flush_pending_rebuild`, which runs the pending
/// rebuild inline instead of racing a timeout: [`crate::backend`] flushes
/// before it plans a rename, and retries a `prepareRename` that came back
/// empty. Nothing here may do it, because a rebuild needs the write lock and
/// this runs under the read guard.
fn locate<'a>(world: &'a World, uri: &Url, position: Position) -> Option<Located<'a>> {
    let path = uri.to_file_path().ok()?;
    let doc = world.docs.borrow(uri)?;
    let at = |position: Position| {
        let (line, col) = text::from_lsp_position(position, doc);
        world
            .caches
            .active
            .item_at(&path, line, col, &world.caches.identifiers)
    };
    let item = at(position).or_else(|| {
        // `:78` — one column to the left, so a cursor sitting just past the
        // end of a word still renames it.
        let back = Position {
            line: position.line,
            character: position.character.checked_sub(1)?,
        };
        at(back)
    })?;
    Some(Located { path, doc, item })
}

/// Whether the reference registers its rename provider for this file at all.
///
/// `registerUniversalProviders` (`providers.ts:33-41`) binds the rename
/// provider to every one of the 23 `languageIds` (`extension.ts:7-11`) — the
/// rs2 family, the config family, `constants` and `pack` — and to nothing
/// else. `.jm2` gets hover, definition and code lenses only (`:26-30`), and
/// `.order`/`.opt` are not language ids at all.
///
/// VS Code answers a rename on an unregistered language before the extension
/// is ever asked; over LSP the request reaches us anyway, so the refusal is
/// spelled out here. `Cannot rename` is the message, because "no provider" is
/// exactly the reference's "no item".
fn renameable_file(path: &Path) -> bool {
    FileKind::from_path(path).is_some_and(|kind| {
        kind.is_rs2_family()
            || kind.is_config_family()
            || matches!(kind, FileKind::Constant | FileKind::Pack)
    })
}

/// `prepareRename` — `renameProvider.ts:14-32`.
pub fn prepare_rename(
    world: &World,
    uri: &Url,
    position: Position,
) -> Result<PrepareRenameResponse, String> {
    let path = uri.to_file_path().map_err(|()| CANNOT_RENAME.to_string())?;
    if !renameable_file(&path) {
        return Err(CANNOT_RENAME.to_string());
    }
    let located = locate(world, uri, position).ok_or_else(|| CANNOT_RENAME.to_string())?;
    if !world.features_enabled(&located.path) {
        return Err(OUTSIDE_PROJECT.to_string());
    }
    let match_type = match_type(located.context().match_type);
    // `:23` — INTERFACE is whitelisted despite `allowRename: false`.
    if (match_type.id != MatchTypeId::Interface && !match_type.allow_rename) || match_type.noop {
        return Err(format!("{} renaming not supported", match_type.id.as_str()));
    }
    if located.item.identifier.is_none() {
        return Err(NO_REFERENCES.to_string());
    }

    // `:29-31` — `[word.start .. word.end + 1]`, which for a `cert_` obj or a
    // `_category` is the *stripped* range, so the prefix stays out of the
    // rename and survives it.
    let word = &located.context().word;
    let line = located.context().line.number;
    Ok(PrepareRenameResponse::RangeWithPlaceholder {
        range: text::to_lsp_range(line, word.start, word.end + 1, located.doc),
        placeholder: located.word().to_string(),
    })
}

// ---------------------------------------------------------------------------
// provideRenameEdits
// ---------------------------------------------------------------------------

/// `adjustNewName` — `renameProvider.ts:184-198`.
fn adjust_new_name(context: &MatchContext, new_name: &str) -> String {
    let mut name = new_name;
    if let Some(prefix) = &context.original_prefix {
        if let Some(stripped) = name.strip_prefix(prefix.as_str()) {
            name = stripped;
        }
    }
    if let Some(suffix) = &context.original_suffix {
        if let Some(stripped) = name.strip_suffix(suffix.as_str()) {
            name = stripped;
        }
    }
    match name.find(':') {
        Some(colon) => name[colon + 1..].to_string(),
        None => name.to_string(),
    }
}

/// `resolveRenameTargetName` — `renameProvider.ts:200-206`: a component's new
/// name is looked up under its interface's prefix.
fn resolve_rename_target_name(old_name: &str, new_name: &str) -> String {
    if old_name.contains(':') && !new_name.contains(':') {
        let prefix = old_name.split(':').next().unwrap_or_default();
        if !prefix.is_empty() {
            return format!("{prefix}:{new_name}");
        }
    }
    new_name.to_string()
}

/// The `existing && existing.cacheKey !== …` check the reference makes at
/// `:55`, `:113`, `:127`, `:257` and `:271`.
fn assert_free(
    world: &World,
    name: &str,
    match_id: MatchTypeId,
    owned: &BTreeSet<IdentifierKey>,
) -> Result<(), String> {
    match world.caches.identifiers.get(name, match_id) {
        Some(existing) if !owned.contains(&existing.cache_key) => Err(TARGET_EXISTS.to_string()),
        _ => Ok(()),
    }
}

/// `provideRenameEdits` — `renameProvider.ts:34-68`, read phase.
pub fn plan(
    world: &World,
    uri: &Url,
    position: Position,
    new_name: &str,
) -> Result<RenamePlan, String> {
    let path = uri.to_file_path().map_err(|()| CANNOT_RENAME.to_string())?;
    if !renameable_file(&path) {
        return Err(CANNOT_RENAME.to_string());
    }
    // `:37-39` returns `undefined` here; over LSP the honest answer to "there
    // is nothing under the cursor" is the message prepareRename would have
    // given, not an empty edit.
    let located = locate(world, uri, position).ok_or_else(|| CANNOT_RENAME.to_string())?;
    if !world.features_enabled(&located.path) {
        return Err(OUTSIDE_PROJECT.to_string());
    }

    let context = located.context();
    let adjusted = adjust_new_name(context, new_name);
    let old_name = located.word().to_string();
    let match_id = context.match_type;

    if match_id == MatchTypeId::Interface {
        return plan_interface(world, &old_name, &adjusted, false);
    }

    // `:53-57` — the collision check, against the name the identifier would
    // actually be keyed by.
    let owned: BTreeSet<IdentifierKey> = located
        .item
        .identifier
        .map(|identifier| identifier.cache_key.clone())
        .into_iter()
        .collect();
    assert_free(
        world,
        &resolve_rename_target_name(&old_name, &adjusted),
        match_id,
        &owned,
    )?;

    let mut edits: BTreeMap<PathBuf, Vec<PendingEdit>> = BTreeMap::new();
    if let Some(identifier) = located.item.identifier {
        add_reference_edits(
            world, &mut edits, identifier, match_id, &old_name, &adjusted,
        );
    }

    let mut plan = RenamePlan {
        files: pending_files(world, edits),
        globs: Vec::new(),
        // `:62` — **correction**: the reference registers the rename under the
        // bare `adjustedNewName`, which for a COMPONENT drops the `interface:`
        // prefix its cache key carries and re-keys the identifier under a name
        // no rebuild would ever produce. The target name the collision check
        // computed is the one the next rebuild will agree with, so that is
        // what the cache is re-keyed to here.
        ops: vec![RenameOp {
            match_id,
            old: old_name.clone(),
            new: resolve_rename_target_name(&old_name, &adjusted),
        }],
    };
    add_rename_files(world, &mut plan, match_id, &old_name, &adjusted);
    Ok(plan)
}

/// `renameReferences` (`:138-152`) and `renameModelReferences` (`:154-182`).
fn add_reference_edits(
    world: &World,
    edits: &mut BTreeMap<PathBuf, Vec<PendingEdit>>,
    identifier: &Identifier,
    match_id: MatchTypeId,
    old_name: &str,
    new_name: &str,
) {
    let kind = if match_id == MatchTypeId::Model {
        EditKind::Model {
            old: old_name.to_string(),
            new: new_name.to_string(),
            shapes: has_shape_file(old_name, &world.project_files),
        }
    } else {
        // Every stored range is the *bare* name, a COMPONENT's `interface:`
        // prefix included — and **not** because the tokenizer splits the word,
        // which it does not: `bank_if:title` stays one word. It is the
        // reference *site* that starts after the colon
        // (`identifierFactory.ts:17-19`, ported at `matching/factory.rs:54-62`:
        // `index += colon + 1` for any qualified word `response()` did not
        // prefix itself). Only the cache key carries the qualified form, so a
        // plain replacement with the bare `adjustNewName` output is right here
        // too, and the prefix is left to `EditKind::Prefix`.
        EditKind::Plain(new_name.to_string())
    };
    for (path, ranges) in &identifier.references {
        let file = edits.entry(path.clone()).or_default();
        for range in ranges {
            file.push(PendingEdit {
                range: *range,
                kind: kind.clone(),
            });
        }
    }
}

/// `addRenameFiles` — `renameProvider.ts:221-252`, minus the IO.
fn add_rename_files(
    world: &World,
    plan: &mut RenamePlan,
    match_id: MatchTypeId,
    old_name: &str,
    new_name: &str,
) {
    let match_type = match_type(match_id);
    if !match_type.rename_file {
        return;
    }
    let Some(ext) = match_type.file_types.first() else {
        return;
    };
    plan.globs.push(FileGlob {
        roots: world.roots.clone(),
        ext: (*ext).to_string(),
        old: old_name.to_string(),
        new: new_name.to_string(),
        shapes: match_id == MatchTypeId::Model,
    });
}

/// `renameInterface` (`:254-288`) and `buildInterfaceRenameEdits`
/// (`:380-419`), which differ only in whether the `.if` files are renamed.
///
/// **Simplification, deliberate.** `getInterfaceComponents` (`:355-370`) globs
/// for the `.if` files and then reads each one's declarations out of the
/// cache; that round trip cannot happen under a read guard that must not do
/// IO. The components are taken straight from the identifier cache instead, by
/// the `"{interface}:"` prefix every component's cache key carries
/// (`matchingEngine.ts:174-177` builds it from the declaring file's name), so
/// the two selections coincide.
fn plan_interface(
    world: &World,
    old_name: &str,
    new_name: &str,
    skip_file_rename: bool,
) -> Result<RenamePlan, String> {
    let identifiers = &world.caches.identifiers;
    let old_identifier = identifiers.get(old_name, MatchTypeId::Interface);
    let owned: BTreeSet<IdentifierKey> = old_identifier
        .map(|identifier| identifier.cache_key.clone())
        .into_iter()
        .collect();
    assert_free(world, new_name, MatchTypeId::Interface, &owned)?;

    let prefix = format!("{old_name}:");
    let mut components: Vec<&Identifier> = identifiers
        .by_match_id(MatchTypeId::Component)
        .into_iter()
        .filter(|identifier| identifier.full_name().starts_with(&prefix))
        .collect();
    components.sort_by(|a, b| a.full_name().cmp(b.full_name()));
    let component_keys: BTreeSet<IdentifierKey> = components
        .iter()
        .map(|identifier| identifier.cache_key.clone())
        .collect();

    let mut ops = vec![RenameOp {
        match_id: MatchTypeId::Interface,
        old: old_name.to_string(),
        new: new_name.to_string(),
    }];
    for component in &components {
        let full_name = component.full_name();
        let target = format!("{new_name}:{}", &full_name[prefix.len()..]);
        assert_free(world, &target, MatchTypeId::Component, &component_keys)?;
        ops.push(RenameOp {
            match_id: MatchTypeId::Component,
            old: full_name.to_string(),
            new: target,
        });
    }

    // `:279-286` — the interface's own references, then the `oldName:` prefix
    // of every component reference that is not itself in a `.if` file.
    let mut edits: BTreeMap<PathBuf, Vec<PendingEdit>> = BTreeMap::new();
    if let Some(identifier) = old_identifier {
        add_reference_edits(
            world,
            &mut edits,
            identifier,
            MatchTypeId::Interface,
            old_name,
            new_name,
        );
    }
    for component in &components {
        for (path, ranges) in &component.references {
            // `:310-312` — a component's declaration lives in the `.if` file
            // being renamed and carries no prefix to rewrite.
            if path.extension().and_then(|ext| ext.to_str()) == Some("if") {
                continue;
            }
            let file = edits.entry(path.clone()).or_default();
            for range in ranges {
                file.push(PendingEdit {
                    range: *range,
                    kind: EditKind::Prefix {
                        old: old_name.to_string(),
                        new: new_name.to_string(),
                    },
                });
            }
        }
    }

    let globs = if skip_file_rename {
        Vec::new()
    } else {
        vec![FileGlob {
            roots: world.roots.clone(),
            ext: "if".to_string(),
            old: old_name.to_string(),
            new: new_name.to_string(),
            shapes: false,
        }]
    };
    Ok(RenamePlan {
        files: pending_files(world, edits),
        globs,
        ops,
    })
}

/// Turn the collected edits into per-file work, copying out the lines of every
/// file that is open — the one thing that cannot be done once the guard has
/// been dropped, because a buffer's text is newer than the file's.
fn pending_files(world: &World, edits: BTreeMap<PathBuf, Vec<PendingEdit>>) -> Vec<PendingFile> {
    edits
        .into_iter()
        .filter_map(|(path, mut edits)| {
            let uri = Url::from_file_path(&path).ok()?;
            edits.sort_by_key(|edit| edit.range);
            let lines = world.docs.borrow(&uri).map(|doc| {
                edits
                    .iter()
                    .map(|edit| (edit.range.0, doc.line(edit.range.0).to_string()))
                    .collect()
            });
            Some(PendingFile {
                path,
                uri,
                edits,
                lines,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The reverse direction — willRenameFiles
// ---------------------------------------------------------------------------

/// `getBaseName` — `commands.ts:147-152`: everything before the last dot.
fn base_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let dot = name.rfind('.')?;
    Some(name[..dot].to_string())
}

/// `normalizeModelName` — `modelUtils.ts:15-17`.
///
/// `assume_exists` is the **correction the direction of the event forces**.
/// The reference normalizes both names from `onDidRenameFiles`, which fires
/// *after* the rename, so `hasShapeFile` can see the new file. Zed asks
/// `willRenameFiles` *before* it renames anything (`lsp_store.rs:10963-11040`),
/// so the new name's shape file does not exist yet and `hasShapeFile` would
/// answer `false` — turning `willow_a.ob2 → oak_a.ob2` into a rewrite of every
/// reference to `oak_a_a`. The file being renamed is precisely the shape file
/// that will make the answer `true`, so for the new name that is assumed.
fn normalize_model_name(name: &str, world: &World, assume_exists: bool) -> String {
    let Some(underscore) = name.rfind('_') else {
        return name.to_string();
    };
    if underscore == 0 {
        return name.to_string();
    }
    let (base, suffix) = (&name[..underscore], &name[underscore + 1..]);
    if is_shape_suffix(suffix) && (assume_exists || has_shape_file(base, &world.project_files)) {
        base.to_string()
    } else {
        name.to_string()
    }
}

/// `onFilesRenamed` + `handleInterfaceFileRename` — `eventHandlers.ts:188-204`
/// and `commands.ts:106-137`.
///
/// Returns `Ok(None)` for a rename the reference skips: a different directory,
/// a changed suffix, a suffix it does not handle, or a name that did not
/// actually change.
pub fn plan_file_rename(
    world: &World,
    old: &Path,
    new: &Path,
) -> Result<Option<RenamePlan>, String> {
    // `:193-195` — a move is not a rename.
    if old.parent() != new.parent() {
        return Ok(None);
    }
    let ext = old.extension().and_then(|ext| ext.to_str());
    if ext != new.extension().and_then(|ext| ext.to_str()) {
        return Ok(None);
    }
    let Some(ext) = ext.filter(|ext| FILE_RENAME_SUFFIXES.contains(ext)) else {
        return Ok(None);
    };
    let (Some(old_name), Some(new_name)) = (base_name(old), base_name(new)) else {
        return Ok(None);
    };
    if old_name == new_name {
        return Ok(None);
    }

    match ext {
        // `renameInterfaceFromFileRename` — `:88-106`. The client is renaming
        // the file itself, so the edit carries references only.
        "if" => plan_interface(world, &old_name, &new_name, true).map(Some),
        "synth" => plan_by_name(world, MatchTypeId::Synth, &old_name, &new_name),
        "mid" => plan_by_name(world, MatchTypeId::Midi, &old_name, &new_name),
        "ob2" => {
            let old_name = normalize_model_name(&old_name, world, false);
            let new_name = normalize_model_name(&new_name, world, true);
            if old_name == new_name {
                return Ok(None);
            }
            plan_by_name(world, MatchTypeId::Model, &old_name, &new_name)
        }
        _ => Ok(None),
    }
}

/// `renameReferenceOnlyByName` (`:108-120`) and `renameModelReferencesByName`
/// (`:122-134`), which differ only in how each reference's replacement text is
/// worked out.
fn plan_by_name(
    world: &World,
    match_id: MatchTypeId,
    old_name: &str,
    new_name: &str,
) -> Result<Option<RenamePlan>, String> {
    // `:111-112` — nothing references the old name, so there is nothing to
    // rewrite (and no error: the file rename itself is fine).
    let Some(old_identifier) = world.caches.identifiers.get(old_name, match_id) else {
        return Ok(None);
    };
    let owned = BTreeSet::from([old_identifier.cache_key.clone()]);
    assert_free(world, new_name, match_id, &owned)?;

    let mut edits: BTreeMap<PathBuf, Vec<PendingEdit>> = BTreeMap::new();
    add_reference_edits(
        world,
        &mut edits,
        old_identifier,
        match_id,
        old_name,
        new_name,
    );
    Ok(Some(RenamePlan {
        files: pending_files(world, edits),
        globs: Vec::new(),
        ops: vec![RenameOp {
            match_id,
            old: old_name.to_string(),
            new: new_name.to_string(),
        }],
    }))
}

// ---------------------------------------------------------------------------
// Resolving — outside the world lock
// ---------------------------------------------------------------------------

impl RenamePlan {
    /// Read what still has to be read, convert every range, and build the
    /// edit. **Never call this while the world lock is held.**
    pub fn resolve(self) -> Result<(WorkspaceEdit, RenameCommit), String> {
        let mut operations = Vec::new();
        let mut commit = RenameCommit {
            ops: self.ops,
            edits: Vec::new(),
        };

        for file in self.files {
            let lines = file
                .lines
                .unwrap_or_else(|| read_lines(&file.path, &file.edits));
            let mut text_edits: Vec<TextEdit> = Vec::new();
            let mut line_edits: Vec<LineEdit> = Vec::new();
            for edit in &file.edits {
                let Some(line) = lines.get(&edit.range.0) else {
                    continue;
                };
                let Some((start, end, new_text)) = resolve_edit(edit, line) else {
                    continue;
                };
                let text_edit = TextEdit {
                    range: Range {
                        start: Position {
                            line: edit.range.0,
                            character: text::byte_to_utf16(line, start as usize),
                        },
                        end: Position {
                            line: edit.range.0,
                            character: text::byte_to_utf16(line, end as usize),
                        },
                    },
                    new_text: new_text.clone(),
                };
                // Two component references on one line resolve to the same
                // prefix range; Zed drops the duplicate anyway
                // (`lsp_store.rs:3665-3670`), and so does this.
                if text_edits.contains(&text_edit) {
                    continue;
                }
                text_edits.push(text_edit);
                line_edits.push(LineEdit {
                    line: edit.range.0,
                    start,
                    end,
                    new_len: new_text.len() as u32,
                });
            }
            if text_edits.is_empty() {
                continue;
            }
            operations.push(DocumentChangeOperation::Edit(TextDocumentEdit {
                text_document: OptionalVersionedTextDocumentIdentifier {
                    uri: file.uri,
                    // The edits are against the text this server has, which for
                    // an open buffer is the client's own last `didChange`; a
                    // version here would only make the client refuse edits it
                    // is about to apply to a newer revision of a file it just
                    // typed in.
                    version: None,
                },
                edits: text_edits.into_iter().map(OneOf::Left).collect(),
            }));
            commit.edits.push((file.path, line_edits));
        }

        // The resource operations come last: see the module docs.
        for glob in &self.globs {
            for (old, new) in glob.run()? {
                let (Ok(old_uri), Ok(new_uri)) =
                    (Url::from_file_path(&old), Url::from_file_path(&new))
                else {
                    continue;
                };
                operations.push(DocumentChangeOperation::Op(ResourceOp::Rename(
                    RenameFile {
                        old_uri,
                        new_uri,
                        options: None,
                        annotation_id: None,
                    },
                )));
            }
        }

        Ok((
            WorkspaceEdit {
                changes: None,
                document_changes: Some(DocumentChanges::Operations(operations)),
                change_annotations: None,
            },
            commit,
        ))
    }
}

/// Fold a batch of edits into one — `workspace/willRenameFiles` may name more
/// than one file, and the client applies a single answer.
///
/// Every operation keeps its relative order, and the text edits of the whole
/// batch still precede its resource operations for the reason the module docs
/// give.
pub fn merge(edits: Vec<WorkspaceEdit>) -> Option<WorkspaceEdit> {
    let mut text = Vec::new();
    let mut resources = Vec::new();
    for edit in edits {
        let Some(DocumentChanges::Operations(operations)) = edit.document_changes else {
            continue;
        };
        for operation in operations {
            match operation {
                DocumentChangeOperation::Edit(_) => text.push(operation),
                DocumentChangeOperation::Op(_) => resources.push(operation),
            }
        }
    }
    if text.is_empty() && resources.is_empty() {
        return None;
    }
    text.append(&mut resources);
    Some(WorkspaceEdit {
        changes: None,
        document_changes: Some(DocumentChanges::Operations(text)),
        change_annotations: None,
    })
}

/// One edit's byte range `[start, end)` and its replacement text, given the
/// current text of its line. `None` drops the edit.
fn resolve_edit(edit: &PendingEdit, line: &str) -> Option<(u32, u32, String)> {
    let (_, start, end) = edit.range;
    let end_exclusive = end + 1;
    match &edit.kind {
        EditKind::Plain(new_name) => Some((start, end_exclusive, new_name.clone())),
        EditKind::Model { old, new, shapes } => {
            let current = line.get(start as usize..end_exclusive as usize)?;
            // `:172` — the reference is only rewritten if it still names the
            // identifier being renamed.
            let (base, suffix) = split_model_reference(current, *shapes);
            if base != *old {
                return None;
            }
            Some((start, end_exclusive, format!("{new}{suffix}")))
        }
        EditKind::Prefix { old, new } => {
            // `:324-327` — `indexOf` on the whole line, quirk included: the
            // first `"old:"` on the line is what gets rewritten, whichever
            // reference asked.
            let prefix = format!("{old}:");
            let index = line.find(&prefix)? as u32;
            Some((index, index + prefix.len() as u32, format!("{new}:")))
        }
    }
}

/// `splitLocModelReference` — `modelUtils.ts:6-13`, with `hasShapeFile`
/// already answered by the read phase.
fn split_model_reference(text: &str, shapes: bool) -> (&str, &str) {
    if !shapes {
        return (text, "");
    }
    let Some(underscore) = text.rfind('_') else {
        return (text, "");
    };
    if underscore == 0 || !is_shape_suffix(&text[underscore + 1..]) {
        return (text, "");
    }
    (&text[..underscore], &text[underscore..])
}

/// The text of just the lines the edits name, read from disk.
///
/// Only ever called from [`RenamePlan::resolve`], i.e. never under the world
/// lock, and only for files the client does not have open.
fn read_lines(path: &Path, edits: &[PendingEdit]) -> HashMap<u32, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let lines = split_lines(&text);
    edits
        .iter()
        .filter_map(|edit| {
            lines
                .get(edit.range.0 as usize)
                .map(|line| (edit.range.0, line.to_string()))
        })
        .collect()
}

impl FileGlob {
    /// `workspace.findFiles` + the rename loop — `renameProvider.ts:226-247`.
    ///
    /// Every target is checked not to exist first (`assertFileDoesNotExist`,
    /// `:212-219`), so a colliding rename is refused before the client is
    /// handed anything to apply.
    fn run(&self) -> Result<Vec<(PathBuf, PathBuf)>, String> {
        let mut renames = Vec::new();
        for old in self.matches() {
            let Some(name) = old.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            // `:240` — a shape file keeps its suffix, under the new base name.
            let suffix = name
                .strip_prefix(&format!("{}_", self.old))
                .and_then(|rest| rest.rfind('.').map(|dot| rest[..dot].to_string()));
            let new_name = match suffix {
                Some(suffix) => format!("{}_{}.{}", self.new, suffix, self.ext),
                None => format!("{}.{}", self.new, self.ext),
            };
            let new = old.with_file_name(new_name);
            if new.exists() {
                return Err(TARGET_EXISTS.to_string());
            }
            renames.push((old, new));
        }
        Ok(renames)
    }

    /// Every file the glob names, sorted — `findFiles` returns an unspecified
    /// order, and a rename has to be reproducible.
    fn matches(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut stack: Vec<PathBuf> = self.roots.clone();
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
                    if !crate::cache::EXCLUDED_DIRS.contains(&name) && name != ".git" {
                        stack.push(path);
                    }
                    continue;
                }
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    if self.names(name) {
                        found.push(path);
                    }
                }
            }
        }
        found.sort();
        found
    }

    /// `^(old\.ext|old_[^/]\.ext)$` for MODEL (`:231`), a plain `old.ext`
    /// otherwise (`:234`).
    fn names(&self, name: &str) -> bool {
        if name == format!("{}.{}", self.old, self.ext) {
            return true;
        }
        if !self.shapes {
            return false;
        }
        name.strip_prefix(&format!("{}_", self.old))
            .and_then(|rest| rest.strip_suffix(&format!(".{}", self.ext)))
            .is_some_and(|suffix| suffix.chars().count() == 1)
    }
}

// ---------------------------------------------------------------------------
// Committing — under the write lock, IO-free
// ---------------------------------------------------------------------------

/// `applyRenameFastPath` — `eventHandlers.ts:295-308`.
///
/// The reference defers this behind a one-second timer and only takes the fast
/// path when every pending edit is single-line (`:285-293`); every edit a
/// rename produces *is* single-line by construction, so the check is a
/// tautology here and the work is done at once instead. What is deliberately
/// **not** ported is `consumePendingRename` (`:171, :183`), the suppression of
/// the rebuild that follows: this server's rebuilds are idempotent, and
/// swallowing a file-change event to save one reparse would also swallow a
/// genuine external edit that arrived in the same window.
pub fn commit(world: &mut World, commit: RenameCommit) {
    let caches = &mut world.caches;
    for op in &commit.ops {
        caches.identifiers.rename(
            &op.old,
            op.match_id,
            &op.new,
            &mut caches.completion,
            &mut caches.ids,
        );
    }
    // After the renames, so the references are looked up under the key they
    // now live at — the order `applyRenameFastPath` uses.
    for (path, edits) in &commit.edits {
        caches.identifiers.apply_text_edits(path, edits);
    }

    // `registerIdentifierRename` → `beginRenameSuppression`
    // (`renameTracking.ts:45-49, 114-123`): hold this rename's diagnostics
    // until the client's edits have come back as rebuilds.
    if let Some(diagnostics) = &world.diagnostics {
        diagnostics.suppress_rename(&commit.match_ids(), &commit.paths());
    }
}

#[cfg(test)]
mod tests;
