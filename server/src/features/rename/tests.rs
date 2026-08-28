//! Rename, file renames and `willRenameFiles` — V§8.
//!
//! Every test drives the three phases the handler drives: plan under the
//! world's read guard, resolve (which reads files and converts to UTF-16) with
//! the guard gone, and commit against the caches.

use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, Position, PrepareRenameResponse, Range,
    ResourceOp, TextEdit, Url, WorkspaceEdit,
};

use super::{commit, plan, plan_file_rename, prepare_rename, RenameCommit};
use crate::features::diagnostics::Diagnostics;
use crate::scan::{self, World};
use crate::types::MatchTypeId;

// --------------------------------------------------------------------------
// fixture
// --------------------------------------------------------------------------

const ENGINE_RS2: &str = "\
[command,inv_add](inv $inv, obj $obj, int $count)(int)
[command,mes](string $text)
[command,sound_synth](synth $synth, int $loops, int $delay)
[command,if_openmainmodal](interface $if)
[command,if_setcolour](component $com, int $colour)
[command,test_model](model $model)
";
const SCRIPT_PACK: &str = "\
0=inv_add
1=mes
2=sound_synth
3=if_openmainmodal
4=if_setcolour
5=test_model
";

/// `cert_bones` is the OBJ reference whose `cert_` prefix must survive a
/// rename (`matchingEngine.ts:187-193` strips it, `renameProvider.ts:184-198`
/// puts it back by never touching it).
const A_RS2: &str = "\
[proc,a_proc](int $count)(int)
inv_add(bank, cert_bones, $count);
return($count);
";

const B_RS2: &str = "\
[proc,b_proc](int $n)(int)
sound_synth(fanfare, 1, 0);
test_model(willow_a);
if_openmainmodal(bank_if);
if_setcolour(bank_if:title, 1);
return(~a_proc($n));
";

const BONES_OBJ: &str = "\
[bones]
name=Bones
";
const OBJ_PACK: &str = "0=bones\n";
const INV_PACK: &str = "0=bank\n";
const BANK_INV: &str = "\
[bank]
scope=perplayer
";

const BANK_IF: &str = "\
[title]
type=text
[items]
type=graphic
";
const INTERFACE_PACK: &str = "0=bank_if:title\n1=bank_if:items\n";

const WILLOW_LOC: &str = "\
[willow_tree]
name=Willow tree
model=willow_a
";
const LOC_PACK: &str = "0=willow_tree\n";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn build() -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-rename-")
                .tempdir()
                .expect("tempdir"),
        };
        fixture.write("engine.rs2", ENGINE_RS2);
        fixture.write("script.pack", SCRIPT_PACK);
        fixture.write("scripts/a.rs2", A_RS2);
        fixture.write("scripts/b.rs2", B_RS2);
        fixture.write("data/bones.obj", BONES_OBJ);
        fixture.write("data/obj.pack", OBJ_PACK);
        fixture.write("data/bank.inv", BANK_INV);
        fixture.write("data/inv.pack", INV_PACK);
        fixture.write("data/bank_if.if", BANK_IF);
        fixture.write("data/interface.pack", INTERFACE_PACK);
        fixture.write("data/willow_tree.loc", WILLOW_LOC);
        fixture.write("data/loc.pack", LOC_PACK);
        fixture.write("data/fanfare.synth", "");
        fixture.write("models/willow_a.ob2", "");
        fixture.write("models/willow_b.ob2", "");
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

    /// A scanned world with `rel` opened, exactly as `did_open` opens it.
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

/// The LSP (UTF-16) position of the first occurrence of `needle` on `line`.
fn pos_of(text: &str, line: u32, needle: &str) -> Position {
    let line_text = text.lines().nth(line as usize).expect("line exists");
    let byte = line_text.find(needle).expect("needle on that line");
    Position {
        line,
        character: line_text[..byte].encode_utf16().count() as u32,
    }
}

/// Both phases of the handler: plan under the guard, resolve outside it.
fn rename_at(
    world: &World,
    uri: &Url,
    position: Position,
    new_name: &str,
) -> Result<WorkspaceEdit, String> {
    plan(world, uri, position, new_name)?
        .resolve()
        .map(|(edit, _)| edit)
}

fn rename_with_commit(
    world: &World,
    uri: &Url,
    position: Position,
    new_name: &str,
) -> Result<(WorkspaceEdit, RenameCommit), String> {
    plan(world, uri, position, new_name)?.resolve()
}

fn operations(edit: &WorkspaceEdit) -> Vec<DocumentChangeOperation> {
    match edit.document_changes.clone() {
        Some(DocumentChanges::Operations(ops)) => ops,
        Some(DocumentChanges::Edits(edits)) => {
            edits.into_iter().map(DocumentChangeOperation::Edit).collect()
        }
        None => panic!("a rename must answer with documentChanges, not the legacy changes map"),
    }
}

/// Every text edit for one file, in the order the server emitted them.
fn edits_for(edit: &WorkspaceEdit, uri: &Url) -> Vec<TextEdit> {
    operations(edit)
        .into_iter()
        .filter_map(|op| match op {
            DocumentChangeOperation::Edit(edit) if edit.text_document.uri == *uri => Some(edit),
            _ => None,
        })
        .flat_map(|edit| {
            edit.edits.into_iter().map(|edit| match edit {
                OneOf::Left(edit) => edit,
                OneOf::Right(annotated) => annotated.text_edit,
            })
        })
        .collect()
}

/// Every file URI the edit carries text edits for.
fn edited_files(edit: &WorkspaceEdit) -> Vec<Url> {
    operations(edit)
        .into_iter()
        .filter_map(|op| match op {
            DocumentChangeOperation::Edit(edit) => Some(edit.text_document.uri),
            _ => None,
        })
        .collect()
}

/// Every `RenameFile` resource operation, in emitted order.
fn file_renames(edit: &WorkspaceEdit) -> Vec<(Url, Url)> {
    operations(edit)
        .into_iter()
        .filter_map(|op| match op {
            DocumentChangeOperation::Op(ResourceOp::Rename(rename)) => {
                Some((rename.old_uri, rename.new_uri))
            }
            _ => None,
        })
        .collect()
}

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
// prepareRename — renameProvider.ts:14-32
// --------------------------------------------------------------------------

#[test]
fn prepare_rename_answers_with_the_word_range_and_the_normalized_word() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let response = prepare_rename(&world, &uri, pos_of(B_RS2, 5, "a_proc"))
        .expect("a proc reference is renameable");
    let line = B_RS2.lines().nth(5).expect("line");
    let start = line.find("a_proc").expect("needle") as u32;
    assert_eq!(
        response,
        PrepareRenameResponse::RangeWithPlaceholder {
            range: range(5, start, start + "a_proc".len() as u32),
            placeholder: "a_proc".to_string(),
        }
    );
}

/// The range is the *normalized* word's, so the `cert_` the matcher stripped
/// stays outside it and survives the rename.
#[test]
fn prepare_rename_excludes_the_stripped_cert_prefix() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let uri = fixture.url("scripts/a.rs2");

    // The cursor is inside the *stripped* word: the cached match covers
    // `bones`, not `cert_bones`, so a cursor on the prefix finds nothing —
    // exactly as `findMatchInRange` behaves in the reference.
    let response = prepare_rename(&world, &uri, pos_of(A_RS2, 1, "bones"))
        .expect("an obj reference is renameable");
    let line = A_RS2.lines().nth(1).expect("line");
    let start = line.find("bones").expect("needle") as u32;
    assert_eq!(
        response,
        PrepareRenameResponse::RangeWithPlaceholder {
            range: range(1, start, start + "bones".len() as u32),
            placeholder: "bones".to_string(),
        }
    );
}

#[test]
fn prepare_rename_refuses_a_command() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let uri = fixture.url("scripts/a.rs2");

    assert_eq!(
        prepare_rename(&world, &uri, pos_of(A_RS2, 1, "inv_add")),
        Err("COMMAND renaming not supported".to_string())
    );
}

#[test]
fn prepare_rename_refuses_a_position_with_no_match() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let uri = fixture.url("scripts/a.rs2");

    // Past the end of the line, where neither the position nor the column to
    // its left carries a match.
    assert_eq!(
        prepare_rename(
            &world,
            &uri,
            Position {
                line: 2,
                character: 60
            }
        ),
        Err("Cannot rename".to_string())
    );
}

/// A noop match type is refused by its own id, not by "Cannot rename" — the
/// `matchType.noop` half of `:23`.
#[test]
fn prepare_rename_refuses_a_keyword() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let uri = fixture.url("scripts/a.rs2");

    assert_eq!(
        prepare_rename(&world, &uri, pos_of(A_RS2, 2, "return")),
        Err("KEYWORD renaming not supported".to_string())
    );
}

/// `isAdvancedFeaturesEnabled` — with no `script.pack` the workspace is not a
/// project as far as `.rs2` is concerned, and the message says so.
#[test]
fn prepare_rename_refuses_a_file_outside_a_project() {
    let fixture = Fixture::build();
    std::fs::remove_file(fixture.path("script.pack")).expect("remove the pack");
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    assert_eq!(
        prepare_rename(&world, &uri, pos_of(B_RS2, 5, "a_proc")),
        Err("Cannot rename outside of a project".to_string())
    );
}

// --------------------------------------------------------------------------
// provideRenameEdits — renameProvider.ts:34-68
// --------------------------------------------------------------------------

#[test]
fn renaming_a_proc_edits_its_declaration_and_every_reference() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let edit = rename_at(&world, &uri, pos_of(B_RS2, 5, "a_proc"), "c_proc")
        .expect("a proc is renameable");

    // The declaration, in the file the request did not come from.
    let a_line = A_RS2.lines().next().expect("line");
    let a_start = a_line.find("a_proc").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &fixture.url("scripts/a.rs2")),
        vec![TextEdit {
            range: range(0, a_start, a_start + "a_proc".len() as u32),
            new_text: "c_proc".to_string(),
        }]
    );

    // The reference the request stood on.
    let b_line = B_RS2.lines().nth(5).expect("line");
    let b_start = b_line.find("a_proc").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &uri),
        vec![TextEdit {
            range: range(5, b_start, b_start + "a_proc".len() as u32),
            new_text: "c_proc".to_string(),
        }]
    );

    assert_eq!(
        edited_files(&edit),
        vec![fixture.url("scripts/a.rs2"), fixture.url("scripts/b.rs2")],
        "no other file is touched, and the order is deterministic"
    );
    assert!(
        file_renames(&edit).is_empty(),
        "PROC has no backing file to rename"
    );
}

#[test]
fn renaming_an_obj_leaves_the_cert_prefix_alone() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let uri = fixture.url("scripts/a.rs2");

    let edit = rename_at(&world, &uri, pos_of(A_RS2, 1, "bones"), "skull")
        .expect("an obj is renameable");

    let line = A_RS2.lines().nth(1).expect("line");
    let start = line.find("bones").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &uri),
        vec![TextEdit {
            range: range(1, start, start + "bones".len() as u32),
            new_text: "skull".to_string(),
        }],
        "only the base name is replaced; `cert_` is outside the edit"
    );

    // The declaration in the config file, and the pack entry that names it.
    assert_eq!(
        edits_for(&edit, &fixture.url("data/bones.obj")),
        vec![TextEdit {
            range: range(0, 1, 6),
            new_text: "skull".to_string(),
        }]
    );
    assert_eq!(
        edits_for(&edit, &fixture.url("data/obj.pack")),
        vec![TextEdit {
            range: range(0, 2, 7),
            new_text: "skull".to_string(),
        }]
    );
}

#[test]
fn renaming_onto_an_existing_name_is_refused() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    assert_eq!(
        rename_at(&world, &uri, pos_of(B_RS2, 5, "a_proc"), "b_proc"),
        Err("Target name already exists.".to_string())
    );
}

/// A rename whose target file already exists is refused before any edit is
/// handed to the client — `assertFileDoesNotExist` (`:212-219`).
#[test]
fn renaming_onto_an_existing_file_is_refused() {
    let fixture = Fixture::build();
    fixture.write("data/victory.synth", "");
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    assert_eq!(
        rename_at(&world, &uri, pos_of(B_RS2, 1, "fanfare"), "victory"),
        Err("Target name already exists.".to_string())
    );
}

// --------------------------------------------------------------------------
// file renames — renameProvider.ts:221-252
// --------------------------------------------------------------------------

#[test]
fn renaming_a_synth_renames_its_file_and_its_references() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let edit = rename_at(&world, &uri, pos_of(B_RS2, 1, "fanfare"), "victory")
        .expect("a synth is renameable");

    let line = B_RS2.lines().nth(1).expect("line");
    let start = line.find("fanfare").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &uri),
        vec![TextEdit {
            range: range(1, start, start + "fanfare".len() as u32),
            new_text: "victory".to_string(),
        }]
    );
    assert_eq!(
        file_renames(&edit),
        vec![(
            fixture.url("data/fanfare.synth"),
            fixture.url("data/victory.synth")
        )],
        "the backing .synth file is renamed by a resource operation (Z§B)"
    );
}

/// MODEL globs every shape variant, and every reference keeps the `_x` suffix
/// the matcher stripped (`:154-182, :228-232`).
#[test]
fn renaming_a_model_renames_every_shape_file_and_re_appends_each_suffix() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let edit =
        rename_at(&world, &uri, pos_of(B_RS2, 2, "willow_a"), "oak").expect("a model is renameable");

    let line = B_RS2.lines().nth(2).expect("line");
    let start = line.find("willow_a").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &uri),
        vec![TextEdit {
            range: range(2, start, start + "willow_a".len() as u32),
            new_text: "oak_a".to_string(),
        }],
        "the shape suffix is re-appended to the new name"
    );
    assert_eq!(
        edits_for(&edit, &fixture.url("data/willow_tree.loc")),
        vec![TextEdit {
            range: range(2, 6, 14),
            new_text: "oak_a".to_string(),
        }]
    );
    assert_eq!(
        file_renames(&edit),
        vec![
            (
                fixture.url("models/willow_a.ob2"),
                fixture.url("models/oak_a.ob2")
            ),
            (
                fixture.url("models/willow_b.ob2"),
                fixture.url("models/oak_b.ob2")
            ),
        ],
        "every shape file is renamed, not just the one the reference named"
    );
}

/// A COMPONENT is cached under `"{interface}:{component}"`, but every range
/// the cache stores for it covers the bare name alone.
///
/// Not because of the tokenizer — `bank_if:title` stays a single word. It is
/// the reference site that is offset past the colon when the identifier is
/// cached (`identifierFactory.ts:17-19`, `matching/factory.rs:54-62`), so even
/// a script's qualified reference contributes only its `title` half.
/// `adjustNewName` stripping the new name back to its bare form (`:193-196`)
/// is therefore exactly right, and the interface prefix is left to
/// `addComponentInterfacePrefixRename`.
#[test]
fn renaming_a_component_replaces_the_bare_name_everywhere() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let (edit, book) = rename_with_commit(&world, &uri, pos_of(B_RS2, 4, "title"), "bank_if:header")
        .expect("a component is renameable");

    let line = B_RS2.lines().nth(4).expect("line");
    let start = line.find("title").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &uri),
        vec![TextEdit {
            range: range(4, start, start + "title".len() as u32),
            new_text: "header".to_string(),
        }],
        "the qualified name the client sent is stripped back to the bare one"
    );
    assert_eq!(
        edits_for(&edit, &fixture.url("data/bank_if.if")),
        vec![TextEdit {
            range: range(0, 1, 6),
            new_text: "header".to_string(),
        }],
    );
    assert_eq!(
        edits_for(&edit, &fixture.url("data/interface.pack")),
        vec![TextEdit {
            range: range(0, 10, 15),
            new_text: "header".to_string(),
        }]
    );

    // The cache is re-keyed under the *qualified* name — the correction to
    // `registerIdentifierRename`, which would have filed it under the bare
    // `header` that no rebuild could ever produce.
    commit(&mut world, book);
    assert!(world
        .caches
        .identifiers
        .get("header", MatchTypeId::Component)
        .is_none());
    assert!(world
        .caches
        .identifiers
        .get("bank_if:header", MatchTypeId::Component)
        .is_some());
}

/// The INTERFACE flow: the `.if` file, the interface's own references, and the
/// `oldName:` prefix of every component reference outside a `.if` file.
///
/// **Deviation from the reference**, which renames the `.if` file directly
/// through `workspace.fs.rename` (`:333-349`): an LSP server has no filesystem
/// of its own, so the rename becomes a resource operation inside the edit.
#[test]
fn renaming_an_interface_renames_its_file_and_rewrites_component_prefixes() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let edit = rename_at(&world, &uri, pos_of(B_RS2, 3, "bank_if"), "vault_if")
        .expect("an interface is renameable");

    let interface_line = B_RS2.lines().nth(3).expect("line");
    let interface_start = interface_line.find("bank_if").expect("needle") as u32;
    let component_line = B_RS2.lines().nth(4).expect("line");
    let component_start = component_line.find("bank_if:").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &uri),
        vec![
            TextEdit {
                range: range(
                    3,
                    interface_start,
                    interface_start + "bank_if".len() as u32
                ),
                new_text: "vault_if".to_string(),
            },
            TextEdit {
                range: range(
                    4,
                    component_start,
                    component_start + "bank_if:".len() as u32
                ),
                new_text: "vault_if:".to_string(),
            },
        ]
    );
    assert_eq!(
        file_renames(&edit),
        vec![(
            fixture.url("data/bank_if.if"),
            fixture.url("data/vault_if.if")
        )]
    );
}

/// Zed applies `documentChanges` strictly in order and opens each edited file
/// by the URI the edit names (`lsp_store.rs:3513-3700`), so an edit addressed
/// to a file that a preceding operation has already moved would fail. Text
/// edits therefore always precede the resource operations.
#[test]
fn text_edits_precede_every_resource_operation() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let edit = rename_at(&world, &uri, pos_of(B_RS2, 3, "bank_if"), "vault_if")
        .expect("an interface is renameable");

    let kinds: Vec<bool> = operations(&edit)
        .iter()
        .map(|op| matches!(op, DocumentChangeOperation::Edit(_)))
        .collect();
    let first_op = kinds.iter().position(|is_edit| !is_edit);
    assert_eq!(first_op, Some(kinds.len() - 1), "{kinds:?}");
    assert!(
        kinds[..kinds.len() - 1].iter().all(|is_edit| *is_edit),
        "every text edit must come before the rename operation: {kinds:?}"
    );
}

// --------------------------------------------------------------------------
// willRenameFiles — eventHandlers.ts:188-204, commands.ts:106-137
// --------------------------------------------------------------------------

#[test]
fn will_rename_files_rewrites_synth_references() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");

    let plan = plan_file_rename(
        &world,
        &fixture.path("data/fanfare.synth"),
        &fixture.path("data/victory.synth"),
    )
    .expect("no collision")
    .expect("a same-directory .synth rename is handled");
    let (edit, _) = plan.resolve().expect("resolves");

    let line = B_RS2.lines().nth(1).expect("line");
    let start = line.find("fanfare").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &fixture.url("scripts/b.rs2")),
        vec![TextEdit {
            range: range(1, start, start + "fanfare".len() as u32),
            new_text: "victory".to_string(),
        }]
    );
    assert!(
        file_renames(&edit).is_empty(),
        "the client is already renaming the file; the server only rewrites references"
    );
}

/// `normalizeModelName` — a shape file's rename renames the shared base.
#[test]
fn will_rename_files_normalizes_a_model_shape_name() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");

    let plan = plan_file_rename(
        &world,
        &fixture.path("models/willow_a.ob2"),
        &fixture.path("models/oak_a.ob2"),
    )
    .expect("no collision")
    .expect("a same-directory .ob2 rename is handled");
    let (edit, _) = plan.resolve().expect("resolves");

    let line = B_RS2.lines().nth(2).expect("line");
    let start = line.find("willow_a").expect("needle") as u32;
    assert_eq!(
        edits_for(&edit, &fixture.url("scripts/b.rs2")),
        vec![TextEdit {
            range: range(2, start, start + "willow_a".len() as u32),
            new_text: "oak_a".to_string(),
        }]
    );
}

#[test]
fn will_rename_files_ignores_a_move_to_another_directory() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");

    let plan = plan_file_rename(
        &world,
        &fixture.path("data/fanfare.synth"),
        &fixture.path("scripts/fanfare.synth"),
    )
    .expect("no collision");
    assert!(
        plan.is_none(),
        "`dirname(old) !== dirname(new)` is skipped (eventHandlers.ts:193-195)"
    );
}

#[test]
fn will_rename_files_ignores_an_unrelated_suffix() {
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/b.rs2");

    assert!(plan_file_rename(
        &world,
        &fixture.path("scripts/a.rs2"),
        &fixture.path("scripts/z.rs2"),
    )
    .expect("no collision")
    .is_none());
}

// --------------------------------------------------------------------------
// the cache fast path — renameTracking.ts + identifierCache.ts:254-352
// --------------------------------------------------------------------------

/// `applyRenameFastPath` — the identifier is re-keyed and every reference on
/// an edited line has its offsets fixed, so the caches are correct before the
/// client's `didChange` arrives.
#[test]
fn committing_re_keys_the_identifier_and_fixes_reference_offsets() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");

    let (_, book) = rename_with_commit(&world, &uri, pos_of(B_RS2, 5, "a_proc"), "a_longer_proc")
        .expect("a proc is renameable");
    commit(&mut world, book);

    let identifiers = &world.caches.identifiers;
    assert!(
        identifiers.get("a_proc", MatchTypeId::Proc).is_none(),
        "the old key is gone"
    );
    let renamed = identifiers
        .get("a_longer_proc", MatchTypeId::Proc)
        .expect("the identifier moved to its new key");

    // The reference in b.rs2 grew by seven characters, and so did its range.
    let line = B_RS2.lines().nth(5).expect("line");
    let start = line.find("a_proc").expect("needle") as u32;
    let refs = renamed
        .references
        .get(&fixture.path("scripts/b.rs2"))
        .expect("the reference file is still keyed by its path");
    assert_eq!(
        refs.iter().copied().collect::<Vec<_>>(),
        vec![(5, start, start + "a_longer_proc".len() as u32 - 1)]
    );

    // The declaration is at the start of its line, so its own range grew too.
    let (decl_path, decl_range) = renamed.declaration.clone().expect("declaration");
    assert_eq!(decl_path, fixture.path("scripts/a.rs2"));
    assert_eq!(decl_range, (0, 6, 6 + "a_longer_proc".len() as u32 - 1));
}

/// The 15-second window — `renameTracking.ts:85-123`. Between the client
/// applying the first of a rename's edits and the last, the workspace really
/// does hold a half-renamed identifier; those diagnostics are held back rather
/// than flashed, and go out once the last edited file has been rebuilt.
#[test]
fn a_renames_diagnostics_are_held_until_its_files_come_back() {
    let fixture = Fixture::build();
    let mut world = World::new();
    world.roots = vec![fixture.root().to_path_buf()];
    let store = Diagnostics::install(&mut world);
    scan::full_scan(fixture.root(), &mut world);
    fixture.open(&mut world, "scripts/b.rs2");

    let a = fixture.path("scripts/a.rs2");
    let b = fixture.path("scripts/b.rs2");
    assert!(
        store.published_for(&b).is_empty(),
        "the fixture starts clean"
    );

    let (_, book) = rename_with_commit(
        &world,
        &fixture.url("scripts/b.rs2"),
        pos_of(B_RS2, 5, "a_proc"),
        "c_proc",
    )
    .expect("a proc is renameable");
    commit(&mut world, book);

    // The client has not applied anything yet, so b.rs2 still says `a_proc`
    // while the cache has moved on. Its rebuild would warn — and does not.
    scan::rebuild_file(&b, &mut world);
    assert!(
        store.published_for(&b).is_empty(),
        "the warning is held while the rename is still in flight"
    );

    // The last of the edited files comes back rebuilt: the window closes and
    // everything it held is published.
    fixture.write("scripts/a.rs2", &A_RS2.replace("a_proc", "c_proc"));
    scan::rebuild_file(&a, &mut world);
    let published = store.published_for(&b);
    assert_eq!(published.len(), 1, "{published:?}");
    assert_eq!(published[0].message, "Unknown proc: a_proc");
}

// --------------------------------------------------------------------------
// the debounce window — renameProvider.ts:71-86
// --------------------------------------------------------------------------

/// `didChange` stores the new text at once but leaves the rebuild 150ms out,
/// so a rename arriving inside that window reads an active-file cache built
/// from the *previous* text while the client's position means the *current*
/// one. The identifier is simply not where the cache says, and the lookup
/// fails — which is why `getRenameItem` (`:71-74`) retries after a rebuild,
/// and why `Backend::flush_pending_rebuild` exists.
#[test]
fn a_stale_active_file_cache_loses_the_moved_identifier_until_it_is_rebuilt() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned("scripts/b.rs2");
    let uri = fixture.url("scripts/b.rs2");
    let path = fixture.path("scripts/b.rs2");

    // What `did_change` does, minus the debounced rebuild: a new first line
    // pushes every match in the file down one.
    let edited = format!("// a new first line\n{B_RS2}");
    world.docs.change(&uri, edited.clone(), 2);
    scan::set_active_document(&path, &mut world);

    let moved = pos_of(&edited, 6, "a_proc");
    assert_eq!(
        prepare_rename(&world, &uri, moved),
        Err("Cannot rename".to_string()),
        "the cache still describes the pre-edit text"
    );

    // Flushing the rebuild — what the handler does before answering — is what
    // makes the same request work.
    scan::rebuild_file(&path, &mut world);
    let response = prepare_rename(&world, &uri, moved).expect("the rebuilt cache finds it");
    let line = edited.lines().nth(6).expect("line");
    let start = line.find("a_proc").expect("needle") as u32;
    assert_eq!(
        response,
        PrepareRenameResponse::RangeWithPlaceholder {
            range: range(6, start, start + "a_proc".len() as u32),
            placeholder: "a_proc".to_string(),
        }
    );
}
