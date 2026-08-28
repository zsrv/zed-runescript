//! The identifier cache — `src/cache/identifierCache.ts`, `src/types.ts:127-158`
//! and the key scheme in `src/utils/cacheUtils.ts`.
//!
//! This is the workspace-wide store: every declaration and every reference of
//! every cached match type, keyed globally (not per file) by
//! `(normalized name, match type)`.
//!
//! Building an [`Identifier`] from source text is the identifier *factory*
//! (task 5, `src/resource/identifierFactory.ts`). This module owns only the
//! lifecycle the reference's cache owns: keying, the declaration/reference
//! carry-over rules, the file map, and what a file's removal takes with it.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use super::completion::CompletionCache;
use super::ids::IdCache;
use crate::matching::{Extra, FileInfo};
use crate::types::{data_type_to_match_id, match_type, MatchTypeId, Type};

/// One occurrence: `(line, start, end)` with `end` **inclusive**, which is the
/// decoded form of the reference's `"line|start|end"` string
/// (`cacheUtils.ts:17-19`).
///
/// A tuple rather than a string means the ordering a `BTreeSet` gives is the
/// document order the reference has to recover by parsing.
pub type RefRange = (u32, u32, u32);

/// `IdentifierKey` — `cacheUtils.ts:5-7` (`name + match.id`), split into its
/// two halves so no separator can ever be ambiguous.
pub type IdentifierKey = (String, MatchTypeId);

/// One single-line text edit, in the **byte** columns the cache stores —
/// `LineEdit` (`identifierCache.ts:284`).
///
/// The reference's edits are VS Code `TextEdit`s, whose columns are UTF-16;
/// this cache keys everything by byte offset, so [`IdentifierCache::apply_text_edits`]
/// is handed the byte-domain twin of the edit that went out on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineEdit {
    pub line: u32,
    /// First byte replaced.
    pub start: u32,
    /// One past the last byte replaced.
    pub end: u32,
    /// Length in bytes of the replacement text.
    pub new_len: u32,
}

impl LineEdit {
    /// `edit.newLen - edit.oldLen` — `identifierCache.ts:292-293`.
    fn delta(&self) -> i64 {
        i64::from(self.new_len) - i64::from(self.end - self.start)
    }
}

/// `adjustEncodedReference` — `identifierCache.ts:305-327`.
///
/// `edits` must be the edits on this range's own line, sorted by start column.
fn adjust_range(range: RefRange, edits: &[LineEdit]) -> RefRange {
    let (line, start, end) = range;
    if edits.is_empty() {
        return range;
    }
    let end_exclusive = end + 1;
    let mut delta: i64 = 0;
    for edit in edits {
        // Entirely before the reference: it just shifts.
        if edit.end <= start {
            delta += edit.delta();
            continue;
        }
        // Entirely after it: nothing left to apply.
        if edit.start >= end_exclusive {
            break;
        }
        // Overlapping — the reference *is* what was replaced, so it takes the
        // edit's extent (`:321-323`).
        let new_start = i64::from(edit.start) + delta;
        let new_end = new_start + i64::from(edit.new_len) - 1;
        return (line, new_start.max(0) as u32, new_end.max(0) as u32);
    }
    (
        line,
        (i64::from(start) + delta).max(0) as u32,
        (i64::from(end) + delta).max(0) as u32,
    )
}

/// One entry of `signature.params` — `src/types.ts:113`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigParam {
    /// The type keyword as written (`int`, `namedobj`, …).
    pub type_name: String,
    /// The parameter name, `$` included, as written.
    pub name: String,
    /// `dataTypeToMatchId(type_name)` — `SKIP` when the type is not a match
    /// type of its own.
    pub match_id: MatchTypeId,
}

/// `Signature` — `src/types.ts:111-120`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature {
    pub params: Vec<SigParam>,
    pub returns: Vec<MatchTypeId>,
    /// Precomputed `"type name, type name"` for display.
    pub params_text: String,
    /// The raw text between the return parentheses.
    pub returns_text: String,
}

/// `Identifier` — `src/types.ts:127-158`.
///
/// Two reference fields are computed rather than stored:
///
/// * `language` is `hoverConfig.language ?? 'runescript'`
///   (`hoverConfigResolver.ts:12-14`), a pure function of the match type —
///   [`Identifier::language`].
/// * `matchId` doubles as `cache_key.1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identifier {
    /// The display name. Post-processors overwrite this (a component keeps
    /// only the part after the colon, `postProcessors.ts:77-79`), which is why
    /// [`Identifier::full_name`] exists.
    pub name: String,
    pub match_id: MatchTypeId,
    /// `identifier.id` — the numeric id a `.pack` file gave this identifier.
    pub pack_id: Option<String>,
    /// The key this identifier is stored under; its name half is the
    /// normalized word as it was at build time, before any post-processor.
    pub cache_key: IdentifierKey,
    pub declaration: Option<(PathBuf, RefRange)>,
    pub references: HashMap<PathBuf, BTreeSet<RefRange>>,
    /// Declarations: the declaring file's real extension. References:
    /// `matchType.fileTypes[0] ?? "rs2"` (`identifierFactory.ts:42`).
    pub file_type: String,
    /// From a `// desc:` / `// info:` line above the declaration.
    pub info: Option<String>,
    pub signature: Option<Signature>,
    /// `block.code` — the hover code block.
    pub block: Option<String>,
    pub value: Option<String>,
    pub extra: Extra,
    pub hide_display: bool,
    pub comparison_types: Vec<Type>,
}

impl Identifier {
    /// The skeleton `buildFromReference` produces before `process()` runs —
    /// `identifierFactory.ts:36-49`.
    pub fn for_reference(name: &str, match_id: MatchTypeId) -> Identifier {
        Identifier {
            name: name.to_string(),
            match_id,
            pack_id: None,
            cache_key: (name.to_string(), match_id),
            declaration: None,
            references: HashMap::new(),
            file_type: match_type(match_id)
                .file_types
                .first()
                .copied()
                .unwrap_or("rs2")
                .to_string(),
            info: None,
            signature: None,
            block: None,
            value: None,
            extra: Extra::default(),
            hide_display: false,
            comparison_types: Vec::new(),
        }
    }

    /// The skeleton `buildFromDeclaration` produces — `identifierFactory.ts:23-34`.
    ///
    /// `fileType` is the declaring file's real extension, which is the *last*
    /// dot segment of the path (`:29`) — not `getFileInfo`'s second segment.
    pub fn for_declaration(
        name: &str,
        match_id: MatchTypeId,
        path: &Path,
        range: RefRange,
    ) -> Identifier {
        Identifier {
            declaration: Some((path.to_path_buf(), range)),
            file_type: path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .trim()
                .to_string(),
            ..Identifier::for_reference(name, match_id)
        }
    }

    /// `getFullName` — `cacheUtils.ts:36-38`. The name before any
    /// post-processor rewrote [`Identifier::name`].
    pub fn full_name(&self) -> &str {
        &self.cache_key.0
    }

    /// `identifier.language` — `hoverConfigResolver.ts:12-14`.
    pub fn language(&self) -> &'static str {
        match_type(self.match_id).hover.language
    }

    /// Every reference, over every file.
    pub fn reference_count(&self) -> usize {
        self.references.values().map(BTreeSet::len).sum()
    }
}

/// `FileIdentifiers` — `src/types.ts:185-188`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileIdentifiers {
    pub declarations: BTreeSet<IdentifierKey>,
    pub references: BTreeSet<IdentifierKey>,
}

/// The arguments of `putReference` — `identifierCache.ts:98`.
#[derive(Debug, Clone)]
pub struct ReferenceSite<'a> {
    /// The normalized word, which is both the identifier name and the name
    /// half of the cache key.
    pub name: &'a str,
    pub match_id: MatchTypeId,
    /// The file the reference is in (`context.uri`).
    pub path: &'a Path,
    pub range: RefRange,
    /// `context.packId`, set only while matching a `.pack` file.
    pub pack_id: Option<&'a str>,
}

/// `identifierCache` + `fileToIdentifierMap` — `identifierCache.ts:14-20`.
///
/// `PartialEq` is what the workspace scan's equivalence test compares: an
/// incremental rebuild must leave this cache exactly as a from-scratch scan
/// would, down to the file map.
#[derive(Debug, Default, PartialEq)]
pub struct IdentifierCache {
    map: HashMap<IdentifierKey, Identifier>,
    files: HashMap<PathBuf, FileIdentifiers>,
}

impl IdentifierCache {
    pub fn new() -> IdentifierCache {
        IdentifierCache::default()
    }

    /// `get` — `identifierCache.ts:28-31`.
    pub fn get(&self, name: &str, match_id: MatchTypeId) -> Option<&Identifier> {
        self.map.get(&(name.to_string(), match_id))
    }

    /// `get`, for the one caller that writes back through it: `setConstantTypes`
    /// (`matchingEngine.ts:216-224`) mutates the cached identifier in place.
    pub fn get_mut(&mut self, name: &str, match_id: MatchTypeId) -> Option<&mut Identifier> {
        self.map.get_mut(&(name.to_string(), match_id))
    }

    /// `getByKey` — `identifierCache.ts:38-40`.
    pub fn get_by_key(&self, key: &IdentifierKey) -> Option<&Identifier> {
        self.map.get(key)
    }

    pub fn contains(&self, name: &str, match_id: MatchTypeId) -> bool {
        self.map.contains_key(&(name.to_string(), match_id))
    }

    /// `put` — `identifierCache.ts:50-87`.
    ///
    /// Takes the identifier the factory built rather than building it here.
    /// The cache key is `identifier.cache_key`, which the factory sets from
    /// `context.word.value` (`identifierFactory.ts:27`) — the same normalized
    /// word the reference keys on at `identifierCache.ts:52`, and the one
    /// value a post-processor cannot have rewritten.
    ///
    /// Returns the identifier now in the cache, which is the *existing* one
    /// when it already had a declaration.
    pub fn put_declaration(
        &mut self,
        mut identifier: Identifier,
        completion: &mut CompletionCache,
        ids: &mut IdCache,
    ) -> Option<&Identifier> {
        // `resolveFileKey` fails for anything without a path; here the only
        // way to have no file is to have no declaration at all.
        let (decl_path, decl_range) = identifier.declaration.clone()?;
        let key = identifier.cache_key.clone();

        // The pack id the *declaration's* context carried, before the
        // carry-over below can overwrite it with an older reference's.
        let context_pack_id = identifier.pack_id.clone();

        if let Some(current) = self.map.get(&key) {
            // Already declared: the second cache-populating pass must not
            // overwrite it (`:61-64`).
            if current.declaration.is_some() {
                return self.map.get(&key);
            }
            // `:70-71` — carry the reference-only entry's id and references
            // into the new declaration identifier.
            if let Some(pack_id) = &current.pack_id {
                identifier.pack_id = Some(pack_id.clone());
            }
            identifier.references = current.references.clone();
        }

        let name = key.0.clone();
        let match_id = identifier.match_id;
        self.files
            .entry(decl_path.clone())
            .or_default()
            .declarations
            .insert(key.clone());
        self.map.insert(key.clone(), identifier);
        completion.put(&name, match_id);

        // `:83` — the declaration site is a reference too.
        self.put_reference(
            ReferenceSite {
                name: &name,
                match_id,
                path: &decl_path,
                range: decl_range,
                pack_id: context_pack_id.as_deref(),
            },
            // The identifier was inserted two lines up, so `put_reference`
            // finds it and never calls this. It is a `panic!` in waiting all
            // the same: this runs once per declaration in a workspace scan,
            // over whatever the user's tree happens to contain, and a server
            // that aborts on a surprising file is a worse answer than one that
            // logs and carries on. The fallback is the reference-only skeleton
            // `put_reference` would have built for an undeclared name.
            || {
                eprintln!(
                    "runescript: declaration {name}/{match_id:?} vanished between \
                     insert and reference; rebuilding it as a reference"
                );
                Identifier::for_reference(&name, match_id)
            },
            completion,
            ids,
        );

        self.map.get(&key)
    }

    /// `putReference` — `identifierCache.ts:98-126`.
    ///
    /// `build` runs only when the identifier is not cached yet, mirroring the
    /// reference's `if (!identifierCache.has(key))`; task 5 passes
    /// `buildFromReference`'s output through it.
    pub fn put_reference(
        &mut self,
        site: ReferenceSite<'_>,
        build: impl FnOnce() -> Identifier,
        completion: &mut CompletionCache,
        ids: &mut IdCache,
    ) {
        let key = (site.name.to_string(), site.match_id);
        if !self.map.contains_key(&key) {
            let mut identifier = build();
            // `:110` — `{ ...ref, references: {} }`.
            identifier.references.clear();
            self.map.insert(key.clone(), identifier);
        }
        let Some(identifier) = self.map.get_mut(&key) else {
            return;
        };

        // `addReference` — `identifierFactory.ts:51-60`.
        identifier
            .references
            .entry(site.path.to_path_buf())
            .or_default()
            .insert(site.range);
        if let Some(pack_id) = site.pack_id {
            identifier.pack_id = Some(pack_id.to_string());
            // The bucket is named by the *pack file*, not by the match type of
            // the reference (`identifierFactory.ts:57`).
            let file = FileInfo::from_path(site.path);
            ids.add(data_type_to_match_id(&file.name), pack_id, site.name);
        }

        self.files
            .entry(site.path.to_path_buf())
            .or_default()
            .references
            .insert(key);

        // `:125` — reference-only types have no declaration to feed the
        // completion trie later, so their references do it.
        if match_type(site.match_id).reference_only {
            completion.put(site.name, site.match_id);
        }
    }

    /// `clear` — `identifierCache.ts:131-135`.
    pub fn clear(&mut self, completion: &mut CompletionCache) {
        self.map.clear();
        self.files.clear();
        completion.clear(None);
    }

    /// `clearFile` — `identifierCache.ts:141-185`.
    ///
    /// Two passes with deliberately different rules:
    ///
    /// * a *referenced* identifier loses this file's references, and is
    ///   deleted outright only if that leaves it with neither references nor a
    ///   declaration (`:159-163`);
    /// * a *declared* identifier always loses its completion entry, and then
    ///   loses either just its declaration (when references in other files
    ///   are left orphaned) or the whole entry (`:171-179`).
    pub fn clear_file(&mut self, path: &Path, completion: &mut CompletionCache) {
        let Some(entry) = self.files.remove(path) else {
            return;
        };

        for key in &entry.references {
            let Some(identifier) = self.map.get_mut(key) else {
                continue;
            };
            identifier.references.remove(path);
            if identifier.references.is_empty() && identifier.declaration.is_none() {
                completion.remove(&identifier.name, identifier.match_id);
                self.map.remove(key);
            }
        }

        for key in &entry.declarations {
            let Some(identifier) = self.map.get_mut(key) else {
                continue;
            };
            // `:173` — unconditional, even when the identifier survives.
            completion.remove(&identifier.name, identifier.match_id);
            if identifier.references.is_empty() {
                self.map.remove(key);
            } else {
                identifier.declaration = None;
            }
        }
    }

    /// `renameIdentifier` — `identifierCache.ts:254-282`.
    pub fn rename(
        &mut self,
        old_name: &str,
        match_id: MatchTypeId,
        new_name: &str,
        completion: &mut CompletionCache,
        ids: &mut IdCache,
    ) -> Option<&Identifier> {
        let old_key = (old_name.to_string(), match_id);
        let new_key = (new_name.to_string(), match_id);
        if old_key == new_key {
            return None;
        }
        let mut identifier = self.map.remove(&old_key)?;
        identifier.name = new_name.to_string();
        identifier.cache_key = new_key.clone();
        let pack_id = identifier.pack_id.clone();

        let mut file_keys: BTreeSet<PathBuf> = identifier
            .references
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        if let Some((path, _)) = &identifier.declaration {
            file_keys.insert(path.clone());
        }
        self.map.insert(new_key.clone(), identifier);

        completion.remove(old_name, match_id);
        completion.put(new_name, match_id);
        if let Some(pack_id) = pack_id {
            ids.add(match_id, &pack_id, new_name);
        }

        for file_key in file_keys {
            let Some(entry) = self.files.get_mut(&file_key) else {
                continue;
            };
            if entry.declarations.remove(&old_key) {
                entry.declarations.insert(new_key.clone());
            }
            if entry.references.remove(&old_key) {
                entry.references.insert(new_key.clone());
            }
        }

        self.map.get(&new_key)
    }

    /// `applyTextEdits` — `identifierCache.ts:329-352`.
    ///
    /// The rename fast path: rather than reparsing every file a rename
    /// touched, the encoded references of that file are shifted by the edits
    /// that were made to it, so the cache is correct the moment the client is
    /// handed the edit.
    ///
    /// Left deferred by Task 4, which had no caller for it.
    pub fn apply_text_edits(&mut self, path: &Path, edits: &[LineEdit]) {
        let Some(entry) = self.files.get(path) else {
            return;
        };
        if edits.is_empty() {
            return;
        }
        // `getLineEdits` (`:286-303`): grouped by line, each group sorted by
        // start column — the loop in `adjust_range` walks them in order.
        let mut by_line: HashMap<u32, Vec<LineEdit>> = HashMap::new();
        for edit in edits {
            by_line.entry(edit.line).or_default().push(*edit);
        }
        for line in by_line.values_mut() {
            line.sort_by_key(|edit| edit.start);
        }

        let keys: BTreeSet<IdentifierKey> = entry
            .declarations
            .iter()
            .chain(entry.references.iter())
            .cloned()
            .collect();
        for key in keys {
            let Some(identifier) = self.map.get_mut(&key) else {
                continue;
            };
            if let Some((decl_path, decl_range)) = &mut identifier.declaration {
                if decl_path == path {
                    *decl_range = adjust_range(
                        *decl_range,
                        by_line.get(&decl_range.0).map_or(&[][..], Vec::as_slice),
                    );
                }
            }
            if let Some(refs) = identifier.references.get_mut(path) {
                *refs = refs
                    .iter()
                    .map(|range| {
                        adjust_range(*range, by_line.get(&range.0).map_or(&[][..], Vec::as_slice))
                    })
                    .collect();
            }
        }
    }

    /// `getIdentifiersByMatchId` — `identifierCache.ts:246-252`.
    pub fn by_match_id(&self, match_id: MatchTypeId) -> Vec<&Identifier> {
        self.map
            .values()
            .filter(|identifier| identifier.match_id == match_id)
            .collect()
    }

    /// `getFileIdentifiers` — `identifierCache.ts:242-244`.
    pub fn file_identifiers(&self, path: &Path) -> Option<&FileIdentifiers> {
        self.files.get(path)
    }

    /// `getCacheKeys` — `identifierCache.ts:220-222`, sorted as there.
    pub fn keys(&self) -> Vec<IdentifierKey> {
        let mut keys: Vec<IdentifierKey> = self.map.keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn iter(&self) -> impl Iterator<Item = &Identifier> {
        self.map.values()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// How many files have contributed something — `getCacheKeyCount(false)`.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// `getTotalReferences` — `identifierCache.ts:232-240`.
    pub fn total_references(&self) -> usize {
        self.map.values().map(Identifier::reference_count).sum()
    }
}
