//! `textDocument/codeLens` — `src/provider/mapCodelensProvider.ts` (V§13).
//!
//! The only lenses this server has are the `.jm2` section jumps: with two or
//! more `====` headers, each one carries a lens pointing at the next section,
//! cyclically, and the last wraps round to `MAP` as *Return to top*.
//!
//! The reference's command moves the editor's selection itself
//! (`commands.ts:98-104`), which a language server cannot do. The lens instead
//! names a command the server executes: `workspace/executeCommand` answers by
//! sending `window/showDocument` with a selection at the target line, which is
//! LSP-native navigation and needs no client-side command implementation. It
//! works in Zed because Zed offers exactly the commands the server advertises
//! in `executeCommandProvider` (Z§B) — which is why [`JUMP_TO_MAP_SECTION`] is
//! declared there too.
//!
//! Like the reference's provider — and unlike hover and definition — this asks
//! no feature gate: `provideCodeLenses` has none, and an open map has its
//! sections whether or not the workspace has a `jm2.pack`.

use tower_lsp::lsp_types::{CodeLens, Command, Position, Range, Url};

use crate::scan::World;

/// The command a section lens invokes.
pub const JUMP_TO_MAP_SECTION: &str = "runescript.jumpToMapSection";

/// `provideCodeLenses` — `mapCodelensProvider.ts:6-26`.
pub fn code_lens(world: &World, uri: &Url) -> Vec<CodeLens> {
    let Ok(path) = uri.to_file_path() else {
        return Vec::new();
    };
    let Some(model) = world.maps.get(&path) else {
        return Vec::new();
    };
    model
        .lenses()
        .into_iter()
        .map(|(line, title, target)| CodeLens {
            // `:14` — an empty range at the start of the header line.
            range: Range {
                start: Position { line, character: 0 },
                end: Position { line, character: 0 },
            },
            command: Some(Command {
                title,
                command: JUMP_TO_MAP_SECTION.to_string(),
                // The reference passes the line alone, because its command
                // runs against the active editor. A server-side command has to
                // be told which document as well.
                arguments: Some(vec![
                    serde_json::Value::String(uri.to_string()),
                    serde_json::Value::from(target),
                ]),
            }),
            data: None,
        })
        .collect()
}

/// The `[uri, line]` a [`JUMP_TO_MAP_SECTION`] invocation carries.
pub fn jump_target(arguments: &[serde_json::Value]) -> Option<(Url, u32)> {
    let uri = Url::parse(arguments.first()?.as_str()?).ok()?;
    let line = u32::try_from(arguments.get(1)?.as_u64()?).ok()?;
    Some((uri, line))
}
