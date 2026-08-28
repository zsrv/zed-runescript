//! Hover, go-to-definition and find-references.
//!
//! The markdown tests pin the renderer against `src/utils/markdownUtils.ts`
//! string for string, save for its inline HTML, which is plain CommonMark here
//! (`hover.rs`'s module header has the why); the rest drive the three features
//! end to end over a scanned workspace, through the LSP boundary — UTF-16
//! positions in, UTF-16 ranges out.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tower_lsp::lsp_types::{HoverContents, Location, MarkupKind, Position, Range, Url};

use super::{definition::definition, hover, references::references, PendingLocations};
use crate::cache::{Identifier, RefRange, SigParam, Signature};
use crate::scan::{self, DiagnosticsStore, World};
use crate::types::{HoverItem, MatchTypeId};

// --------------------------------------------------------------------------
// fixture
// --------------------------------------------------------------------------

const ENGINE_RS2: &str = "\
[command,inv_add](inv $inv, obj $obj, int $count)(int)
[command,npc_add](npc $npc, coord $coord, int $duration)(int)
[command,mes](string $text)
";
const SCRIPT_PACK: &str = "0=inv_add\n1=npc_add\n2=mes\n";

/// `a_proc` carries a `// desc:` line, so its hover has all three of TITLE,
/// INFO and SIGNATURE; `other_proc` is declared and never referenced.
const A_RS2: &str = "\
// desc: Does a thing
[proc,a_proc](int $count)(int)
inv_add(inv_bank, obj_bones, $count);
return($count);

[proc,other_proc](int $count)(int)
return($count);
";

/// The reference to `a_proc` sits on a line whose earlier text is not ASCII,
/// so every position on it has a UTF-16 column two units below its byte one
/// (`é` and `ü` are two bytes each).
const B_RS2: &str = "\
[proc,b_proc](int $n)(int)
mes(\"héllü\"); return(~a_proc($n));
";

/// Never opened by these tests, and its reference to `a_proc` sits behind two
/// two-byte characters — so it is what proves the *deferred* conversion, the
/// one that happens after the world lock has been dropped.
const C_RS2: &str = "\
[proc,spawn_goblin]()
npc_add(goblin, 0_50_50_0_0, 100);
mes(\"héllü\"); ~a_proc(1);
";

/// `vislevel` is not one of NPC's `configInclusions`, so it must not reach the
/// hover code block.
const GOBLIN_NPC: &str = "\
[goblin]
name=Goblin
desc=An ugly goblin.
category=goblin_cat
vislevel=2
";
const NPC_PACK: &str = "0=goblin\n";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn build() -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-features-")
                .tempdir()
                .expect("tempdir"),
        };
        fixture.write("engine.rs2", ENGINE_RS2);
        fixture.write("script.pack", SCRIPT_PACK);
        fixture.write("scripts/a.rs2", A_RS2);
        fixture.write("scripts/b.rs2", B_RS2);
        fixture.write("scripts/c.rs2", C_RS2);
        fixture.write("data/goblin.npc", GOBLIN_NPC);
        fixture.write("data/npc.pack", NPC_PACK);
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

    /// A scanned world with `rel` opened, exactly as `did_open` opens it: the
    /// buffer goes into the document store *and* the file becomes the active
    /// document, which is what makes the active-file cache hold it.
    fn scanned(&self, rel: &str) -> World {
        let mut world = World::new();
        world.roots = vec![self.root().to_path_buf()];
        scan::full_scan(self.root(), &mut world);
        self.open(&mut world, rel);
        world
    }

    fn open(&self, world: &mut World, rel: &str) {
        let path = self.path(rel);
        let text = std::fs::read_to_string(&path).expect("read fixture");
        world.docs.open(self.url(rel), text, 1);
        scan::open_document(&path, world);
    }
}

/// The LSP position of the first occurrence of `needle` in `line` of `text`.
///
/// Deliberately UTF-16, computed the way a client computes it, so the tests
/// exercise the conversion rather than agreeing with it.
fn pos_of(text: &str, line: u32, needle: &str) -> Position {
    let line_text = text.lines().nth(line as usize).expect("line exists");
    let byte = line_text.find(needle).expect("needle on that line");
    Position {
        line,
        character: line_text[..byte].encode_utf16().count() as u32,
    }
}

/// The handler's two phases for definition: read under the world lock, then
/// convert once it has been dropped. Every test goes through these, so none of
/// them can accidentally assert on a half-finished answer.
fn definition_at(world: &World, uri: &Url, position: Position) -> Option<Location> {
    definition(world, uri, position).and_then(PendingLocations::resolve_one)
}

fn references_at(
    world: &World,
    uri: &Url,
    position: Position,
    include_declaration: bool,
) -> Vec<Location> {
    references(world, uri, position, include_declaration).resolve()
}

fn markdown(hover: &tower_lsp::lsp_types::Hover) -> String {
    match &hover.contents {
        HoverContents::Markup(markup) => {
            assert_eq!(markup.kind, MarkupKind::Markdown);
            markup.value.clone()
        }
        other => panic!("hover must be markdown: {other:?}"),
    }
}

/// A diagnostics store that claims one whole line — the Task 8 seam, stubbed.
struct LineDiagnostics(u32);

impl DiagnosticsStore for LineDiagnostics {
    fn covers(&self, _path: &Path, line: u32, _col: u32) -> bool {
        line == self.0
    }

    fn drain(&self) -> Vec<(PathBuf, Vec<crate::features::diagnostics::RawDiagnostic>)> {
        Vec::new()
    }
}

// --------------------------------------------------------------------------
// the markdown renderer — markdownUtils.ts
// --------------------------------------------------------------------------

fn identifier(name: &str, match_id: MatchTypeId) -> Identifier {
    Identifier::for_reference(name, match_id)
}

#[test]
fn title_is_rendered_even_when_no_display_item_asks_for_it() {
    // `appendIdentifierHover` (`hoverProvider.ts:77`) calls `appendTitle`
    // unconditionally; only the body items consult the display list.
    let identifier = identifier("a_proc", MatchTypeId::Proc);
    assert_eq!(
        hover::render(&identifier, &[], false),
        "**PROC**\u{2002}a_proc"
    );
}

#[test]
fn global_var_titles_use_the_file_type_uppercased() {
    // `markdownUtils.ts:22` — the one match type whose title is not its id.
    let mut identifier = identifier("my_var", MatchTypeId::GlobalVar);
    identifier.file_type = "varbit".to_string();
    assert_eq!(
        hover::render(&identifier, &[], false),
        "**VARBIT**\u{2002}my_var"
    );
}

#[test]
fn cert_and_pack_id_decorate_the_name_in_that_order() {
    // `markdownUtils.ts:20-21`.
    let mut identifier = identifier("bones", MatchTypeId::Obj);
    identifier.pack_id = Some("526".to_string());
    assert_eq!(
        hover::render(&identifier, &[], true),
        "**OBJ**\u{2002}bones (cert) [526]"
    );
    assert_eq!(
        hover::render(&identifier, &[], false),
        "**OBJ**\u{2002}bones [526]"
    );
}

#[test]
fn info_and_value_share_a_single_separator() {
    // `appendBody` (`markdownUtils.ts:50-55`) adds `---` only when the
    // markdown does not already contain one.
    let mut identifier = identifier("max_hp", MatchTypeId::Constant);
    identifier.info = Some("The cap".to_string());
    identifier.value = Some("Type: int".to_string());
    let items = [HoverItem::Info, HoverItem::Value];
    assert_eq!(
        hover::render(&identifier, &items, false),
        "**CONSTANT**\u{2002}max_hp\n\n---\n\n*The cap*\n\nType: int"
    );

    // An item the display list does not ask for is never rendered.
    assert_eq!(
        hover::render(&identifier, &[HoverItem::Value], false),
        "**CONSTANT**\u{2002}max_hp\n\n---\n\nType: int"
    );
    // Nor is an empty one: `if (... && identifier.info)` is a truthiness test.
    identifier.info = Some(String::new());
    identifier.value = None;
    assert_eq!(
        hover::render(&identifier, &items, false),
        "**CONSTANT**\u{2002}max_hp"
    );
}

#[test]
fn multi_paragraph_info_is_italicised_paragraph_by_paragraph() {
    // **A deviation from the reference**, forced by dropping its inline HTML:
    // `<i>` spanned blank lines, CommonMark emphasis does not, and half of
    // `configKeyInfo.ts` is multi-paragraph. One `*…*` around the lot would
    // print two literal asterisks and italicise nothing, so each paragraph is
    // wrapped on its own — and any `**bold**` inside it still nests.
    let mut identifier = identifier("protect", MatchTypeId::ConfigKey);
    identifier.info = Some("Requires protected access\n\nDefault **true**".to_string());
    assert_eq!(
        hover::render(&identifier, &[HoverItem::Info], false),
        "**CONFIG_KEY**\u{2002}protect\
         \n\n---\
         \n\n*Requires protected access*\n\n*Default **true***"
    );
}

#[test]
fn signature_fences_carry_the_match_types_language_and_skip_empty_halves() {
    // `markdownUtils.ts:37-42`, with `appendCodeblock`'s
    // "\n```{lang}\n{code}\n```\n".
    let mut identifier = identifier("a_proc", MatchTypeId::Proc);
    identifier.signature = Some(Signature {
        params: vec![SigParam {
            type_name: "int".to_string(),
            name: "$count".to_string(),
            match_id: MatchTypeId::Number,
        }],
        returns: vec![MatchTypeId::Number],
        params_text: "int $count".to_string(),
        returns_text: "int".to_string(),
    });
    assert_eq!(
        hover::render(&identifier, &[HoverItem::Signature], false),
        "**PROC**\u{2002}a_proc\
         \n```runescript\nparams: int $count\n```\n\
         \n```runescript\nreturns: int\n```\n"
    );

    // A proc that takes nothing and returns nothing renders neither fence.
    identifier.signature = Some(Signature::default());
    assert_eq!(
        hover::render(&identifier, &[HoverItem::Signature], false),
        "**PROC**\u{2002}a_proc"
    );
}

#[test]
fn code_blocks_use_the_match_types_language_and_render_even_when_empty() {
    // `identifier.block` is an object in the reference (`types.ts:148`), so
    // `if (identifier.block)` is true even for empty code.
    let mut identifier = identifier("goblin", MatchTypeId::Npc);
    identifier.block = Some("name=Goblin".to_string());
    assert_eq!(
        hover::render(&identifier, &[HoverItem::Codeblock], false),
        "**NPC**\u{2002}goblin\n```npcconfig\nname=Goblin\n```\n"
    );

    identifier.block = Some(String::new());
    assert_eq!(
        hover::render(&identifier, &[HoverItem::Codeblock], false),
        "**NPC**\u{2002}goblin\n```npcconfig\n\n```\n"
    );

    identifier.block = None;
    assert_eq!(
        hover::render(&identifier, &[HoverItem::Codeblock], false),
        "**NPC**\u{2002}goblin"
    );
}

// --------------------------------------------------------------------------
// hover
// --------------------------------------------------------------------------

#[test]
fn hover_on_a_proc_reference_renders_title_info_and_signature() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let hover = hover::hover(&world, &uri, pos_of(B_RS2, 1, "a_proc")).expect("hover on a_proc");
    assert_eq!(
        markdown(&hover),
        "**PROC**\u{2002}a_proc\
         \n\n---\
         \n\n*Does a thing*\
         \n```runescript\nparams: int $count\n```\n\
         \n```runescript\nreturns: int\n```\n"
    );

    // The hover covers the matched word, in UTF-16 columns.
    let start = pos_of(B_RS2, 1, "a_proc");
    assert_eq!(
        hover.range,
        Some(Range {
            start,
            end: Position {
                line: 1,
                character: start.character + "a_proc".len() as u32
            }
        })
    );
}

#[test]
fn hover_on_a_config_reference_filters_the_block_by_config_inclusions() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/c.rs2");
    let uri = fixture.url("scripts/c.rs2");

    let hover = hover::hover(&world, &uri, pos_of(C_RS2, 1, "goblin")).expect("hover on goblin");
    assert_eq!(
        markdown(&hover),
        "**NPC**\u{2002}goblin [0]\
         \n```npcconfig\nname=Goblin\ndesc=An ugly goblin.\ncategory=goblin_cat\n```\n",
        "only name/desc/category survive NPC's configInclusions"
    );
}

#[test]
fn hover_of_a_non_cached_type_builds_its_identifier_on_the_fly() {
    // `hoverProvider.ts:34-36` — COORDINATES is never cached, so the hover
    // provider builds the identifier itself and lets `coordPostProcessor`
    // (`postProcessors.ts:11-16`) fill in the value.
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/c.rs2");
    let uri = fixture.url("scripts/c.rs2");

    let hover =
        hover::hover(&world, &uri, pos_of(C_RS2, 1, "0_50_50_0_0")).expect("hover on a coord");
    assert_eq!(
        markdown(&hover),
        "**COORDINATES**\u{2002}0_50_50_0_0\n\n---\n\nAbsolute coordinates: (3200, 3200)"
    );
}

#[test]
fn hover_on_a_noop_match_is_nothing() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    // KEYWORD is `noop` — matched, then thrown away (`hoverProvider.ts:56-58`).
    assert!(hover::hover(&world, &uri, pos_of(B_RS2, 1, "return")).is_none());
    // Nothing at all is matched in the whitespace.
    assert!(hover::hover(
        &world,
        &uri,
        Position {
            line: 0,
            character: 0
        }
    )
    .is_none());
}

#[test]
fn hover_is_suppressed_where_a_diagnostic_already_speaks() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");
    let position = pos_of(B_RS2, 1, "a_proc");
    assert!(hover::hover(&world, &uri, position).is_some());

    world.diagnostics = Some(Arc::new(LineDiagnostics(1)));
    assert!(
        hover::hover(&world, &uri, position).is_none(),
        "hoverProvider.ts:50-53 — a diagnostic at the position wins"
    );

    // A diagnostic elsewhere changes nothing.
    world.diagnostics = Some(Arc::new(LineDiagnostics(0)));
    assert!(hover::hover(&world, &uri, position).is_some());
}

#[test]
fn hover_obeys_its_setting_and_the_advanced_features_gate() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");
    let position = pos_of(B_RS2, 1, "a_proc");

    world.settings.hover_enabled = false;
    assert!(hover::hover(&world, &uri, position).is_none());
    world.settings.hover_enabled = true;

    // Outside every workspace folder nothing is available at all — and the
    // gate applies to the other two features as well.
    world.roots.clear();
    assert!(hover::hover(&world, &uri, position).is_none());
    assert!(definition_at(&world, &uri, position).is_none());
    assert!(references_at(&world, &uri, position, true).is_empty());
}

#[test]
fn a_file_that_is_not_the_active_one_answers_nothing() {
    // Every active-file getter refuses another file's position (Task 4
    // ruling); the features degrade to nothing rather than to another file's
    // matches.
    //
    // **This is a statement about this layer, and it stays true.** The
    // handlers above it now activate the file a request names before serving
    // it (`Backend::ensure_active_document`), so a user never *sees* this
    // answer any more — but the guard it pins is what makes that activation
    // safe rather than redundant, and weakening it would let a request that
    // was not activated (an unopened file, a `.jm2`) read another file's
    // structure. `backend::tests::a_request_activates_the_file_it_names` pins
    // the handler-level behaviour.
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/a.rs2");
    let position = pos_of(A_RS2, 1, "a_proc");

    assert!(hover::hover(&world, &uri, position).is_none());
    assert!(definition_at(&world, &uri, position).is_none());
    assert!(references_at(&world, &uri, position, true).is_empty());
}

// --------------------------------------------------------------------------
// definition
// --------------------------------------------------------------------------

#[test]
fn definition_goes_from_the_reference_to_the_declaration() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let location =
        definition_at(&world, &uri, pos_of(B_RS2, 1, "a_proc")).expect("a_proc has a declaration");
    assert_eq!(location.uri, fixture.url("scripts/a.rs2"));
    // `[proc,a_proc]` on line 1 of a.rs2, the word alone, end exclusive.
    let start = pos_of(A_RS2, 1, "a_proc");
    assert_eq!(
        location.range,
        Range {
            start,
            end: Position {
                line: 1,
                character: start.character + "a_proc".len() as u32
            }
        }
    );
}

#[test]
fn definition_on_a_declaration_stays_where_it_is() {
    // `gotoDefinitionProvider.ts:26-28`: returning the current location is how
    // the reference tells the editor to offer references instead.
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let uri = fixture.url("scripts/a.rs2");
    let position = pos_of(A_RS2, 1, "a_proc");

    let location = definition_at(&world, &uri, position).expect("a declaration answers itself");
    assert_eq!(location.uri, uri);
    assert_eq!(
        location.range,
        Range {
            start: position,
            end: position
        }
    );
}

#[test]
fn definition_of_a_non_cached_match_type_is_nothing() {
    // `gotoDefinitionProvider.ts:20-22` — noop and non-cached types have
    // nowhere to go. COORDINATES is not cached, but it does hover.
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/c.rs2");
    let uri = fixture.url("scripts/c.rs2");
    let position = pos_of(C_RS2, 1, "0_50_50_0_0");
    assert!(definition_at(&world, &uri, position).is_none());
    assert!(references_at(&world, &uri, position, true).is_empty());
    assert!(hover::hover(&world, &uri, position).is_some());
}

// --------------------------------------------------------------------------
// references
// --------------------------------------------------------------------------

#[test]
fn references_list_the_declaration_and_every_use() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let a = fixture.url("scripts/a.rs2");
    let b = fixture.url("scripts/b.rs2");

    let c = fixture.url("scripts/c.rs2");

    let found = references_at(&world, &a, pos_of(A_RS2, 1, "a_proc"), true);
    let word = |text: &str, line: u32| {
        let start = pos_of(text, line, "a_proc");
        Range {
            start,
            end: Position {
                line,
                character: start.character + 6,
            },
        }
    };
    assert_eq!(
        found,
        vec![
            // The declaration in a.rs2 (open), then b.rs2 (open), then c.rs2
            // — which is *not* open, and whose columns were therefore
            // converted after the world lock was dropped.
            Location {
                uri: a.clone(),
                range: word(A_RS2, 1)
            },
            Location {
                uri: b,
                range: word(B_RS2, 1)
            },
            Location {
                uri: c,
                range: word(C_RS2, 2)
            },
        ]
    );

    // Both non-declaration references sit after two two-byte characters, so
    // their UTF-16 columns are two below their byte ones — the outgoing
    // conversion is real, from an open buffer and from disk alike.
    let byte_col = |text: &str, line: usize| {
        text.lines()
            .nth(line)
            .expect("line")
            .find("a_proc")
            .expect("the reference") as u32
    };
    assert_eq!(found[1].range.start.character + 2, byte_col(B_RS2, 1));
    assert_eq!(found[2].range.start.character + 2, byte_col(C_RS2, 2));
}

#[test]
fn references_honour_include_declaration() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let with = references_at(&world, &uri, pos_of(B_RS2, 1, "a_proc"), true);
    let without = references_at(&world, &uri, pos_of(B_RS2, 1, "a_proc"), false);
    assert_eq!(with.len(), 3);
    assert_eq!(without.len(), 2, "the declaration site is dropped");
    assert!(!without
        .iter()
        .any(|location| location.uri == fixture.url("scripts/a.rs2")));

    // The declaration is dropped from the *raw* ranges, so its file is never
    // even looked at: the pending answer holds two files, not three.
    let pending = references(&world, &uri, pos_of(B_RS2, 1, "a_proc"), false);
    assert_eq!(pending.len(), 2);
}

#[test]
fn a_declaration_with_no_other_use_has_no_references() {
    // `referenceProvider.ts:36-38`.
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let uri = fixture.url("scripts/a.rs2");
    assert!(references_at(&world, &uri, pos_of(A_RS2, 5, "other_proc"), true).is_empty());
}

// --------------------------------------------------------------------------
// shared plumbing
// --------------------------------------------------------------------------

/// `identifier.references`, built by hand.
type Refs = HashMap<PathBuf, BTreeSet<RefRange>>;

fn refs(entries: &[(PathBuf, &[RefRange])]) -> Refs {
    entries
        .iter()
        .map(|(path, ranges)| (path.clone(), ranges.iter().copied().collect()))
        .collect()
}

#[test]
fn locations_are_grouped_sorted_and_utf16_converted() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");

    let references = refs(&[
        (fixture.path("scripts/b.rs2"), &[(1, 4, 6), (0, 1, 4)]),
        (fixture.path("scripts/a.rs2"), &[(1, 1, 4)]),
    ]);

    let locations = PendingLocations::all(&world, &references).resolve();
    let uris: Vec<&str> = locations.iter().map(|l| l.uri.as_str()).collect();
    assert_eq!(
        uris,
        vec![
            fixture.url("scripts/a.rs2").as_str(),
            fixture.url("scripts/b.rs2").as_str(),
            fixture.url("scripts/b.rs2").as_str(),
        ],
        "sorted by path, then by position within a file"
    );
    // On `mes("héllü"); …`, byte 4 is the opening quote (UTF-16 4 as well);
    // the exclusive end, byte 7, falls inside `é` and snaps back to its
    // start — UTF-16 6, not 7.
    assert_eq!(locations[2].range.start.character, 4);
    assert_eq!(locations[2].range.end.character, 6);
}

/// The whole point of [`PendingLocations`]: the phase that runs under the
/// world's read lock must not touch the filesystem.
///
/// Proved by deleting the file. a.rs2 is not open, so if collecting the
/// pending answer read it, the range would come back converted; instead the
/// range survives untouched, and only `resolve` — after the lock — discovers
/// there is nothing to convert against and falls back to byte columns.
#[test]
fn collecting_locations_reads_no_file() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let unopened = fixture.path("scripts/c.rs2");
    // Byte 21 of `mes("héllü"); ~a_proc(1);` — two UTF-16 units below.
    let byte_col = C_RS2
        .lines()
        .nth(2)
        .expect("line 2")
        .find("a_proc")
        .expect("the reference") as u32;

    let references = refs(&[(unopened.clone(), &[(2, byte_col, byte_col + 5)])]);
    let pending = PendingLocations::all(&world, &references);
    assert_eq!(pending.len(), 1);

    std::fs::remove_file(&unopened).expect("remove the unopened file");
    let locations = pending.resolve();
    assert_eq!(
        locations[0].range.start.character, byte_col,
        "with the file gone there is nothing to convert against, so the byte \
         column goes out as it is — which also shows it had not been read \
         while the lock was held"
    );

    // Read back, the same range converts — the read happens in `resolve`.
    fixture.write("scripts/c.rs2", C_RS2);
    let locations = PendingLocations::all(&world, &references).resolve();
    assert_eq!(locations[0].range.start.character, byte_col - 2);
    assert_eq!(locations[0].range.end.character, byte_col + 4);
}

/// An open buffer is read under the lock, and it is the *buffer* that wins:
/// unsaved edits move the columns, and a disk read after the fact would use
/// the stale text.
#[test]
fn an_open_buffer_supplies_its_own_lines() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned("scripts/b.rs2");
    let path = fixture.path("scripts/b.rs2");
    let references = refs(&[(path.clone(), &[(1, 22, 27)])]);

    // On disk and in the buffer: `mes("héllü"); return(~a_proc($n));`.
    let locations = PendingLocations::all(&world, &references).resolve();
    assert_eq!(locations[0].range.start.character, 20);

    // An unsaved edit that removes the two-byte characters: the answer must
    // follow the buffer, not the file.
    world.docs.change(
        &fixture.url("scripts/b.rs2"),
        "[proc,b_proc](int $n)(int)\nmes(\"hello\"); return(~a_proc($n));\n".to_string(),
        2,
    );
    let locations = PendingLocations::all(&world, &references).resolve();
    assert_eq!(locations[0].range.start.character, 22);
}

/// The Task 5 carry-note, checked rather than assumed: `packMatcher` rewrites
/// its word to the whole text after the `=` (`matchers.rs:299-314`), but the
/// rewrite lands on a *copy*, so the active-file cache's parsed-word list
/// still holds the tokenizer's split of that text. It does not matter here:
/// hover and definition read the cache's *matches*, which carry the rewritten
/// range, so a value containing a separator answers across its whole length.
/// (The parsed-word list is only read by the dev-mode debug hover, which is
/// not ported.)
#[test]
fn a_pack_value_with_a_separator_answers_across_its_whole_length() {
    let fixture = Fixture::build();
    fixture.write("data/interface.pack", "0=chatbox:msg\n");
    fixture.write("data/chatbox.if", "[msg]\ntype=text\n");
    let world = fixture.scanned("data/interface.pack");
    let uri = fixture.url("data/interface.pack");

    // Every column of `chatbox:msg` — the separator included — is the same
    // COMPONENT, named by the pack id the line's key gave it.
    for character in 2..=12 {
        let hover = hover::hover(&world, &uri, Position { line: 0, character })
            .unwrap_or_else(|| panic!("no hover at column {character}"));
        assert_eq!(
            markdown(&hover),
            "**COMPONENT**\u{2002}msg [0]\
             \n\n---\
             \n\n*A component of the **chatbox** interface*"
        );
    }
    // The key half of the line is not a value and answers nothing.
    assert!(hover::hover(
        &world,
        &uri,
        Position {
            line: 0,
            character: 0
        }
    )
    .is_none());

    let location = definition_at(
        &world,
        &uri,
        Position {
            line: 0,
            character: 11,
        },
    )
    .expect("the component is declared in chatbox.if");
    assert_eq!(location.uri, fixture.url("data/chatbox.if"));
    assert_eq!(location.range.start.line, 0);
}
