//! Matcher engine, identifier factory and operator inference tests.
//!
//! Every expectation was hand-traced through `src/matching/**`,
//! `src/resource/identifierFactory.ts` and `src/resource/postProcessors.ts`;
//! surprising behaviour is named as a quirk and cited.

use std::path::{Path, PathBuf};

use super::factory::build_from_declaration;
use super::*;
use crate::cache::{Caches, ProjectFiles};
use crate::filetype::FileKind;
use crate::tokenizer::{parse_file, ExceptionTrie, Mode, Trie};
use crate::types::{MatchTypeId, Type};

// --------------------------------------------------------------------------
// helpers
// --------------------------------------------------------------------------

/// One matched word, in the form the assertions read: match type, whether it
/// is a declaration, and the **normalized** word.
type Row = (MatchTypeId, bool, String);

fn rows(results: &[MatchResult]) -> Vec<Row> {
    results
        .iter()
        .map(|r| (r.context.match_type, r.context.declaration, r.word.clone()))
        .collect()
}

fn row(match_id: MatchTypeId, declaration: bool, word: &str) -> Row {
    (match_id, declaration, word.to_string())
}

#[derive(Default)]
struct World {
    caches: Caches,
    project: ProjectFiles,
    exceptions: ExceptionTrie,
}

impl World {
    fn new() -> World {
        World {
            caches: Caches::new(),
            project: ProjectFiles::new(),
            exceptions: Trie::new(),
        }
    }

    /// Tokenize and match one in-memory file, as `manager.ts:88-98` does.
    fn matched(&mut self, path: &str, source: &str) -> Vec<MatchResult> {
        self.matched_with(path, source, false)
    }

    fn declarations(&mut self, path: &str, source: &str) -> Vec<MatchResult> {
        self.matched_with(path, source, true)
    }

    fn matched_with(
        &mut self,
        path: &str,
        source: &str,
        declarations_only: bool,
    ) -> Vec<MatchResult> {
        let path = PathBuf::from(path);
        let kind = FileKind::from_path(&path).expect("test paths name a known file kind");
        let lines: Vec<String> = source.split('\n').map(str::to_string).collect();
        let (tokens, _) = parse_file(&lines, Mode::for_kind(kind), &self.exceptions);
        match_file(
            FileMatch {
                path: &path,
                lines: &lines,
                tokens: &tokens,
                declarations_only,
                engine: None,
            },
            &mut self.caches,
            &self.project,
        )
    }

    fn identifier(&self, name: &str, match_id: MatchTypeId) -> &crate::cache::Identifier {
        self.caches
            .identifiers
            .get(name, match_id)
            .unwrap_or_else(|| panic!("no {match_id} identifier named {name:?}"))
    }
}

// --------------------------------------------------------------------------
// runescript engine
// --------------------------------------------------------------------------

#[test]
fn proc_declaration_signature_and_call() {
    let mut world = World::new();
    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,do_thing](int $count)(int)\n~do_thing(5);",
    );

    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "do_thing"),
            row(MatchTypeId::TypeKw, false, "int"),
            row(MatchTypeId::LocalVar, true, "count"),
            row(MatchTypeId::TypeKw, false, "int"),
            row(MatchTypeId::Proc, false, "do_thing"),
            // `5` is claimed by regexWordMatcher (5000) long before
            // parametersMatcher (12000) ever sees it.
            row(MatchTypeId::Number, false, "5"),
        ]
    );

    let proc = world.identifier("do_thing", MatchTypeId::Proc);
    let signature = proc.signature.as_ref().expect("proc has a signature");
    assert_eq!(signature.params.len(), 1);
    assert_eq!(signature.params[0].type_name, "int");
    assert_eq!(signature.params[0].name, "$count");
    // `int` is not claimed by any match type, so its matchTypeId is SKIP.
    assert_eq!(signature.params[0].match_id, MatchTypeId::Skip);
    assert_eq!(signature.params_text, "int $count");
    assert_eq!(signature.returns_text, "int");
    assert_eq!(signature.returns, vec![MatchTypeId::Skip]);
    // procPostProcessor — postProcessors.ts:45-47.
    assert_eq!(proc.comparison_types, vec![Type::Int]);
    assert_eq!(proc.reference_count(), 2);
}

#[test]
fn trigger_lines_are_hoisted_so_scripts_resolve_before_their_declaration() {
    let mut world = World::new();
    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,first]\n~second;\n[proc,second]",
    );
    // Both trigger lines are matched before the body line, so `~second`
    // resolves (matchingEngine.ts:89-98).
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "first"),
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "second"),
            row(MatchTypeId::Proc, false, "second"),
        ]
    );
    assert!(world
        .identifier("second", MatchTypeId::Proc)
        .declaration
        .is_some());
}

#[test]
fn command_declaration_reference_and_the_no_parenthesis_bail() {
    let mut world = World::new();
    world.matched(
        "/w/engine.rs2",
        "// desc: Shows a message\n[command,mes](string $text)",
    );

    let command = world.identifier("mes", MatchTypeId::Command);
    assert_eq!(command.info.as_deref(), Some("Shows a message"));
    assert_eq!(
        command.signature.as_ref().unwrap().params_text,
        "string $text"
    );

    let results = world.matched("/w/scripts/use.rs2", "mes(\"hi\");");
    assert_eq!(
        rows(&results),
        vec![row(MatchTypeId::Command, false, "mes")]
    );

    // commandMatcher.ts:16-18 — a command with parameters and no `(` after it
    // is not a command reference at all.
    let results = world.matched("/w/scripts/use.rs2", "mes;");
    assert!(rows(&results).is_empty(), "{:?}", rows(&results));
}

#[test]
fn label_matcher_declines_colour_tags() {
    let mut world = World::new();
    let results = world.matched("/w/scripts/demo.rs2", "@my_label(1);\n@red@word;");
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Label, false, "my_label"),
            row(MatchTypeId::Number, false, "1"),
        ]
    );
    // `red` is declined by the `@xxx@` rule and `word` by the abutting-tag
    // rule (prevCharMatcher.ts:19-32); neither produces any other match.
}

#[test]
fn switch_case_values_take_the_switch_statement_type() {
    let mut world = World::new();
    world.matched("/w/obj/axes.obj", "[bronze_axe]\nname=Bronze axe");

    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo]\nswitch_obj ($obj)\n{\n    case bronze_axe :\n}",
    );
    let found: Vec<Row> = rows(&results)
        .into_iter()
        .filter(|(id, _, _)| *id == MatchTypeId::Obj)
        .collect();
    assert_eq!(found, vec![row(MatchTypeId::Obj, false, "bronze_axe")]);
}

#[test]
fn local_variables_are_scoped_to_their_block() {
    let mut world = World::new();
    world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo]\ndef_int $count = 1;\n$count = 2;",
    );
    let names = world.caches.active.local_var_names(
        Path::new("/w/scripts/demo.rs2"),
        2,
        &world.caches.identifiers,
    );
    assert_eq!(
        names,
        vec![("count".to_string(), "local variable (int)".to_string())]
    );
}

// --------------------------------------------------------------------------
// config engine
// --------------------------------------------------------------------------

#[test]
fn npc_config_line_values_resolve_through_the_config_key_table() {
    let mut world = World::new();
    world.matched("/w/param/attackrate.param", "[attackrate]\ntype=seq");
    let results = world.matched(
        "/w/npc/goblin.npc",
        "[goblin]\nattackanim=human_punch\ncategory=green_goblins\nparam=attackrate,human_punch\nhuntmode=cow_hunt",
    );

    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Npc, true, "goblin"),
            row(MatchTypeId::ConfigKey, false, "attackanim"),
            row(MatchTypeId::Seq, false, "human_punch"),
            row(MatchTypeId::ConfigKey, false, "category"),
            row(MatchTypeId::Category, false, "green_goblins"),
            row(MatchTypeId::ConfigKey, false, "param"),
            row(MatchTypeId::Param, false, "attackrate"),
            // The vararg tail is typed by the named param's own `type=`
            // (configMatcher.ts:69-91 + paramPostProcessor).
            row(MatchTypeId::Seq, false, "human_punch"),
            row(MatchTypeId::ConfigKey, false, "huntmode"),
            row(MatchTypeId::Hunt, false, "cow_hunt"),
        ]
    );
    assert!(world.caches.observed_config_keys.contains("attackanim"));
}

#[test]
fn enum_val_lines_take_their_types_from_inputtype_and_outputtype() {
    let mut world = World::new();
    let results = world.matched(
        "/w/enum/loot.enum",
        "[my_enum]\ninputtype=obj\noutputtype=seq\nval=bronze_axe,human_pickup",
    );

    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Enum, true, "my_enum"),
            row(MatchTypeId::ConfigKey, false, "inputtype"),
            row(MatchTypeId::ConfigKey, false, "outputtype"),
            row(MatchTypeId::ConfigKey, false, "val"),
            row(MatchTypeId::Obj, false, "bronze_axe"),
            row(MatchTypeId::Seq, false, "human_pickup"),
        ]
    );

    // enumPostProcessor — postProcessors.ts:18-25.
    let iden = world.identifier("my_enum", MatchTypeId::Enum);
    let signature = iden.signature.as_ref().unwrap();
    assert_eq!(signature.params[0].type_name, "obj");
    assert_eq!(signature.params[1].type_name, "seq");
    assert_eq!(iden.comparison_types, vec![Type::Seq]);
}

#[test]
fn dbtable_columns_are_declared_and_prefixed_with_their_table() {
    let mut world = World::new();
    let results = world.matched(
        "/w/dbtable/loot.dbtable",
        "[loot_table]\ncolumn=reward,obj\ncolumn=chance,int",
    );

    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Dbtable, true, "loot_table"),
            row(MatchTypeId::ConfigKey, false, "column"),
            row(MatchTypeId::Dbcolumn, true, "loot_table:reward"),
            row(MatchTypeId::ConfigKey, false, "column"),
            row(MatchTypeId::Dbcolumn, true, "loot_table:chance"),
        ]
    );

    // columnPostProcessor — postProcessors.ts:92-104.
    let column = world.identifier("loot_table:reward", MatchTypeId::Dbcolumn);
    assert_eq!(column.name, "reward");
    assert_eq!(column.full_name(), "loot_table:reward");
    assert_eq!(
        column.info.as_deref(),
        Some("A column of the <b>loot_table</b> table")
    );
    assert_eq!(column.block.as_deref(), Some("Field types: obj"));
    assert_eq!(
        column.signature.as_ref().unwrap().params[0].type_name,
        "obj"
    );
}

#[test]
fn a_dbcolumn_with_no_table_block_is_dropped() {
    let mut world = World::new();
    // No `[table]` line, so there is no block-scope DBTABLE identifier and
    // response() drops the match entirely (matchingEngine.ts:178-187).
    let results = world.matched("/w/dbtable/loot.dbtable", "column=reward,obj\ncolumn=b,int");
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::ConfigKey, false, "column"),
            row(MatchTypeId::ConfigKey, false, "column"),
        ]
    );
}

#[test]
fn dbrow_data_lines_resolve_the_column_then_its_field_types() {
    let mut world = World::new();
    world.matched(
        "/w/dbtable/loot.dbtable",
        "[loot_table]\ncolumn=reward,obj\ncolumn=chance,int",
    );
    let results = world.matched(
        "/w/dbrow/goblin_loot.dbrow",
        "[goblin_loot]\ntable=loot_table\ndata=loot_table:reward,bronze_axe",
    );

    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Dbrow, true, "goblin_loot"),
            row(MatchTypeId::ConfigKey, false, "table"),
            row(MatchTypeId::Dbtable, false, "loot_table"),
            row(MatchTypeId::ConfigKey, false, "data"),
            row(MatchTypeId::Dbcolumn, false, "loot_table:reward"),
            row(MatchTypeId::Obj, false, "bronze_axe"),
        ]
    );

    // rowPostProcessor — postProcessors.ts:82-89.
    let row_iden = world.identifier("goblin_loot", MatchTypeId::Dbrow);
    assert_eq!(row_iden.extra.table.as_deref(), Some("loot_table"));
    assert_eq!(row_iden.block, None);
}

#[test]
fn interface_components_are_prefixed_with_the_file_name() {
    let mut world = World::new();
    let results = world.matched("/w/interface/bank.if", "[main_layer]\nlayer=bank:other");

    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Component, true, "bank:main_layer"),
            row(MatchTypeId::ConfigKey, false, "layer"),
            row(MatchTypeId::Component, false, "bank:other"),
        ]
    );

    let component = world.identifier("bank:main_layer", MatchTypeId::Component);
    assert_eq!(component.name, "main_layer");
    assert_eq!(
        component.info.as_deref(),
        Some("A component of the <b>bank</b> interface")
    );

    let declared = &world.matched("/w/interface/bank.if", "[main_layer]")[0];
    assert_eq!(
        declared.context.original_word.as_deref(),
        Some("main_layer")
    );
}

#[test]
fn interface_script_ops_resolve_by_opcode_name() {
    let mut world = World::new();
    let results = world.matched(
        "/w/interface/bank.if",
        "[main_layer]\nscript1op2=inv_count,bank:slot,bronze_axe",
    );
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Component, true, "bank:main_layer"),
            row(MatchTypeId::ConfigKey, false, "script1op2"),
            row(MatchTypeId::Component, false, "bank:slot"),
            row(MatchTypeId::Obj, false, "bronze_axe"),
        ]
    );
}

#[test]
fn constants_take_their_type_from_the_next_match_on_the_line() {
    let mut world = World::new();
    let results = world.matched(
        "/w/constant/limits.constant",
        "^max_int = 2147483647\n^label = hello",
    );
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Constant, true, "max_int"),
            row(MatchTypeId::Number, false, "2147483647"),
            row(MatchTypeId::Constant, true, "label"),
        ]
    );

    // setConstantTypes — matchingEngine.ts:211-227.
    let int_const = world.identifier("max_int", MatchTypeId::Constant);
    assert_eq!(int_const.comparison_types, vec![Type::Int]);
    assert_eq!(int_const.value.as_deref(), Some("Type: int"));
    assert_eq!(int_const.block.as_deref(), Some("^max_int = 2147483647"));

    // No following match on the line, so it defaults to string.
    let string_const = world.identifier("label", MatchTypeId::Constant);
    assert_eq!(string_const.comparison_types, vec![Type::String]);
    assert_eq!(string_const.value.as_deref(), Some("Type: string"));
}

#[test]
fn pack_files_bind_numeric_ids_to_names() {
    let mut world = World::new();
    let results = world.matched(
        "/w/pack/obj.pack",
        "0=bronze_axe\n1=cert_bronze_axe\n2=null",
    );

    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Number, false, "0"),
            row(MatchTypeId::Obj, false, "bronze_axe"),
            row(MatchTypeId::Number, false, "1"),
            row(MatchTypeId::Obj, false, "bronze_axe"),
            row(MatchTypeId::Number, false, "2"),
            // `2=null` short-circuits to NULL before any matcher runs
            // (matchingEngine.ts:153-156).
            row(MatchTypeId::Null, false, "null"),
        ]
    );

    assert_eq!(
        world.caches.ids.get(MatchTypeId::Obj, "0"),
        Some("bronze_axe")
    );
    // The cert reference is stripped, so id 1 names the same identifier.
    assert_eq!(
        world.caches.ids.get(MatchTypeId::Obj, "1"),
        Some("bronze_axe")
    );

    let cert = &results[3];
    assert!(cert.context.cert);
    assert_eq!(cert.context.original_prefix.as_deref(), Some("cert_"));
    assert_eq!(
        cert.context.original_word.as_deref(),
        Some("cert_bronze_axe")
    );
    // `word.start` moves past the stripped prefix (matchingEngine.ts:191).
    assert_eq!(cert.context.word.start, 2 + 5);
}

#[test]
fn category_triggers_strip_their_leading_underscore() {
    let mut world = World::new();
    let results = world.matched("/w/scripts/demo.rs2", "[oplocu,_watersource]");
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "oplocu"),
            row(MatchTypeId::Category, false, "watersource"),
        ]
    );
    let category = &results[1];
    assert_eq!(category.context.original_prefix.as_deref(), Some("_"));
    assert_eq!(category.context.extra.match_id, Some(MatchTypeId::Loc));
    assert_eq!(
        category.context.extra.category_name.as_deref(),
        Some("watersource")
    );
    assert_eq!(
        world
            .identifier("watersource", MatchTypeId::Category)
            .value
            .as_deref(),
        Some("This script applies to all <b>LOC</b> with `category=watersource`")
    );
}

#[test]
fn model_references_lose_a_shape_suffix_only_when_the_file_exists() {
    let mut world = World::new();
    let results = world.matched("/w/npc/goblin.npc", "[goblin]\nmodel1=goblin_1");
    assert_eq!(
        rows(&results)[2],
        row(MatchTypeId::Model, false, "goblin_1")
    );

    let mut world = World::new();
    world.project.add_path(Path::new("/w/models/goblin_1.ob2"));
    let results = world.matched("/w/npc/goblin.npc", "[goblin]\nmodel1=goblin_1");
    assert_eq!(rows(&results)[2], row(MatchTypeId::Model, false, "goblin"));
    assert_eq!(results[2].context.original_suffix.as_deref(), Some("_1"));
}

#[test]
fn map_file_names_are_matched_in_both_engines() {
    let mut world = World::new();
    let results = world.matched("/w/scripts/demo.rs2", "[proc,demo]\n~thing(m50_50);");
    assert_eq!(
        rows(&results)[3],
        row(MatchTypeId::Mapfile, false, "m50_50")
    );

    let results = world.matched("/w/pack/maps.pack", "0=l40_60");
    assert_eq!(
        rows(&results)[1],
        row(MatchTypeId::Mapfile, false, "l40_60")
    );
    // MAPFILE never takes a pack id (packMatcher.ts:38-40).
    assert_eq!(results[1].context.pack_id, None);
}

// --------------------------------------------------------------------------
// declarations-only pass
// --------------------------------------------------------------------------

#[test]
fn the_declarations_pass_uses_only_the_declaration_matchers() {
    let mut world = World::new();
    let results = world.declarations(
        "/w/scripts/demo.rs2",
        "[proc,do_thing](int $count)(int)\n~do_thing(5);",
    );
    // triggerMatcher is a *declaration* matcher, and it types the trigger's
    // parameter list on the way past (triggerMatcher.ts:30-42).
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "do_thing"),
            row(MatchTypeId::TypeKw, false, "int"),
            row(MatchTypeId::TypeKw, false, "int"),
        ]
    );

    let mut world = World::new();
    let results = world.declarations("/w/npc/goblin.npc", "[goblin]\ncategory=green_goblins");
    assert_eq!(rows(&results), vec![row(MatchTypeId::Npc, true, "goblin")]);
}

// --------------------------------------------------------------------------
// operator inference
// --------------------------------------------------------------------------

#[test]
fn operator_inference_types_the_unmatched_side() {
    let mut world = World::new();
    world.matched("/w/varp/exchange.varp", "[exchange_npc]\ntype=npc");
    world.matched("/w/npc/goblin.npc", "[goblin]\nname=Goblin");

    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo]\nif (%exchange_npc = goblin) {\n}",
    );
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "demo"),
            row(MatchTypeId::Keyword, false, "if"),
            row(MatchTypeId::GlobalVar, false, "exchange_npc"),
            row(MatchTypeId::Npc, false, "goblin"),
        ]
    );
    assert_eq!(
        world
            .identifier("goblin", MatchTypeId::Npc)
            .references
            .values()
            .map(|refs| refs.len())
            .sum::<usize>(),
        2
    );
}

#[test]
fn operator_inference_skips_when_both_sides_already_matched() {
    let mut world = World::new();
    world.matched("/w/varp/exchange.varp", "[exchange_npc]\ntype=npc");
    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo]\nif (%exchange_npc = ^some_const) {\n}",
    );
    // `^some_const` is already a CONSTANT match, so operatorMatching.ts:23
    // bails out and nothing is added.
    assert_eq!(rows(&results).len(), 5);
    assert_eq!(
        rows(&results)[4],
        row(MatchTypeId::Constant, false, "some_const")
    );
}

#[test]
fn operator_inference_skips_types_that_resolve_to_skip() {
    let mut world = World::new();
    world.matched("/w/varp/count.varp", "[count_var]\ntype=int");
    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo]\nif (%count_var = mystery) {\n}",
    );
    // int resolves to SKIP, which operatorMatching.ts:32 refuses.
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "demo"),
            row(MatchTypeId::Keyword, false, "if"),
            row(MatchTypeId::GlobalVar, false, "count_var"),
        ]
    );
}

#[test]
fn operator_inference_is_runescript_only() {
    let mut world = World::new();
    world.matched("/w/varp/exchange.varp", "[exchange_npc]\ntype=npc");
    // The same shape in a config file produces no operator tokens at all.
    let results = world.matched("/w/npc/goblin.npc", "[goblin]\nname=Goblin");
    assert_eq!(rows(&results).len(), 2);
}

// --------------------------------------------------------------------------
// identifier factory
// --------------------------------------------------------------------------

#[test]
fn global_var_blocks_supply_the_data_type() {
    let mut world = World::new();
    world.matched(
        "/w/varp/exchange.varp",
        "// info: the npc being traded with\n[exchange_npc]\ntype=npc\nscope=perm",
    );
    let iden = world.identifier("exchange_npc", MatchTypeId::GlobalVar);
    assert_eq!(iden.info.as_deref(), Some("the npc being traded with"));
    assert_eq!(iden.extra.data_type.as_deref(), Some("npc"));
    assert_eq!(iden.comparison_types, vec![Type::Npc]);
    assert_eq!(iden.file_type, "varp");
    assert_eq!(iden.block.as_deref(), Some("type=npc\nscope=perm"));
}

#[test]
fn code_blocks_stop_at_the_next_declaration_and_skip_comments() {
    let mut world = World::new();
    world.matched(
        "/w/loc/trees.loc",
        "[tree]\nname=Tree\n// a comment\ndesc=A tree\nmodel=tree_1\n[stump]\nname=Stump",
    );
    // LOC keeps only `name`, `desc` and `category` lines (matchType.ts).
    let iden = world.identifier("tree", MatchTypeId::Loc);
    assert_eq!(iden.block.as_deref(), Some("name=Tree\ndesc=A tree"));
    assert!(world
        .caches
        .identifiers
        .get("stump", MatchTypeId::Loc)
        .is_some());
}

#[test]
fn references_index_past_a_colon_only_when_the_source_wrote_one() {
    let mut world = World::new();
    world.matched("/w/interface/bank.if", "[main_layer]\nlayer=bank:other");

    // Written as `bank:other`, so the reference points at `other`.
    let other = world.identifier("bank:other", MatchTypeId::Component);
    let refs: Vec<_> = other.references.values().flatten().copied().collect();
    assert_eq!(refs, vec![(1, 6 + 5, 15)]);

    // Written as `main_layer` and prefixed by response(), so the reference
    // still points at the word itself (identifierFactory.ts:18).
    let main = world.identifier("bank:main_layer", MatchTypeId::Component);
    let refs: Vec<_> = main.references.values().flatten().copied().collect();
    assert_eq!(refs, vec![(0, 1, 10)]);
}

#[test]
fn reference_only_identifiers_are_processed_without_a_declaration() {
    let mut world = World::new();
    world.matched("/w/npc/goblin.npc", "[goblin]\nrecol1s=1");
    world.matched("/w/scripts/demo.rs2", "[proc,demo]\n~thing(m50_50);");
    let iden = world.identifier("m50_50", MatchTypeId::Mapfile);
    // fileNamePostProcessor — postProcessors.ts:106-108.
    assert_eq!(
        iden.info.as_deref(),
        Some("Refers to the file <b>m50_50.jm2</b>")
    );
    assert_eq!(iden.file_type, "jm2");
    assert!(iden.declaration.is_none());
}

#[test]
fn coordinates_are_converted_to_absolute_positions() {
    let mut world = World::new();
    let results = world.matched("/w/scripts/demo.rs2", "[proc,demo]\n~thing(0_50_50_10_20);");
    assert_eq!(
        rows(&results)[3],
        row(MatchTypeId::Coordinates, false, "0_50_50_10_20")
    );
    // COORDINATES is never cached (matchType.ts:204-208), so the hover
    // provider builds it on demand — `hoverProvider.ts:35`.
    let iden = build_from_declaration(&results[3].word, &results[3].context, None);
    assert_eq!(
        iden.value.as_deref(),
        Some("Absolute coordinates: (3210, 3220)")
    );
}

#[test]
fn config_keys_without_documented_info_hide_their_hover() {
    let mut world = World::new();
    let results = world.matched(
        "/w/npc/goblin.npc",
        "[goblin]\nname=Goblin\ncategory=greenies",
    );
    // CONFIG_KEY is never cached either.
    let undocumented = build_from_declaration(&results[1].word, &results[1].context, None);
    assert!(undocumented.hide_display);
    let documented = build_from_declaration(&results[2].word, &results[2].context, None);
    assert!(!documented.hide_display);
    assert!(documented
        .info
        .as_deref()
        .expect("category is documented")
        .starts_with("The category this npc belongs to"));
}

#[test]
fn triggers_carry_their_script_name_into_the_hover_info() {
    let mut world = World::new();
    let results = world.matched("/w/scripts/demo.rs2", "[debugproc,teleport]");
    // TRIGGER is never cached either.
    let iden = build_from_declaration(&results[0].word, &results[0].context, None);
    assert_eq!(
        iden.info.as_deref(),
        Some("Proc that only runs for users with cheats enabled, run with ::teleport")
    );
}

// --------------------------------------------------------------------------
// engine selection
// --------------------------------------------------------------------------

#[test]
fn every_rs2_family_suffix_uses_the_runescript_engine() {
    for suffix in ["rs2", "cs2", "ls2", "ss2", "gs2"] {
        let mut world = World::new();
        let results = world.matched(&format!("/w/scripts/demo.{suffix}"), "[proc,do_thing]");
        assert_eq!(
            rows(&results),
            vec![
                row(MatchTypeId::Trigger, false, "proc"),
                row(MatchTypeId::Proc, true, "do_thing"),
            ],
            "{suffix}"
        );
    }
}

#[test]
fn an_engine_override_wins_over_the_file_kind() {
    // matchingEngine.ts:85 reads `engineOverride ?? isRunescript ? A : B`,
    // which always yields Runescript for any override; the intent — and what
    // this port does — is `(engineOverride) ?? (isRunescript ? A : B)`.
    let mut world = World::new();
    let path = PathBuf::from("/w/scripts/demo.rs2");
    let lines = vec!["[goblin]".to_string()];
    let (tokens, _) = parse_file(&lines, Mode::Config, &world.exceptions);
    let results = match_file(
        FileMatch {
            path: &path,
            lines: &lines,
            tokens: &tokens,
            declarations_only: false,
            engine: Some(Engine::Config),
        },
        &mut world.caches,
        &world.project,
    );
    // The config engine on an `.rs2` path: configDeclarationMatcher bails
    // because the file is rs2-family, so nothing declares.
    assert!(rows(&results).is_empty(), "{:?}", rows(&results));
}

// --------------------------------------------------------------------------
// single word matching
// --------------------------------------------------------------------------

#[test]
fn single_word_match_resolves_one_word_without_touching_the_caches() {
    let mut world = World::new();
    world.matched("/w/npc/goblin.npc", "[goblin]\nname=Goblin");
    let before = world.caches.identifiers.len();

    let path = PathBuf::from("/w/npc/goblin.npc");
    let line = "huntmode=cow_hunt";
    let found = single_word_match(
        WordMatch {
            path: &path,
            line,
            line_num: 5,
            column: 12,
            start_state: &Default::default(),
            declarations_only: false,
            engine: None,
        },
        &world.caches,
        &world.project,
        &world.exceptions,
    )
    .expect("the value resolves to a hunt reference");
    assert_eq!(found.context.match_type, MatchTypeId::Hunt);
    assert_eq!(found.word, "cow_hunt");
    assert_eq!(world.caches.identifiers.len(), before);

    // A column that lands on no word at all.
    assert!(single_word_match(
        WordMatch {
            path: &path,
            line,
            line_num: 5,
            column: 8,
            start_state: &Default::default(),
            declarations_only: false,
            engine: None,
        },
        &world.caches,
        &world.project,
        &world.exceptions,
    )
    .is_none());
}

// --------------------------------------------------------------------------
// matcher table invariants
// --------------------------------------------------------------------------

#[test]
fn matcher_lists_are_sorted_by_priority() {
    for engine in [Engine::Config, Engine::Runescript] {
        for declarations_only in [true, false] {
            let matchers = engine.matchers(declarations_only);
            assert!(
                matchers.windows(2).all(|w| w[0].priority <= w[1].priority),
                "{engine:?} declarations_only={declarations_only}"
            );
        }
    }
    assert_eq!(Engine::Config.matchers(false).len(), 8);
    assert_eq!(Engine::Config.matchers(true).len(), 3);
    assert_eq!(Engine::Runescript.matchers(false).len(), 10);
    assert_eq!(Engine::Runescript.matchers(true).len(), 2);
}

// --------------------------------------------------------------------------
// parametersMatcher
// --------------------------------------------------------------------------

#[test]
fn call_arguments_take_their_types_from_the_call_signature() {
    let mut world = World::new();
    world.matched("/w/engine.rs2", "[command,inv_add](inv $inv, obj $obj)");
    world.matched("/w/inv/bank.inv", "[inv_bank]\nscope=perm");

    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo]\ninv_add(inv_bank, bronze_axe);",
    );
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "demo"),
            row(MatchTypeId::Command, false, "inv_add"),
            row(MatchTypeId::Inv, false, "inv_bank"),
            row(MatchTypeId::Obj, false, "bronze_axe"),
        ]
    );
}

#[test]
fn return_arguments_take_their_types_from_the_enclosing_script() {
    let mut world = World::new();
    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo](int $x)(obj)\nreturn(bronze_axe);",
    );
    assert_eq!(
        rows(&results).last().cloned(),
        Some(row(MatchTypeId::Obj, false, "bronze_axe"))
    );
}

#[test]
fn label_call_arguments_resolve_by_name_when_exactly_one_type_claims_them() {
    let mut world = World::new();
    world.matched("/w/scripts/labels.rs2", "[label,my_label]");
    world.matched("/w/npc/goblin.npc", "[goblin]\nname=Goblin");

    let results = world.matched("/w/scripts/demo.rs2", "[proc,demo]\n@my_label(goblin);");
    assert_eq!(
        rows(&results).last().cloned(),
        Some(row(MatchTypeId::Npc, false, "goblin"))
    );

    // Two cached types claim the same name, so the argument stays unresolved
    // (parametersMatcher.ts:52-63).
    let mut world = World::new();
    world.matched("/w/scripts/labels.rs2", "[label,my_label]");
    world.matched("/w/npc/ambiguous.npc", "[ambiguous]\nname=Goblin");
    world.matched("/w/obj/ambiguous.obj", "[ambiguous]\nname=Thing");
    let results = world.matched("/w/scripts/demo.rs2", "[proc,demo]\n@my_label(ambiguous);");
    assert_eq!(rows(&results).len(), 3);
}

// --------------------------------------------------------------------------
// configMatcher `default=`
// --------------------------------------------------------------------------

#[test]
fn param_defaults_take_the_param_type() {
    let mut world = World::new();
    let results = world.matched(
        "/w/param/damage.param",
        "[damage]\ntype=obj\ndefault=bronze_axe",
    );
    assert_eq!(
        rows(&results).last().cloned(),
        Some(row(MatchTypeId::Obj, false, "bronze_axe"))
    );
    assert_eq!(
        world
            .identifier("damage", MatchTypeId::Param)
            .signature
            .as_ref()
            .unwrap()
            .params[0]
            .type_name,
        "obj"
    );
}

#[test]
fn enum_defaults_take_the_output_type() {
    let mut world = World::new();
    let results = world.matched(
        "/w/enum/loot.enum",
        "[my_enum]\ninputtype=obj\noutputtype=npc\ndefault=goblin",
    );
    assert_eq!(
        rows(&results).last().cloned(),
        Some(row(MatchTypeId::Npc, false, "goblin"))
    );
}

#[test]
fn a_mesanim_follows_the_p_tag_inside_a_string() {
    let mut world = World::new();
    let results = world.matched(
        "/w/scripts/demo.rs2",
        "[proc,demo]\n~chatnpc(\"<p,happy>hello\");",
    );
    assert_eq!(
        rows(&results),
        vec![
            row(MatchTypeId::Trigger, false, "proc"),
            row(MatchTypeId::Proc, true, "demo"),
            row(MatchTypeId::Proc, false, "chatnpc"),
            row(MatchTypeId::Mesanim, false, "happy"),
        ]
    );
}

#[test]
fn single_word_match_refuses_to_read_another_files_active_cache() {
    let mut world = World::new();
    // The active cache is left holding `loot.dbtable`, whose block-scope
    // identifier is the DBTABLE `loot_table`.
    world.matched(
        "/w/dbtable/loot.dbtable",
        "[loot_table]\ncolumn=reward,obj\ncolumn=chance,int",
    );
    assert!(world
        .caches
        .active
        .is_for(Path::new("/w/dbtable/loot.dbtable")));

    let line = "column=stolen,obj";
    let column = line.find("stolen").unwrap() as u32;
    let resolve = |world: &World, path: &str| {
        single_word_match(
            WordMatch {
                path: &PathBuf::from(path),
                line,
                line_num: 1,
                column,
                start_state: &Default::default(),
                declarations_only: false,
                engine: None,
            },
            &world.caches,
            &world.project,
            &world.exceptions,
        )
    };

    // Control: for the file the cache *is* for, response() finds the table and
    // prefixes the column.
    let same_file = resolve(&world, "/w/dbtable/loot.dbtable").expect("column resolves");
    assert_eq!(same_file.word, "loot_table:stolen");
    assert_eq!(same_file.context.match_type, MatchTypeId::Dbcolumn);

    // A different file must not borrow `loot_table` — every structural getter
    // is guarded (activeFileCache.ts:166-168), so there is no block scope and
    // response() drops the match (matchingEngine.ts:178-187).
    assert!(
        resolve(&world, "/w/dbtable/other.dbtable").is_none(),
        "a stale active cache must not name another file's table"
    );
}
