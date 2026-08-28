# RuneScript for Zed

A [Zed](https://zed.dev) extension providing language support for **RuneScript**.

It is a port of the [RuneScriptLanguage](https://github.com/LostCityRS/RuneScriptLanguage)
VS Code extension, and registers the same 30 languages that extension does.

## Supported languages

Each VS Code language ID is a separate Zed language, so file-type associations,
display names and per-language settings match the VS Code extension one for one.
Highlighting is provided by one of three tree-sitter grammars.

| Language | Extension | Grammar |
| --- | --- | --- |
| RuneScript | `.rs2` | `runescript` |
| ClientScript | `.cs2` | `runescript` |
| LobbyScript | `.ls2` | `runescript` |
| ServerScript | `.ss2` | `runescript` |
| GlobalScript | `.gs2` | `runescript` |
| Object Config | `.obj` | `confscript` |
| Location Config | `.loc` | `confscript` |
| NPC Config | `.npc` | `confscript` |
| Database Table Config | `.dbtable` | `confscript` |
| Database Row Config | `.dbrow` | `confscript` |
| Param Config | `.param` | `confscript` |
| Struct Config | `.struct` | `confscript` |
| Enum Config | `.enum` | `confscript` |
| Var Player Config | `.varp` | `confscript` |
| Var Bit Config | `.varbit` | `confscript` |
| Var NPC Config | `.varn` | `confscript` |
| Var Shared Config | `.vars` | `confscript` |
| Inventory Config | `.inv` | `confscript` |
| Sequence Config | `.seq` | `confscript` |
| Spot Animation Config | `.spotanim` | `confscript` |
| Message Animation Config | `.mesanim` | `confscript` |
| Identity Kit Config | `.idk` | `confscript` |
| Hunt Mode Config | `.hunt` | `confscript` |
| Constants | `.constant` | `confscript` |
| Interface | `.if` | `confscript` |
| Floor Config | `.flo` | `confscript` |
| Pack File | `.pack` | `confscript` |
| Pack Order File | `.order` | `linedata` |
| Image Options | `.opt` | `linedata` |
| Map | `.jm2` | `linedata` |

### The `runescript` grammar (script files)

Highlighting is driven by the
[tree-sitter-runescript](https://github.com/LostCityRS/tree-sitter-runescript) grammar,
so it understands the real structure of the language — script headers, local (`$`),
game (`%`, `.%`) and constant (`^`) variables, `~proc` / `@label` calls, `def_*`
declarations, `switch_*` blocks, `calc(...)` arithmetic, coord literals, and string
interpolation / tags inside string literals.

- **Outline view**: every `[trigger,subject]` script block appears as an outline item,
  with the trigger shown as context and the subject as the item name.
- **Bracket matching** for `()`, `{}` and `[]`, plus **auto-closing pairs** for those
  three and for `""` and `''` — the quote pairs are suppressed inside strings and
  comments.
- **Auto-indent** inside `{ ... }` and `( ... )` blocks.
- **Comment toggling** for `//` line comments and `/* */` block comments.
- **20 snippets** for RuneScript (`.rs2`) only, ported from the VS Code extension:
  dialogue helpers (`chatnpc`, `chatplayer`, `mes`, `mesbox`, `objbox`,
  `doubleobjbox`), multi-option menus (`multi2`…`multi5` and their `_header`
  variants), `proc` / `label` scaffolds (with and without params), a drop-table
  skeleton (`drop`) and `givexp`.

The grammar was written for `.rs2` and `.cs2`. `.ls2`, `.ss2` and `.gs2` use the
RuneScript grammar too (the VS Code extension gave them no highlighting at all), so
coverage of anything specific to those dialects is not guaranteed.

The pinned upstream grammar also does not yet handle the var-args `queue*`-family call
forms, so some real scripts show unhighlighted or error regions around them (an
upstream limitation, tracked at
[LostCityRS/tree-sitter-runescript](https://github.com/LostCityRS/tree-sitter-runescript)).

### The `confscript` grammar (config files)

`confscript` is a small tree-sitter grammar authored in this repository
(`tree-sitter-confscript/`). It covers `[section]` headers, `key=value,value,…`
properties and `//` line comments. Values are classified in the highlight queries
rather than the grammar: numbers (`2000`, `-1`, `0x8256`), measurements (`2lb`),
underscore coordinates (`0_50_50_12`), booleans (`yes`/`no`/`true`/`false`) and
`^constant` references. Section headers appear in the outline view; `[`/`]` match and
auto-close, and `"` auto-closes too.

One grammar plus query-level classification stands in for the ~19 near-identical
TextMate grammars the VS Code extension shipped; the 22 config languages above share
it.

The editor offers `/* */` block-comment toggling for these files, matching the VS Code
extension's `confscript` language configuration. Note that the game packer itself only
honors `//` at the start of a line — the block-comment binding is an editor
convenience for parity, not a format the packer understands.

### The `linedata` grammar (data files)

`.order`, `.opt` and `.jm2` are not key=value formats, so they get a third grammar
authored here (`tree-sitter-linedata/`): a flat tokenizer that imposes no line
structure and only classifies tokens. It highlights integers, `NxN` sizes, `====`
section dividers and comments. Any input is valid by construction, so it never
produces parse errors.

## Known limitations

The `confscript` grammar parses the whole LostCityRS/Content config corpus
(1184/1184 files) without errors, but a few constructs are still unsupported or
diverge from the packer:

- A value ending in a bare `/` immediately before the end of the line fails to parse
  (`ratio=1/`). A `/` in the middle of a value (`1/2`) is fine.
- A trailing `//` after a value is highlighted as a comment, but the game packer
  treats only whole lines starting with `//` as comments — so on such a line the
  packer considers `// …` part of the value.
- A leading empty value (`key=,x`) is not accepted; empty values elsewhere
  (`key=`, `key=a,b,`) are.

Beyond that:

- `.order`, `.opt` and `.jm2` get token-level highlighting only — numbers, sizes,
  `====` dividers and comments. There is no line structure, no outline and no
  semantic understanding of what the numbers mean.

## Installing as a dev extension

This extension is not (yet) published to the Zed extension registry, so install it
locally:

1. Clone this repository.
2. Open Zed and go to **Extensions** (`zed: extensions` from the command palette).
3. Click **Install Dev Extension**.
4. Select the directory containing this `README.md` (the one with `extension.toml`).

Zed then clones and compiles the tree-sitter grammars itself into a `grammars/`
directory inside the extension — that directory is generated output and is gitignored,
so there is nothing to build by hand and no toolchain to install.

To pick up changes to the query files, reload the dev extension from the Extensions
page (or restart Zed).

### Publishing checklist

This extension is not ready to publish yet. Before submitting it to the Zed extension
registry:

1. **Swap the `confscript` and `linedata` grammar sources from `file://` to GitHub.**
   `extension.toml` currently points `[grammars.confscript].repository` and
   `[grammars.linedata].repository` at a local `file:///…` URL for this clone, because
   both grammars live inside this repository and Zed resolves every grammar by
   `repository` + `commit`. That works for a dev extension on this machine only. Push
   this repository to `https://github.com/zsrv/zed-runescript` and change both entries
   to that public URL, together with the commit that contains the corresponding
   `src/`:

   ```toml
   [grammars.confscript]
   repository = "https://github.com/zsrv/zed-runescript"
   commit = "<sha of the pushed commit containing tree-sitter-confscript/src>"
   path = "tree-sitter-confscript"

   [grammars.linedata]
   repository = "https://github.com/zsrv/zed-runescript"
   commit = "<sha of the pushed commit containing tree-sitter-linedata/src>"
   path = "tree-sitter-linedata"
   ```

Whenever `tree-sitter-confscript/grammar.js` or `tree-sitter-linedata/grammar.js`
changes, re-run `npx tree-sitter-cli@0.24.7 generate` in that grammar's directory,
commit the regenerated `src/`, and bump that grammar's `commit` — Zed compiles the
committed `src/parser.c` and never runs `generate` itself.

## Differences from the VS Code extension

The following features from
[RuneScriptLanguage](https://github.com/LostCityRS/RuneScriptLanguage) are deliberately
**not** included:

- **No hover, completion, go-to-definition, find-references, rename, signature help,
  diagnostics, color pickers, inlay decorations or CodeLens.** In VS Code these are
  implemented as an in-process TypeScript "smart layer" that indexes the project.
  Zed only exposes those capabilities to extensions through the Language Server
  Protocol, and no RuneScript language server exists to plug in. Porting the smart
  layer would mean writing that language server first, which is out of scope here.
- **No file-type icons.** A Zed extension can ship a complete icon theme, but it
  cannot contribute icons for individual file types the way a VS Code extension can.
- **Reduced `.jm2` support.** The file type is registered and tokens are highlighted,
  but the VS Code extension's real value for map dumps came from CodeLens and editor
  decorations — features that cannot be ported (see above).

## License

MIT — see [LICENSE](LICENSE).

This extension is a port of the
[RuneScriptLanguage](https://github.com/LostCityRS/RuneScriptLanguage) VS Code
extension by Lost City, which is MIT licensed; the snippets and the language
configurations derive from it, and its copyright line is carried over. The
[tree-sitter-runescript](https://github.com/LostCityRS/tree-sitter-runescript) grammar
this extension depends on is fetched and built by Zed rather than vendored here.
