//! `textDocument/definition` — `src/provider/gotoDefinitionProvider.ts`.
//!
//! The `isMapFile` branch (`:14-16`) resolves through the map model instead of
//! the active-file cache (V§13).

use tower_lsp::lsp_types::{Position, Url};

use crate::maps;
use crate::scan::{self, World};
use crate::types::match_type;

use super::PendingLocations;

/// `provideDefinition` — `gotoDefinitionProvider.ts:10-32`.
///
/// The answer comes back unconverted; the caller drops the world lock and then
/// calls [`PendingLocations::resolve_one`], because turning the declaration's
/// byte columns into UTF-16 may mean reading a file that is not open.
pub fn definition(world: &World, uri: &Url, position: Position) -> Option<PendingLocations> {
    let request = super::request_ungated(world, uri, position)?;

    // `:14-16` — a map id goes straight to the declaration of the identifier
    // its number names; there is no active-file cache for a `.jm2`.
    //
    // Taken before `isAdvancedFeaturesEnabled`, per the controller's ruling
    // and for the reasons set out at [`crate::features::hover::hover`]: the
    // gate demands a `jm2.pack` no content tree has, and the branch's own
    // `hasSymbols` requirement is the stricter guard.
    if scan::is_map_file(&request.path) {
        let (identifier, _) = maps::identifier_at(world, &request.path, request.line, request.col)?;
        let (path, range) = identifier.declaration.as_ref()?;
        return Some(PendingLocations::one(world, path, *range));
    }

    // Every non-map path keeps the gate exactly where the reference has it.
    if !world.features_enabled(&request.path) {
        return None;
    }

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
