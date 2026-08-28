//! The user-facing language features.
//!
//! One module per LSP request, each a transliteration of the reference
//! extension's provider of the same name. They are pure functions of the
//! [`World`] and the request's position: [`crate::backend`] takes the world's
//! read lock, hands the guard in, and turns what comes back into a response.
//!
//! Two things every feature shares live here: resolving a request to the file
//! it names (with the UTF-16 → byte column conversion the rest of the server
//! never has to think about), and turning a cached `(line, start, end)`
//! reference back into an LSP [`Location`].

pub mod definition;
pub mod hover;
pub mod references;

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{Location, Position, Range, Url};

use crate::cache::RefRange;
use crate::scan::World;
use crate::text::{self, Document};

/// A request resolved to everything a feature needs to start work.
pub struct Request<'a> {
    /// The file the request names.
    pub path: PathBuf,
    /// Its text — the open buffer if there is one, the file on disk otherwise.
    pub doc: Cow<'a, Document>,
    /// The requested line.
    pub line: u32,
    /// The requested column, as a **byte** offset into the line.
    pub col: u32,
}

/// Resolve a request, applying the gate every provider opens with:
/// `isAdvancedFeaturesEnabled(document.uri)` (`featureAvailability.ts:31-43`).
pub fn resolve<'a>(world: &'a World, uri: &Url, position: Position) -> Option<Request<'a>> {
    let path = uri.to_file_path().ok()?;
    if !world.features_enabled(&path) {
        return None;
    }
    let doc = document(world, uri, &path)?;
    let (line, col) = text::from_lsp_position(position, &doc);
    Some(Request {
        path,
        doc,
        line,
        col,
    })
}

/// The text of a file, borrowed from the open document where possible.
///
/// A feature needs it only to convert columns; borrowing the buffer keeps that
/// free for the common case (the file the request is about is open), and the
/// disk read is the fallback for the *other* files a `references` answer spans.
fn document<'a>(world: &'a World, uri: &Url, path: &Path) -> Option<Cow<'a, Document>> {
    if let Some(doc) = world.docs.borrow(uri) {
        return Some(Cow::Borrowed(doc));
    }
    world
        .text_of(path)
        .map(|text| Cow::Owned(Document::new(text, 0)))
}

/// `decodeReferenceToLocation` — `cacheUtils.ts:21-24`, with the range of
/// `decodeReferenceToRange` (`:26-34`) rather than an empty one.
///
/// **Correction to the reference.** `decodeReferenceToLocation` builds its
/// `Location` from a bare `Position`, which VS Code widens into an empty range
/// at the word's start; the sibling `decodeReferenceToRange` — used by rename,
/// which has to *replace* the word — keeps the end, as `start + (end - start) +
/// 1`. An LSP client highlights the range it is given, so the full word range
/// is what goes on the wire here, and `end + 1` is the reference's own
/// exclusive end.
pub fn location(world: &World, path: &Path, range: RefRange) -> Option<Location> {
    let uri = Url::from_file_path(path).ok()?;
    let doc = document(world, &uri, path);
    Some(Location {
        range: lsp_range(range, doc.as_deref()),
        uri,
    })
}

/// Every `(line, start, end)` of every file, as LSP locations.
///
/// Grouped by file so a file is read once however many references it holds,
/// and sorted, because the identifier cache's file map is a `HashMap` and an
/// answer that changes order between calls is an answer no test can pin down.
pub fn locations(
    world: &World,
    references: &HashMap<PathBuf, std::collections::BTreeSet<RefRange>>,
) -> Vec<Location> {
    let mut paths: Vec<&PathBuf> = references.keys().collect();
    paths.sort();
    let mut locations = Vec::new();
    for path in paths {
        let Ok(uri) = Url::from_file_path(path) else {
            continue;
        };
        let doc = document(world, &uri, path);
        for range in &references[path] {
            locations.push(Location {
                uri: uri.clone(),
                range: lsp_range(*range, doc.as_deref()),
            });
        }
    }
    locations
}

/// A cached `(line, start, end)` as an LSP range, `end` made exclusive.
///
/// Without the file's text there is nothing to convert against, so the byte
/// columns go out as they are: correct for the ASCII that RuneScript source
/// almost entirely is, and better than dropping the location.
fn lsp_range(range: RefRange, doc: Option<&Document>) -> Range {
    let (line, start, end) = range;
    match doc {
        Some(doc) => text::to_lsp_range(line, start, end + 1, doc),
        None => Range {
            start: Position {
                line,
                character: start,
            },
            end: Position {
                line,
                character: end + 1,
            },
        },
    }
}

#[cfg(test)]
mod tests;
