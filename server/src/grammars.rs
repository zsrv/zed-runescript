//! tree-sitter grammar linkage.
//!
//! `runescript` comes from the pinned git dependency; `confscript` and
//! `linedata` are compiled from the `parser.c` files committed in this repo by
//! `build.rs`, and are wired up here exactly the way `tree-sitter-runescript`'s
//! `bindings/rust/lib.rs` does it.

use tree_sitter::Language;
use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_confscript() -> *const ();
    fn tree_sitter_linedata() -> *const ();
}

/// The tree-sitter `LanguageFn` for the confscript grammar.
pub const CONFSCRIPT: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_confscript) };

/// The tree-sitter `LanguageFn` for the linedata grammar.
pub const LINEDATA: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_linedata) };

/// Grammar for `.rs2` / `.cs2` / `.ls2` / `.ss2` / `.gs2` scripts.
pub fn runescript() -> Language {
    tree_sitter_runescript::LANGUAGE.into()
}

/// Grammar for the `*config` / `interface` family.
pub fn confscript() -> Language {
    CONFSCRIPT.into()
}

/// Grammar for line-oriented data files (`.pack`, `.order`, …).
pub fn linedata() -> Language {
    LINEDATA.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::Parser;

    fn parse(language: Language, source: &str) -> tree_sitter::Tree {
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .expect("grammar is ABI-compatible with the linked tree-sitter runtime");
        parser.parse(source, None).expect("parse produced a tree")
    }

    #[test]
    fn runescript_grammar_parses_a_proc() {
        let tree = parse(runescript(), "[proc,x]\n");
        assert_eq!(tree.root_node().kind(), "source_file");
        assert!(!tree.root_node().has_error());
    }

    #[test]
    fn confscript_grammar_parses_a_section() {
        let tree = parse(confscript(), "[a]\nb=c\n");
        assert_eq!(tree.root_node().kind(), "source_file");
        assert!(!tree.root_node().has_error());
    }

    #[test]
    fn linedata_grammar_parses_a_pack_line() {
        let tree = parse(linedata(), "0\tinv_add\n");
        assert_eq!(tree.root_node().kind(), "source_file");
    }

    #[test]
    fn broken_input_yields_errors_but_never_panics() {
        // Features must not require a clean parse (design spec, "Parsing
        // strategy"): mid-edit garbage has to come back as a tree, not a panic.
        let tree = parse(runescript(), "[proc,\n  ~~~ $$$ (((\n");
        assert_eq!(tree.root_node().kind(), "source_file");
    }
}
