//! Document colours — `src/provider/color/recolorProvider.ts` and
//! `color24Provider.ts`, V§11.
//!
//! The codec tests pin the exact floats and the exact `textEdit` strings; the
//! registration test pins which of the 30 file kinds each provider is bound
//! to, because that split is the whole of V§11's first line.

use tower_lsp::lsp_types::{Color, Position, Range};

use super::{color_presentations, document_colors, syntax_for, ColorSyntax};
use crate::filetype::{FileKind, ALL_FILE_KINDS};

fn range(line: u32, start: u32, end: u32) -> Range {
    Range {
        start: Position {
            line,
            character: start,
        },
        end: Position {
            line,
            character: end,
        },
    }
}

// --------------------------------------------------------------------------
// registration — V§11, extension.ts
// --------------------------------------------------------------------------

#[test]
fn flo_and_interface_take_the_24_bit_provider_every_other_config_the_recolour_one() {
    assert_eq!(syntax_for(FileKind::Flo), Some(ColorSyntax::Rgb24));
    assert_eq!(syntax_for(FileKind::Interface), Some(ColorSyntax::Rgb24));

    let recol: Vec<&'static str> = ALL_FILE_KINDS
        .into_iter()
        .filter(|kind| syntax_for(*kind) == Some(ColorSyntax::Recol))
        .map(|kind| kind.suffix())
        .collect();
    assert_eq!(
        recol,
        vec![
            "obj", "loc", "npc", "dbtable", "dbrow", "param", "struct", "enum", "varp", "varbit",
            "varn", "vars", "inv", "seq", "spotanim", "mesanim", "idk", "hunt",
        ],
        "every *config language except floconfig and interface"
    );

    // Not runescript, not constants, not pack — and by extension none of the
    // other kinds outside the config family.
    for kind in ALL_FILE_KINDS.into_iter().filter(|kind| {
        kind.is_rs2_family()
            || matches!(
                kind,
                FileKind::Constant
                    | FileKind::Pack
                    | FileKind::Order
                    | FileKind::Opt
                    | FileKind::Jm2
            )
    }) {
        assert_eq!(syntax_for(kind), None, "{kind:?} must have no colours");
    }
}

#[test]
fn a_file_kind_with_no_provider_yields_nothing_either_way() {
    assert!(document_colors(FileKind::Rs2, "recol1s=8256\ncolour=0xFF0000\n").is_empty());
    assert!(color_presentations(
        FileKind::Constant,
        Color {
            red: 1.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        },
        range(0, 0, 4),
    )
    .is_empty());
}

// --------------------------------------------------------------------------
// RGB555 — recolorProvider.ts
// --------------------------------------------------------------------------

#[test]
fn recol_8256_decodes_to_eight_thirtyfirsts_two_thirtyfirsts_and_zero() {
    // 8256 = 0b10_00000_100000: r = (8256 >> 10) & 31 = 8, g = (8256 >> 5) & 31
    // = 2, b = 8256 & 31 = 0.
    let colors = document_colors(FileKind::Loc, "[oak_tree]\nrecol1s=8256\n");
    assert_eq!(colors.len(), 1);
    assert_eq!(
        colors[0].color,
        Color {
            red: 8.0 / 31.0,
            green: 2.0 / 31.0,
            blue: 0.0,
            alpha: 1.0,
        }
    );
    // The range covers the value alone: `recol1s=` is eight characters.
    assert_eq!(colors[0].range, range(1, 8, 12));
}

#[test]
fn recol_presents_as_the_decimal_it_was_read_from() {
    let presentations = color_presentations(
        FileKind::Loc,
        Color {
            red: 8.0 / 31.0,
            green: 2.0 / 31.0,
            blue: 0.0,
            alpha: 1.0,
        },
        range(1, 8, 12),
    );
    assert_eq!(presentations.len(), 1, "one presentation — `:12-17`");
    assert_eq!(presentations[0].label, "Model Recolor");
    let edit = presentations[0]
        .text_edit
        .as_ref()
        .expect("the presentation rewrites the value");
    assert_eq!(edit.new_text, "8256");
    assert_eq!(edit.range, range(1, 8, 12));
    assert!(presentations[0].additional_text_edits.is_none());
}

#[test]
fn every_recol_key_of_the_pattern_is_found_and_nothing_else_is() {
    let text = "\
recol1s=8256
recol6d=1023
recol7s=1
recol1x=1
retex1s=1
";
    let colors = document_colors(FileKind::Npc, text);
    assert_eq!(
        colors
            .iter()
            .map(|c| c.range.start.line)
            .collect::<Vec<_>>(),
        vec![0, 1],
        "`recol[1-6][sd]` only"
    );
    // 1023 = 0b00000_11111_11111.
    assert_eq!(
        colors[1].color,
        Color {
            red: 0.0,
            green: 1.0,
            blue: 1.0,
            alpha: 1.0,
        }
    );
}

// --------------------------------------------------------------------------
// 24-bit — color24Provider.ts
// --------------------------------------------------------------------------

#[test]
fn colour_0xff0000_round_trips_through_red() {
    let colors = document_colors(FileKind::Flo, "[grass]\ncolour=0xFF0000\n");
    assert_eq!(colors.len(), 1);
    assert_eq!(
        colors[0].color,
        Color {
            red: 1.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        }
    );
    assert_eq!(colors[0].range, range(1, 7, 15));

    let presentations = color_presentations(FileKind::Flo, colors[0].color, colors[0].range);
    assert_eq!(presentations.len(), 1);
    assert_eq!(presentations[0].label, "Color Picker");
    let edit = presentations[0].text_edit.as_ref().expect("a text edit");
    assert_eq!(edit.new_text, "0xFF0000");
    assert_eq!(edit.range, range(1, 7, 15));
}

#[test]
fn the_24_bit_encoding_is_always_six_uppercase_digits_behind_0x() {
    let black = color_presentations(
        FileKind::Interface,
        Color {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        },
        range(0, 0, 1),
    );
    assert_eq!(
        black[0].text_edit.as_ref().expect("edit").new_text,
        "0x000000",
        "padStart(6, '0')"
    );

    let teal = color_presentations(
        FileKind::Interface,
        Color {
            red: 0.0,
            green: 170.0 / 255.0,
            blue: 187.0 / 255.0,
            alpha: 1.0,
        },
        range(0, 0, 1),
    );
    assert_eq!(
        teal[0].text_edit.as_ref().expect("edit").new_text,
        "0x00AABB",
        "toUpperCase()"
    );
}

#[test]
fn all_five_24_bit_keys_are_recognised_and_bare_hex_needs_no_prefix() {
    let text = "\
colour=ff0000
mapcolour=00FF00
activecolour=0x0000ff
overcolour=123456
activeovercolour=654321
notacolour=ffffff
";
    let colors = document_colors(FileKind::Interface, text);
    assert_eq!(
        colors.len(),
        6,
        "`notacolour` ends in `colour` and matches too"
    );
    assert_eq!(
        colors[0].color,
        Color {
            red: 1.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0
        }
    );
    assert_eq!(
        colors[1].color,
        Color {
            red: 0.0,
            green: 1.0,
            blue: 0.0,
            alpha: 1.0
        }
    );
    assert_eq!(
        colors[2].color,
        Color {
            red: 0.0,
            green: 0.0,
            blue: 1.0,
            alpha: 1.0
        },
        "`parseInt('0x0000ff', 16)` reads the prefix"
    );
    // The alternation is ordered, and both JS and the `regex` crate are
    // leftmost-**first**: at column 0 the first four alternatives fail and the
    // fifth matches the whole key, so the range starts after the full
    // `activeovercolour=`, not after an inner `overcolour=`.
    assert_eq!(colors[4].range, range(4, 17, 23));
    assert_eq!(colors[5].range.start.line, 5);
}

#[test]
fn a_value_javascript_would_read_as_nan_is_dropped_rather_than_sent() {
    // `\w+` admits `zz`, and `parseInt('zz', 16)` is NaN. serde_json cannot
    // encode a non-finite float, so the reference's `Color(NaN, …)` is not an
    // option here.
    let colors = document_colors(FileKind::Flo, "colour=zz\ncolour=abcz\n");
    assert_eq!(colors.len(), 1, "only the partially-parsable one survives");
    assert_eq!(
        colors[0].color,
        Color {
            red: 0.0,
            green: 0x0a as f32 / 255.0,
            blue: 0xbc as f32 / 255.0,
            alpha: 1.0,
        },
        "`parseInt('abcz', 16)` is 0xabc"
    );
}

#[test]
fn the_range_is_utf16_even_when_the_line_before_it_is_not_ascii() {
    // Two two-byte characters ahead of the key: byte column 12, UTF-16
    // column 10.
    let colors = document_colors(FileKind::Interface, "// héllü\ncolour=ff0000\n");
    assert_eq!(colors[0].range, range(1, 7, 13));

    let colors = document_colors(FileKind::Npc, "name=héllü recol1s=8256\n");
    assert_eq!(
        colors[0].range,
        range(0, 19, 23),
        "`recol1s=` starts at UTF-16 column 11, its value at 19"
    );
}
