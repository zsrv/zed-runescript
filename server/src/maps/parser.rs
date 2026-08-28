//! `src/parsing/mapParser.ts` — the `.jm2` line parser.
//!
//! Two regexes and a flag tokenizer, transliterated. Every column here is a
//! **byte** offset into the line, like every other column in this server; the
//! reference's are UTF-16 code-unit offsets, which for the digits-and-spaces a
//! map line is made of are the same numbers.
//!
//! `\d` and `\w` are spelled `[0-9]` and `[A-Za-z0-9_]`: Rust's are
//! Unicode-aware and JavaScript's are not, and a Devanagari digit must not
//! parse as a coordinate here when it would not there.

use std::sync::OnceLock;

use regex::Regex;

use crate::types::MatchTypeId;

/// `MapEntryKind` — `mapParser.ts:3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MapEntryKind {
    Loc,
    Npc,
    Obj,
}

impl MapEntryKind {
    /// `entry.kind.toUpperCase()` — `mapManager.ts:46`, which is also the
    /// match-type id the id cache is keyed by.
    pub fn as_str(self) -> &'static str {
        match self {
            MapEntryKind::Loc => "LOC",
            MapEntryKind::Npc => "NPC",
            MapEntryKind::Obj => "OBJ",
        }
    }

    pub fn match_id(self) -> MatchTypeId {
        match self {
            MapEntryKind::Loc => MatchTypeId::Loc,
            MapEntryKind::Npc => MatchTypeId::Npc,
            MapEntryKind::Obj => MatchTypeId::Obj,
        }
    }
}

/// `MapTileOverlay` — `mapParser.ts:6-10`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapOverlay {
    pub id: i64,
    pub shape: Option<i64>,
    pub angle: Option<i64>,
}

/// `MapTileFlags` — `mapParser.ts:12-17`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MapTileFlags {
    pub height: Option<i64>,
    pub flags: Option<i64>,
    pub underlay: Option<i64>,
    pub overlay: Option<MapOverlay>,
}

/// `MapTileEntry` — `mapParser.ts:19-26`. `range` is the whole line, as a
/// half-open byte-column pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapTile {
    pub line: u32,
    pub level: i64,
    pub x: i64,
    pub z: i64,
    pub flags: MapTileFlags,
    pub range: (u32, u32),
}

/// `MapEntry` — `mapParser.ts:28-38`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapEntry {
    pub kind: MapEntryKind,
    pub line: u32,
    pub level: i64,
    pub x: i64,
    pub z: i64,
    pub id: i64,
    pub extras: Vec<i64>,
    pub range: (u32, u32),
    pub id_range: (u32, u32),
}

/// `MapParseError` — `mapParser.ts:40-44`. Indexed, never surfaced (V§13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapParseError {
    pub line: u32,
    pub message: String,
    pub range: (u32, u32),
}

/// A `====` header line, with its name uppercased (`mapParser.ts:68`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapSection {
    pub line: u32,
    pub name: String,
}

/// `MapParseResult` — `mapParser.ts:46-51`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParseResult {
    pub entries: Vec<MapEntry>,
    pub tiles: Vec<MapTile>,
    pub errors: Vec<MapParseError>,
    pub sections: Vec<MapSection>,
}

/// Which section the parser is currently inside — `MapSectionKind`
/// (`mapParser.ts:4`). Any other header leaves it at `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Entry(MapEntryKind),
    Map,
}

/// `sectionRegex` — `mapParser.ts:53`.
pub fn section_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^====\s*([A-Za-z0-9_]+)\s*====\s*$").expect("section regex"))
}

/// `lineRegex` — `mapParser.ts:54`.
fn line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(\s*)([0-9]+)\s+([0-9]+)\s+([0-9]+)\s*:\s*(.+)\s*$").expect("line regex")
    })
}

/// The section a `====` header opens, or `None` for one the parser ignores
/// (`mapParser.ts:67-73`).
fn section_of(name: &str) -> Option<Section> {
    match name.to_ascii_lowercase().as_str() {
        "loc" => Some(Section::Entry(MapEntryKind::Loc)),
        "npc" => Some(Section::Entry(MapEntryKind::Npc)),
        "obj" => Some(Section::Entry(MapEntryKind::Obj)),
        "map" => Some(Section::Map),
        _ => None,
    }
}

/// `parseIntStrict` — `mapParser.ts:189-193`: decimal digits only, no sign.
///
/// The reference's `Number()` cannot fail; an `i64` can overflow, and a
/// 19-digit coordinate is malformed either way, so it is treated as unparsable.
fn parse_int_strict(value: &str) -> Option<i64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// `/^(\d+)/.exec(rhs)?.[1]` — the leading run of digits.
fn leading_digits(text: &str) -> &str {
    let end = text
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(text.len());
    &text[..end]
}

/// `toRange(lineNum, line)` — `mapParser.ts:195-197`: the whole line.
fn line_range(line: &str) -> (u32, u32) {
    (0, line.len() as u32)
}

fn error(line: u32, message: &str, text: &str) -> MapParseError {
    MapParseError {
        line,
        message: message.to_string(),
        range: line_range(text),
    }
}

/// `parseMapFile` — `mapParser.ts:56-148`.
pub fn parse_lines(lines: &[String]) -> ParseResult {
    let mut result = ParseResult::default();
    let mut current: Option<Section> = None;

    for (line_num, line) in lines.iter().enumerate() {
        let line_num = line_num as u32;

        // `:65-75` — a header switches sections; an unrecognised one turns
        // collection off, and is still recorded as a section.
        if let Some(caps) = section_regex().captures(line) {
            let name = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            result.sections.push(MapSection {
                line: line_num,
                name: name.to_uppercase(),
            });
            current = section_of(name);
            continue;
        }

        // `:77-78`.
        let Some(section) = current else { continue };
        if line.trim().is_empty() {
            continue;
        }

        // `:80-84`.
        let Some(caps) = line_regex().captures(line) else {
            result
                .errors
                .push(error(line_num, "Invalid map line format", line));
            continue;
        };

        // `:86-93` — the coordinates. The regex has already established that
        // all three are digits, so only an overflow can reach the error.
        let leading = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let (Some(level), Some(x), Some(z)) = (
            parse_int_strict(&caps[2]),
            parse_int_strict(&caps[3]),
            parse_int_strict(&caps[4]),
        ) else {
            result
                .errors
                .push(error(line_num, "Invalid coordinates", line));
            continue;
        };

        let rhs = caps.get(5).map(|m| m.as_str()).unwrap_or("");
        let rhs_trimmed = rhs.trim();

        // `:98-109` — a MAP tile carries flags rather than an id.
        if section == Section::Map {
            result.tiles.push(MapTile {
                line: line_num,
                level,
                x,
                z,
                flags: parse_map_flags(rhs_trimmed),
                range: line_range(line),
            });
            continue;
        }
        let Section::Entry(kind) = section else {
            unreachable!("Section::Map is handled above")
        };

        // `:111-121` — the id, and where in the line it sits.
        //
        // **Replicated quirk.** `line.indexOf(rhsTrimmed, leading.length)`
        // searches for the *payload text*, not for the position after the
        // colon: on `0 1 1 : 1` the payload `1` is found at the `x`
        // coordinate, and the id range lands there. Faithful to
        // `mapParser.ts:111, 119`.
        let id_text = leading_digits(rhs_trimmed);
        let Some(id) = parse_int_strict(id_text) else {
            result
                .errors
                .push(error(line_num, "Missing or invalid id", line));
            continue;
        };
        let id_start = line[leading.len()..]
            .find(rhs_trimmed)
            .map(|at| at + leading.len())
            .or_else(|| line.find(rhs_trimmed))
            .unwrap_or(0) as u32;
        let id_range = (id_start, id_start + id_text.len() as u32);

        // `:123-132` — every remaining token is an extra, and the first
        // unparsable one ends the list (the entry is still recorded).
        let mut extras = Vec::new();
        for part in rhs_trimmed.split_whitespace().skip(1) {
            let Some(value) = parse_int_strict(part) else {
                result
                    .errors
                    .push(error(line_num, "Invalid extra field", line));
                break;
            };
            extras.push(value);
        }

        result.entries.push(MapEntry {
            kind,
            line: line_num,
            level,
            x,
            z,
            id,
            extras,
            range: line_range(line),
            id_range,
        });
    }

    result
}

/// `parseMapFlags` — `mapParser.ts:150-187`.
fn parse_map_flags(rhs: &str) -> MapTileFlags {
    let mut flags = MapTileFlags::default();
    if rhs.is_empty() {
        return flags;
    }
    for token in rhs.split_whitespace() {
        let mut chars = token.chars();
        let Some(tag) = chars.next() else { continue };
        let rest = chars.as_str();
        match tag {
            'h' => flags.height = parse_int_strict(rest).or(flags.height),
            'f' => flags.flags = parse_int_strict(rest).or(flags.flags),
            'u' => flags.underlay = parse_int_strict(rest).or(flags.underlay),
            // `:170-184` — the first `o` token wins.
            'o' if flags.overlay.is_none() && !rest.is_empty() => {
                let mut parts = rest.split(';');
                let Some(id) = parts.next().and_then(parse_int_strict) else {
                    continue;
                };
                flags.overlay = Some(MapOverlay {
                    id,
                    shape: parts.next().and_then(parse_int_strict),
                    angle: parts.next().and_then(parse_int_strict),
                });
            }
            _ => {}
        }
    }
    flags
}
