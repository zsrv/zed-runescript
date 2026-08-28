use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::*;
use crate::filetype::FileKind;
use crate::matching::{Extra, FileInfo, LineInfo, MatchContext, MatchResult};
use crate::tokenizer::{parse_file, ExceptionTrie, LineTokens, Mode};
use crate::types::MatchTypeId;

fn p(path: &str) -> PathBuf {
    PathBuf::from(path)
}

/// `buildFromReference` — `identifierFactory.ts:36-49`.
fn reference_identifier(name: &str, match_id: MatchTypeId) -> Identifier {
    Identifier::for_reference(name, match_id)
}

fn put_reference(
    caches: &mut Caches,
    name: &str,
    match_id: MatchTypeId,
    path: &Path,
    range: RefRange,
) {
    caches.identifiers.put_reference(
        ReferenceSite {
            name,
            match_id,
            path,
            range,
            pack_id: None,
        },
        || reference_identifier(name, match_id),
        &mut caches.completion,
        &mut caches.ids,
    );
}

fn put_declaration(
    caches: &mut Caches,
    name: &str,
    match_id: MatchTypeId,
    path: &Path,
    range: RefRange,
) {
    let iden = Identifier::for_declaration(name, match_id, path, range);
    caches
        .identifiers
        .put_declaration(iden, &mut caches.completion, &mut caches.ids);
}

// ===== identifier cache lifecycle ===== //

#[test]
fn reference_then_declaration_carries_over_references_and_pack_id() {
    let mut caches = Caches::new();
    let pack = p("/w/pack/obj.pack");
    let config = p("/w/obj/axes.obj");

    // The pack file is scanned first: a reference with a pack id.
    caches.identifiers.put_reference(
        ReferenceSite {
            name: "bronze_axe",
            match_id: MatchTypeId::Obj,
            path: &pack,
            range: (3, 2, 11),
            pack_id: Some("4"),
        },
        || reference_identifier("bronze_axe", MatchTypeId::Obj),
        &mut caches.completion,
        &mut caches.ids,
    );
    assert!(caches
        .identifiers
        .get("bronze_axe", MatchTypeId::Obj)
        .unwrap()
        .declaration
        .is_none());

    // Then the declaration turns up in the config file.
    let mut decl =
        Identifier::for_declaration("bronze_axe", MatchTypeId::Obj, &config, (10, 1, 10));
    decl.file_type = "obj".to_string();
    caches
        .identifiers
        .put_declaration(decl, &mut caches.completion, &mut caches.ids);

    let iden = caches
        .identifiers
        .get("bronze_axe", MatchTypeId::Obj)
        .unwrap();
    // identifierCache.ts:70-71 — the pack id and the earlier references survive.
    assert_eq!(iden.pack_id.as_deref(), Some("4"));
    assert_eq!(iden.declaration.as_ref().unwrap().1, (10, 1, 10));
    assert_eq!(iden.references[&pack], BTreeSet::from([(3, 2, 11)]));
    // identifierCache.ts:83 — the declaration is also stored as a reference.
    assert_eq!(iden.references[&config], BTreeSet::from([(10, 1, 10)]));
    assert_eq!(caches.ids.get(MatchTypeId::Obj, "4"), Some("bronze_axe"));
    // Both files know they hold this identifier.
    let key = ("bronze_axe".to_string(), MatchTypeId::Obj);
    assert!(caches
        .identifiers
        .file_identifiers(&pack)
        .unwrap()
        .references
        .contains(&key));
    assert!(caches
        .identifiers
        .file_identifiers(&config)
        .unwrap()
        .declarations
        .contains(&key));
    assert!(caches
        .identifiers
        .file_identifiers(&config)
        .unwrap()
        .references
        .contains(&key));
}

#[test]
fn a_second_declaration_does_not_overwrite_the_first() {
    // identifierCache.ts:61-64 — the second cache-populating pass re-declares
    // everything and must be a no-op.
    let mut caches = Caches::new();
    let first = p("/w/scripts/a.rs2");
    let second = p("/w/scripts/b.rs2");

    let mut original =
        Identifier::for_declaration("do_thing", MatchTypeId::Proc, &first, (1, 6, 13));
    original.info = Some("the original".to_string());
    caches
        .identifiers
        .put_declaration(original, &mut caches.completion, &mut caches.ids);

    let mut duplicate =
        Identifier::for_declaration("do_thing", MatchTypeId::Proc, &second, (9, 6, 13));
    duplicate.info = Some("the duplicate".to_string());
    caches
        .identifiers
        .put_declaration(duplicate, &mut caches.completion, &mut caches.ids);

    let iden = caches
        .identifiers
        .get("do_thing", MatchTypeId::Proc)
        .unwrap();
    assert_eq!(iden.info.as_deref(), Some("the original"));
    assert_eq!(iden.declaration.as_ref().unwrap().0, first);
    assert!(!iden.references.contains_key(&second));
}

#[test]
fn clear_file_deletes_reference_only_orphans() {
    let mut caches = Caches::new();
    let script = p("/w/scripts/a.rs2");
    put_reference(
        &mut caches,
        "human_death",
        MatchTypeId::Synth,
        &script,
        (4, 10, 20),
    );
    // matchType SYNTH is referenceOnly, so the reference feeds completion
    // (identifierCache.ts:125).
    assert!(caches
        .completion
        .contains("human_death", MatchTypeId::Synth));

    caches.clear_file(&script);

    assert!(caches
        .identifiers
        .get("human_death", MatchTypeId::Synth)
        .is_none());
    assert!(!caches
        .completion
        .contains("human_death", MatchTypeId::Synth));
    assert!(caches.identifiers.file_identifiers(&script).is_none());
}

#[test]
fn a_reference_to_a_non_reference_only_type_does_not_feed_completion() {
    let mut caches = Caches::new();
    let script = p("/w/scripts/a.rs2");
    put_reference(
        &mut caches,
        "do_thing",
        MatchTypeId::Proc,
        &script,
        (4, 1, 8),
    );
    assert!(!caches.completion.contains("do_thing", MatchTypeId::Proc));
    assert!(caches
        .identifiers
        .get("do_thing", MatchTypeId::Proc)
        .is_some());
}

#[test]
fn clear_file_keeps_identifiers_that_still_have_references() {
    let mut caches = Caches::new();
    let a = p("/w/scripts/a.rs2");
    let b = p("/w/scripts/b.rs2");
    put_reference(&mut caches, "do_thing", MatchTypeId::Proc, &a, (1, 0, 7));
    put_reference(&mut caches, "do_thing", MatchTypeId::Proc, &b, (2, 4, 11));

    caches.clear_file(&a);

    let iden = caches
        .identifiers
        .get("do_thing", MatchTypeId::Proc)
        .unwrap();
    assert!(!iden.references.contains_key(&a));
    assert_eq!(iden.references[&b], BTreeSet::from([(2, 4, 11)]));
}

#[test]
fn clear_file_drops_only_the_declaration_when_orphaned_references_remain() {
    // identifierCache.ts:171-179.
    let mut caches = Caches::new();
    let a = p("/w/scripts/a.rs2");
    let b = p("/w/scripts/b.rs2");
    put_declaration(&mut caches, "do_thing", MatchTypeId::Proc, &a, (1, 6, 13));
    put_reference(&mut caches, "do_thing", MatchTypeId::Proc, &b, (2, 4, 11));
    assert!(caches.completion.contains("do_thing", MatchTypeId::Proc));

    caches.clear_file(&a);

    let iden = caches
        .identifiers
        .get("do_thing", MatchTypeId::Proc)
        .unwrap();
    assert!(iden.declaration.is_none());
    assert_eq!(iden.references.keys().collect::<Vec<_>>(), vec![&b]);
    // identifierCache.ts:173 — the completion entry goes even though the
    // identifier survives.
    assert!(!caches.completion.contains("do_thing", MatchTypeId::Proc));
}

#[test]
fn clear_file_deletes_a_declaration_with_no_orphaned_references() {
    let mut caches = Caches::new();
    let a = p("/w/scripts/a.rs2");
    put_declaration(&mut caches, "do_thing", MatchTypeId::Proc, &a, (1, 6, 13));
    put_reference(&mut caches, "do_thing", MatchTypeId::Proc, &a, (5, 4, 11));

    caches.clear_file(&a);

    assert!(caches
        .identifiers
        .get("do_thing", MatchTypeId::Proc)
        .is_none());
    assert!(caches.identifiers.is_empty());
    assert!(caches.identifiers.file_identifiers(&a).is_none());
}

#[test]
fn full_name_survives_the_post_processor_renaming_the_identifier() {
    // cacheUtils.ts:36-38 + postProcessors.ts:77-79: componentPostProcessor
    // overwrites `name` with the part after the colon; the cache key keeps the
    // full name.
    let mut caches = Caches::new();
    let file = p("/w/interface/bank.if");
    let mut iden =
        Identifier::for_declaration("bank:main_layer", MatchTypeId::Component, &file, (0, 1, 11));
    iden.name = "main_layer".to_string();
    caches
        .identifiers
        .put_declaration(iden, &mut caches.completion, &mut caches.ids);

    let found = caches
        .identifiers
        .get("bank:main_layer", MatchTypeId::Component)
        .unwrap();
    assert_eq!(found.name, "main_layer");
    assert_eq!(found.full_name(), "bank:main_layer");
    // completionCache.ts:14-18 — both the full name and the colon suffix.
    assert!(caches
        .completion
        .contains("bank:main_layer", MatchTypeId::Component));
    assert!(caches
        .completion
        .contains("main_layer", MatchTypeId::Component));

    // Faithful replication of the reference's own asymmetry: removal uses the
    // *mutated* name (identifierCache.ts:173), so the full name stays behind.
    caches.clear_file(&file);
    assert!(caches
        .completion
        .contains("bank:main_layer", MatchTypeId::Component));
    assert!(!caches
        .completion
        .contains("main_layer", MatchTypeId::Component));
}

#[test]
fn rename_rekeys_the_identifier_completion_trie_and_file_map() {
    let mut caches = Caches::new();
    let a = p("/w/scripts/a.rs2");
    let b = p("/w/scripts/b.rs2");
    put_declaration(&mut caches, "old_thing", MatchTypeId::Proc, &a, (1, 6, 14));
    put_reference(&mut caches, "old_thing", MatchTypeId::Proc, &b, (2, 4, 12));

    caches.identifiers.rename(
        "old_thing",
        MatchTypeId::Proc,
        "new_thing",
        &mut caches.completion,
        &mut caches.ids,
    );

    assert!(caches
        .identifiers
        .get("old_thing", MatchTypeId::Proc)
        .is_none());
    let iden = caches
        .identifiers
        .get("new_thing", MatchTypeId::Proc)
        .unwrap();
    assert_eq!(iden.name, "new_thing");
    assert_eq!(iden.full_name(), "new_thing");
    assert!(caches.completion.contains("new_thing", MatchTypeId::Proc));
    assert!(!caches.completion.contains("old_thing", MatchTypeId::Proc));
    let new_key = ("new_thing".to_string(), MatchTypeId::Proc);
    assert!(caches
        .identifiers
        .file_identifiers(&a)
        .unwrap()
        .declarations
        .contains(&new_key));
    assert!(caches
        .identifiers
        .file_identifiers(&b)
        .unwrap()
        .references
        .contains(&new_key));
}

#[test]
fn by_match_id_and_totals() {
    let mut caches = Caches::new();
    let a = p("/w/scripts/a.rs2");
    put_declaration(&mut caches, "one", MatchTypeId::Proc, &a, (1, 0, 2));
    put_declaration(&mut caches, "two", MatchTypeId::Proc, &a, (2, 0, 2));
    put_reference(&mut caches, "goblin", MatchTypeId::Npc, &a, (3, 0, 5));

    let mut procs: Vec<&str> = caches
        .identifiers
        .by_match_id(MatchTypeId::Proc)
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    procs.sort_unstable();
    assert_eq!(procs, vec!["one", "two"]);
    assert_eq!(caches.identifiers.by_match_id(MatchTypeId::Npc).len(), 1);
    assert_eq!(caches.identifiers.len(), 3);
    assert_eq!(caches.identifiers.total_references(), 3);
}

// ===== completion cache ===== //

#[test]
fn colon_names_are_inserted_twice_and_found_by_their_suffix() {
    let mut completion = CompletionCache::new();
    completion.put("inv_pack:slot", MatchTypeId::Component);
    completion.put("inv_pack:other", MatchTypeId::Component);

    assert_eq!(
        completion.all_with_prefix("inv", MatchTypeId::Component),
        Some(vec![
            "inv_pack:other".to_string(),
            "inv_pack:slot".to_string()
        ])
    );
    assert_eq!(
        completion.all_with_prefix("slot", MatchTypeId::Component),
        Some(vec!["slot".to_string()])
    );
    assert!(completion.contains("slot", MatchTypeId::Component));
    // Nothing was inserted under another match type.
    assert_eq!(completion.all_with_prefix("inv", MatchTypeId::Obj), None);
}

#[test]
fn completion_remove_takes_out_exactly_one_word() {
    let mut completion = CompletionCache::new();
    completion.put("bronze_axe", MatchTypeId::Obj);
    completion.put("bronze_pickaxe", MatchTypeId::Obj);
    completion.remove("bronze_axe", MatchTypeId::Obj);
    assert!(!completion.contains("bronze_axe", MatchTypeId::Obj));
    assert_eq!(
        completion.all_with_prefix("bronze", MatchTypeId::Obj),
        Some(vec!["bronze_pickaxe".to_string()])
    );
    // Removing something absent is a no-op.
    completion.remove("nothing", MatchTypeId::Obj);
    completion.remove("nothing", MatchTypeId::Npc);
    assert_eq!(completion.word_count(MatchTypeId::Obj), 1);
}

// ===== id cache ===== //

#[test]
fn id_cache_holds_only_the_four_pack_backed_types() {
    let mut ids = IdCache::new();
    ids.add(MatchTypeId::Obj, "4", "bronze_axe");
    ids.add(MatchTypeId::Npc, "9", "goblin");
    ids.add(MatchTypeId::Proc, "1", "do_thing");

    assert_eq!(ids.get(MatchTypeId::Obj, "4"), Some("bronze_axe"));
    assert_eq!(ids.get(MatchTypeId::Npc, "9"), Some("goblin"));
    assert_eq!(ids.get(MatchTypeId::Proc, "1"), None);
    assert!(ids.has_symbols(MatchTypeId::Obj));
    assert!(!ids.has_symbols(MatchTypeId::Loc));

    // idCache.ts:23-28 — only a `.pack` file whose name is one of the four
    // clears a bucket.
    ids.clear_pack_file(Path::new("/w/pack/npc.pack"));
    assert!(!ids.has_symbols(MatchTypeId::Npc));
    assert!(ids.has_symbols(MatchTypeId::Obj));
    ids.clear_pack_file(Path::new("/w/scripts/obj.rs2"));
    assert!(ids.has_symbols(MatchTypeId::Obj));
    ids.clear_pack_file(Path::new("/w/pack/obj.pack"));
    assert!(!ids.has_symbols(MatchTypeId::Obj));
}

// ===== project files ===== //

#[test]
fn monitored_suffixes_are_pack_rs2_ob2_plus_the_file_named_types() {
    let mut suffixes = project_files::monitored_suffixes();
    suffixes.sort_unstable();
    assert_eq!(
        suffixes,
        vec!["if", "jm2", "mid", "ob2", "pack", "rs2", "synth"]
    );

    let mut exception = project_files::exception_word_suffixes();
    exception.sort_unstable();
    // MODEL (`ob2`) is referenceOnly but has *no* fileNamePostProcessor
    // (matchType.ts:171-174), so ob2 names are not exception words.
    assert_eq!(exception, vec!["if", "jm2", "mid", "synth"]);
}

#[test]
fn rebuild_collects_basenames_and_exception_words() {
    let root = tempfile::tempdir().unwrap();
    let write = |rel: &str| {
        let path = root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "[header]\n").unwrap();
    };
    write("engine.rs2");
    write("pack/script.pack");
    write("data/goblin.npc");
    write("interface/bank.if");
    write("sounds/human-death.synth");
    write("models/model-x.ob2");
    write("node_modules/dep/vendored.rs2");
    write("out/generated.pack");

    let mut project = ProjectFiles::new();
    let mut exceptions = ExceptionTrie::new();
    project.rebuild(root.path(), &mut exceptions);

    assert!(project.exists("engine.rs2"));
    assert!(project.exists("script.pack"));
    assert!(project.exists("bank.if"));
    assert!(project.exists("human-death.synth"));
    assert!(project.exists("model-x.ob2"));
    // `.npc` is not a monitored project-file suffix.
    assert!(!project.exists("goblin.npc"));
    // projectFilesCache.ts:16 — the excluded directories.
    assert!(!project.exists("vendored.rs2"));
    assert!(!project.exists("generated.pack"));
    assert_eq!(project.len(), 5);

    // projectFilesCache.ts:20-22 — file-named types contribute exception words,
    // but only the non-standard ones (wordExceptions.ts:21-25).
    assert!(exceptions.has_word("human-death"));
    assert!(!exceptions.has_word("bank"));
    assert!(!exceptions.has_word("model-x"));
}

// ===== active file cache ===== //

/// A parsed in-memory file plus a builder for hand-made match results.
struct Fixture {
    path: PathBuf,
    lines: Vec<String>,
    tokens: Vec<LineTokens>,
}

impl Fixture {
    fn new(path: &str, text: &[&str]) -> Fixture {
        let path = PathBuf::from(path);
        let lines: Vec<String> = text.iter().map(|l| l.to_string()).collect();
        let mode = Mode::for_kind(FileKind::from_path(&path).unwrap());
        let (tokens, _) = parse_file(&lines, mode, &ExceptionTrie::new());
        Fixture {
            path,
            lines,
            tokens,
        }
    }

    fn result(
        &self,
        line: u32,
        word_index: usize,
        match_id: MatchTypeId,
        declaration: bool,
    ) -> MatchResult {
        let word = self.tokens[line as usize].words[word_index].clone();
        MatchResult {
            word: word.value.clone(),
            context: MatchContext {
                uri: self.path.clone(),
                file: FileInfo::from_path(&self.path),
                line: LineInfo {
                    text: self.lines[line as usize].clone(),
                    number: line,
                },
                word,
                match_type: match_id,
                declaration,
                cert: false,
                pack_id: None,
                extra: Extra::default(),
                original_word: None,
                original_prefix: None,
                original_suffix: None,
            },
        }
    }

    fn local_var(&self, line: u32, word_index: usize, type_name: &str, param: bool) -> MatchResult {
        let mut result = self.result(line, word_index, MatchTypeId::LocalVar, true);
        result.context.extra = Extra {
            type_name: Some(type_name.to_string()),
            param,
            ..Extra::default()
        };
        result
    }

    fn word_start(&self, line: u32, word_index: usize) -> u32 {
        self.tokens[line as usize].words[word_index].start
    }
}

fn script_fixture() -> Fixture {
    Fixture::new(
        "/w/scripts/blocks.rs2",
        &[
            "[proc,first](int $count)",
            "def_int $total = 0;",
            "$count = 1;",
            "",
            "[proc,second](int $count)",
            "$count = 2;",
        ],
    )
}

/// Feeds the two proc declarations and every match of `script_fixture` through
/// the active-file cache, in the order the matcher engine would.
fn populated_script_cache() -> Caches {
    let fixture = script_fixture();
    let mut caches = Caches::new();
    put_declaration(
        &mut caches,
        "first",
        MatchTypeId::Proc,
        &fixture.path,
        (0, 6, 10),
    );
    put_declaration(
        &mut caches,
        "second",
        MatchTypeId::Proc,
        &fixture.path,
        (4, 6, 11),
    );

    caches
        .active
        .init(fixture.path.clone(), fixture.tokens.clone());
    let results = vec![
        fixture.result(0, 0, MatchTypeId::Trigger, false),
        fixture.result(0, 1, MatchTypeId::Proc, true),
        fixture.local_var(0, 3, "int", true),
        fixture.local_var(1, 1, "int", false),
        fixture.result(2, 0, MatchTypeId::LocalVar, false),
        fixture.result(4, 0, MatchTypeId::Trigger, false),
        fixture.result(4, 1, MatchTypeId::Proc, true),
        fixture.local_var(4, 3, "int", true),
        fixture.result(5, 0, MatchTypeId::LocalVar, false),
    ];
    for result in results {
        caches.active.process_match(result, &caches.identifiers);
    }
    caches
}

#[test]
fn code_block_cache_maps_a_line_to_its_script() {
    let fixture = script_fixture();
    let caches = populated_script_cache();
    let path = fixture.path.as_path();
    assert_eq!(
        caches.active.get_block_scope(path, 0).unwrap().word,
        "first"
    );
    assert_eq!(
        caches.active.get_block_scope(path, 2).unwrap().word,
        "first"
    );
    assert_eq!(
        caches.active.get_block_scope(path, 5).unwrap().word,
        "second"
    );
    assert_eq!(
        caches
            .active
            .block_scope_identifier(path, 5, &caches.identifiers)
            .unwrap()
            .name,
        "second"
    );

    // Every structural getter is a no-op for another file
    // (activeFileCache.ts:166-168).
    let other = Path::new("/w/scripts/elsewhere.rs2");
    assert!(caches.active.get_block_scope(other, 0).is_none());
    assert!(caches
        .active
        .block_scope_identifier(other, 5, &caches.identifiers)
        .is_none());
    assert!(caches
        .active
        .local_var_names(other, 2, &caches.identifiers)
        .is_empty());
}

#[test]
fn local_variables_are_scoped_to_their_code_block() {
    let fixture = script_fixture();
    let caches = populated_script_cache();

    let first = caches
        .active
        .item_at(
            &fixture.path,
            2,
            fixture.word_start(2, 0),
            &caches.identifiers,
        )
        .unwrap();
    let second = caches
        .active
        .item_at(
            &fixture.path,
            5,
            fixture.word_start(5, 0),
            &caches.identifiers,
        )
        .unwrap();

    assert_eq!(first.result.word, "count");
    assert_eq!(second.result.word, "count");
    // Same name, different block: different identifiers.
    assert_eq!(
        first.identifier.unwrap().declaration.as_ref().unwrap().1 .0,
        0
    );
    assert_eq!(
        second
            .identifier
            .unwrap()
            .declaration
            .as_ref()
            .unwrap()
            .1
             .0,
        4
    );
    // activeFileCache.ts:413-423 — the synthetic hover code block.
    assert_eq!(
        first.identifier.unwrap().block.as_deref(),
        Some("int $count (parameter)")
    );
    // The reference is recorded on the declaration's identifier.
    assert!(first.identifier.unwrap().references[&fixture.path].contains(&(2, 1, 5)));
}

#[test]
fn local_variable_names_are_filtered_by_declaration_line() {
    let fixture = script_fixture();
    let caches = populated_script_cache();

    // `$total` is declared on line 1, so it is not in scope on line 0.
    assert_eq!(
        caches
            .active
            .local_var_names(&fixture.path, 0, &caches.identifiers),
        vec![("count".to_string(), "parameter (int)".to_string())]
    );
    let mut names = caches
        .active
        .local_var_names(&fixture.path, 2, &caches.identifiers);
    names.sort();
    assert_eq!(
        names,
        vec![
            ("count".to_string(), "parameter (int)".to_string()),
            ("total".to_string(), "local variable (int)".to_string()),
        ]
    );
    // The second block only sees its own.
    assert_eq!(
        caches
            .active
            .local_var_names(&fixture.path, 5, &caches.identifiers),
        vec![("count".to_string(), "parameter (int)".to_string())]
    );
}

#[test]
fn matches_are_found_by_line_and_column() {
    let fixture = script_fixture();
    let caches = populated_script_cache();
    let start = fixture.word_start(0, 1);

    assert_eq!(
        caches
            .active
            .get_by_line_index(&fixture.path, 0, start)
            .unwrap()
            .word,
        "first"
    );
    assert_eq!(
        caches
            .active
            .get_by_line_index(&fixture.path, 0, start + 2)
            .unwrap()
            .word,
        "first"
    );
    assert!(caches
        .active
        .get_by_line_index(&fixture.path, 0, start - 1)
        .is_none());
    assert!(caches
        .active
        .get_by_line_index(&fixture.path, 3, 0)
        .is_none());
    assert!(caches
        .active
        .get_by_line_index(Path::new("/w/scripts/other.rs2"), 0, start)
        .is_none());
    assert_eq!(caches.active.all_matches().len(), 9);
    assert!(caches.active.is_for(&fixture.path));
}

#[test]
fn switch_statements_are_cached_by_brace_depth() {
    let fixture = Fixture::new(
        "/w/scripts/switch.rs2",
        &[
            "[proc,pick](int $x)",
            "switch_obj ($x) {",
            "  case bronze_axe :",
            "}",
            "switch_bogus ($x) {",
            "  case 1 :",
            "}",
        ],
    );
    let mut caches = Caches::new();
    caches
        .active
        .init(fixture.path.clone(), fixture.tokens.clone());
    for result in [
        fixture.result(1, 0, MatchTypeId::Keyword, false),
        fixture.result(4, 0, MatchTypeId::Keyword, false),
    ] {
        caches.active.process_match(result, &caches.identifiers);
    }

    // The switch keyword sits at brace depth 0 and applies at depth 1.
    assert_eq!(
        caches.active.get_switch_type(&fixture.path, 2, 1),
        Some(MatchTypeId::Obj)
    );
    assert_eq!(caches.active.get_switch_type(&fixture.path, 2, 0), None);
    // dataTypeToMatchId falls back to SKIP for an unknown type keyword.
    assert_eq!(
        caches.active.get_switch_type(&fixture.path, 5, 1),
        Some(MatchTypeId::Skip)
    );
    assert_eq!(
        caches
            .active
            .get_switch_type(Path::new("/w/scripts/other.rs2"), 2, 1),
        None
    );
}

#[test]
fn get_call_identifier_walks_back_and_falls_back_to_the_queue_argument() {
    let fixture = Fixture::new(
        "/w/scripts/calls.rs2",
        &[
            "[proc,caller](int $x)",
            "~other(5);",
            "queue(my_queue, calc($x, 1));",
        ],
    );
    // Preconditions from the tokenizer: the nested call word carries the
    // enclosing call's name and index.
    let calc = &fixture.tokens[2].words[2];
    assert_eq!(calc.value, "calc");
    assert_eq!(calc.call_name.as_deref(), Some("queue"));
    assert_eq!(calc.call_name_index, Some(0));

    let mut caches = Caches::new();
    put_declaration(
        &mut caches,
        "other",
        MatchTypeId::Proc,
        &fixture.path,
        (9, 6, 10),
    );
    put_declaration(
        &mut caches,
        "my_queue",
        MatchTypeId::Queue,
        &fixture.path,
        (20, 6, 13),
    );
    caches
        .active
        .init(fixture.path.clone(), fixture.tokens.clone());
    caches.active.process_match(
        fixture.result(1, 0, MatchTypeId::Proc, false),
        &caches.identifiers,
    );

    // Direct hit on the call line.
    assert_eq!(
        caches
            .active
            .get_call_identifier(&fixture.path, &caches.identifiers, 1, "other", 0)
            .unwrap()
            .name,
        "other"
    );
    // Up to ten lines back (activeFileCache.ts:133).
    assert_eq!(
        caches
            .active
            .get_call_identifier(&fixture.path, &caches.identifiers, 5, "other", 0)
            .unwrap()
            .name,
        "other"
    );
    assert!(caches
        .active
        .get_call_identifier(&fixture.path, &caches.identifiers, 12, "other", 0)
        .is_none());
    // QUEUE_REGEX special case (activeFileCache.ts:138-144): `calc` has no
    // identifier, and it is called inside `queue(...)`, so the queue argument
    // resolves instead.
    assert_eq!(
        caches
            .active
            .get_call_identifier(&fixture.path, &caches.identifiers, 2, "calc", 2)
            .unwrap()
            .name,
        "my_queue"
    );
}

#[test]
fn insert_line_matches_merges_into_column_order() {
    let fixture = Fixture::new("/w/scripts/calls.rs2", &["queue(my_queue, 1);"]);
    let mut caches = Caches::new();
    caches
        .active
        .init(fixture.path.clone(), fixture.tokens.clone());
    caches.active.process_match(
        fixture.result(0, 1, MatchTypeId::Queue, false),
        &caches.identifiers,
    );
    caches.active.insert_line_matches(vec![
        fixture.result(0, 2, MatchTypeId::Number, false),
        fixture.result(0, 0, MatchTypeId::Command, false),
    ]);

    let words: Vec<&str> = caches
        .active
        .matches_on_line(0)
        .iter()
        .map(|range| range.data.word.as_str())
        .collect();
    assert_eq!(words, vec!["queue", "my_queue", "1"]);
    assert_eq!(
        caches
            .active
            .get_by_line_index(&fixture.path, 0, fixture.word_start(0, 2))
            .unwrap()
            .word,
        "1"
    );
}

#[test]
fn clearing_the_active_cache_drops_everything() {
    let fixture = script_fixture();
    let mut caches = populated_script_cache();
    caches.active.clear();
    assert!(caches.active.file().is_none());
    assert!(caches.active.get_block_scope(&fixture.path, 2).is_none());
    assert!(caches
        .active
        .get_by_line_index(&fixture.path, 0, 6)
        .is_none());
    assert!(caches
        .active
        .local_var_names(&fixture.path, 2, &caches.identifiers)
        .is_empty());
    assert!(caches.active.all_matches().is_empty());
}
