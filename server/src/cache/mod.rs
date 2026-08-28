//! The caches — `src/cache/*.ts`.

pub mod active_file;
pub mod completion;
pub mod identifiers;
pub mod ids;
pub mod line_reference;
pub mod project_files;

pub use active_file::{ActiveFileCache, Item};
pub use completion::CompletionCache;
pub use identifiers::{
    FileIdentifiers, Identifier, IdentifierCache, IdentifierKey, RefRange, ReferenceSite, SigParam,
    Signature,
};
pub use ids::IdCache;
pub use line_reference::{find_match_in_range, DataRange, LineReferenceCache};
pub use project_files::ProjectFiles;

use std::path::Path;

/// The four workspace-wide caches that are rebuilt together.
///
/// The reference keeps each as a module-level singleton; bundling them lets
/// the matcher engine (Task 5) and the workspace scan (Task 6) pass one
/// `&mut`, and keeps the cross-cache lifecycle rules in one place.
#[derive(Debug, Default)]
pub struct Caches {
    pub identifiers: IdentifierCache,
    pub ids: IdCache,
    pub completion: CompletionCache,
    pub active: ActiveFileCache,
}

impl Caches {
    pub fn new() -> Caches {
        Caches::default()
    }

    /// `clearFile` — `src/core/manager.ts:119-139`: the identifier cache and
    /// the id cache both drop what the file contributed.
    pub fn clear_file(&mut self, path: &Path) {
        self.identifiers.clear_file(path, &mut self.completion);
        self.ids.clear_pack_file(path);
    }

    /// `identifierCache.clear()` (`:131-135`) plus `idCache.clearAll()`.
    pub fn clear(&mut self) {
        self.identifiers.clear(&mut self.completion);
        self.ids.clear_all();
        self.active.clear();
    }
}

#[cfg(test)]
mod tests;
