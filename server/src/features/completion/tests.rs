//! Completion — `src/provider/completion/*.ts`.
//!
//! The fixture is shared with [`crate::features::signature::tests`]: both
//! features answer the same question ("what is the user typing right now?")
//! and need the same indexed workspace, so it is built once here.

use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{CompletionItem, CompletionItemKind, Position, Range, TextEdit, Url};

use super::{completion, Trigger};
use crate::scan::{self, World};

// --------------------------------------------------------------------------
// fixture
// --------------------------------------------------------------------------

pub(crate) const ENGINE_RS2: &str = "\
[command,inv_add](inv $inv, obj $obj, int $count)(int)
[command,noop_cmd]()
[command,mes](string $text)
";
pub(crate) const SCRIPT_PACK: &str = "0=inv_add\n1=noop_cmd\n2=mes\n";

pub(crate) const A_RS2: &str = "\
[proc,do_thing](int $count)(int)
return($count);
";
pub(crate) const B_RS2: &str = "\
[proc,b_proc]()
~do_thing(1);
";

pub(crate) const BONES_OBJ: &str = "[bones]\nname=Bones\n";
pub(crate) const OBJ_PACK: &str = "0=bones\n";
pub(crate) const GOBLIN_NPC: &str = "\
[goblin]
name=Goblin
attackanim=human_punch
";
pub(crate) const NPC_PACK: &str = "0=goblin\n";
pub(crate) const BANK_INV: &str = "[bank]\nstock1=bones,1,0\n";
pub(crate) const INV_PACK: &str = "0=bank\n";
pub(crate) const DEFS_CONSTANT: &str = "^max_hp = 99\n";
pub(crate) const QUEST_VARP: &str = "[quest_points]\ntype=int\nscope=perm\n";
pub(crate) const VARP_PACK: &str = "0=quest_points\n";

pub(crate) struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn build() -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-completion-")
                .tempdir()
                .expect("tempdir"),
        };
        fixture.write("engine.rs2", ENGINE_RS2);
        fixture.write("script.pack", SCRIPT_PACK);
        fixture.write("scripts/a.rs2", A_RS2);
        fixture.write("scripts/b.rs2", B_RS2);
        fixture.write("data/bones.obj", BONES_OBJ);
        fixture.write("data/obj.pack", OBJ_PACK);
        fixture.write("data/goblin.npc", GOBLIN_NPC);
        fixture.write("data/npc.pack", NPC_PACK);
        fixture.write("data/bank.inv", BANK_INV);
        fixture.write("data/inv.pack", INV_PACK);
        fixture.write("defs.constant", DEFS_CONSTANT);
        fixture.write("data/quest_points.varp", QUEST_VARP);
        fixture.write("data/varp.pack", VARP_PACK);
        fixture
    }

    pub(crate) fn root(&self) -> &Path {
        self.dir.path()
    }

    pub(crate) fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    pub(crate) fn url(&self, rel: &str) -> Url {
        Url::from_file_path(self.path(rel)).expect("absolute fixture path")
    }

    pub(crate) fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().expect("fixture parent")).expect("mkdir");
        std::fs::write(&path, text).expect("write fixture file");
        path
    }

    /// A scanned world in which `rel` holds `text` and is the open, active
    /// document — exactly the state a `didOpen` leaves behind.
    pub(crate) fn typing(&self, rel: &str, text: &str) -> World {
        self.write(rel, text);
        let mut world = World::new();
        world.roots = vec![self.root().to_path_buf()];
        scan::full_scan(self.root(), &mut world);
        world.docs.open(self.url(rel), text.to_string(), 1);
        scan::open_document(&self.path(rel), &mut world);
        world
    }
}

/// The LSP position after `needle` on `line` — where the cursor sits once the
/// user has typed it. Computed in UTF-16, the way a client computes it.
pub(crate) fn after(text: &str, line: u32, needle: &str) -> Position {
    let line_text = text.lines().nth(line as usize).expect("line exists");
    let byte = line_text.find(needle).expect("needle on that line") + needle.len();
    Position {
        line,
        character: line_text[..byte].encode_utf16().count() as u32,
    }
}

fn labels(items: &[CompletionItem]) -> Vec<String> {
    items.iter().map(|item| item.label.clone()).collect()
}

fn item<'a>(items: &'a [CompletionItem], label: &str) -> &'a CompletionItem {
    items
        .iter()
        .find(|item| item.label == label)
        .unwrap_or_else(|| panic!("no completion item {label:?} among {:?}", labels(items)))
}

fn description(item: &CompletionItem) -> String {
    item.label_details
        .as_ref()
        .and_then(|details| details.description.clone())
        .unwrap_or_else(|| panic!("item {:?} has no label description", item.label))
}

fn delete(line: u32, start: u32, end: u32) -> TextEdit {
    TextEdit {
        range: Range {
            start: Position {
                line,
                character: start,
            },
            end: Position {
                line,
                character: end,
            },
        },
        new_text: String::new(),
    }
}

// --------------------------------------------------------------------------
// runescript — V§6.1
// --------------------------------------------------------------------------

#[test]
fn tilde_offers_every_proc() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n~\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "~"),
        Trigger::Character('~'),
    );

    let labels = labels(&items);
    assert!(
        labels.contains(&"do_thing".to_string()) && labels.contains(&"b_proc".to_string()),
        "`~` must offer the PROC trie: {labels:?}"
    );
    let do_thing = item(&items, "do_thing");
    assert_eq!(do_thing.kind, Some(CompletionItemKind::FUNCTION));
    assert_eq!(description(do_thing), "proc");
    assert!(
        do_thing.additional_text_edits.is_none(),
        "a prefix trigger deletes nothing: {:?}",
        do_thing.additional_text_edits
    );
}

#[test]
fn caret_offers_constants_and_percent_offers_global_vars() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n^\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "^"),
        Trigger::Character('^'),
    );
    assert!(
        labels(&items).contains(&"max_hp".to_string()),
        "`^` must offer the CONSTANT trie: {:?}",
        labels(&items)
    );
    assert_eq!(
        item(&items, "max_hp").kind,
        Some(CompletionItemKind::CONSTANT)
    );
    assert_eq!(description(item(&items, "max_hp")), "constant");

    let text = "[proc,typing]()\n%\n";
    let world = fixture.typing("scripts/typing.rs2", text);
    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "%"),
        Trigger::Character('%'),
    );
    let var = item(&items, "quest_points");
    assert_eq!(var.kind, Some(CompletionItemKind::VARIABLE));
    assert_eq!(
        description(var),
        "varp",
        "a global variable is described by its own file type (`completetionCommon.ts:85`)"
    );
}

#[test]
fn dollar_offers_the_local_variables_in_scope() {
    let fixture = Fixture::build();
    let text = "[proc,typing](int $count)\n$\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "$"),
        Trigger::Character('$'),
    );

    let count = item(&items, "count");
    assert_eq!(count.kind, Some(CompletionItemKind::VARIABLE));
    assert_eq!(
        description(count),
        "parameter (int)",
        "a trigger parameter is described as one (`activeFileCache.ts:443-458`)"
    );
}

#[test]
fn bracket_at_line_start_offers_trigger_names() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\nmes(\"hi\");\n[\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 2, "["),
        Trigger::Character('['),
    );

    let labels = labels(&items);
    for expected in ["proc", "command", "opheld1"] {
        assert!(
            labels.contains(&expected.to_string()),
            "`[` in an rs2 file must offer every trigger name, missing {expected}: {labels:?}"
        );
    }
    assert_eq!(item(&items, "proc").kind, Some(CompletionItemKind::TEXT));
    assert_eq!(description(item(&items, "proc")), "trigger");
}

#[test]
fn a_space_completes_only_after_a_comma() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\ninv_add(inv_bank, );\n~do_thing( );\n";
    let world = fixture.typing("scripts/typing.rs2", text);
    let uri = fixture.url("scripts/typing.rs2");

    // After `, ` the parameter's own type is completed — the trigger index
    // walks back over the spaces to the comma.
    let items = completion(
        &world,
        &uri,
        after(text, 1, "inv_bank, "),
        Trigger::Character(' '),
    );
    assert!(
        labels(&items).contains(&"bones".to_string()),
        "`inv_add`'s second parameter is an obj: {:?}",
        labels(&items)
    );

    // A space anywhere else completes nothing (`runescriptCompletionProvider.ts:18-25`).
    let items = completion(
        &world,
        &uri,
        after(text, 2, "~do_thing( "),
        Trigger::Character(' '),
    );
    assert!(
        items.is_empty(),
        "a space that does not follow a comma must complete nothing: {:?}",
        labels(&items)
    );
}

#[test]
fn a_backtick_offers_the_type_selector() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n`\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "`"),
        Trigger::Character('`'),
    );

    let labels = labels(&items);
    assert!(
        labels.contains(&"OBJ>".to_string()) && labels.contains(&"COMMAND>".to_string()),
        "the selector offers one item per completion-cache trie: {labels:?}"
    );
    for excluded in ["PROC>", "CONSTANT>", "LOCAL_VAR>"] {
        assert!(
            !labels.contains(&excluded.to_string()),
            "auto-triggered types are excluded (`completetionCommon.ts:13-19`): {excluded}"
        );
    }
    let obj = item(&items, "OBJ>");
    assert_eq!(obj.kind, Some(CompletionItemKind::ENUM));
    assert_eq!(description(obj), "obj");
    assert_eq!(
        obj.additional_text_edits.as_deref(),
        Some([delete(1, 0, 1)].as_slice()),
        "the selector item deletes the backtick that triggered it"
    );
}

#[test]
fn a_double_backtick_searches_for_the_match_type_with_a_command_default() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n``\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "``"),
        Trigger::Character('`'),
    );

    let labels = labels(&items);
    assert!(
        labels.contains(&"inv_add".to_string()) && labels.contains(&"noop_cmd".to_string()),
        "```` `` ```` falls back to COMMAND: {labels:?}"
    );
    assert_eq!(
        item(&items, "inv_add").additional_text_edits.as_deref(),
        Some([delete(1, 0, 2)].as_slice()),
        "both backticks are deleted (`completetionCommon.ts:67`)"
    );
}

#[test]
fn a_type_selector_completes_by_type() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\nOBJ>\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "OBJ>"),
        Trigger::Character('>'),
    );

    assert!(
        labels(&items).contains(&"bones".to_string()),
        "`OBJ>` completes the OBJ trie: {:?}",
        labels(&items)
    );
    assert_eq!(
        item(&items, "bones").additional_text_edits.as_deref(),
        Some([delete(1, 0, 4)].as_slice()),
        "the `OBJ>` selector text is deleted"
    );
}

#[test]
fn an_unknown_type_selector_completes_nothing() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\nNONSENSE>\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "NONSENSE>"),
        Trigger::Character('>'),
    );
    assert!(items.is_empty(), "{:?}", labels(&items));
}

#[test]
fn an_invoked_request_takes_its_prefix_and_trigger_from_the_word_being_typed() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n~do_th\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "~do_th"),
        Trigger::Invoked,
    );
    assert!(
        labels(&items).contains(&"do_thing".to_string()),
        "the trigger index is the character before the word: {:?}",
        labels(&items)
    );
}

#[test]
fn a_client_that_sends_no_context_has_its_trigger_inferred() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n~\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let items = completion(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "~"),
        Trigger::Unknown,
    );
    assert!(
        labels(&items).contains(&"do_thing".to_string()),
        "`~` before the cursor is inferred as the trigger (Z§B): {:?}",
        labels(&items)
    );
}

#[test]
fn a_trigger_outside_the_family_set_is_ignored() {
    let fixture = Fixture::build();
    let world = fixture.typing("data/bank.inv", BANK_INV);

    // `~` is a runescript trigger, never a config one.
    let items = completion(
        &world,
        &fixture.url("data/bank.inv"),
        Position {
            line: 1,
            character: 7,
        },
        Trigger::Character('~'),
    );
    assert!(items.is_empty(), "{:?}", labels(&items));
}

// --------------------------------------------------------------------------
// config — V§6.2
// --------------------------------------------------------------------------

#[test]
fn a_config_line_start_offers_the_observed_config_keys() {
    let fixture = Fixture::build();
    let text = "[goblin]\nname=Goblin\nattackanim=human_punch\natt\n";
    let world = fixture.typing("data/goblin.npc", text);

    let items = completion(
        &world,
        &fixture.url("data/goblin.npc"),
        after(text, 3, "att"),
        Trigger::Invoked,
    );

    let labels = labels(&items);
    assert!(
        labels.contains(&"attackanim".to_string()) && labels.contains(&"name".to_string()),
        "the CONFIG_KEY default offers every key the scan observed: {labels:?}"
    );
    assert_eq!(
        item(&items, "attackanim").kind,
        Some(CompletionItemKind::TEXT)
    );
    assert_eq!(description(item(&items, "attackanim")), "config_key");
}

#[test]
fn a_config_value_is_completed_from_its_key_signature() {
    let fixture = Fixture::build();
    let text = "[bank]\nstock1=\n";
    let world = fixture.typing("data/bank.inv", text);

    let items = completion(
        &world,
        &fixture.url("data/bank.inv"),
        after(text, 1, "stock1="),
        Trigger::Character('='),
    );

    assert!(
        labels(&items).contains(&"bones".to_string()),
        "`stock1=` takes an obj first (`configKeys.ts:55`): {:?}",
        labels(&items)
    );
    assert_eq!(description(item(&items, "bones")), "obj");
}

#[test]
fn a_config_comma_completes_the_next_parameter() {
    let fixture = Fixture::build();
    let text = "[bank]\nstock1=bones,\n";
    let world = fixture.typing("data/bank.inv", text);

    let items = completion(
        &world,
        &fixture.url("data/bank.inv"),
        after(text, 1, "stock1=bones,"),
        Trigger::Character(','),
    );
    assert!(
        items.is_empty(),
        "`stock1`'s second parameter is an int, which has no trie: {:?}",
        labels(&items)
    );
}

/// The families do not partition the file kinds: `.constant`, `.pack`,
/// `.order`, `.opt` and `.jm2` are in neither, and the reference registers a
/// completion provider for neither (`core/providers.ts:60-65` — `*config`,
/// `interface` and `runescript` only). They must not fall through to the
/// config provider, which would offer the whole observed-key set.
#[test]
fn a_file_in_neither_family_completes_nothing() {
    let fixture = Fixture::build();

    let text = "^max_hp = 99\natt\n";
    let world = fixture.typing("defs.constant", text);
    let items = completion(
        &world,
        &fixture.url("defs.constant"),
        after(text, 1, "att"),
        Trigger::Invoked,
    );
    assert!(
        items.is_empty(),
        "a .constant file has no completion provider: {:?}",
        labels(&items)
    );

    let text = "0=inv_add\nno\n";
    let world = fixture.typing("script.pack", text);
    let items = completion(
        &world,
        &fixture.url("script.pack"),
        after(text, 1, "no"),
        Trigger::Invoked,
    );
    assert!(
        items.is_empty(),
        "a .pack file has no completion provider: {:?}",
        labels(&items)
    );
}

#[test]
fn a_document_the_client_never_opened_completes_nothing() {
    let fixture = Fixture::build();
    let mut world = World::new();
    world.roots = vec![fixture.root().to_path_buf()];
    scan::full_scan(fixture.root(), &mut world);

    let items = completion(
        &world,
        &fixture.url("scripts/b.rs2"),
        Position {
            line: 1,
            character: 1,
        },
        Trigger::Character('~'),
    );
    assert!(items.is_empty(), "{:?}", labels(&items));
}
