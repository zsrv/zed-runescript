//! Inlay hints — the five decoration managers of V§10 and the `.jm2`
//! annotations of V§13, driven end to end over a scanned workspace.

use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{InlayHint, InlayHintLabel, Position, Range, Url};

use super::inlay_hints;
use crate::scan::{self, World};

// --------------------------------------------------------------------------
// fixture
// --------------------------------------------------------------------------

/// Two blocks, so the second one's `attackrange` proves that `maxrange`
/// resets to 7 at each `[…]` header (`npcManager.ts:89-92`).
const GOBLIN_NPC: &str = "\
[goblin]
name=Goblin
respawnrate=100
timer=25
maxrange=3
attackrange=5
wanderrange=1
regenrate=0

[hobgoblin]
attackrange=5
huntrange=8
timer=1
";

const BONES_OBJ: &str = "\
[bones]
name=Bones
respawnrate=50
cost=1
";

const GOBLIN_HUNT: &str = "\
[goblin_hunt]
rate=1
";

const SHOP_INV: &str = "\
[shop_inv]
scope=shared
stock1=bronze_axe,10,50
stock2=iron_axe,5
";

/// The first block is `autoint`, so its `val=` lines are numbered; the second
/// is not, so its are not.
const TEST_ENUM: &str = "\
[autoint_enum]
inputtype=autoint
outputtype=obj
val=bronze_axe
val=iron_axe

[keyed_enum]
inputtype=obj
outputtype=int
val=bronze_axe,1
";

const M50_50_JM2: &str = "\
==== MAP ====
0 0 0 : h0 f1 u2 o3;1;2
==== NPC ====
0 12 22 : 7
";

const NPC_PACK: &str = "0=goblin\n7=hobgoblin\n";
const FLO_PACK: &str = "2=grass\n3=water\n";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn build() -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-inlay-")
                .tempdir()
                .expect("tempdir"),
        };
        fixture.write("data/goblin.npc", GOBLIN_NPC);
        fixture.write("data/bones.obj", BONES_OBJ);
        fixture.write("data/goblin.hunt", GOBLIN_HUNT);
        fixture.write("data/shop.inv", SHOP_INV);
        fixture.write("data/test.enum", TEST_ENUM);
        fixture.write("maps/m50_50.jm2", M50_50_JM2);
        fixture.write("pack/npc.pack", NPC_PACK);
        fixture.write("pack/flo.pack", FLO_PACK);
        fixture
    }

    fn root(&self) -> &Path {
        self.dir.path()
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

    fn scanned(&self, rel: &str) -> World {
        let mut world = World::new();
        world.roots = vec![self.root().to_path_buf()];
        scan::full_scan(self.root(), &mut world);
        let path = self.path(rel);
        let text = std::fs::read_to_string(&path).expect("read fixture");
        world.docs.open(self.url(rel), text, 1);
        scan::open_document(&path, &mut world);
        world
    }
}

/// Every line of a document — the range Zed sends when the whole file is on
/// screen.
fn whole_file(world: &World, uri: &Url) -> Range {
    let lines = world.docs.borrow(uri).expect("open document").line_count();
    Range {
        start: Position {
            line: 0,
            character: 0,
        },
        end: Position {
            line: lines,
            character: 0,
        },
    }
}

/// `(line, label)` for each hint, which is all these tests care about.
fn labels(hints: &[InlayHint]) -> Vec<(u32, String)> {
    hints
        .iter()
        .map(|hint| {
            let label = match &hint.label {
                InlayHintLabel::String(text) => text.clone(),
                other => panic!("hints are plain strings: {other:?}"),
            };
            (hint.position.line, label)
        })
        .collect()
}

fn hints_for(fixture: &Fixture, rel: &str) -> (World, Url, Vec<InlayHint>) {
    let world = fixture.scanned(rel);
    let uri = fixture.url(rel);
    let range = whole_file(&world, &uri);
    let hints = inlay_hints(&world, &uri, range);
    (world, uri, hints)
}

// --------------------------------------------------------------------------
// npcManager.ts — timers and ranges
// --------------------------------------------------------------------------

#[test]
fn npc_timers_and_ranges_read_exactly_as_the_reference_renders_them() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "data/goblin.npc");
    assert_eq!(
        labels(&hints),
        vec![
            // 100 * 6 = 600, a whole number of tenths → "60s".
            (2, "100 ticks (60s)".to_string()),
            (3, "25 ticks (15s)".to_string()),
            // round((3 / 8) * 10) = 4 → 0.4 zones.
            (4, "3 tiles (0.4 zones)".to_string()),
            // attackrange adds the block's maxrange: 3 + 5 = 8.
            (5, "5 tiles (0.6 zones, npc_inrange: 8)".to_string()),
            // Singular tile, and 0.1 is not a whole number of tenths.
            (6, "1 tile (0.1 zones)".to_string()),
            (7, "0 ticks (0s)".to_string()),
            // A new `[…]` header reset maxrange to 7, so 7 + 5 = 12.
            (10, "5 tiles (0.6 zones, npc_inrange: 12)".to_string()),
            (11, "8 tiles (1 zone)".to_string()),
            (12, "1 tick (0.6s)".to_string()),
        ]
    );
}

#[test]
fn a_hint_sits_at_the_end_of_its_line_and_is_padded_from_it() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "data/goblin.npc");
    let respawn = &hints[0];
    assert_eq!(
        respawn.position,
        Position {
            line: 2,
            // `respawnrate=100` is fifteen characters.
            character: 15,
        }
    );
    assert_eq!(respawn.padding_left, Some(true), "the `margin` of `:19`");
    assert_eq!(respawn.padding_right, None);
    assert!(respawn.kind.is_none(), "a plain annotation, not a type hint");
    assert!(respawn.text_edits.is_none());
}

// --------------------------------------------------------------------------
// objManager.ts / huntManager.ts / invManager.ts / enumManager.ts
// --------------------------------------------------------------------------

#[test]
fn an_obj_respawnrate_is_the_only_key_the_obj_manager_annotates() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "data/bones.obj");
    assert_eq!(labels(&hints), vec![(2, "50 ticks (30s)".to_string())]);
}

#[test]
fn a_hunt_rate_of_one_tick_is_singular_and_six_tenths_of_a_second() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "data/goblin.hunt");
    assert_eq!(labels(&hints), vec![(1, "1 tick (0.6s)".to_string())]);
}

#[test]
fn inv_stock_lines_carry_quantity_and_restock_rate() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "data/shop.inv");
    assert_eq!(
        labels(&hints),
        vec![
            // Two leading spaces, and `seconds` spelled out — `:98-102`.
            (
                2,
                "  quantity: 10, restockrate: 50 ticks (30 seconds)".to_string()
            ),
            (
                3,
                "  quantity: 5, restockrate: default".to_string()
            ),
        ]
    );
}

#[test]
fn only_an_autoint_enum_block_numbers_its_val_lines() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "data/test.enum");
    assert_eq!(
        labels(&hints),
        vec![(3, "index: 0".to_string()), (4, "index: 1".to_string())],
        "the counter restarts per block and the keyed block is skipped"
    );
}

// --------------------------------------------------------------------------
// jm2 — the Task 11 annotations, consumed
// --------------------------------------------------------------------------

#[test]
fn a_map_contributes_the_annotations_the_map_model_already_computes() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "maps/m50_50.jm2");
    assert_eq!(
        labels(&hints),
        vec![
            (
                1,
                "MAP: height: 0, flags: block, overlay: water (diagonal, rotation 2), \
                 underlay: grass"
                    .to_string()
            ),
            (3, "NPC: hobgoblin (coord: 0_50_50_12_22)".to_string()),
        ]
    );
}

// --------------------------------------------------------------------------
// the request's range, and the kinds with no hints at all
// --------------------------------------------------------------------------

#[test]
fn hints_outside_the_requested_range_are_not_sent() {
    let fixture = Fixture::build();
    let world = fixture.scanned("data/goblin.npc");
    let uri = fixture.url("data/goblin.npc");
    let hints = inlay_hints(
        &world,
        &uri,
        Range {
            start: Position {
                line: 4,
                character: 0,
            },
            end: Position {
                line: 6,
                character: 0,
            },
        },
    );
    assert_eq!(
        labels(&hints)
            .into_iter()
            .map(|(line, _)| line)
            .collect::<Vec<_>>(),
        vec![4, 5, 6],
        "inclusive of both ends — a hint sits at the end of its line"
    );
}

#[test]
fn a_file_kind_with_no_decoration_manager_has_no_hints() {
    let fixture = Fixture::build();
    let (_world, _uri, hints) = hints_for(&fixture, "pack/npc.pack");
    assert!(hints.is_empty());
}

#[test]
fn a_document_the_client_never_opened_has_no_hints() {
    let fixture = Fixture::build();
    let world = fixture.scanned("data/goblin.npc");
    let hints = inlay_hints(
        &world,
        &fixture.url("data/bones.obj"),
        Range {
            start: Position {
                line: 0,
                character: 0,
            },
            end: Position {
                line: 99,
                character: 0,
            },
        },
    );
    assert!(hints.is_empty(), "no disk read from inside the world guard");
}
