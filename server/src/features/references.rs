//! `textDocument/references` — `src/provider/referenceProvider.ts`.

use tower_lsp::lsp_types::{Location, Position, Url};

use crate::scan::World;
use crate::types::match_type;

/// `provideReferences` — `referenceProvider.ts:8-41`.
///
/// The declaration site is stored as a reference like any other
/// (`identifierCache.ts:83`), so it is already in the list; LSP's
/// `context.includeDeclaration` is honoured by dropping it again, which the
/// reference has no equivalent of — VS Code always asks with the declaration
/// included.
pub fn references(
    world: &World,
    uri: &Url,
    position: Position,
    include_declaration: bool,
) -> Vec<Location> {
    let Some(request) = super::resolve(world, uri, position) else {
        return Vec::new();
    };

    // `:13-16` — the active file's match, for a cached type only.
    let Some(item) = world.caches.active.item_at(
        &request.path,
        request.line,
        request.col,
        &world.caches.identifiers,
    ) else {
        return Vec::new();
    };
    let match_type = match_type(item.result.context.match_type);
    if match_type.noop || !match_type.cache {
        return Vec::new();
    }

    // `:19-21` — no identifier, no references.
    let Some(identifier) = item.identifier else {
        return Vec::new();
    };

    // `:24-33` — every encoded reference of every file, decoded.
    let mut locations = super::locations(world, &identifier.references);

    // `:36-38` — standing on a declaration that nothing else uses, there is
    // nothing worth showing.
    if item.result.context.declaration && locations.len() == 1 {
        return Vec::new();
    }

    if !include_declaration {
        if let Some(declaration) = identifier
            .declaration
            .as_ref()
            .and_then(|(path, range)| super::location(world, path, *range))
        {
            locations.retain(|location| *location != declaration);
        }
    }
    locations
}
