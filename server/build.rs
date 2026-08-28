use std::path::Path;

fn main() {
    // The two grammars that are not published as crates, compiled from the
    // `parser.c` files committed in this repo.
    compile_grammar(
        Path::new("../tree-sitter-confscript/src"),
        &["parser.c"],
        "tree-sitter-confscript",
    );
    compile_grammar(
        Path::new("../tree-sitter-linedata/src"),
        &["parser.c"],
        "tree-sitter-linedata",
    );

    // The pinned `tree-sitter-runescript` rev (cf85bbd5) ships an external
    // scanner in `src/scanner.c`, but its `bindings/rust/build.rs` still has
    // the scanner block commented out, so the crate compiles `parser.c` alone
    // and every `tree_sitter_runescript_external_scanner_*` symbol is left
    // undefined at link time. We supply that one translation unit ourselves
    // from a verbatim copy under `vendor/`. See server/README.md.
    compile_grammar(
        Path::new("vendor/tree-sitter-runescript/src"),
        &["scanner.c"],
        "tree-sitter-runescript-scanner",
    );
}

fn compile_grammar(src_dir: &Path, files: &[&str], lib_name: &str) {
    let mut build = cc::Build::new();
    build.std("c11").include(src_dir);
    // Generated parsers are noisy under -Wall/-Wextra and we do not own them.
    build.warnings(false);
    if build.get_compiler().is_like_msvc() {
        build.flag("-utf-8");
    }

    for file in files {
        let path = src_dir.join(file);
        assert!(
            path.exists(),
            "grammar source {} not found (expected it committed in this repo)",
            path.display()
        );
        build.file(&path);
        println!("cargo:rerun-if-changed={}", path.display());
    }

    build.compile(lib_name);
    println!(
        "cargo:rerun-if-changed={}",
        src_dir.join("tree_sitter").display()
    );
}
