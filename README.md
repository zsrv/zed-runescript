# RuneScript for Zed

A [Zed](https://zed.dev) extension providing language support for **RuneScript**.

It is a port of the [RuneScriptLanguage](https://github.com/LostCityRS/RuneScriptLanguage)
VS Code extension: it registers the same 30 languages that extension does, gives
them tree-sitter highlighting, and ships a [language server](#language-server)
that provides hover, completion, go-to-definition, references, rename,
signature help, diagnostics, colours, inlay hints and code lens.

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

## Language server

Highlighting is only half the extension. The other half is
**`runescript-language-server`**, a Rust LSP server that lives in
[`server/`](server/) (see [`server/README.md`](server/README.md)) and is a port
of the "smart layer" the VS Code extension implements in TypeScript. It scans
the whole project on startup, watches it for changes, and answers requests from
an index of every declaration in it.

### Features

| Feature | What you get |
| --- | --- |
| Hover | Declarations and signatures for procs, labels, commands, config entries, params, enums, constants, local/game variables, interfaces and map squares. |
| Go to definition | Jumps from any reference to its declaration, across files. |
| Find references | All uses of a proc, label, config entry, param, constant or variable. |
| Rename | With prepare-rename, across the project; renaming a `.if`/`.synth`/`.mid`/`.ob2` file also rewrites the references to it. |
| Completion | Triggered by `` $ ^ % ~ @ ` > , [ ( = `` and space — procs after `~`, labels after `@`, config entries by expected type, param and enum keys, and so on. |
| Signature help | Parameter-by-parameter help for proc, label and command calls, and for config keys. |
| Diagnostics | Unknown identifiers, and references to files that are not in the project. |
| Document colors | Colour swatches for `recol*` pairs in config files, and 24-bit colours in `.flo` and `.if`. Swatches only — see [Known rough edges](#known-rough-edges). |
| Inlay hints | The five VS Code decoration managers (npc, obj, hunt, inv, enum) plus `.jm2` map annotations, rendered at end of line. |
| Semantic tokens | Full and delta, classifying the identifiers the tree-sitter queries cannot resolve on their own. |
| Code lens | `.jm2` section jumps — each `====` header links to the next section, and the last wraps back to the top. |

### How the server binary is found

The extension resolves the binary in this order, stopping at the first hit:

1. **`lsp.runescript-language-server.binary.path`** from your Zed settings, if
   set. An explicit override is never second-guessed.
2. The path resolved earlier in the session, if it still points at a file.
3. **`runescript-language-server` on `$PATH`.** This is the development path:

   ```sh
   cargo install --path server
   ```

   Reinstall that way whenever you change the server, then restart Zed (or
   reload the dev extension) to pick the new binary up.

   **This step permanently shadows step 4.** `cargo install` puts the binary in
   `~/.cargo/bin`, which is on `$PATH`, so from then on the extension uses that
   copy and never downloads a release build again — including after you update
   the extension, and it will keep using a stale locally built server until you
   notice. To go back to the released binary, `cargo uninstall
   runescript-language-server` (or remove it from `$PATH`) and restart Zed.
4. Otherwise the matching asset from the latest
   [GitHub release](https://github.com/zsrv/zed-runescript/releases) is
   downloaded into the extension's own work directory. Older versions there are
   removed once a new one installs.

### Settings

The server is configured under the `lsp.runescript-language-server` key:

```json
{
  "lsp": {
    "runescript-language-server": {
      "binary": {
        "path": "/absolute/path/to/runescript-language-server",
        "arguments": [],
        "env": {}
      },
      "initialization_options": {
        "hover": { "enabled": true },
        "diagnostics": { "enabled": true }
      }
    }
  }
}
```

Both `initialization_options` toggles default to `true` and mirror the VS Code
extension's `runescript.hover.enabled` / `runescript.diagnostics.enabled`.
**They are read once, at startup.** The server has no
`workspace/didChangeConfiguration` handler, so after flipping one, reload the
window (or restart the language server) rather than expecting a live update.

Several features render only if Zed itself is configured to show them:

| Zed setting | Default | Affects |
| --- | --- | --- |
| `semantic_tokens` | `"off"` | Semantic highlighting. Set it to `"combined"` or `"full"` to see any. |
| `editor.code_lens` | on | The `.jm2` section-jump lenses. |
| `editor.lsp_document_colors` | `"inlay"` | How colour swatches are drawn: `"none"`, `"inlay"`, `"border"` or `"background"`. |
| `inlay_hints.enabled` | `false` | Every inlay hint, map annotations included. Can be set per language. |

### When features switch on

Following the VS Code extension, the server offers hover, definition,
references, rename, completion, signature help, semantic tokens and diagnostics
for a file only once the workspace actually looks like a project **for that
file's type**:

- Script files (`.rs2`, `.cs2`, `.ls2`, `.ss2`, `.gs2`) need both an
  `engine.rs2` and a `script.pack` somewhere in the workspace.
- A config file needs the pack file for its own type — `obj.pack` for `.obj`,
  `npc.pack` for `.npc`, and so on. A few share one: `.if` uses
  `interface.pack`, and `.varp` / `.varbit` / `.vars` / `.varn` all use
  `var.pack`.
- `.constant` and `.pack` files need no pack file at all.
- A file outside every workspace folder gets nothing — with the `.jm2`
  exception below.
- **`.jm2` hover and go-to-definition are deliberately ungated.** The VS Code
  extension's gate would demand a `jm2.pack`, and no real content tree has one,
  so applying it would switch the map features off everywhere instead of only
  outside a project. What bounds them instead is their own requirement: a map
  square resolves through the id cache, which only a scanned workspace fills,
  so a `.jm2` opened on its own still answers nothing.

Document colors, inlay hints and code lens are **not** gated either — they are
legible from the file's own text — so a lone `.jm2` or `.flo` opened outside a
project still gets them.

### Known rough edges

The server is covered by unit tests and by end-to-end tests that drive it over
a real LSP connection, but how some of what it sends gets rendered is the
client's decision:

- **Colour swatches, not a colour picker.** The server implements
  `textDocument/colorPresentation`, so the edit that writes a chosen colour
  back into the file is built and tested — but Zed has no UI that invokes it.
  Colours therefore show as swatches only (`editor.lsp_document_colors`); you
  cannot click one to change the value. The VS Code extension does get a
  picker, from the same responses.

The remaining two have been reasoned about rather than watched in the editor:

- **Hover HTML-ish tags.** The markup the server writes itself is now plain
  CommonMark — Zed's hover parses markdown with HTML off, so the VS Code
  extension's `<b>`/`<i>`/`&ensp;` would have styled nothing there. What is
  left is the game's own `<col=...>`-style tags, which arrive inside text
  copied out of content files. They are not well-formed HTML tags, so a
  CommonMark parser should pass them through as literal text, but that has not
  been watched in the editor.
- **Completion `additionalTextEdits`.** A few completions insert text away from
  the cursor as well as at it. Whether Zed applies those alongside the primary
  edit exactly as emitted has not been confirmed against the editor.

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
directory inside the extension — that directory is generated output and is
gitignored, so there is nothing to build by hand there.

Zed also builds the extension itself (the crate at the repository root) as a
wasm component, which needs a Rust toolchain. If you installed Rust with
`rustup`, Zed adds the `wasm32-wasip2` target itself and there is nothing to
do; only if you manage Rust some other way do you need
`rustup target add wasm32-wasip2` by hand.

The language server is a separate native binary that Zed downloads from the
latest GitHub release — see [Language server](#language-server) for how to
point the extension at a locally built one instead.

To pick up changes to the query files, reload the dev extension from the Extensions
page (or restart Zed). Changes to `src/lib.rs` need a rebuild, which is
`zed: rebuild dev extension` from the command palette.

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

2. **Tag a release so the server binaries exist before publishing.** Users who
   do not have `runescript-language-server` on `$PATH` get it from the latest
   GitHub release, so a published extension with no release behind it starts
   with a failed language server. Push a `v*` tag first: `.github/workflows/
   release.yml` builds the server on five native runners and uploads
   `runescript-language-server-{aarch64,x86_64}-{apple-darwin,unknown-linux-gnu}`
   and `runescript-language-server-x86_64-pc-windows-msvc.exe`. Those asset
   names are what `asset_for` in `src/lib.rs` looks for; its unit tests
   transcribe the workflow matrix, so the two cannot drift apart silently.
   Windows on ARM has no runner and so no asset: there, and on 32-bit x86, the
   extension says so and points at `binary.path` rather than hunting for a
   download that was never built.

Whenever `tree-sitter-confscript/grammar.js` or `tree-sitter-linedata/grammar.js`
changes, re-run `npx tree-sitter-cli@0.24.7 generate` in that grammar's directory,
commit the regenerated `src/`, and bump that grammar's `commit` — Zed compiles the
committed `src/parser.c` and never runs `generate` itself.

## Differences from the VS Code extension

The following features from
[RuneScriptLanguage](https://github.com/LostCityRS/RuneScriptLanguage) are deliberately
**not** included:

- **No file-type icons.** A Zed extension can ship a complete icon theme, but it
  cannot contribute icons for individual file types the way a VS Code extension can.
- **Editor decorations become inlay hints.** VS Code pushes
  `TextEditorDecorationType`s; LSP has no equivalent, so the five decoration
  managers and the `.jm2` map annotations are served as inlay hints instead —
  same text, end of line, and off unless `inlay_hints` is enabled.
- **The `.jm2` CodeLens navigates through the server.** The VS Code command
  moved the editor's selection directly, which a language server cannot do. The
  lens instead invokes a server command that answers with
  `window/showDocument` at the target line.

Everything else from the VS Code extension's smart layer — hover, completion,
go-to-definition, find-references, rename, signature help, diagnostics,
document colours, decorations and CodeLens — **is** included, by way of the
bundled language server described above. The colours arrive as swatches rather
than a picker, which is Zed's side of it rather than a gap here; see
[Known rough edges](#known-rough-edges).

## License

MIT — see [LICENSE](LICENSE).

This extension is a port of the
[RuneScriptLanguage](https://github.com/LostCityRS/RuneScriptLanguage) VS Code
extension by Lost City, which is MIT licensed; the snippets and the language
configurations derive from it, and its copyright line is carried over. The
[tree-sitter-runescript](https://github.com/LostCityRS/tree-sitter-runescript) grammar
this extension depends on is fetched and built by Zed rather than vendored here.
