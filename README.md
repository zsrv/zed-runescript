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

Note that `.cs2`, `.ls2`, `.ss2` and `.gs2` get full highlighting here — in the VS Code
extension those suffixes were registered but had no grammar attached.

Highlighting for the LostCity **config** file formats (`.obj`, `.loc`, `.npc`, `.enum`,
`.varp`, …) is not part of this release; it is added in a later change together with a
dedicated `confscript` grammar. This README will be extended when that lands.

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
