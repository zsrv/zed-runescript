//! The pack-id cache — `src/cache/idCache.ts`.
//!
//! `matchTypeId -> packId -> name`, for the four types whose `.pack` files map
//! numeric ids to names. It is what lets `.jm2` map entries (which store only
//! numbers) resolve to identifiers.

use std::collections::BTreeMap;
use std::path::Path;

use crate::filetype::FileKind;
use crate::types::MatchTypeId;

/// `cachedTypes` — `idCache.ts:7`.
pub const CACHED_TYPES: [MatchTypeId; 4] = [
    MatchTypeId::Npc,
    MatchTypeId::Obj,
    MatchTypeId::Loc,
    MatchTypeId::Flo,
];

#[derive(Debug, Default)]
pub struct IdCache {
    buckets: BTreeMap<MatchTypeId, BTreeMap<String, String>>,
}

impl IdCache {
    pub fn new() -> IdCache {
        IdCache::default()
    }

    /// `add` — `idCache.ts:9-13`: silently ignores every other match type.
    pub fn add(&mut self, match_id: MatchTypeId, pack_id: &str, name: &str) {
        if !CACHED_TYPES.contains(&match_id) {
            return;
        }
        self.buckets
            .entry(match_id)
            .or_default()
            .insert(pack_id.to_string(), name.to_string());
    }

    /// `get` — `idCache.ts:15-17`.
    pub fn get(&self, match_id: MatchTypeId, pack_id: &str) -> Option<&str> {
        self.buckets
            .get(&match_id)?
            .get(pack_id)
            .map(String::as_str)
    }

    /// `hasSymbols` — `idCache.ts:19-21`. Drives the map diagnostics: an
    /// unresolved id is only an error once its pack file has been read.
    pub fn has_symbols(&self, match_id: MatchTypeId) -> bool {
        self.buckets
            .get(&match_id)
            .is_some_and(|bucket| !bucket.is_empty())
    }

    /// `clear(uri)` — `idCache.ts:23-28`: rereading `obj.pack` empties the OBJ
    /// bucket first. Any other file is a no-op.
    pub fn clear_pack_file(&mut self, path: &Path) {
        if FileKind::from_path(path) != Some(FileKind::Pack) {
            return;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            return;
        };
        let upper = stem.to_ascii_uppercase();
        if let Some(match_id) = CACHED_TYPES
            .into_iter()
            .find(|id| id.as_str() == upper.as_str())
        {
            self.buckets.insert(match_id, BTreeMap::new());
        }
    }

    /// `clearAll` — `idCache.ts:30-32`.
    pub fn clear_all(&mut self) {
        self.buckets.clear();
    }
}
