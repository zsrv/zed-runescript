//! `textDocument/documentColor` and `textDocument/colorPresentation` — V§11,
//! `src/provider/color/recolorProvider.ts` and `color24Provider.ts`.
//!
//! Two providers, two codecs, and the file kind alone decides which:
//! `extension.ts` registers `color24Provider` for `floconfig` and `interface`
//! and `recolProvider` for every other `*config` language, so a `.rs2`, a
//! `.constant` and a `.pack` get no colors at all. [`syntax_for`] is that
//! registration table.
//!
//! Both providers scan the *text* with a regular expression rather than asking
//! the matcher, so this is a straight regex port. It runs over the document's
//! lines instead of the whole string: neither pattern contains anything that
//! can cross a newline (`\w+`, `\d+`, and a literal `=`), so line-at-a-time is
//! the same set of matches, and it gives the line number and the line text —
//! which is what the UTF-16 conversion needs — without a second pass to turn
//! `positionAt`'s offset back into a position.
//!
//! Neither provider is gated: `isAdvancedFeaturesEnabled` is asked by the
//! providers V§12 lists, and the color providers are not among them. A recolour
//! is legible from the file alone.

use tower_lsp::lsp_types::{
    Color, ColorInformation, ColorPresentation, Position, Range, TextEdit,
};

use std::sync::OnceLock;

use regex::Regex;

use crate::filetype::FileKind;
use crate::text::{byte_to_utf16, split_lines};

/// Which of the two colour encodings a file kind's values are written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSyntax {
    /// `recol1s=8256` — RGB555 packed into a decimal integer
    /// (`recolorProvider.ts`).
    Recol,
    /// `colour=0xFF0000` — 24-bit RGB written in hexadecimal
    /// (`color24Provider.ts`).
    Rgb24,
}

/// The provider registration of V§11 — `extension.ts`.
///
/// `floconfig` and `interface` take the 24-bit provider; every other config
/// language takes the recolour provider; the rs2 family, `constants`, `pack`,
/// `packorder`, `opt` and `jm2` are registered with neither.
pub fn syntax_for(kind: FileKind) -> Option<ColorSyntax> {
    match kind {
        FileKind::Flo | FileKind::Interface => Some(ColorSyntax::Rgb24),
        kind if kind.is_config_family() => Some(ColorSyntax::Recol),
        _ => None,
    }
}

/// `provideDocumentColors` — `recolorProvider.ts:22-41` /
/// `color24Provider.ts:22-41`.
pub fn document_colors(kind: FileKind, text: &str) -> Vec<ColorInformation> {
    let Some(syntax) = syntax_for(kind) else {
        return Vec::new();
    };
    let pattern = match syntax {
        ColorSyntax::Recol => recolor_regex(),
        ColorSyntax::Rgb24 => color24_regex(),
    };
    let mut colors = Vec::new();
    for (number, line) in split_lines(text).into_iter().enumerate() {
        for captures in pattern.captures_iter(&line) {
            let key = captures.get(1).expect("group 1 is not optional");
            let value = captures.get(2).expect("group 2 is not optional");
            // `:28` — the raw value, decoded by the provider's own codec. A
            // value JS would read as `NaN` yields no colour at all; see
            // [`decode`].
            let Some(color) = decode(syntax, value.as_str()) else {
                continue;
            };
            // `:36` — `match.index + match[1].length + 1` to
            // `… + match[2].length + 1`: the character after the `=` to the end
            // of the value, which is the value group's own span.
            debug_assert_eq!(key.end() + 1, value.start());
            colors.push(ColorInformation {
                range: Range {
                    start: Position {
                        line: number as u32,
                        character: byte_to_utf16(&line, value.start()),
                    },
                    end: Position {
                        line: number as u32,
                        character: byte_to_utf16(&line, value.end()),
                    },
                },
                color,
            });
        }
    }
    colors
}

/// `provideColorPresentations` — `recolorProvider.ts:6-20` /
/// `color24Provider.ts:6-20`: exactly one presentation, whose `textEdit`
/// rewrites `range` with the colour re-encoded.
pub fn color_presentations(kind: FileKind, color: Color, range: Range) -> Vec<ColorPresentation> {
    let Some(syntax) = syntax_for(kind) else {
        return Vec::new();
    };
    let (label, new_text) = match syntax {
        ColorSyntax::Recol => ("Model Recolor", encode_recol(color)),
        ColorSyntax::Rgb24 => ("Color Picker", encode_rgb24(color)),
    };
    vec![ColorPresentation {
        label: label.to_string(),
        text_edit: Some(TextEdit { range, new_text }),
        additional_text_edits: None,
    }]
}

// --------------------------------------------------------------------------
// the codecs
// --------------------------------------------------------------------------

/// One matched value as a colour, or `None` where JS would have produced
/// `NaN`.
///
/// **Correction to the reference.** `COLOR24_REGEX`'s value group is `\w+`, so
/// `colour=zz` matches and `parseInt('zz', 16)` is `NaN`; the reference then
/// pushes `Color(NaN, NaN, NaN, 1)`, which VS Code renders as nothing and
/// which JSON-RPC cannot even encode (`serde_json` refuses a non-finite
/// float). Such a value is dropped here instead of being sent.
fn decode(syntax: ColorSyntax, value: &str) -> Option<Color> {
    match syntax {
        // `recolorProvider.ts:28-35`.
        ColorSyntax::Recol => {
            let rgb = to_int32(parse_int(value, 10)?);
            Some(Color {
                red: ((rgb >> 10) & 0x1f) as f32 / 31.0,
                green: ((rgb >> 5) & 0x1f) as f32 / 31.0,
                blue: (rgb & 0x1f) as f32 / 31.0,
                alpha: 1.0,
            })
        }
        // `color24Provider.ts:28-35`.
        ColorSyntax::Rgb24 => {
            let rgb = to_int32(parse_int(value, 16)?);
            Some(Color {
                red: ((rgb >> 16) & 0xff) as f32 / 255.0,
                green: ((rgb >> 8) & 0xff) as f32 / 255.0,
                blue: (rgb & 0xff) as f32 / 255.0,
                alpha: 1.0,
            })
        }
    }
}

/// `recolorProvider.ts:7-15`: five bits per channel, written back in decimal.
fn encode_recol(color: Color) -> String {
    let red = to_int32(js_round(f64::from(color.red) * 31.0));
    let green = to_int32(js_round(f64::from(color.green) * 31.0));
    let blue = to_int32(js_round(f64::from(color.blue) * 31.0));
    ((red << 10) | (green << 5) | blue).to_string()
}

/// `color24Provider.ts:7-15`: eight bits per channel, written back as
/// `'0x' + rgb.toString(16).toUpperCase().padStart(6, '0')`.
fn encode_rgb24(color: Color) -> String {
    let red = to_int32(js_round(f64::from(color.red) * 255.0));
    let green = to_int32(js_round(f64::from(color.green) * 255.0));
    let blue = to_int32(js_round(f64::from(color.blue) * 255.0));
    let rgb = (red << 16) | (green << 8) | blue;
    // `Number.prototype.toString(16)` on a negative number is `-` followed by
    // the magnitude, and `padStart` pads whatever that is to six characters.
    let hex = if rgb < 0 {
        format!("-{:X}", i64::from(rgb).unsigned_abs())
    } else {
        format!("{rgb:X}")
    };
    let padding = "0".repeat(6usize.saturating_sub(hex.chars().count()));
    format!("0x{padding}{hex}")
}

/// `parseInt(value, radix)`, restricted to what the two value groups can
/// actually contain (`\d+` and `\w+`): no sign and no leading whitespace, an
/// optional `0x`/`0X` prefix when the radix is 16, then as many digits as
/// parse. `None` is `NaN` — no digit at all.
///
/// The accumulator is an `f64` because JS's is: a value past 2^53 loses
/// precision there too, and [`to_int32`] then takes it modulo 2^32 exactly as
/// `>>` does.
fn parse_int(value: &str, radix: u32) -> Option<f64> {
    let digits = if radix == 16 {
        value
            .strip_prefix("0x")
            .or_else(|| value.strip_prefix("0X"))
            .unwrap_or(value)
    } else {
        value
    };
    let mut parsed = None;
    for character in digits.chars() {
        let Some(digit) = character.to_digit(radix) else {
            break;
        };
        parsed = Some(parsed.unwrap_or(0.0) * f64::from(radix) + f64::from(digit));
    }
    parsed
}

/// `Math.round` — half rounds **up**, not away from zero as Rust's does.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `ToInt32` — what JS's `>>`, `<<` and `&` do to their operands.
fn to_int32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let wrapped = value.trunc().rem_euclid(4294967296.0);
    if wrapped >= 2147483648.0 {
        (wrapped - 4294967296.0) as i32
    } else {
        wrapped as i32
    }
}

/// `RECOLOR_REGEX` — `regex.ts:7`: `/(recol[1-6][sd])=(\d+)/g`.
fn recolor_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"(?-u)(recol[1-6][sd])=(\d+)").expect("ported regex is valid"))
}

/// `COLOR24_REGEX` — `regex.ts:22`:
/// `/(colour|mapcolour|activecolour|overcolour|activeovercolour)=(\w+)/g`.
///
/// The alternation is left as it is written there. It is not longest-match —
/// `activeovercolour=…` is scanned from its first character, where none of the
/// five alternatives match, then from `ovecolour`… — but every alternative
/// that *can* start a match is tried at each position in order, so
/// `activeovercolour=1` matches at the `o` of `overcolour`, in the reference
/// and here alike.
fn color24_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(r"(?-u)(colour|mapcolour|activecolour|overcolour|activeovercolour)=(\w+)")
            .expect("ported regex is valid")
    })
}

#[cfg(test)]
mod tests;
