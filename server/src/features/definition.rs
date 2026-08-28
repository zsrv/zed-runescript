//! `textDocument/definition` — `src/provider/gotoDefinitionProvider.ts`.
//!
//! Not ported: the `isMapFile` branch (`:14-16`), which belongs to the jm2 map
//! manager of a later task.

use tower_lsp::lsp_types::{Position, Url};

use crate::scan::World;
use crate::types::match_type;

use super::PendingLocations;

/// `provideDefinition` — `gotoDefinitionProvider.ts:10-32`.
///
/// The answer comes back unconverted; the caller drops the world lock and then
/// calls [`PendingLocations::resolve_one`], because turning the declaration's
/// byte columns into UTF-16 may mean reading a file that is not open.
pub fn definition(world: &World, uri: &Url, position: Position) -> Option<PendingLocations> {
    let request = super::request(world, uri, position)?;

    // `:19-22` — the active file's match, and only for a type that is cached
    // (nothing else has a declaration to go to).
    let item = world.caches.active.item_at(
        &request.path,
        request.line,
        request.col,
        &world.caches.identifiers,
    )?;
    let match_type = match_type(item.result.context.match_type);
    if match_type.noop || !match_type.cache {
        return None;
    }

    // `:24-28` — already on the declaration (or on a type that has none):
    // answer with the request's own position. The reference does this because
    // VS Code reads "the definition is where you already are" as an invitation
    // to offer *find references* instead; an LSP client simply stays put,
    // which is the same no-op, so the behaviour is kept as it is.
    if item.result.context.declaration || match_type.reference_only {
        return Some(PendingLocations::here(uri.clone(), position));
    }

    // `:31, 35-38` — `gotoIdentifier`.
    let (path, range) = item.identifier?.declaration.as_ref()?;
    Some(PendingLocations::one(world, path, *range))
}
