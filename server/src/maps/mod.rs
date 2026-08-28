//! The `.jm2` map module — `src/core/mapManager.ts` (V§13).
//!
//! A `.jm2` file is in neither the RuneScript nor the config family: nothing
//! tokenizes or matches it, so it has no active-file cache and no identifiers
//! of its own. What it has instead is this model — the parsed sections, tiles
//! and entries of one document — which is what hover, go-to-definition, the
//! section code lens and the `map`-sourced diagnostics all read.
//!
//! **Where the model lives.** The reference keeps exactly one, for the map
//! file in the active editor, and throws it away when another is opened
//! (`mapManager.ts:17-27, 63-77`). It can: VS Code has one active editor. A
//! language server is asked about any open document at any time — a code-lens
//! request for a background tab is perfectly normal — so the models live in a
//! [`MapStore`] on the [`crate::scan::World`], keyed by path: one per open
//! `.jm2`, built by `didOpen`, updated by the debounced `didChange` pipeline,
//! dropped by `didClose`. Every reader names the file it is asking about, so
//! the reference's `activeMapFile !== document.uri.fsPath` guards become
//! ordinary map lookups.
//!
//! Ids resolve through the [`IdCache`] the `.pack` scan fills, so nothing here
//! reads a file and none of it needs the tokenizer.

pub mod parser;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

use crate::cache::IdCache;
use crate::features::diagnostics::RawDiagnostic;
use crate::text::split_lines;
use crate::types::MatchTypeId;

pub use parser::{
    MapEntry, MapEntryKind, MapOverlay, MapParseError, MapSection, MapTile, MapTileFlags,
};

use parser::{parse_lines, section_regex, ParseResult};

/// One parsed `.jm2` document — the four `…ByLine` indexes of
/// `mapManager.ts:20-23`, plus the chunk its filename names.
#[derive(Debug, Clone, Default)]
pub struct MapModel {
    /// `activeChunkX` / `activeChunkZ` — `mapManager.ts:18-19`.
    chunk: Option<(i64, i64)>,
    /// How many lines the model was last parsed against; see
    /// [`MapModel::update_section`].
    line_count: usize,
    entries: BTreeMap<u32, MapEntry>,
    tiles: BTreeMap<u32, MapTile>,
    errors: BTreeMap<u32, MapParseError>,
    sections: BTreeMap<u32, String>,
}

impl MapModel {
    /// Parse a whole document, with no chunk coordinates.
    pub fn parse(text: &str) -> MapModel {
        MapModel::from_lines(&split_lines(text))
    }

    /// `handleMapFileOpened` — `mapManager.ts:63-77`: the full parse, with the
    /// chunk taken from the filename.
    pub fn for_file(path: &Path, text: &str) -> MapModel {
        let mut model = MapModel::parse(text);
        model.chunk = chunk_of(path);
        model
    }

    fn from_lines(lines: &[String]) -> MapModel {
        let mut model = MapModel {
            line_count: lines.len(),
            ..MapModel::default()
        };
        model.index(parse_lines(lines), 0);
        model
    }

    /// `applyIncrementalParse` — `mapManager.ts:197-209`: re-parse only the
    /// `====` section the edit fell inside, and re-index it at that section's
    /// own offset.
    ///
    /// `edit` is the `(first, last)` line the change touched, in the **new**
    /// document's coordinates (`getChangedLineRange`, `:168-179`).
    ///
    /// **Correction to the reference.** `replaceRange` (`:269-277`) drops the
    /// indexes of the lines the section *now* occupies and re-indexes the
    /// slice — which is only sound while the document's line count is
    /// unchanged. Insert or delete a line and every entry, tile and header
    /// below the edited section keeps the absolute line number it had before
    /// the shift, so the reference's decorations and warnings drift onto the
    /// wrong lines until the file is closed and reopened. Rather than publish
    /// diagnostics at stale positions, a line-count change re-parses the whole
    /// document here; within a line, which is the overwhelmingly common edit,
    /// the reference's section-slice path is taken exactly as written.
    pub fn update_section(&mut self, lines: &[String], edit: (u32, u32)) {
        if lines.len() != self.line_count {
            let chunk = self.chunk;
            *self = MapModel::from_lines(lines);
            self.chunk = chunk;
            return;
        }
        let Some((start, end)) = find_section_bounds(lines, edit.0, edit.1) else {
            return;
        };
        // `:203` — `lines.slice(sectionStart, sectionEnd + 1)`, which is empty
        // when the bounds have collapsed (an edit above the first section).
        let slice: &[String] = if end >= start {
            &lines[start..=end]
        } else {
            &[]
        };
        let result = parse_lines(slice);
        self.replace_range(start, end, result);
    }

    /// `indexResult` — `mapManager.ts:250-267`.
    fn index(&mut self, result: ParseResult, offset: usize) {
        let offset = offset as u32;
        for mut entry in result.entries {
            entry.line += offset;
            self.entries.insert(entry.line, entry);
        }
        for mut tile in result.tiles {
            tile.line += offset;
            self.tiles.insert(tile.line, tile);
        }
        for mut error in result.errors {
            error.line += offset;
            self.errors.insert(error.line, error);
        }
        for section in result.sections {
            self.sections.insert(section.line + offset, section.name);
        }
    }

    /// `replaceRange` — `mapManager.ts:269-277`.
    fn replace_range(&mut self, start: usize, end: usize, result: ParseResult) {
        if end >= start {
            for line in start as u32..=end as u32 {
                self.entries.remove(&line);
                self.tiles.remove(&line);
                self.errors.remove(&line);
                self.sections.remove(&line);
            }
        }
        self.index(result, start);
    }

    /// `getIdentifierAtPosition`'s range test — `mapManager.ts:41-45`: the
    /// position must sit inside the id token, whose end is exclusive.
    pub fn entry_at(&self, line: u32, col: u32) -> Option<&MapEntry> {
        let entry = self.entries.get(&line)?;
        (col >= entry.id_range.0 && col < entry.id_range.1).then_some(entry)
    }

    /// The end-of-line decoration strings — `buildDecorations`
    /// (`mapManager.ts:311-341`), which Task 12 renders as inlay hints.
    ///
    /// Sorted by line; the reference iterates two insertion-ordered `Map`s and
    /// emits every entry hint before every tile hint, which for a decoration
    /// set is no order at all.
    pub fn annotations(&self, ids: &IdCache) -> Vec<(u32, String)> {
        // `:312` — one entity pack is enough to turn the hints on for all
        // three kinds.
        let show_entities = ids.has_symbols(MatchTypeId::Loc)
            || ids.has_symbols(MatchTypeId::Npc)
            || ids.has_symbols(MatchTypeId::Obj);
        let mut annotations: Vec<(u32, String)> = Vec::new();
        if show_entities {
            annotations.extend(
                self.entries
                    .values()
                    .map(|entry| (entry.line, self.format_entry(entry, ids))),
            );
        }
        annotations.extend(
            self.tiles
                .values()
                .map(|tile| (tile.line, format_tile(tile, ids))),
        );
        annotations.sort_by_key(|(line, _)| *line);
        annotations
    }

    /// `applyDiagnostics` — `mapManager.ts:88-124`.
    ///
    /// Warnings only, source `map`, and only once the relevant `.pack` has
    /// been read: an unresolved id before that is a cache that is not ready,
    /// not a broken map.
    ///
    /// **Adaptation of the brief's `-> Vec<Diagnostic>`**: these go out through
    /// the Task 8 store, which speaks [`RawDiagnostic`] — byte columns, with
    /// the UTF-16 conversion deferred until the world lock has been dropped.
    pub fn diagnostics(&self, ids: &IdCache) -> Vec<RawDiagnostic> {
        let mut diagnostics = Vec::new();
        for entry in self.entries.values() {
            let match_id = entry.kind.match_id();
            if !ids.has_symbols(match_id) {
                continue;
            }
            if ids.get(match_id, &entry.id.to_string()).is_some() {
                continue;
            }
            diagnostics.push(RawDiagnostic::map(
                inclusive(entry.line, entry.id_range),
                format!("{} id {} not found", entry.kind.as_str(), entry.id),
            ));
        }
        // `:103-122` — the FLO half, on the whole tile line.
        if ids.has_symbols(MatchTypeId::Flo) {
            for tile in self.tiles.values() {
                let range = inclusive(tile.line, tile.range);
                for id in [
                    tile.flags.underlay,
                    tile.flags.overlay.map(|overlay| overlay.id),
                ]
                .into_iter()
                .flatten()
                {
                    if ids.get(MatchTypeId::Flo, &id.to_string()).is_none() {
                        diagnostics
                            .push(RawDiagnostic::map(range, format!("FLO id {id} not found")));
                    }
                }
            }
        }
        diagnostics
    }

    /// `provideCodeLenses` — `mapCodelensProvider.ts:6-26`: with two or more
    /// sections, each header's lens points at the next one, cyclically.
    ///
    /// Returns `(header line, title, target line)`. The title's line number is
    /// the reference's `next.line + 1`, i.e. the 1-based line a user reads in
    /// the gutter.
    pub fn lenses(&self) -> Vec<(u32, String, u32)> {
        let sections: Vec<(u32, &str)> = self.sections().collect();
        if sections.len() < 2 {
            return Vec::new();
        }
        sections
            .iter()
            .enumerate()
            .map(|(index, (line, _))| {
                let (next_line, next_name) = sections[(index + 1) % sections.len()];
                let title = if next_name == "MAP" {
                    "Return to top".to_string()
                } else {
                    format!("Jump to {next_name} section (line {})", next_line + 1)
                };
                (*line, title, next_line)
            })
            .collect()
    }

    pub fn entries(&self) -> impl Iterator<Item = &MapEntry> {
        self.entries.values()
    }

    pub fn tiles(&self) -> impl Iterator<Item = &MapTile> {
        self.tiles.values()
    }

    /// The parse errors, indexed by line. **Never surfaced** — the reference
    /// records them and shows them nowhere (V§13), and so does this.
    pub fn errors(&self) -> impl Iterator<Item = &MapParseError> {
        self.errors.values()
    }

    pub fn sections(&self) -> impl Iterator<Item = (u32, &str)> {
        self.sections
            .iter()
            .map(|(line, name)| (*line, name.as_str()))
    }

    /// `formatEntry` — `mapManager.ts:347-367`.
    fn format_entry(&self, entry: &MapEntry, ids: &IdCache) -> String {
        let name = resolve_name(entry, ids);
        let coord = self.format_coord(entry);
        match entry.kind {
            MapEntryKind::Obj => {
                let quantity = entry
                    .extras
                    .first()
                    .map(|quantity| format!(", quantity: {quantity}"))
                    .unwrap_or_default();
                format!("OBJ: {name} (coord: {coord}{quantity})")
            }
            MapEntryKind::Npc => format!("NPC: {name} (coord: {coord})"),
            MapEntryKind::Loc => {
                let shape = entry.extras.first().copied();
                let rotation = entry.extras.get(1).copied();
                let extra = if shape.is_some() || rotation.is_some() {
                    format!(
                        ", shape: {}, rotation: {}",
                        loc_shape(shape),
                        rotation.map_or("0".to_string(), |rotation| rotation.to_string())
                    )
                } else {
                    String::new()
                };
                format!("LOC: {name} (coord: {coord}{extra})")
            }
        }
    }

    /// `formatCoord` — `mapManager.ts:468-473`.
    fn format_coord(&self, entry: &MapEntry) -> String {
        match self.chunk {
            Some((mx, mz)) => format!("{}_{mx}_{mz}_{}_{}", entry.level, entry.x, entry.z),
            None => format!("{}_{}_{}", entry.level, entry.x, entry.z),
        }
    }
}

/// A `(start, end_exclusive)` byte range as the `(line, start, end_inclusive)`
/// the diagnostics store speaks.
fn inclusive(line: u32, range: (u32, u32)) -> (u32, u32, u32) {
    (line, range.0, range.1.saturating_sub(1).max(range.0))
}

/// `resolveName` — `mapManager.ts:385-389`: the raw id until the type's pack
/// has been read, `Unknown` for an id that pack does not carry.
fn resolve_name(entry: &MapEntry, ids: &IdCache) -> String {
    let match_id = entry.kind.match_id();
    if !ids.has_symbols(match_id) {
        return entry.id.to_string();
    }
    ids.get(match_id, &entry.id.to_string())
        .unwrap_or("Unknown")
        .to_string()
}

/// `formatMapTile` — `mapManager.ts:369-383`.
fn format_tile(tile: &MapTile, ids: &IdCache) -> String {
    let mut parts = Vec::new();
    parts.push(format!(
        "height: {}",
        tile.flags
            .height
            .map_or("perlin".to_string(), |height| height.to_string())
    ));
    if let Some(flags) = tile.flags.flags {
        parts.push(format!("flags: {}", map_flags(flags)));
    }
    if let Some(overlay) = tile.flags.overlay {
        parts.push(format!("overlay: {}", format_overlay(overlay, ids)));
    }
    if let Some(underlay) = tile.flags.underlay {
        parts.push(format!("underlay: {}", flo_name(underlay, ids)));
    }
    format!("MAP: {}", parts.join(", "))
}

/// `formatFloName` — `mapManager.ts:391-393`, which does **not** ask
/// `hasSymbols` first.
fn flo_name(id: i64, ids: &IdCache) -> String {
    ids.get(MatchTypeId::Flo, &id.to_string())
        .unwrap_or("Unknown")
        .to_string()
}

/// `formatOverlay` — `mapManager.ts:395-406`.
fn format_overlay(overlay: MapOverlay, ids: &IdCache) -> String {
    let name = flo_name(overlay.id, ids);
    let mut details = Vec::new();
    if let Some(shape) = overlay.shape {
        details.push(overlay_shape(shape));
    }
    if let Some(angle) = overlay.angle {
        details.push(format!("rotation {angle}"));
    }
    if details.is_empty() {
        return name;
    }
    format!("{name} ({})", details.join(", "))
}

/// `formatMapFlags` — `mapManager.ts:408-418`.
fn map_flags(flags: i64) -> String {
    let mut names = Vec::new();
    for (bit, name) in [
        (0x1, "block"),
        (0x2, "link below"),
        (0x4, "remove roof"),
        (0x8, "vis below"),
        (0x10, "force high detail"),
    ] {
        if flags & bit != 0 {
            names.push(name);
        }
    }
    match names.len() {
        0 => "none".to_string(),
        1 => names[0].to_string(),
        _ => format!("({})", names.join(", ")),
    }
}

/// `formatLocShape` — `mapManager.ts:420-448`.
fn loc_shape(shape: Option<i64>) -> String {
    let Some(shape) = shape else {
        return "n/a".to_string();
    };
    let name = match shape {
        0 => "wall straight",
        1 => "wall diagonal corner",
        2 => "wall l",
        3 => "wall square corner",
        4 => "walldecor straight nooffset",
        5 => "walldecor straight offset",
        6 => "walldecor diagonal offset",
        7 => "walldecor diagonal nooffset",
        8 => "walldecor diagonal both",
        9 => "wall diagonal",
        10 => "centrepiece straight",
        11 => "centrepiece diagonal",
        12 => "roof straight",
        13 => "roof diagonal with roofedge",
        14 => "roof diagonal",
        15 => "roof l concave",
        16 => "roof l convex",
        17 => "roof flat",
        18 => "roofedge straight",
        19 => "roofedge diagonal corner",
        20 => "roofedge l",
        21 => "roofedge square corner",
        22 => "ground decor",
        _ => return shape.to_string(),
    };
    name.to_string()
}

/// `formatOverlayShape` — `mapManager.ts:450-466`.
fn overlay_shape(shape: i64) -> String {
    let name = match shape {
        0 => "plain",
        1 => "diagonal",
        2 => "left semi diagonal small",
        3 => "right semi diagonal small",
        4 => "left semi diagonal big",
        5 => "right semi diagonal big",
        6 => "half square",
        7 => "corner small",
        8 => "corner big",
        9 => "fan small",
        10 => "fan big",
        11 => "trapezium",
        _ => return format!("shape {shape}"),
    };
    name.to_string()
}

/// `findSectionBounds` — `mapManager.ts:211-248`: the `====` section the edit
/// fell inside, searching backwards from the edit and then forwards.
fn find_section_bounds(lines: &[String], start_line: u32, end_line: u32) -> Option<(usize, usize)> {
    if lines.is_empty() {
        return None;
    }
    let last = lines.len() - 1;
    let mut section_start: Option<usize> = None;

    // `:215-225` — backwards to the nearest header. **Any** header ends the
    // search, so an unrecognised one above the edit means no section.
    for index in (0..=(start_line as usize).min(last)).rev() {
        if let Some(caps) = section_regex().captures(&lines[index]) {
            if is_known_section(caps.get(1).map(|m| m.as_str()).unwrap_or("")) {
                section_start = Some(index);
            }
            break;
        }
    }

    // `:226-238` — nothing above: take the first known header below.
    if section_start.is_none() {
        for (index, line) in lines.iter().enumerate().skip(start_line as usize) {
            if let Some(caps) = section_regex().captures(line) {
                if is_known_section(caps.get(1).map(|m| m.as_str()).unwrap_or("")) {
                    section_start = Some(index);
                    break;
                }
            }
        }
    }
    let section_start = section_start?;

    // `:240-246` — up to the line before the next header, or the last line.
    let mut section_end = last;
    for (index, line) in lines
        .iter()
        .enumerate()
        .skip(((end_line as usize) + 1).min(last))
    {
        if section_regex().is_match(line) {
            section_end = index.saturating_sub(1);
            break;
        }
    }
    Some((section_start, section_end))
}

fn is_known_section(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "loc" | "npc" | "obj" | "map"
    )
}

/// `parseChunkFromPath` — `mapManager.ts:475-483`.
fn chunk_of(path: &Path) -> Option<(i64, i64)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^m([0-9]+)_([0-9]+)\.jm2$").expect("chunk regex"));
    let name = path.file_name()?.to_str()?;
    let caps = re.captures(name)?;
    Some((caps[1].parse().ok()?, caps[2].parse().ok()?))
}

/// `getChangedLineRange` — `mapManager.ts:168-179`: the `(first, last)` line a
/// change touched, in the **new** text's coordinates.
///
/// **Adaptation.** The reference reads the ranges out of the change event; a
/// server told `TextDocumentSyncKind::FULL` is handed the whole new text and
/// no ranges at all, so the span is recovered by comparing the two texts. What
/// comes back is the tightest such span, which is what a range-carrying event
/// would have given (often tighter). `None` means the text did not change, and
/// there is nothing to re-parse.
pub fn changed_line_range(before: &str, after: &str) -> Option<(u32, u32)> {
    let before = split_lines(before);
    let after = split_lines(after);
    if before == after {
        return None;
    }
    let prefix = before
        .iter()
        .zip(after.iter())
        .take_while(|(old, new)| old == new)
        .count();
    let common = before.len().min(after.len()) - prefix;
    let suffix = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(old, new)| old == new)
        .count()
        .min(common);
    let start = prefix;
    let end = (after.len() - suffix).saturating_sub(1).max(start);
    Some((start as u32, end as u32))
}

/// `getIdentifierAtPosition` — `mapManager.ts:40-51`: the identifier a map
/// entry's numeric id names, resolved `idCache.get(TYPE, id)` →
/// `identifierCache.getByKey(name + TYPE)`.
///
/// Answers with the id's byte range too, so hover can highlight exactly the
/// token it is about. Nothing is resolved until the type's `.pack` has been
/// read (`:47`): an id with no symbols yet is not an identifier, it is a cache
/// that has not caught up.
pub fn identifier_at<'a>(
    world: &'a crate::scan::World,
    path: &Path,
    line: u32,
    col: u32,
) -> Option<(&'a crate::cache::Identifier, (u32, u32))> {
    let entry = world.maps.get(path)?.entry_at(line, col)?;
    let match_id = entry.kind.match_id();
    if !world.caches.ids.has_symbols(match_id) {
        return None;
    }
    let name = world.caches.ids.get(match_id, &entry.id.to_string())?;
    let identifier = world.caches.identifiers.get(name, match_id)?;
    Some((identifier, entry.id_range))
}

/// The parsed map of every open `.jm2` document.
#[derive(Debug, Default)]
pub struct MapStore {
    models: HashMap<PathBuf, MapModel>,
}

impl MapStore {
    pub fn new() -> MapStore {
        MapStore::default()
    }

    pub fn get(&self, path: &Path) -> Option<&MapModel> {
        self.models.get(path)
    }

    pub fn get_mut(&mut self, path: &Path) -> Option<&mut MapModel> {
        self.models.get_mut(path)
    }

    pub fn insert(&mut self, path: &Path, model: MapModel) {
        self.models.insert(path.to_path_buf(), model);
    }

    pub fn remove(&mut self, path: &Path) -> Option<MapModel> {
        self.models.remove(path)
    }

    /// Every open map, in a deterministic order.
    pub fn paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self.models.keys().cloned().collect();
        paths.sort();
        paths
    }

    pub fn len(&self) -> usize {
        self.models.len()
    }

    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }
}

#[cfg(test)]
mod tests;
