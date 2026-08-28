# runescript-language-server

A Rust LSP server for the RuneScript / LostCity config file family, ported from
the [RuneScriptLanguage VS Code extension][ref] and wired into this Zed
extension.

```sh
cd server
cargo build --release   # target/release/runescript-language-server
cargo test
```

The crate is deliberately **not** part of a workspace with the extension root:
`server/Cargo.toml` carries an empty `[workspace]` table so the wasm extension
crate (added later, at the repo root per Zed convention) never pulls it into a
wasm build.

## Conventions

- **Columns are UTF-8 byte offsets** everywhere inside the server. Zed speaks
  UTF-16 positions only, and the conversion lives exclusively in `src/text.rs`
  (`to_lsp_position` / `from_lsp_position`). Nothing else should call
  `encode_utf16()`.
- Capabilities are advertised **statically** in `initialize` (Zed does not
  handle dynamic registration for references, documentHighlight, and friends),
  and are **never advertised as `false`** — Zed treats `Some(false)` /
  `OneOf::Left(false)` as unsupported, so a capability we cannot serve is
  omitted entirely.

## Grammars

Three tree-sitter grammars are linked in:

| Grammar | Source |
|---|---|
| `runescript` | git dependency on [LostCityRS/tree-sitter-runescript][ts-rs], pinned to `cf85bbd5da0c5ad243301d889c7f84d790a4cae4` (the same rev `extension.toml` pins) |
| `confscript` | `../tree-sitter-confscript/src/parser.c`, compiled by `build.rs` |
| `linedata` | `../tree-sitter-linedata/src/parser.c`, compiled by `build.rs` |

## Deliberate deviations

Per the design spec, every deliberate deviation from the reference or the plan
is recorded here.

- **`vendor/tree-sitter-runescript/src/scanner.c`.** The pinned
  `tree-sitter-runescript` rev ships an external scanner at `src/scanner.c`,
  but its `bindings/rust/build.rs` still has the scanner block commented out.
  The published Rust crate therefore compiles `parser.c` alone and leaves every
  `tree_sitter_runescript_external_scanner_*` symbol undefined, which fails at
  link time. `build.rs` compiles a verbatim copy of that one translation unit
  (plus the grammar's `tree_sitter/*.h`, byte-identical to the copies already
  committed under `tree-sitter-confscript/src/`) from `vendor/`. Re-copy them if
  the pinned rev ever moves; delete them if upstream fixes its build script.
- **`FileKind::is_rs2_family()` covers `.rs2`, `.cs2`, `.ls2`, `.ss2`, `.gs2`.**
  The reference only ever tested `fileInfo.type === 'rs2'`, because it
  registered no providers for the other four script languages. This extension
  does bind the server to all five, so they share the RuneScript matcher engine.
  Strictly additive: those files previously got no smart features at all.
- **`src/lib.rs`.** The crate is a library plus a thin binary rather than a bare
  binary, so the modules form a real public API instead of needing crate-wide
  `#![allow(dead_code)]` while features land task by task.

[ref]: https://github.com/LostCityRS/RuneScriptLanguage
[ts-rs]: https://github.com/LostCityRS/tree-sitter-runescript
