//! `textDocument/references` — `src/provider/referenceProvider.ts`.

use tower_lsp::lsp_types::{Position, Url};

use crate::scan::World;
use crate::types::match_type;

use super::PendingLocations;

/// `provideReferences` — `referenceProvider.ts:8-41`.
///
/// The declaration site is stored as a reference like any other
/// (`identifierCache.ts:83`), so it is already in the list; LSP's
/// `context.includeDeclaration` is honoured by dropping it again, which the
/// reference has no equivalent of — VS Code always asks with the declaration
/// included. It is dropped from the *raw* ranges, before anything is read, so
/// asking without the declaration never opens the declaring file.
///
/// The answer comes back unconverted: see [`PendingLocations`].
pub fn references(
    world: &World,
    uri: &Url,
    position: Position,
    include_declaration: bool,
) -> PendingLocations {
    let Some(request) = super::request(world, uri, position) else {
        return PendingLocations::default();
    };

    // `:13-16` — the active file's match, for a cached type only.
    let Some(item) = world.caches.active.item_at(
        &request.path,
        request.line,
        request.col,
        &world.caches.identifiers,
    ) else {
        return PendingLocations::default();
    };
    let match_type = match_type(item.result.context.match_type);
    if match_type.noop || !match_type.cache {
        return PendingLocations::default();
    }

    // `:19-21` — no identifier, no references.
    let Some(identifier) = item.identifier else {
        return PendingLocations::default();
    };

    // `:24-33` — every encoded reference of every file.
    let mut locations = PendingLocations::all(world, &identifier.references);

    // `:36-38` — standing on a declaration that nothing else uses, there is
    // nothing worth showing.
    if item.result.context.declaration && locations.len() == 1 {
        return PendingLocations::default();
    }

    if !include_declaration {
        if let Some((path, range)) = &identifier.declaration {
            locations.without(path, *range);
        }
    }
    locations
}
