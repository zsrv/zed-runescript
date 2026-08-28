//! The completion cache — `src/cache/completionCache.ts`.
//!
//! One trie per match type, holding the names of every identifier of that
//! type. It is fully controlled by the identifier cache: nothing else writes
//! to it.
//!
//! The trie is [`crate::tokenizer::Trie`], the same structure the tokenizer's
//! word exceptions use — the reference shares `src/cache/class/Trie.ts`
//! between exactly those two consumers, so this reuses it rather than growing
//! a second one. `remove_word` was added there for this module's sake.

use std::collections::BTreeMap;

use crate::tokenizer::Trie;
use crate::types::MatchTypeId;

#[derive(Debug, Default)]
pub struct CompletionCache {
    tries: BTreeMap<MatchTypeId, Trie>,
}

impl CompletionCache {
    pub fn new() -> CompletionCache {
        CompletionCache::default()
    }

    /// `put` — `completionCache.ts:10-19`.
    ///
    /// A colon name is inserted twice: whole, and again as the part after the
    /// first colon, so `bank:main_layer` is also completable by typing
    /// `main_layer`.
    pub fn put(&mut self, name: &str, match_id: MatchTypeId) {
        let trie = self.tries.entry(match_id).or_default();
        trie.insert(name);
        if let Some(colon) = name.find(':') {
            trie.insert(&name[colon + 1..]);
        }
    }

    /// `getAllWithPrefix` — `completionCache.ts:21-27`. `None` means the match
    /// type has no trie at all, which the reference distinguishes from an
    /// empty result.
    pub fn all_with_prefix(&self, prefix: &str, match_id: MatchTypeId) -> Option<Vec<String>> {
        self.tries
            .get(&match_id)
            .map(|trie| trie.find_all_with_prefix(prefix))
    }

    /// `contains` — `completionCache.ts:29-35`.
    pub fn contains(&self, name: &str, match_id: MatchTypeId) -> bool {
        self.tries
            .get(&match_id)
            .is_some_and(|trie| trie.has_word(name))
    }

    /// `remove` — `completionCache.ts:37-42`.
    ///
    /// Only the exact word: the reference passes `identifier.name`, which for
    /// a colon name is the *post-processed* short half, so the full name it
    /// inserted in [`CompletionCache::put`] is left behind. Replicated as-is.
    pub fn remove(&mut self, name: &str, match_id: MatchTypeId) {
        if let Some(trie) = self.tries.get_mut(&match_id) {
            trie.remove_word(name);
        }
    }

    /// `clear` — `completionCache.ts:44-52`: one match type, or all of them.
    pub fn clear(&mut self, match_id: Option<MatchTypeId>) {
        match match_id {
            Some(match_id) => {
                self.tries.remove(&match_id);
            }
            None => self.tries.clear(),
        }
    }

    /// `getTypes` — `completionCache.ts:54-56`.
    pub fn types(&self) -> Vec<MatchTypeId> {
        self.tries.keys().copied().collect()
    }

    /// `Trie.getAllWordsCount` for one match type.
    pub fn word_count(&self, match_id: MatchTypeId) -> usize {
        self.tries.get(&match_id).map_or(0, Trie::len)
    }
}
