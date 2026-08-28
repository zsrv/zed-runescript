//! `textDocument/inlayHint` — the five decoration managers of V§10 plus the
//! `.jm2` map annotations of V§13.
//!
//! **Adaptation of the reference's shape, not of its content.** VS Code has no
//! inlay hints in this extension; it has five `TextEditorDecorationType`s, each
//! owned by a manager that keeps its own "active file", debounces edits by
//! 150 ms and re-decorates the visible editor
//! (`npcManager.ts`, `objManager.ts`, `huntManager.ts`, `invManager.ts`,
//! `enumManager.ts`). All of that machinery — the active-file tracking, the
//! debounce, the `setDecorations` call — exists because a decoration is
//! *pushed*. An inlay hint is *pulled*: the client asks for the hints of a
//! range whenever it needs them, so the manager collapses to the one function
//! each of them wraps, `buildXDecorations(document)`, and the five become one
//! dispatch on the file kind.
//!
//! What is ported byte for byte is what those five functions produce: the
//! patterns they match, the arithmetic they do, and the strings they render.
//!
//! **End-of-line, padded left.** Every decoration is an empty range at
//! `line.length` with `after.margin: '0 0 0 1.5em'` (`npcManager.ts:16-23` and
//! its four twins), so every hint sits at the end of its line with
//! `padding_left`. None of them carries a `kind`: they are annotations, not
//! type or parameter hints, and a client that styles `Type`/`Parameter`
//! differently should not style these.
//!
//! **No gate and no disk read.** V§12 lists the providers that ask
//! `isAdvancedFeaturesEnabled`, and the decoration managers are not among
//! them — every one of these hints is computed from the file's own text. That
//! text comes from the open buffer alone: a client only asks for the hints of
//! a document it is showing, and reading a file from disk here would put IO
//! inside the world's read guard.

use tower_lsp::lsp_types::{InlayHint, InlayHintLabel, Position, Range, Url};

use std::sync::OnceLock;

use regex::Regex;

use crate::filetype::FileKind;
use crate::matching::matchers::has_config_declaration;
use crate::scan::World;
use crate::text::{byte_to_utf16, Document};

/// Every hint of `uri` that falls inside `range`.
///
/// The reference has no notion of a requested range — a decoration covers the
/// whole document — but Zed sends one, and answering outside it is wasted
/// wire. The filter is by line and inclusive of both ends: a hint sits at the
/// *end* of its line, so a range ending at line N column 0 still wants line
/// N's hint.
pub fn inlay_hints(world: &World, uri: &Url, range: Range) -> Vec<InlayHint> {
    let Ok(path) = uri.to_file_path() else {
        return Vec::new();
    };
    let Some(doc) = world.docs.borrow(uri) else {
        return Vec::new();
    };

    let annotations = if crate::scan::is_map_file(&path) {
        // V§13 — the `.jm2` decorations are the map model's own, computed by
        // Task 11 and merely consumed here (`mapManager.ts:311-341`).
        match world.maps.get(&path) {
            Some(model) => model.annotations(&world.caches.ids),
            None => Vec::new(),
        }
    } else {
        match FileKind::from_path(&path) {
            Some(FileKind::Npc) => npc_hints(doc),
            Some(FileKind::Obj) => single_key_hints(doc, obj_respawnrate_regex()),
            Some(FileKind::Hunt) => single_key_hints(doc, hunt_rate_regex()),
            Some(FileKind::Inv) => inv_hints(doc),
            Some(FileKind::Enum) => enum_hints(doc),
            _ => Vec::new(),
        }
    };

    annotations
        .into_iter()
        .filter(|(line, _)| *line >= range.start.line && *line <= range.end.line)
        .map(|(line, label)| end_of_line_hint(doc, line, label))
        .collect()
}

/// One decoration as an inlay hint: an empty range at `line.length`, rendered
/// with the manager's `after.margin` as `padding_left`.
fn end_of_line_hint(doc: &Document, line: u32, label: String) -> InlayHint {
    let text = doc.line(line);
    InlayHint {
        position: Position {
            line,
            character: byte_to_utf16(text, text.len()),
        },
        label: InlayHintLabel::String(label),
        kind: None,
        text_edits: None,
        tooltip: None,
        padding_left: Some(true),
        padding_right: None,
        data: None,
    }
}

// --------------------------------------------------------------------------
// npcManager.ts:83-150
// --------------------------------------------------------------------------

/// `buildTimerDecorations` — `npcManager.ts:83-128`.
///
/// The two patterns are tested against every line independently, so a line
/// could in principle produce both a timer hint and a range hint; the block's
/// `maxrange` is carried down the file and **reset to 7 at every `[…]`
/// header** (`:89-92`), which is the engine's default wander distance.
fn npc_hints(doc: &Document) -> Vec<(u32, String)> {
    let mut hints = Vec::new();
    let mut current_maxrange = 7.0;
    for line in 0..doc.line_count() {
        let text = doc.line(line);
        if text.starts_with('[') && has_config_declaration(text) {
            current_maxrange = 7.0;
            continue;
        }
        if let Some(captures) = npc_timer_regex().captures(text) {
            // `:96` — `Number.isFinite(ticks)`, which a digit run long enough
            // to overflow to `Infinity` fails.
            if let Some(ticks) = parse_digits(&captures[2]) {
                hints.push((line, format_timer_hint(ticks)));
            }
        }
        if let Some(captures) = npc_range_regex().captures(text) {
            let key = &captures[1];
            if let Some(value) = parse_digits(&captures[2]) {
                if key == "maxrange" {
                    current_maxrange = value;
                }
                hints.push((line, format_range_hint(value, key, current_maxrange)));
            }
        }
    }
    hints
}

/// `formatTimerHint` — `npcManager.ts:130-136`, and the identical copies in
/// `objManager.ts:97-103` and `huntManager.ts:97-103`.
///
/// The shared tick formula: one tick is 0.6 s, computed in tenths so that a
/// whole number of seconds prints without a decimal point.
fn format_timer_hint(ticks: f64) -> String {
    let label = if ticks == 1.0 { "tick" } else { "ticks" };
    format!("{} {label} ({}s)", js_number(ticks), tick_seconds(ticks))
}

/// `formatRangeHint` — `npcManager.ts:138-150`.
fn format_range_hint(tiles: f64, key: &str, maxrange: f64) -> String {
    let tile_label = if tiles == 1.0 { "tile" } else { "tiles" };
    let zones_times_ten = js_round(tiles / 8.0 * 10.0);
    let zones = zones_times_ten / 10.0;
    let zones_text = tenths(zones_times_ten);
    let zone_label = if zones == 1.0 { "zone" } else { "zones" };
    if key == "attackrange" {
        // `:146` — the range at which `npc_inrange` is still true.
        let in_range = maxrange + tiles;
        return format!(
            "{} {tile_label} ({zones_text} {zone_label}, npc_inrange: {})",
            js_number(tiles),
            js_number(in_range)
        );
    }
    format!(
        "{} {tile_label} ({zones_text} {zone_label})",
        js_number(tiles)
    )
}

// --------------------------------------------------------------------------
// objManager.ts:76-95 and huntManager.ts:76-95
// --------------------------------------------------------------------------

/// `buildRespawnDecorations` / `buildRateDecorations`: one key, one capture
/// group, the shared tick formula. The two functions are identical apart from
/// the pattern, so they share one body here.
fn single_key_hints(doc: &Document, pattern: &Regex) -> Vec<(u32, String)> {
    let mut hints = Vec::new();
    for line in 0..doc.line_count() {
        let Some(captures) = pattern.captures(doc.line(line)) else {
            continue;
        };
        let Some(ticks) = parse_digits(&captures[1]) else {
            continue;
        };
        hints.push((line, format_timer_hint(ticks)));
    }
    hints
}

// --------------------------------------------------------------------------
// invManager.ts:76-113
// --------------------------------------------------------------------------

/// `buildStockDecorations` — `invManager.ts:76-102`.
///
/// `stock1=bronze_axe,10,50` is `obj,quantity,restockrate`; the restock rate is
/// optional, and its absence prints as `default` rather than as a tick count.
/// The label opens with **two spaces**, which is the reference's own
/// indentation inside the decoration (`:98`), on top of the `1.5em` margin.
fn inv_hints(doc: &Document) -> Vec<(u32, String)> {
    let mut hints = Vec::new();
    for line in 0..doc.line_count() {
        let Some(captures) = inv_stock_regex().captures(doc.line(line)) else {
            continue;
        };
        let Some(quantity) = parse_digits(&captures[1]) else {
            continue;
        };
        let restock = match captures.get(2).and_then(|v| parse_digits(v.as_str())) {
            // `:104-108` — `formatTickSeconds`, which differs from
            // `formatTimerHint` only in spelling `second(s)` out.
            Some(ticks) => {
                let seconds_label = if js_round(ticks * 6.0) / 10.0 == 1.0 {
                    "second"
                } else {
                    "seconds"
                };
                let tick_label = if ticks == 1.0 { "tick" } else { "ticks" };
                format!(
                    "{} {tick_label} ({} {seconds_label})",
                    js_number(ticks),
                    tick_seconds(ticks)
                )
            }
            None => "default".to_string(),
        };
        hints.push((
            line,
            format!(
                "  quantity: {}, restockrate: {restock}",
                js_number(quantity)
            ),
        ));
    }
    hints
}

// --------------------------------------------------------------------------
// enumManager.ts:76-122
// --------------------------------------------------------------------------

/// `buildEnumDecorations` + `findEnumBlocks` — `enumManager.ts:76-122`.
///
/// A block runs from the line *after* a `[…]` header to the line before the
/// next one, and is eligible only if it carries `inputtype=autoint`
/// (case-insensitively, trimmed — `:114-116`; the last such line in the block
/// wins). Inside an eligible block every line that *starts with* `val=` — no
/// leading whitespace allowed, unlike the other four managers' patterns — is
/// numbered from zero.
fn enum_hints(doc: &Document) -> Vec<(u32, String)> {
    let mut hints = Vec::new();
    let mut start: Option<u32> = None;
    let mut auto_int = false;
    let mut blocks: Vec<(u32, u32)> = Vec::new();
    for line in 0..doc.line_count() {
        let text = doc.line(line);
        if text.starts_with('[') && text.ends_with(']') {
            if let Some(start) = start.filter(|_| auto_int) {
                blocks.push((start, line.saturating_sub(1)));
            }
            start = Some(line + 1);
            auto_int = false;
            continue;
        }
        if start.is_some() {
            if let Some(value) = text.strip_prefix("inputtype=") {
                auto_int = value.trim().to_lowercase() == "autoint";
            }
        }
    }
    if let Some(start) = start.filter(|_| auto_int) {
        blocks.push((start, doc.line_count().saturating_sub(1)));
    }

    for (start, end) in blocks {
        let mut index = 0;
        for line in start..=end {
            if !doc.line(line).starts_with("val=") {
                continue;
            }
            hints.push((line, format!("index: {index}")));
            index += 1;
        }
    }
    hints
}

// --------------------------------------------------------------------------
// the shared arithmetic
// --------------------------------------------------------------------------

/// `st10 = Math.round(ticks * 6)`, then `st10 % 10 === 0 ? String(st10 / 10) :
/// (st10 / 10).toFixed(1)` — the tick formula every manager but the enum one
/// shares.
fn tick_seconds(ticks: f64) -> String {
    tenths(js_round(ticks * 6.0))
}

/// The second half of that formula, over a value already in tenths: a whole
/// number of tenths prints as an integer, anything else to one decimal place.
fn tenths(times_ten: f64) -> String {
    let value = times_ten / 10.0;
    if times_ten % 10.0 == 0.0 {
        js_number(value)
    } else {
        format!("{value:.1}")
    }
}

/// `String(n)` for a number that is always integral here — `Number`'s own
/// formatting drops the `.0` that Rust's would print.
fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.is_finite() {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// `Math.round` — half rounds up, not away from zero.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `Number(match[n])`, guarded by the reference's `Number.isFinite`.
///
/// A `\d+` capture always parses; a run of digits long enough to overflow an
/// `f64` becomes `Infinity` there and here alike, and is what the guard is
/// for.
fn parse_digits(digits: &str) -> Option<f64> {
    digits.parse::<f64>().ok().filter(|value| value.is_finite())
}

// --------------------------------------------------------------------------
// the ported patterns
// --------------------------------------------------------------------------

fn compiled(pattern: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("ported regex is valid"))
}

/// `npcManager.ts:93`.
fn npc_timer_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    compiled(
        r"(?-u)^\s*(timer|respawnrate|regenrate)\s*=\s*(\d+)\b",
        &CELL,
    )
}

/// `npcManager.ts:108`.
fn npc_range_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    compiled(
        r"(?-u)^\s*(maxrange|wanderrange|huntrange|attackrange)\s*=\s*(\d+)\b",
        &CELL,
    )
}

/// `objManager.ts:81`.
fn obj_respawnrate_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    compiled(r"(?-u)^\s*respawnrate\s*=\s*(\d+)\b", &CELL)
}

/// `huntManager.ts:81`.
fn hunt_rate_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    compiled(r"(?-u)^\s*rate\s*=\s*(\d+)\b", &CELL)
}

/// `invManager.ts:81`.
fn inv_stock_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    // `(?-u)` restores JavaScript's ASCII-only `\s` and `\d`, but it cannot
    // cover `[^,]`: a negated class in the crate's ASCII mode would admit
    // invalid UTF-8 and is rejected outright. So the ASCII-only atoms are
    // wrapped and the object-name class is left Unicode-aware — where it makes
    // any difference at all, matching a multi-byte character is the *correct*
    // reading of "anything but a comma".
    compiled(
        r"(?-u:^\s*stock\d+\s*=\s*)[^,]+,(?-u:\s*(\d+)(?:\s*,\s*(\d+))?)",
        &CELL,
    )
}

#[cfg(test)]
mod tests;
