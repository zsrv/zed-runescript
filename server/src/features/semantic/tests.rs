//! Semantic tokens — `src/provider/semanticTokensProvider.ts`, the V§3.2
//! `semanticTokenConfig` flags, and the rs2 fallback of `:62-80`.

use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{SemanticToken, SemanticTokenType, Url};

use super::{delta, legend, semantic_tokens, TOKEN_TYPES};
use crate::scan::{self, World};

// --------------------------------------------------------------------------
// the legend — src/enum/semanticTokens.ts
// --------------------------------------------------------------------------

#[test]
fn the_legend_is_the_twenty_two_standard_types_in_the_references_order() {
    let types: Vec<&str> = TOKEN_TYPES.iter().map(SemanticTokenType::as_str).collect();
    assert_eq!(
        types,
        vec![
            "namespace",
            "class",
            "enum",
            "interface",
            "struct",
            "typeParameter",
            "type",
            "parameter",
            "variable",
            "property",
            "enumMember",
            "event",
            "function",
            "method",
            "macro",
            "keyword",
            "modifier",
            "comment",
            "string",
            "number",
            "regexp",
            "operator",
        ]
    );
    let legend = legend();
    assert_eq!(legend.token_types.len(), 22);
    assert_eq!(legend.token_types, TOKEN_TYPES.to_vec());
    assert!(
        legend.token_modifiers.is_empty(),
        "`tokenModifiers` is `[]` — `:11`"
    );
}

/// The index of a token type in the legend, which is what goes on the wire.
fn index_of(name: &str) -> u32 {
    TOKEN_TYPES
        .iter()
        .position(|kind| kind.as_str() == name)
        .expect("a legend type") as u32
}

// --------------------------------------------------------------------------
// fixture
// --------------------------------------------------------------------------

const ENGINE_RS2: &str = "\
[command,inv_add](inv $inv, obj $obj, int $count)(int)
[command,mes](string $text)
";
const SCRIPT_PACK: &str = "0=inv_add\n1=mes\n";

/// A LOC declaration (`[oak_tree]` in a `.loc`) is the reference's one
/// declaration-only `function` override that a config file can carry.
const TREES_LOC: &str = "\
[oak_tree]
name=Oak tree
model1=model_oak
";
const LOC_PACK: &str = "0=oak_tree\n";

/// `a_proc` is a PROC declaration (no override — no token), `inv_add` is a
/// COMMAND reference (COMMAND is the one type whose `reference` is `function`
/// too), and `bank_inv` is an INV reference — INV overrides only its
/// *declaration*, so the reference carries no token.
const A_RS2: &str = "\
[proc,a_proc](int $count)(int)
inv_add(bank_inv, obj_bones, $count);
return($count);
";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn build() -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-semantic-")
                .tempdir()
                .expect("tempdir"),
        };
        fixture.write("engine.rs2", ENGINE_RS2);
        fixture.write("script.pack", SCRIPT_PACK);
        fixture.write("scripts/a.rs2", A_RS2);
        fixture.write("data/trees.loc", TREES_LOC);
        fixture.write("pack/loc.pack", LOC_PACK);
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

/// The tokens as `(line, start, length, type name)`, undoing the relative
/// encoding so the assertions read like the source.
fn absolute(tokens: &[SemanticToken]) -> Vec<(u32, u32, u32, &'static str)> {
    let mut line = 0;
    let mut start = 0;
    let mut out = Vec::new();
    for token in tokens {
        if token.delta_line == 0 {
            start += token.delta_start;
        } else {
            line += token.delta_line;
            start = token.delta_start;
        }
        out.push((
            line,
            start,
            token.length,
            TOKEN_TYPES[token.token_type as usize].as_str(),
        ));
    }
    out
}

// --------------------------------------------------------------------------
// the gated path — semanticTokensProvider.ts:30-53
// --------------------------------------------------------------------------

#[test]
fn a_loc_declaration_is_a_function_token() {
    // `matchType.ts:85` — LOC's `semanticTokenConfig.declaration` is
    // `SemanticTokenType.Function`.
    let fixture = Fixture::build();
    let world = fixture.scanned("data/trees.loc");
    let tokens = semantic_tokens(&world, &fixture.url("data/trees.loc"));
    assert_eq!(
        absolute(&tokens),
        vec![(0, 1, 8, "function")],
        "`oak_tree` inside the `[…]` header, and nothing else in the file"
    );
    assert_eq!(tokens[0].token_type, index_of("function"));
    assert_eq!(tokens[0].token_modifiers_bitset, 0);
}

#[test]
fn a_command_reference_is_a_function_token_and_a_proc_is_not() {
    // COMMAND is the only match type whose *reference* is a function
    // (`matchType.ts:149`); PROC has no `semanticTokenConfig` at all.
    let fixture = Fixture::build();
    let world = fixture.scanned("scripts/a.rs2");
    let tokens = absolute(&semantic_tokens(&world, &fixture.url("scripts/a.rs2")));
    assert_eq!(
        tokens,
        vec![(1, 0, 7, "function")],
        "only `inv_add` on line 1"
    );
}

#[test]
fn a_command_declaration_is_a_function_token_too() {
    let fixture = Fixture::build();
    let world = fixture.scanned("engine.rs2");
    let tokens = absolute(&semantic_tokens(&world, &fixture.url("engine.rs2")));
    assert_eq!(
        tokens,
        vec![(0, 9, 7, "function"), (1, 9, 3, "function")],
        "`inv_add` and `mes`, both declarations"
    );
}

#[test]
fn only_the_document_the_active_cache_was_built_for_gets_tokens() {
    // `:31-33` — and here it is also what keeps the unguarded `getAllMatches`
    // accessor from answering with another file's matches.
    let fixture = Fixture::build();
    let mut world = fixture.scanned("scripts/a.rs2");
    fixture.open(&mut world, "engine.rs2");
    assert!(
        semantic_tokens(&world, &fixture.url("scripts/a.rs2")).is_empty(),
        "the active cache now holds engine.rs2"
    );
    assert!(!semantic_tokens(&world, &fixture.url("engine.rs2")).is_empty());
}

// --------------------------------------------------------------------------
// the ungated rs2 fallback — semanticTokensProvider.ts:21-28, 62-80
// --------------------------------------------------------------------------

/// A workspace with no `script.pack`, so `isAdvancedFeaturesEnabled` is false
/// for every `.rs2` in it.
fn ungated() -> (Fixture, World) {
    let fixture = Fixture {
        dir: tempfile::Builder::new()
            .prefix("runescript-semantic-ungated-")
            .tempdir()
            .expect("tempdir"),
    };
    fixture.write(
        "scripts/a.rs2",
        "[proc,a_proc](int $count)(int)\nif ($count > 0) {\n  mes(\"hi\");\n}\n",
    );
    fixture.write("data/trees.loc", TREES_LOC);
    let mut world = World::new();
    world.roots = vec![fixture.root().to_path_buf()];
    scan::full_scan(fixture.root(), &mut world);
    fixture.open(&mut world, "scripts/a.rs2");
    (fixture, world)
}

#[test]
fn without_the_gate_an_rs2_falls_back_to_marking_word_followed_by_a_paren() {
    let (fixture, world) = ungated();
    assert!(
        !world.features_enabled(&fixture.path("scripts/a.rs2")),
        "the fixture has no script.pack"
    );
    let tokens = absolute(&semantic_tokens(&world, &fixture.url("scripts/a.rs2")));
    assert_eq!(
        tokens,
        vec![(2, 2, 3, "function")],
        "`mes(` only: `proc` and `int` are types, `if` is a keyword, and \
         `a_proc` is not followed by `(`"
    );
}

#[test]
fn without_the_gate_a_config_file_gets_no_tokens_at_all() {
    // `:22-24` — the fallback is `type === 'rs2'` only.
    let (fixture, mut world) = ungated();
    fixture.open(&mut world, "data/trees.loc");
    assert!(semantic_tokens(&world, &fixture.url("data/trees.loc")).is_empty());
}

// --------------------------------------------------------------------------
// delta
// --------------------------------------------------------------------------

fn token(delta_line: u32, delta_start: u32, length: u32) -> SemanticToken {
    SemanticToken {
        delta_line,
        delta_start,
        length,
        token_type: 12,
        token_modifiers_bitset: 0,
    }
}

#[test]
fn an_unchanged_document_produces_no_edits() {
    let tokens = vec![token(0, 1, 8), token(2, 0, 7)];
    assert!(delta(&tokens, &tokens).is_empty());
}

#[test]
fn a_delta_is_one_edit_over_the_span_that_actually_differs() {
    let before = vec![token(0, 1, 8), token(2, 0, 7), token(1, 4, 3)];
    let after = vec![token(0, 1, 8), token(2, 0, 9), token(1, 4, 3)];
    // Five `u32`s per token: the common prefix is one token, the common suffix
    // is one token, so exactly the middle token is replaced.
    assert_eq!(
        delta(&before, &after),
        vec![tower_lsp::lsp_types::SemanticTokensEdit {
            start: 5,
            delete_count: 5,
            data: Some(vec![token(2, 0, 9)]),
        }]
    );
}

#[test]
fn an_appended_token_is_an_insertion_with_nothing_deleted() {
    let before = vec![token(0, 1, 8)];
    let after = vec![token(0, 1, 8), token(2, 0, 7)];
    assert_eq!(
        delta(&before, &after),
        vec![tower_lsp::lsp_types::SemanticTokensEdit {
            start: 5,
            delete_count: 0,
            data: Some(vec![token(2, 0, 7)]),
        }]
    );
}

#[test]
fn a_removed_token_is_a_deletion_with_nothing_inserted() {
    let before = vec![token(0, 1, 8), token(2, 0, 7)];
    let after = vec![token(0, 1, 8)];
    assert_eq!(
        delta(&before, &after),
        vec![tower_lsp::lsp_types::SemanticTokensEdit {
            start: 5,
            delete_count: 5,
            data: Some(Vec::new()),
        }]
    );
}

// --------------------------------------------------------------------------
// the blanket string rule — semanticTokensProvider.ts:42-44
// --------------------------------------------------------------------------

#[test]
fn a_reference_only_match_inside_a_string_is_a_property() {
    // `:42-44` — the one rule that is not a `semanticTokenConfig` override.
    // `npc_findhero` is declared to take a `category`, so its argument is a
    // CATEGORY reference (`referenceOnly`) even written inside quotes.
    let fixture = Fixture::build();
    fixture.write(
        "engine.rs2",
        "[command,mes](string $text)\n[command,npc_findhero](category $cat)\n",
    );
    fixture.write("script.pack", "0=mes\n1=npc_findhero\n");
    fixture.write(
        "scripts/b.rs2",
        "[proc,b_proc]()\nnpc_findhero(\"tree_cat\");\n",
    );
    let mut world = World::new();
    world.roots = vec![fixture.root().to_path_buf()];
    scan::full_scan(fixture.root(), &mut world);
    fixture.open(&mut world, "scripts/b.rs2");
    assert_eq!(
        absolute(&semantic_tokens(&world, &fixture.url("scripts/b.rs2"))),
        vec![(1, 0, 12, "function"), (1, 14, 8, "property")],
        "the COMMAND reference, then the quoted CATEGORY"
    );
}
