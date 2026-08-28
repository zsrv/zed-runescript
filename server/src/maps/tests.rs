//! The jm2 map module, pinned against `src/parsing/mapParser.ts`,
//! `src/core/mapManager.ts` and `src/provider/mapCodelensProvider.ts` (V§13).
//!
//! The annotation strings are asserted byte for byte: they are the reference's
//! decoration text, and Task 12 renders them as inlay hints.

use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{HoverContents, MarkupKind, Position, Url};

use super::{MapEntryKind, MapModel};
use crate::cache::IdCache;
use crate::features::{code_lens, definition::definition, hover::hover, PendingLocations};
use crate::scan::{self, World};
use crate::text::split_lines;
use crate::types::MatchTypeId;

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

/// A ten-line map in the V§13 formats: every section kind, a tile with all
/// four flag tokens, a tile with only `f`, and one entry per kind.
const M50_50: &str = "\
==== MAP ====
0 0 0 : h0 f1 u2 o3;1;2
0 1 0 : f24
==== LOC ====
0 10 20 : 123 10 2
0 11 21 : 4 22
==== NPC ====
0 12 22 : 7
==== OBJ ====
0 13 23 : 9 500
";

/// `idCache` as `.pack` scanning fills it: LOC 4, NPC 7, OBJ 9, FLO 2 and 3.
/// LOC 123 is deliberately absent — that is the unknown-id diagnostic.
fn id_cache() -> IdCache {
    let mut ids = IdCache::new();
    ids.add(MatchTypeId::Loc, "4", "willow_tree");
    ids.add(MatchTypeId::Npc, "7", "goblin");
    ids.add(MatchTypeId::Obj, "9", "bones");
    ids.add(MatchTypeId::Flo, "2", "grass");
    ids.add(MatchTypeId::Flo, "3", "water");
    ids
}

fn lines(text: &str) -> Vec<String> {
    split_lines(text)
}

/// The model as `handleMapFileOpened` builds it: parsed, and named after the
/// chunk file so `formatCoord` has an `m{X}_{Z}`.
fn model() -> MapModel {
    MapModel::for_file(Path::new("/w/maps/m50_50.jm2"), M50_50)
}

// ---------------------------------------------------------------------------
// the parser — mapParser.ts
// ---------------------------------------------------------------------------

#[test]
fn parses_every_section_kind_with_coordinates_ids_and_extras() {
    let model = model();

    assert_eq!(
        model
            .sections()
            .map(|(line, name)| (line, name.to_string()))
            .collect::<Vec<_>>(),
        vec![
            (0, "MAP".to_string()),
            (3, "LOC".to_string()),
            (6, "NPC".to_string()),
            (8, "OBJ".to_string()),
        ]
    );

    let entries: Vec<(u32, MapEntryKind, i64, Vec<i64>)> = model
        .entries()
        .map(|entry| (entry.line, entry.kind, entry.id, entry.extras.clone()))
        .collect();
    assert_eq!(
        entries,
        vec![
            (4, MapEntryKind::Loc, 123, vec![10, 2]),
            (5, MapEntryKind::Loc, 4, vec![22]),
            (7, MapEntryKind::Npc, 7, vec![]),
            (9, MapEntryKind::Obj, 9, vec![500]),
        ]
    );

    let loc = model.entries().next().expect("the first LOC entry");
    assert_eq!((loc.level, loc.x, loc.z), (0, 10, 20));
    // `lineRegex`'s payload starts after the colon: `123` at bytes 10..13.
    assert_eq!(loc.id_range, (10, 13));
    assert_eq!(loc.range, (0, "0 10 20 : 123 10 2".len() as u32));

    let tiles: Vec<_> = model.tiles().collect();
    assert_eq!(tiles.len(), 2);
    assert_eq!(tiles[0].line, 1);
    assert_eq!(tiles[0].flags.height, Some(0));
    assert_eq!(tiles[0].flags.flags, Some(1));
    assert_eq!(tiles[0].flags.underlay, Some(2));
    let overlay = tiles[0].flags.overlay.expect("o3;1;2 is an overlay");
    assert_eq!(
        (overlay.id, overlay.shape, overlay.angle),
        (3, Some(1), Some(2))
    );
    assert_eq!(tiles[1].flags.height, None);
    assert_eq!(tiles[1].flags.flags, Some(24));

    // `errorsByLine` is indexed and never surfaced (V§13) — a clean file has
    // nothing in it.
    assert!(model.errors().next().is_none());
}

#[test]
fn records_the_three_parse_errors_without_surfacing_them() {
    let text = "\
==== LOC ====
not a map line
0 1 1 : oak
0 2 2 : 4 x
==== FOO ====
0 3 3 : 7
";
    let model = MapModel::parse(text);
    let errors: Vec<(u32, String)> = model
        .errors()
        .map(|error| (error.line, error.message.clone()))
        .collect();
    assert_eq!(
        errors,
        vec![
            (1, "Invalid map line format".to_string()),
            (2, "Missing or invalid id".to_string()),
            (3, "Invalid extra field".to_string()),
        ]
    );
    // `Invalid extra field` breaks the extras loop but still records the entry.
    assert_eq!(model.entries().count(), 1);
    assert!(model.entries().next().expect("the entry").extras.is_empty());
    // An unrecognised header is still a section, but stops entry collection
    // (`mapParser.ts:69-73`).
    assert_eq!(model.entries().filter(|e| e.line > 4).count(), 0);
    assert_eq!(
        model.sections().map(|(line, _)| line).collect::<Vec<_>>(),
        vec![0, 4]
    );

    // No diagnostic comes out of any of it: the ids that did parse resolve,
    // and a parse error is never surfaced.
    assert!(model.diagnostics(&id_cache()).is_empty());
}

#[test]
fn the_first_overlay_token_wins_and_unparsable_flags_are_dropped() {
    let model = MapModel::parse("==== MAP ====\n0 0 0 : o5;2 o9 hx u\n");
    let tile = model.tiles().next().expect("one tile");
    let overlay = tile.flags.overlay.expect("the first o token");
    assert_eq!(
        (overlay.id, overlay.shape, overlay.angle),
        (5, Some(2), None)
    );
    assert_eq!(tile.flags.height, None, "`hx` is not a number");
    assert_eq!(tile.flags.underlay, None, "a bare `u` carries no value");
}

// ---------------------------------------------------------------------------
// entry_at — mapManager.ts:40-51
// ---------------------------------------------------------------------------

#[test]
fn entry_at_answers_only_inside_the_id_range() {
    let model = model();
    let ids = id_cache();

    // `0 11 21 : 4 22` — the id `4` is the single byte at column 10.
    let entry = model.entry_at(5, 10).expect("the id column");
    assert_eq!(entry.kind, MapEntryKind::Loc);
    assert_eq!(entry.id, 4);
    assert_eq!(
        ids.get(entry.kind.match_id(), &entry.id.to_string()),
        Some("willow_tree"),
        "the id resolves through the id cache"
    );

    assert!(model.entry_at(5, 9).is_none(), "before the id");
    assert!(
        model.entry_at(5, 11).is_none(),
        "the range end is exclusive"
    );
    assert!(model.entry_at(1, 4).is_none(), "a MAP tile is not an entry");
    assert!(
        model.entry_at(3, 0).is_none(),
        "a section header is not an entry"
    );
}

// ---------------------------------------------------------------------------
// annotations — mapManager.ts:311-341, 347-473
// ---------------------------------------------------------------------------

#[test]
fn annotations_match_the_reference_decoration_strings() {
    let annotations = model().annotations(&id_cache());
    assert_eq!(
        annotations,
        vec![
            (
                1,
                "MAP: height: 0, flags: block, overlay: water (diagonal, rotation 2), \
                 underlay: grass"
                    .to_string()
            ),
            (
                2,
                "MAP: height: perlin, flags: (vis below, force high detail)".to_string()
            ),
            (
                4,
                "LOC: Unknown (coord: 0_50_50_10_20, shape: centrepiece straight, rotation: 2)"
                    .to_string()
            ),
            (
                5,
                "LOC: willow_tree (coord: 0_50_50_11_21, shape: ground decor, rotation: 0)"
                    .to_string()
            ),
            (7, "NPC: goblin (coord: 0_50_50_12_22)".to_string()),
            (
                9,
                "OBJ: bones (coord: 0_50_50_13_23, quantity: 500)".to_string()
            ),
        ]
    );
}

#[test]
fn coordinates_lose_the_chunk_when_the_file_is_not_an_m_x_z_jm2() {
    let model = MapModel::parse(M50_50);
    let annotations = model.annotations(&id_cache());
    assert_eq!(
        annotations[2].1,
        "LOC: Unknown (coord: 0_10_20, shape: centrepiece straight, rotation: 2)"
    );
}

#[test]
fn entity_hints_are_suppressed_until_some_entity_pack_is_read() {
    // `showEntityHints` is false while LOC, NPC and OBJ all lack symbols
    // (`mapManager.ts:312-314`); the tiles are annotated regardless, with
    // `Unknown` for every FLO name (`:391-393`).
    let annotations = model().annotations(&IdCache::new());
    assert_eq!(
        annotations,
        vec![
            (1, "MAP: height: 0, flags: block, overlay: Unknown (diagonal, rotation 2), underlay: Unknown".to_string()),
            (2, "MAP: height: perlin, flags: (vis below, force high detail)".to_string()),
        ],
        "no entity hints without a pack, but the tiles are still annotated"
    );
}

#[test]
fn an_entry_annotation_falls_back_to_the_raw_id_until_its_own_pack_is_read() {
    // One entity pack turns the hints on for *every* kind, and a kind with no
    // symbols of its own shows the raw id rather than `Unknown`
    // (`mapManager.ts:385-389`).
    let mut ids = IdCache::new();
    ids.add(MatchTypeId::Npc, "7", "goblin");
    let annotations = model().annotations(&ids);
    assert_eq!(
        annotations[2].1,
        "LOC: 123 (coord: 0_50_50_10_20, shape: centrepiece straight, rotation: 2)"
    );
    assert_eq!(annotations[4].1, "NPC: goblin (coord: 0_50_50_12_22)");
}

#[test]
fn a_loc_without_extras_carries_no_shape_or_rotation() {
    let model = MapModel::parse("==== LOC ====\n0 1 2 : 4\n");
    assert_eq!(
        model.annotations(&id_cache()),
        vec![(1, "LOC: willow_tree (coord: 0_1_2)".to_string())]
    );
}

#[test]
fn a_map_tile_with_no_flags_says_perlin_and_nothing_else() {
    let model = MapModel::parse("==== MAP ====\n0 1 2 : x\n");
    assert_eq!(
        model.annotations(&id_cache()),
        vec![(1, "MAP: height: perlin".to_string())]
    );
}

// ---------------------------------------------------------------------------
// diagnostics — mapManager.ts:88-124
// ---------------------------------------------------------------------------

#[test]
fn an_unresolved_entry_id_is_a_warning_on_the_id() {
    let model = model();
    let diagnostics = model.diagnostics(&id_cache());
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].message, "LOC id 123 not found");
    assert_eq!(
        diagnostics[0].source,
        crate::features::diagnostics::MAP_SOURCE
    );
    // The id range, with the inclusive end the store speaks.
    assert_eq!(diagnostics[0].range, (4, 10, 12));
}

#[test]
fn nothing_is_warned_about_until_the_types_pack_has_been_read() {
    assert!(model().diagnostics(&IdCache::new()).is_empty());
}

#[test]
fn an_unresolved_underlay_or_overlay_is_a_warning_on_the_whole_tile() {
    let text = "==== MAP ====\n0 0 0 : u98 o99\n";
    let model = MapModel::parse(text);
    let diagnostics = model.diagnostics(&id_cache());
    assert_eq!(
        diagnostics
            .iter()
            .map(|d| (d.range, d.message.clone()))
            .collect::<Vec<_>>(),
        vec![
            ((1, 0, 14), "FLO id 98 not found".to_string()),
            ((1, 0, 14), "FLO id 99 not found".to_string()),
        ]
    );
    assert_eq!(text.lines().nth(1).expect("line 1").len(), 15);
}

// ---------------------------------------------------------------------------
// code lens — mapCodelensProvider.ts
// ---------------------------------------------------------------------------

#[test]
fn every_section_header_points_at_the_next_one_cyclically() {
    assert_eq!(
        model().lenses(),
        vec![
            (0, "Jump to LOC section (line 4)".to_string(), 3),
            (3, "Jump to NPC section (line 7)".to_string(), 6),
            (6, "Jump to OBJ section (line 9)".to_string(), 8),
            (8, "Return to top".to_string(), 0),
        ]
    );
}

#[test]
fn a_single_section_gets_no_lenses() {
    let model = MapModel::parse("==== MAP ====\n0 0 0 : h0\n");
    assert!(model.lenses().is_empty());
}

// ---------------------------------------------------------------------------
// the section-slice re-parse — mapManager.ts:197-277
// ---------------------------------------------------------------------------

#[test]
fn an_edit_reparses_only_the_enclosing_section() {
    let mut model = model();
    // Two ids retyped — one inside the edited section, one outside it — and
    // only the edited section's line is reported as changed.
    let edited = M50_50
        .replace("0 11 21 : 4 22", "0 11 21 : 9 22")
        .replace("0 13 23 : 9 500", "0 13 23 : 11 500");
    model.update_section(&lines(&edited), (5, 5));

    let ids: Vec<i64> = model.entries().map(|entry| entry.id).collect();
    assert_eq!(
        ids,
        vec![123, 9, 7, 9],
        "the LOC section is re-parsed; the OBJ section is not even looked at"
    );
    assert_eq!(model.entries().count(), 4);
    assert_eq!(model.sections().count(), 4);
}

#[test]
fn an_edit_above_the_first_section_changes_nothing() {
    let mut model = MapModel::parse("// a comment\n==== MAP ====\n0 0 0 : h0\n");
    let before: Vec<u32> = model.tiles().map(|tile| tile.line).collect();
    model.update_section(&lines("// edited!!!\n==== MAP ====\n0 0 0 : h0\n"), (0, 0));
    assert_eq!(
        model.tiles().map(|tile| tile.line).collect::<Vec<_>>(),
        before,
        "the bounds collapse to an empty slice, so nothing is replaced"
    );
}

/// **Correction to the reference** — see [`MapModel::update_section`].
#[test]
fn a_line_count_change_reparses_the_whole_file() {
    let mut model = model();
    // Delete the first LOC entry: everything below it moves up a line.
    let edited = M50_50.replace("0 10 20 : 123 10 2\n", "");
    model.update_section(&lines(&edited), (4, 4));
    assert_eq!(
        model
            .entries()
            .map(|entry| (entry.line, entry.kind, entry.id))
            .collect::<Vec<_>>(),
        vec![
            (4, MapEntryKind::Loc, 4),
            (6, MapEntryKind::Npc, 7),
            (8, MapEntryKind::Obj, 9),
        ],
        "every entry below the edit is re-indexed, and none is left stale"
    );
    assert_eq!(
        model.sections().map(|(line, _)| line).collect::<Vec<_>>(),
        vec![0, 3, 5, 7]
    );
}

#[test]
fn the_changed_line_span_is_recovered_from_the_two_texts() {
    use super::changed_line_range;

    assert_eq!(changed_line_range("a\nb\nc\n", "a\nb\nc\n"), None);
    // A retyped line.
    assert_eq!(changed_line_range("a\nb\nc\n", "a\nB\nc\n"), Some((1, 1)));
    // An inserted line: the span names it in the *new* coordinates.
    assert_eq!(changed_line_range("a\nc\n", "a\nb\nc\n"), Some((1, 1)));
    // A deleted one.
    assert_eq!(changed_line_range("a\nb\nc\n", "a\nc\n"), Some((1, 1)));
    // Two far-apart edits in one change are one span, as the reference's
    // min/max over the content changes would be.
    assert_eq!(
        changed_line_range("a\nb\nc\nd\n", "A\nb\nc\nD\n"),
        Some((0, 3))
    );
}

// ---------------------------------------------------------------------------
// the features — hover, definition, code lens over a scanned world
// ---------------------------------------------------------------------------

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn build() -> Fixture {
        Fixture::build_with_packs(true)
    }

    /// `jm2_pack` writes the `jm2.pack` the reference's feature gate would have
    /// demanded of a map file. **No real Lost City content tree contains one**
    /// (`Content/pack/` has category, dbrow, dbtable, enum, hunt, mesanim,
    /// param, script… and no jm2), which is why the jm2 hover/definition
    /// branch no longer asks that gate — see [`without_a_jm2_pack…`] below.
    fn build_with_packs(jm2_pack: bool) -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-maps-")
                .tempdir()
                .expect("tempdir"),
        };
        if jm2_pack {
            fixture.write("data/jm2.pack", "0=m50_50\n");
        }
        fixture.write("data/loc.pack", "4=willow_tree\n");
        fixture.write("data/willow_tree.loc", "[willow_tree]\nname=Willow tree\n");
        fixture.write("data/npc.pack", "7=goblin\n");
        fixture.write("data/goblin.npc", "[goblin]\nname=Goblin\n");
        fixture.write("data/obj.pack", "9=bones\n");
        fixture.write("data/bones.obj", "[bones]\nname=Bones\n");
        fixture.write("data/flo.pack", "2=grass\n3=water\n");
        fixture.write("data/grass.flo", "[grass]\ncolour=0x1234\n");
        fixture.write("data/water.flo", "[water]\ncolour=0x4321\n");
        fixture.write("maps/m50_50.jm2", M50_50);
        fixture
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn url(&self, rel: &str) -> Url {
        Url::from_file_path(self.path(rel)).expect("absolute fixture path")
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().expect("fixture parent")).expect("mkdir");
        std::fs::write(&path, text).expect("write fixture file");
        path
    }

    /// A scanned world with `rel` open — `did_open`'s two steps.
    fn scanned(&self, rel: &str) -> World {
        let mut world = World::new();
        world.roots = vec![self.dir.path().to_path_buf()];
        scan::full_scan(self.dir.path(), &mut world);
        let path = self.path(rel);
        let text = std::fs::read_to_string(&path).expect("read fixture");
        world.docs.open(self.url(rel), text, 1);
        scan::open_document(&path, &mut world);
        world
    }
}

#[test]
fn opening_a_jm2_parses_it_into_the_world() {
    let fixture = Fixture::build();
    let world = fixture.scanned("maps/m50_50.jm2");
    let model = world
        .maps
        .get(&fixture.path("maps/m50_50.jm2"))
        .expect("the opened map is parsed on didOpen");
    assert_eq!(model.entries().count(), 4);
    assert_eq!(
        model.annotations(&world.caches.ids)[4].1,
        "NPC: goblin (coord: 0_50_50_12_22)"
    );
}

#[test]
fn hovering_a_map_id_renders_the_identifiers_hover() {
    let fixture = Fixture::build();
    let world = fixture.scanned("maps/m50_50.jm2");
    let uri = fixture.url("maps/m50_50.jm2");

    let found = hover(
        &world,
        &uri,
        Position {
            line: 5,
            character: 10,
        },
    )
    .expect("the id column hovers");
    let markdown = match &found.contents {
        HoverContents::Markup(markup) => {
            assert_eq!(markup.kind, MarkupKind::Markdown);
            markup.value.clone()
        }
        other => panic!("hover must be markdown: {other:?}"),
    };
    assert!(
        markdown.starts_with("<b>LOC</b>&ensp;willow_tree [4]"),
        "{markdown}"
    );

    assert!(
        hover(
            &world,
            &uri,
            Position {
                line: 5,
                character: 2
            }
        )
        .is_none(),
        "outside the id range there is nothing to hover"
    );
    assert!(
        hover(
            &world,
            &uri,
            Position {
                line: 4,
                character: 10
            }
        )
        .is_none(),
        "an id no pack resolves has no identifier"
    );
}

/// **Deliberate deviation from the reference** (controller ruling): the jm2
/// hover/definition branch asks no `isAdvancedFeaturesEnabled`.
///
/// `featureAvailability.ts` has no alias or exemption for `jm2`, so the gate
/// demands a `jm2.pack` — and no real Lost City content tree has one, which
/// makes the reference's own map hover permanently dead. (Its *visible* map
/// features — codelens, decorations, diagnostics — are registered outside the
/// gate, which is why the defect went unnoticed there and why they stay
/// ungated here.)
///
/// Dropping the gate is safe because the map branch already requires the id
/// cache to hold symbols for the entry's kind, and that cache is filled by
/// `loc`/`npc`/`obj`/`flo` `.pack` scanning — i.e. by the very packs whose
/// presence the gate was standing in for.
#[test]
fn without_a_jm2_pack_a_map_id_still_hovers_and_resolves() {
    let fixture = Fixture::build_with_packs(false);
    let world = fixture.scanned("maps/m50_50.jm2");
    let uri = fixture.url("maps/m50_50.jm2");
    assert!(
        !world.features_enabled(&fixture.path("maps/m50_50.jm2")),
        "the gate is shut — there is no jm2.pack — and the branch runs anyway"
    );

    // `0 12 22 : 7` — an NPC id, resolved through the npc.pack that *is* there.
    let position = Position {
        line: 7,
        character: 10,
    };
    let found = hover(&world, &uri, position).expect("map hover without a jm2.pack");
    let markdown = match &found.contents {
        HoverContents::Markup(markup) => markup.value.clone(),
        other => panic!("hover must be markdown: {other:?}"),
    };
    assert!(
        markdown.starts_with("<b>NPC</b>&ensp;goblin [7]"),
        "{markdown}"
    );

    let location = definition(&world, &uri, position)
        .and_then(PendingLocations::resolve_one)
        .expect("the NPC declaration");
    assert_eq!(location.uri, fixture.url("data/goblin.npc"));
}

/// The other half of that safety argument: with no `.pack` at all there are no
/// symbols, so the branch answers nothing — exactly what the gate would have
/// done, without needing the gate.
#[test]
fn with_no_packs_at_all_a_map_id_resolves_to_nothing() {
    let fixture = Fixture {
        dir: tempfile::Builder::new()
            .prefix("runescript-maps-bare-")
            .tempdir()
            .expect("tempdir"),
    };
    fixture.write("maps/m50_50.jm2", M50_50);
    let world = fixture.scanned("maps/m50_50.jm2");
    let uri = fixture.url("maps/m50_50.jm2");
    let position = Position {
        line: 7,
        character: 10,
    };
    assert!(!world.caches.ids.has_symbols(MatchTypeId::Npc));
    assert!(hover(&world, &uri, position).is_none());
    assert!(definition(&world, &uri, position).is_none());
    // The ungated features are unaffected: the sections are still there.
    assert_eq!(code_lens::code_lens(&world, &uri).len(), 4);
}

#[test]
fn go_to_definition_from_a_map_id_lands_on_the_config_declaration() {
    let fixture = Fixture::build();
    let world = fixture.scanned("maps/m50_50.jm2");
    let uri = fixture.url("maps/m50_50.jm2");
    let location = definition(
        &world,
        &uri,
        Position {
            line: 5,
            character: 10,
        },
    )
    .and_then(PendingLocations::resolve_one)
    .expect("the LOC declaration");
    assert_eq!(location.uri, fixture.url("data/willow_tree.loc"));
    assert_eq!(location.range.start.line, 0);
}

#[test]
fn code_lenses_are_served_for_an_open_map() {
    let fixture = Fixture::build();
    let world = fixture.scanned("maps/m50_50.jm2");
    let uri = fixture.url("maps/m50_50.jm2");
    let lenses = code_lens::code_lens(&world, &uri);
    assert_eq!(lenses.len(), 4);
    let first = &lenses[0];
    assert_eq!(first.range.start.line, 0);
    assert_eq!(first.range.end.line, 0);
    let command = first.command.as_ref().expect("a lens command");
    assert_eq!(command.title, "Jump to LOC section (line 4)");
    assert_eq!(command.command, code_lens::JUMP_TO_MAP_SECTION);
    assert_eq!(
        command.arguments,
        Some(vec![
            serde_json::json!(uri.to_string()),
            serde_json::json!(3),
        ])
    );

    // Not a map: no lenses.
    assert!(code_lens::code_lens(&world, &fixture.url("data/bones.obj")).is_empty());
}

#[test]
fn a_maps_diagnostics_are_published_under_the_map_source() {
    let fixture = Fixture::build();
    let mut world = World::new();
    world.roots = vec![fixture.dir.path().to_path_buf()];
    let store = crate::features::diagnostics::Diagnostics::install(&mut world);
    scan::full_scan(fixture.dir.path(), &mut world);
    let path = fixture.path("maps/m50_50.jm2");
    world
        .docs
        .open(fixture.url("maps/m50_50.jm2"), M50_50.to_string(), 1);
    scan::open_document(&path, &mut world);

    let published = store.published_for(&path);
    assert_eq!(published.len(), 1, "{published:?}");
    assert_eq!(published[0].message, "LOC id 123 not found");
    assert_eq!(
        published[0].source,
        crate::features::diagnostics::MAP_SOURCE
    );

    // A rescan (a branch switch) clears every published diagnostic; the map's
    // are re-published from the model, which the scan does not own.
    let roots = world.roots.clone();
    scan::full_scan_roots(&roots, &mut world);
    assert_eq!(
        store
            .published_for(&path)
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>(),
        vec!["LOC id 123 not found".to_string()]
    );

    // Closing the file retracts them (`handleMapFileClosed`).
    world.docs.close(&fixture.url("maps/m50_50.jm2"));
    scan::close_document(&path, &mut world);
    assert!(store.published_for(&path).is_empty());
    assert!(world.maps.get(&path).is_none());
}
