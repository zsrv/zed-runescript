//! The user-facing language features.
//!
//! One module per LSP request, each a transliteration of the reference
//! extension's provider of the same name. They are pure functions of the
//! [`World`] and the request's position: [`crate::backend`] takes the world's
//! read lock, hands the guard in, and turns what comes back into a response.
//!
//! **Nothing in this module touches the filesystem under the world's read
//! lock.** Everything a feature reads while the guard is held comes out of the
//! caches and the open documents; a `(line, start, end)` that needs a file's
//! text to become UTF-16 is carried out of the guard as a [`PendingLocations`]
//! and converted afterwards. See that type for why.
//!
//! Disk reads do happen — that is what the deferral is *for*. They happen only
//! after the guard is dropped, through the one reader [`read_lines`]: the three
//! `resolve` methods ([`PendingLocations::resolve`],
//! [`diagnostics::PendingDiagnostics::resolve`] and
//! [`rename::RenamePlan::resolve`]) all call it, and [`crate::backend`] calls
//! each of them with no lock in hand and on a blocking thread.

pub mod code_lens;
pub mod colors;
pub mod completion;
pub mod definition;
pub mod diagnostics;
pub mod hover;
pub mod inlay;
pub mod references;
pub mod rename;
pub mod semantic;
pub mod signature;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{Location, Position, Range, Url};

use crate::cache::RefRange;
use crate::scan::World;
use crate::text::{self, split_lines, Document};

/// A request resolved to everything a feature needs to start work.
pub struct Request<'a> {
    /// The file the request names.
    pub path: PathBuf,
    /// Its open buffer.
    pub doc: &'a Document,
    /// The requested line.
    pub line: u32,
    /// The requested column, as a **byte** offset into the line.
    pub col: u32,
}

/// Resolve a request, applying the gate every provider opens with:
/// `isAdvancedFeaturesEnabled(document.uri)` (`featureAvailability.ts:31-43`).
///
/// A document the client does not have open is refused outright, and no file
/// is read to interpret the position. That costs nothing: every feature here
/// goes on to ask the active-file cache, which answers only for
/// [`World::active_document`] (`activeFileCache.ts:166-168`), and the active
/// document is by construction one the client opened — `didOpen` and
/// `didChange` are what set it, and `didClose` clears it. So a request for a
/// file with no buffer could only ever have produced "nothing" anyway, and
/// reading it from disk first would be pure waste inside the read guard.
pub fn request<'a>(world: &'a World, uri: &Url, position: Position) -> Option<Request<'a>> {
    let request = request_ungated(world, uri, position)?;
    world.features_enabled(&request.path).then_some(request)
}

/// [`request`] without `isAdvancedFeaturesEnabled`.
///
/// **One caller, deliberately**: the `.jm2` branch of hover and
/// go-to-definition (V§13). See [`hover::hover`] for why the gate is dropped
/// there — in short, `featureAvailability.ts` demands a `jm2.pack` that no
/// real content tree contains, and the map branch's own `hasSymbols` check is
/// the stricter guard the gate was standing in for.
///
/// Everything else still goes through [`request`]; there is no path here that
/// widens the gate for a non-map file.
pub fn request_ungated<'a>(world: &'a World, uri: &Url, position: Position) -> Option<Request<'a>> {
    let path = uri.to_file_path().ok()?;
    let doc = world.docs.borrow(uri)?;
    let (line, col) = text::from_lsp_position(position, doc);
    Some(Request {
        path,
        doc,
        line,
        col,
    })
}

/// Locations read out of the caches but not yet converted to LSP coordinates.
///
/// Converting a cached byte column into the UTF-16 one a client speaks needs
/// the text of the line it points at, and for a file the client does not have
/// open that means reading it from disk. Doing that inside the world's read
/// guard would put an unbounded number of blocking reads — one per file a
/// widely-referenced identifier appears in, which in a real tree is hundreds —
/// between an edit and its rebuild's write lock.
///
/// So the guarded phase copies out only what the caches and the open buffers
/// already hold, and [`PendingLocations::resolve`] does the reading and the
/// conversion once the guard has been dropped. It is the handler's job to call
/// it — which it cannot forget, because a `PendingLocations` is not a response.
#[derive(Debug, Default)]
pub struct PendingLocations {
    /// Locations that were already in LSP terms — the request's own position.
    ready: Vec<Location>,
    /// One entry per file, sorted by path.
    files: Vec<PendingFile>,
}

#[derive(Debug)]
struct PendingFile {
    path: PathBuf,
    uri: Url,
    /// The ranges in this file, in document order.
    ranges: Vec<RefRange>,
    /// The text of each line a range names, copied out of the open buffer.
    /// `None` means the file was not open, and `resolve` must read it.
    lines: Option<HashMap<u32, String>>,
}

impl PendingLocations {
    /// A location that needs no conversion, because the client supplied it.
    pub fn here(uri: Url, position: Position) -> PendingLocations {
        PendingLocations {
            ready: vec![Location {
                uri,
                range: Range {
                    start: position,
                    end: position,
                },
            }],
            files: Vec::new(),
        }
    }

    /// One cached range.
    pub fn one(world: &World, path: &Path, range: RefRange) -> PendingLocations {
        let mut references: HashMap<PathBuf, BTreeSet<RefRange>> = HashMap::new();
        references.insert(path.to_path_buf(), BTreeSet::from([range]));
        PendingLocations::all(world, &references)
    }

    /// `identifier.references` — every range of every file.
    ///
    /// Sorted by path, then by position within a file: the cache's file map is
    /// a `HashMap`, so an unsorted answer would differ between calls.
    pub fn all(
        world: &World,
        references: &HashMap<PathBuf, BTreeSet<RefRange>>,
    ) -> PendingLocations {
        let mut paths: Vec<&PathBuf> = references.keys().collect();
        paths.sort();
        let files = paths
            .into_iter()
            .filter_map(|path| {
                let uri = Url::from_file_path(path).ok()?;
                let ranges: Vec<RefRange> = references[path].iter().copied().collect();
                // The one place an open buffer is read — no IO, and it is the
                // *current* text, which a disk read after the guard would not
                // be for a file with unsaved edits.
                let lines = world.docs.borrow(&uri).map(|doc| {
                    ranges
                        .iter()
                        .map(|(line, _, _)| (*line, doc.line(*line).to_string()))
                        .collect()
                });
                Some(PendingFile {
                    path: path.clone(),
                    uri,
                    ranges,
                    lines,
                })
            })
            .collect();
        PendingLocations {
            ready: Vec::new(),
            files,
        }
    }

    /// Drop one range — the declaration site, when the client asked for
    /// references without it.
    ///
    /// Done on the raw range, before anything is read or converted, so the
    /// declaring file is not opened just to produce a location that is then
    /// thrown away.
    pub fn without(&mut self, path: &Path, range: RefRange) {
        for file in &mut self.files {
            if file.path == path {
                file.ranges.retain(|candidate| *candidate != range);
            }
        }
        self.files.retain(|file| !file.ranges.is_empty());
    }

    /// How many locations this will produce.
    pub fn len(&self) -> usize {
        self.ready.len()
            + self
                .files
                .iter()
                .map(|file| file.ranges.len())
                .sum::<usize>()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// **Outside the world lock:** read whatever text is still missing and
    /// convert every range into LSP coordinates.
    ///
    /// The range is the whole word, `end` made exclusive.
    ///
    /// **Correction to the reference.** `decodeReferenceToLocation`
    /// (`cacheUtils.ts:21-24`) builds its `Location` from a bare `Position`,
    /// which VS Code widens into an empty range at the word's start; the
    /// sibling `decodeReferenceToRange` (`:26-34`) — used by rename, which has
    /// to *replace* the word — keeps the end, as `start + (end - start) + 1`.
    /// An LSP client highlights the range it is given, so the full word range
    /// is what goes on the wire here.
    pub fn resolve(self) -> Vec<Location> {
        let mut locations = self.ready;
        for file in self.files {
            let lines = file.lines.unwrap_or_else(|| {
                read_lines(&file.path, file.ranges.iter().map(|(line, _, _)| *line))
            });
            for range in file.ranges {
                locations.push(Location {
                    uri: file.uri.clone(),
                    range: lsp_range(range, lines.get(&range.0).map(String::as_str)),
                });
            }
        }
        locations
    }

    /// [`PendingLocations::resolve`] for a feature that answers with one
    /// location at most.
    pub fn resolve_one(self) -> Option<Location> {
        self.resolve().into_iter().next()
    }
}

/// The text of just the lines `wanted` names, read from disk.
///
/// **The one disk reader the deferred-resolution pattern has**, shared by all
/// three `resolve` methods. It used to be copied once per feature — three
/// identical walks keyed off three different "list of things that name a line"
/// types — and a copy is exactly what lets the invariants below drift.
///
/// Two of those invariants: it is never called while the world lock is held
/// (every caller is a `resolve`, and `resolve` runs after the guard is
/// dropped), and a file that cannot be read yields no lines, so its ranges go
/// out unconverted rather than being dropped.
pub(crate) fn read_lines(
    path: &Path,
    wanted: impl IntoIterator<Item = u32>,
) -> HashMap<u32, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let lines = split_lines(&text);
    wanted
        .into_iter()
        .filter_map(|line| {
            lines
                .get(line as usize)
                .map(|text| (line, text.to_string()))
        })
        .collect()
}

/// A cached `(line, start, end)` as an LSP range, `end` made exclusive.
///
/// Shared with `diagnostics::to_lsp`, whose warning ranges are the same
/// inclusive-end byte triples and were being converted by a second copy of
/// this.
///
/// Without the line's text there is nothing to convert against, so the byte
/// columns go out as they are: correct for the ASCII that RuneScript source
/// almost entirely is, and better than dropping the location.
pub(crate) fn lsp_range(range: RefRange, line_text: Option<&str>) -> Range {
    let (line, start, end) = range;
    match line_text {
        Some(text) => Range {
            start: Position {
                line,
                character: text::byte_to_utf16(text, start as usize),
            },
            end: Position {
                line,
                character: text::byte_to_utf16(text, end as usize + 1),
            },
        },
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
