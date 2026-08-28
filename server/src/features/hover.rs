//! `textDocument/hover` — `src/provider/hoverProvider.ts` and
//! `src/utils/markdownUtils.ts`.
//!
//! The rendered value is the reference's `MarkdownString`, character for
//! character: `<b>…</b>` and `<i>…</i>` (VS Code renders them because
//! `markdownBase` sets `supportHtml`), `&ensp;` between the title's two
//! halves, and `appendCodeblock`'s `"\n```{language}\n{code}\n```\n"`.
//! Fidelity is deliberate — a client that does not render inline HTML shows
//! the tags, which is a rendering decision to revisit with real Zed output,
//! not something to silently diverge on here.
//!
//! The `isMapFile` branch (`:22-23`) routes to [`map_hover`]; `appendDebug`
//! (`:92-103`, dev mode only) is not ported.

use tower_lsp::lsp_types::{Hover, HoverContents, MarkupContent, MarkupKind, Position, Url};

use crate::cache::Identifier;
use crate::matching::factory::build_from_declaration;
use crate::maps;
use crate::scan::{self, World};
use crate::text::to_lsp_range;
use crate::types::{match_type, HoverItem, MatchTypeId};

/// `provideHover` — `hoverProvider.ts:18-30`, with `appendHover`'s bail-outs
/// (`:48-73`) inlined.
pub fn hover(world: &World, uri: &Url, position: Position) -> Option<Hover> {
    // `:19-20` — the setting first, then the workspace gate.
    if !world.settings.hover_enabled {
        return None;
    }
    let request = super::request_ungated(world, uri, position)?;

    // `:21-23` — a `.jm2` takes the map branch and none of the rest of
    // `appendHover`: no active-file item, and no diagnostic suppression.
    //
    // **Deliberate deviation (controller ruling): the map branch is taken
    // *before* `isAdvancedFeaturesEnabled`.** `featureAvailability.ts` has no
    // alias or exemption for `jm2`, so its gate demands a `jm2.pack` — and no
    // real Lost City content tree has one (`Content/pack/` carries category,
    // dbrow, dbtable, enum, hunt, mesanim, param, script…), which makes the
    // reference's own map hover permanently dead. The defect is latent there
    // because its *visible* map features — codelens, decorations,
    // diagnostics — are registered outside the gate, and they stay ungated
    // here too.
    //
    // Dropping it is safe rather than merely convenient:
    // [`crate::maps::identifier_at`] already requires the id cache to hold
    // symbols for the entry's kind (`mapManager.ts:47`), and that cache is
    // filled by `loc`/`npc`/`obj`/`flo` `.pack` scanning — the very packs the
    // gate was standing in for. With no packs the branch answers nothing, gate
    // or no gate; with them, it answers what the reference intended to.
    if scan::is_map_file(&request.path) {
        return map_hover(world, &request);
    }

    // Every non-map path keeps the gate exactly where the reference has it.
    if !world.features_enabled(&request.path) {
        return None;
    }

    // `:50-53` — where a diagnostic already covers the position, the client
    // shows that instead. A no-op until Task 8 installs a store.
    if world.diagnostic_at(&request.path, request.line, request.col) {
        return None;
    }

    // `:25` — `getByDocPosition`, which answers only for the active file.
    let item = world.caches.active.item_at(
        &request.path,
        request.line,
        request.col,
        &world.caches.identifiers,
    )?;
    let context = &item.result.context;
    let match_type = match_type(context.match_type);

    // `:56-58` — noop types are matched only to stop the word search.
    if match_type.noop {
        return None;
    }

    // `:61-64` — a match type with nothing to display has no hover.
    let items = if context.declaration {
        match_type.hover.declaration_items
    } else {
        match_type.hover.reference_items
    };
    if items.is_empty() {
        return None;
    }

    // `:34-36, 67-70` — the cached identifier, or one built on the spot for a
    // match type that is never cached (COORDINATES, CONFIG_KEY, TRIGGER, …).
    let built;
    let identifier = match item.identifier {
        Some(identifier) => identifier,
        None if !match_type.cache => {
            built = build_from_declaration(&item.result.word, context, None);
            &built
        }
        None => return None,
    };
    if identifier.hide_display {
        return None;
    }

    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: render(identifier, items, context.cert),
        }),
        // **An addition to the reference**, which returns a bare `Hover` and
        // lets VS Code guess the word range from its language configuration.
        // The matched word's range is known exactly here, so it is sent: the
        // client highlights what the hover is actually about, cert prefix and
        // shape suffix excluded, just as `context.word` records it.
        range: Some(to_lsp_range(
            request.line,
            context.word.start,
            context.word.end + 1,
            request.doc,
        )),
    })
}

/// `appendMapHover` — `hoverProvider.ts:38-46` (V§13).
///
/// The map branch has no declaration/reference distinction — the id in a map
/// file is always a reference — so the display list is the match type's
/// `referenceItems`, and `cert` is never set. The reference also skips the
/// `hideDisplay` check the normal branch makes; so does this.
fn map_hover(world: &World, request: &super::Request<'_>) -> Option<Hover> {
    let (identifier, range) = maps::identifier_at(world, &request.path, request.line, request.col)?;
    let items = match_type(identifier.match_id).hover.reference_items;
    if items.is_empty() {
        return None;
    }
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: render(identifier, items, false),
        }),
        range: Some(to_lsp_range(request.line, range.0, range.1, request.doc)),
    })
}

/// `appendIdentifierHover` — `hoverProvider.ts:75-82`.
pub fn render(identifier: &Identifier, items: &[HoverItem], cert: bool) -> String {
    let mut markdown = String::new();
    append_title(&mut markdown, identifier, cert);
    append_info(&mut markdown, identifier, items);
    append_value(&mut markdown, identifier, items);
    append_signature(&mut markdown, identifier, items);
    append_code_block(&mut markdown, identifier, items);
    markdown
}

/// `appendTitle` — `markdownUtils.ts:19-23`. Always rendered, whether or not
/// the display list asks for `TITLE`.
fn append_title(markdown: &mut String, identifier: &Identifier, cert: bool) {
    let mut name = identifier.name.clone();
    if cert {
        name = format!("{name} (cert)");
    }
    // `if (id)`: an empty pack id is falsy in the reference.
    if let Some(id) = identifier.pack_id.as_deref().filter(|id| !id.is_empty()) {
        name = format!("{name} [{id}]");
    }
    let label = if identifier.match_id == MatchTypeId::GlobalVar {
        identifier.file_type.to_uppercase()
    } else {
        identifier.match_id.to_string()
    };
    markdown.push_str(&format!("<b>{label}</b>&ensp;{name}"));
}

/// `appendInfo` — `markdownUtils.ts:25-29`.
fn append_info(markdown: &mut String, identifier: &Identifier, items: &[HoverItem]) {
    if !items.contains(&HoverItem::Info) {
        return;
    }
    if let Some(info) = identifier.info.as_deref().filter(|info| !info.is_empty()) {
        append_body(markdown, &format!("<i>{info}</i>"));
    }
}

/// `appendValue` — `markdownUtils.ts:31-35`.
fn append_value(markdown: &mut String, identifier: &Identifier, items: &[HoverItem]) {
    if !items.contains(&HoverItem::Value) {
        return;
    }
    if let Some(value) = identifier
        .value
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        append_body(markdown, value);
    }
}

/// `appendSignature` — `markdownUtils.ts:37-42`.
///
/// The language is [`Identifier::language`], which is already
/// `hoverConfig.language ?? 'runescript'`; the reference's second `?? 'runescript'`
/// here can never fire.
fn append_signature(markdown: &mut String, identifier: &Identifier, items: &[HoverItem]) {
    if !items.contains(&HoverItem::Signature) {
        return;
    }
    let Some(signature) = &identifier.signature else {
        return;
    };
    let language = identifier.language();
    if !signature.params_text.is_empty() {
        append_code_fence(
            markdown,
            &format!("params: {}", signature.params_text),
            language,
        );
    }
    if !signature.returns_text.is_empty() {
        append_code_fence(
            markdown,
            &format!("returns: {}", signature.returns_text),
            language,
        );
    }
}

/// `appendCodeBlock` — `markdownUtils.ts:44-48`.
///
/// The reference tests `identifier.block`, which is an *object*
/// (`types.ts:148`), so a block whose code is empty still renders an empty
/// fence; only an absent block renders nothing.
fn append_code_block(markdown: &mut String, identifier: &Identifier, items: &[HoverItem]) {
    if !items.contains(&HoverItem::Codeblock) {
        return;
    }
    if let Some(block) = &identifier.block {
        append_code_fence(markdown, block, identifier.language());
    }
}

/// `appendBody` — `markdownUtils.ts:50-55`: the `---` rule is one separator
/// per hover, and it is tested against the whole markdown built so far.
fn append_body(markdown: &mut String, text: &str) {
    if !markdown.contains("---") {
        markdown.push_str("\n\n---");
    }
    markdown.push_str("\n\n");
    markdown.push_str(text);
}

/// `MarkdownString.appendCodeblock` — `vs/base/common/htmlContent.ts`.
fn append_code_fence(markdown: &mut String, code: &str, language: &str) {
    markdown.push_str("\n```");
    markdown.push_str(language);
    markdown.push('\n');
    markdown.push_str(code);
    markdown.push_str("\n```\n");
}
