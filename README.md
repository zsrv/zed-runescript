# RuneScript for Zed

A [Zed](https://zed.dev) extension providing language support for **RuneScript**.

## What this provides

- **Syntax highlighting** for RuneScript files: `.rs2`, `.cs2`, `.ls2`, `.ss2`, `.gs2`.
  Highlighting is driven by the [tree-sitter-runescript](https://github.com/LostCityRS/tree-sitter-runescript)
  grammar, so it understands the real structure of the language — script headers,
  local (`$`), game (`%`, `.%`) and constant (`^`) variables, `~proc` / `@label` calls,
  `def_*` declarations, `switch_*` blocks, `calc(...)` arithmetic, coord literals, and
  string interpolation / tags inside string literals.
- **Outline view**: every `[trigger,subject]` script block appears as an outline item,
  with the trigger shown as context and the subject as the item name.
- **Bracket matching and auto-close** for `()`, `{}`, `[]`, `""` and `''`, with quotes
  suppressed inside strings.
- **Auto-indent** inside `{ ... }` and `( ... )` blocks.
- **Comment toggling** for `//` line comments and `/* */` block comments.
- **20 snippets** ported from the VS Code extension: dialogue helpers (`chatnpc`,
  `chatplayer`, `mes`, `mesbox`, `objbox`), multi-option menus (`multi2`…`multi5` and
  their `_header` variants), `proc` / `label` scaffolds (with and without params), a
  drop-table skeleton (`drop`) and `givexp`.
- **A second language, "RuneScript Config"**, for the LostCity config formats. It is
  driven by `confscript`, a small tree-sitter grammar authored in this repository
  (`tree-sitter-confscript/`), which covers `[section]` headers,
  `key=value,value,…` properties and `//` / `/* */` comments. Values are classified in
  the highlight queries rather than the grammar: numbers (`2000`, `-1`, `0x8256`),
  measurements (`2lb`), underscore coordinates (`0_50_50_12`), booleans
  (`yes`/`no`/`true`/`false`) and `^constant` references. Section headers appear in the
  outline view, and `[`/`]` auto-close and match. Registered suffixes:

  `.obj` `.loc` `.npc` `.dbtable` `.dbrow` `.param` `.struct` `.enum` `.varp`
  `.varbit` `.varn` `.vars` `.inv` `.seq` `.spotanim` `.mesanim` `.idk` `.hunt`
  `.constant` `.if` `.flo` `.pack`

  One grammar plus query-level classification stands in for the ~19 near-identical
  TextMate grammars the VS Code extension shipped.

The RuneScript tree-sitter grammar was written for `.rs2` and `.cs2`. `.ls2`, `.ss2`
and `.gs2` belong to the same syntax family and are highlighted with the same grammar,
so coverage of anything specific to those dialects is not guaranteed — but in the VS
Code extension those suffixes were registered with no grammar attached at all.

## Installing as a dev extension

This extension is not (yet) published to the Zed extension registry, so install it
locally:

1. Clone this repository.
2. Open Zed and go to **Extensions** (`zed: extensions` from the command palette).
3. Click **Install Dev Extension**.
4. Select the directory containing this `README.md` (the one with `extension.toml`).

Zed then clones and compiles the tree-sitter grammar itself into a `grammars/`
directory inside the extension — that directory is generated output and is gitignored,
so there is nothing to build by hand and no toolchain to install.

To pick up changes to the query files, reload the dev extension from the Extensions
page (or restart Zed).

### Publishing note

`extension.toml` currently points `[grammars.confscript].repository` at a local
`file:///…` URL for this clone, because the `confscript` grammar lives inside this
repository and Zed resolves every grammar by `repository` + `commit`. That works for a
dev extension on this machine only.

Before publishing to the Zed extension registry, push this repository (or the grammar
on its own) to GitHub and change `[grammars.confscript]` to the public URL together
with the commit that contains `tree-sitter-confscript/src/`:

```toml
[grammars.confscript]
repository = "https://github.com/LostCityRS/zed-runescript"
commit = "<sha of the pushed commit containing tree-sitter-confscript/src>"
path = "tree-sitter-confscript"
```

Whenever `tree-sitter-confscript/grammar.js` changes, re-run
`npx tree-sitter-cli@0.24.7 generate` in `tree-sitter-confscript/`, commit the
regenerated `src/`, and bump that `commit` — Zed compiles the committed `src/parser.c`
and never runs `generate` itself.

## Differences from the VS Code extension

This is a port of the [RuneScriptLanguage](https://github.com/LostCityRS/RuneScriptLanguage)
VS Code extension. The following features from that extension are deliberately **not**
included:

- **No hover, completion, go-to-definition, find-references, rename, signature help,
  diagnostics, color pickers, inlay decorations or CodeLens.** In VS Code these are
  implemented as an in-process TypeScript "smart layer" that indexes the project.
  Zed only exposes those capabilities to extensions through the Language Server
  Protocol, and no RuneScript language server exists to plug in. Porting the smart
  layer would mean writing that language server first, which is out of scope here.
- **No file-type icons.** A Zed extension can ship a complete icon theme, but it
  cannot contribute icons for individual file types the way a VS Code extension can.
- **No support for `.order`, `.opt` and `.jm2` files.** `.order` and `.opt` files are
  essentially bare lists of numbers and names with no syntax worth highlighting, and
  `.jm2` files are map dumps whose value in VS Code came from CodeLens and editor
  decorations — features that cannot be ported (see above).

## License

See the upstream LostCityRS projects for licensing of the grammar and the original
VS Code extension.
