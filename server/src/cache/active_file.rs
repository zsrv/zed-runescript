//! The active-file cache — `src/cache/activeFileCache.ts`.
//!
//! Everything about *one* file: the matches found in it (searchable by line
//! and column), its parsed words and ranges, the script/config block each line
//! belongs to, the switch statement each brace depth is under, and the local
//! variables of each block. The reference keeps a single global instance for
//! the file being looked at; so does this, and [`ActiveFileCache::is_for`]
//! guards against answering with another file's data.
//!
//! Local variables are the reason the block cache exists: `$count` in one
//! script has nothing to do with `$count` in the next, so they are stored per
//! block, keyed by the block identifier's key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::identifiers::{Identifier, IdentifierCache, IdentifierKey};
use super::line_reference::{find_match_in_range, DataRange, LineReferenceCache};
use crate::matching::matchers::has_config_declaration;
use crate::matching::MatchResult;
use crate::tokenizer::{LineTokens, OperatorToken, Word};
use crate::types::{data_type_to_match_id, type_from_str, MatchTypeId};

/// How far back `getCallIdentifier` looks — `activeFileCache.ts:133`.
const CALL_LOOKBACK_LINES: u32 = 10;

/// `Item` — `src/types.ts:163-165`: a match plus the identifier it resolves to.
#[derive(Debug, Clone, Copy)]
pub struct Item<'a> {
    pub result: &'a MatchResult,
    pub identifier: Option<&'a Identifier>,
}

#[derive(Debug, Default, Clone)]
pub struct ActiveFileCache {
    file: Option<PathBuf>,
    /// `fileMatches` — `activeFileCache.ts:27`, per line, sorted by column.
    matches: BTreeMap<u32, Vec<DataRange<MatchResult>>>,
    words: BTreeMap<u32, Vec<Word>>,
    operators: BTreeMap<u32, Vec<OperatorToken>>,
    strings: BTreeMap<u32, Vec<(u32, u32)>>,
    interpolations: BTreeMap<u32, Vec<(u32, u32)>>,
    /// `localVarCache` — `activeFileCache.ts:374`: block key -> name -> var.
    local_vars: BTreeMap<IdentifierKey, BTreeMap<String, Identifier>>,
    /// `codeBlockCache` — `activeFileCache.ts:485`.
    code_blocks: LineReferenceCache<MatchResult>,
    /// `switchStmtCache` — `activeFileCache.ts:525`, keyed by brace depth.
    switch_stmts: BTreeMap<u32, LineReferenceCache<MatchTypeId>>,
    /// `newCodeblockFlag` — `activeFileCache.ts:465`: the line a trigger was
    /// just seen on, so the next word at index 1 names the block.
    new_codeblock_flag: Option<u32>,
}

impl ActiveFileCache {
    pub fn new() -> ActiveFileCache {
        ActiveFileCache::default()
    }

    /// `init` — `activeFileCache.ts:235-246`.
    pub fn init(&mut self, path: PathBuf, tokens: Vec<LineTokens>) {
        self.clear();
        for (line, line_tokens) in tokens.into_iter().enumerate() {
            let line = line as u32;
            if !line_tokens.words.is_empty() {
                self.words.insert(line, line_tokens.words);
            }
            if !line_tokens.operators.is_empty() {
                self.operators.insert(line, line_tokens.operators);
            }
            if !line_tokens.string_ranges.is_empty() {
                self.strings.insert(line, line_tokens.string_ranges);
            }
            if !line_tokens.interpolation_ranges.is_empty() {
                self.interpolations
                    .insert(line, line_tokens.interpolation_ranges);
            }
        }
        self.file = Some(path);
    }

    /// `clear` — `activeFileCache.ts:251-262`.
    pub fn clear(&mut self) {
        self.file = None;
        self.matches.clear();
        self.words.clear();
        self.operators.clear();
        self.strings.clear();
        self.interpolations.clear();
        self.local_vars.clear();
        self.code_blocks.clear();
        self.switch_stmts.clear();
        self.new_codeblock_flag = None;
    }

    /// `snapshot` — `activeFileCache.ts:264-289`.
    ///
    /// The reference copies every container by hand because its cache is a set
    /// of module-level `let`s; here the cache *is* the state, so a snapshot is
    /// a clone of it. `rebuildFile` takes one before matching a file that is
    /// not the active one (`manager.ts:123`), because [`ActiveFileCache::init`]
    /// would otherwise leave the cache holding the wrong file.
    pub fn snapshot(&self) -> ActiveFileCache {
        self.clone()
    }

    /// `restore` — `activeFileCache.ts:291-313`.
    pub fn restore(&mut self, snapshot: ActiveFileCache) {
        *self = snapshot;
    }

    /// `getActiveCacheFile` — `activeFileCache.ts:197-199`.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// The `file !== uri.fsPath` guard of `get` — `activeFileCache.ts:166-168`.
    ///
    /// The reference applies it in `get` alone, so only `getByLineIndex` and
    /// `getCallIdentifier` carry it; `getBlockScopeIdentifier` and
    /// `getSwitchStmtType` are unguarded because nothing there ever asks them
    /// about a file that is not the active one. This port *does* have such a
    /// caller — [`crate::matching::single_word_match`] matches a transient
    /// line for an arbitrary path — so the guard is applied to every getter
    /// that answers a question about the file's structure. Without it a
    /// DBCOLUMN would take another file's table name.
    pub fn is_for(&self, path: &Path) -> bool {
        self.file.as_deref() == Some(path)
    }

    /// `processMatch` — `activeFileCache.ts:321-329`.
    ///
    /// Must be called for every match of a file in order, left to right and
    /// top to bottom: the block, switch and local-variable caches are all
    /// built from that sequence.
    pub fn process_match(&mut self, result: MatchResult, identifiers: &IdentifierCache) {
        self.cache_code_block(&result);
        self.cache_switch_stmt(&result);
        self.cache_local_variable(&result, identifiers);
        self.matches
            .entry(result.context.line.number)
            .or_default()
            .push(DataRange {
                start: result.context.word.start,
                end: result.context.word.end,
                data: result,
            });
    }

    /// `insertLineMatches` — `activeFileCache.ts:335-368`: merge a second,
    /// already sorted batch of matches for one line into that line's matches.
    ///
    /// Used by the operator pass, which runs after a line's words have all
    /// been matched. Results for other lines are dropped, as in the reference
    /// (which only warns in dev mode).
    pub fn insert_line_matches(&mut self, results: Vec<MatchResult>) {
        let Some(line) = results.first().map(MatchResult::line) else {
            return;
        };
        let mut additions: Vec<DataRange<MatchResult>> = results
            .into_iter()
            .filter(|result| result.line() == line)
            .map(|result| DataRange {
                start: result.context.word.start,
                end: result.context.word.end,
                data: result,
            })
            .collect();
        if additions.is_empty() {
            return;
        }
        additions.sort_by_key(|range| range.start);

        let existing = self.matches.entry(line).or_default();
        if existing.is_empty() {
            *existing = additions;
            return;
        }
        let mut merged = Vec::with_capacity(existing.len() + additions.len());
        let mut left = std::mem::take(existing).into_iter().peekable();
        let mut right = additions.into_iter().peekable();
        loop {
            let take_left = match (left.peek(), right.peek()) {
                (Some(l), Some(r)) => l.start <= r.start,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if take_left {
                merged.push(left.next().expect("peeked"));
            } else {
                merged.push(right.next().expect("peeked"));
            }
        }
        *existing = merged;
    }

    /// The core `get` — `activeFileCache.ts:165-173`, without the identifier.
    ///
    /// `path` is the reference's `uri`: every getter that answers a question
    /// about *this file's* structure opens with `if (file !== uri.fsPath)
    /// return undefined` (`:166-168`), so a cache built for another file can
    /// never answer. See the note on [`ActiveFileCache::is_for`] for why the
    /// block, switch and local-variable getters take it too, where the
    /// reference's do not.
    pub fn get_by_line_index(&self, path: &Path, line: u32, col: u32) -> Option<&MatchResult> {
        if !self.is_for(path) {
            return None;
        }
        self.match_at(line, col)
    }

    /// [`ActiveFileCache::get_by_line_index`] with the guard already applied.
    fn match_at(&self, line: u32, col: u32) -> Option<&MatchResult> {
        let items = self.matches.get(&line)?;
        find_match_in_range(col, items).map(|range| &range.data)
    }

    /// `getByLineIndex` — the match plus its identifier (`buildItem`,
    /// `activeFileCache.ts:179-185`).
    pub fn item_at<'a>(
        &'a self,
        path: &Path,
        line: u32,
        col: u32,
        identifiers: &'a IdentifierCache,
    ) -> Option<Item<'a>> {
        let result = self.get_by_line_index(path, line, col)?;
        Some(Item {
            result,
            identifier: self.identifier_of(result, identifiers),
        })
    }

    /// `buildItem`'s identifier half — `activeFileCache.ts:183`: local
    /// variables come from the block-scoped cache, everything else from the
    /// workspace cache.
    pub fn identifier_for<'a>(
        &'a self,
        path: &Path,
        result: &MatchResult,
        identifiers: &'a IdentifierCache,
    ) -> Option<&'a Identifier> {
        if !self.is_for(path) {
            return None;
        }
        self.identifier_of(result, identifiers)
    }

    /// [`ActiveFileCache::identifier_for`] with the guard already applied.
    fn identifier_of<'a>(
        &'a self,
        result: &MatchResult,
        identifiers: &'a IdentifierCache,
    ) -> Option<&'a Identifier> {
        if result.context.match_type == MatchTypeId::LocalVar {
            let key = self.block_scope_key(result.context.line.number, identifiers)?;
            self.local_vars.get(&key)?.get(&result.word)
        } else {
            identifiers.get(&result.word, result.context.match_type)
        }
    }

    /// The match that opens the block a line is in — `codeBlockCache.get`.
    pub fn get_block_scope(&self, path: &Path, line: u32) -> Option<&MatchResult> {
        if !self.is_for(path) {
            return None;
        }
        self.code_blocks.get(line)
    }

    /// `getBlockScopeIdentifier` — `activeFileCache.ts:511-516`.
    pub fn block_scope_identifier<'a>(
        &'a self,
        path: &Path,
        line: u32,
        identifiers: &'a IdentifierCache,
    ) -> Option<&'a Identifier> {
        if !self.is_for(path) {
            return None;
        }
        self.block_scope_of(line, identifiers)
    }

    /// [`ActiveFileCache::block_scope_identifier`] with the guard applied.
    fn block_scope_of<'a>(
        &'a self,
        line: u32,
        identifiers: &'a IdentifierCache,
    ) -> Option<&'a Identifier> {
        let block = self.code_blocks.get(line)?;
        self.identifier_of(block, identifiers)
    }

    /// `getSwitchStmtType` — `activeFileCache.ts:537-539`.
    pub fn get_switch_type(&self, path: &Path, line: u32, brace_depth: u32) -> Option<MatchTypeId> {
        if !self.is_for(path) {
            return None;
        }
        self.switch_stmts.get(&brace_depth)?.get(line).copied()
    }

    /// `getCallIdentifier` — `activeFileCache.ts:132-148`.
    ///
    /// Walks back up to ten lines looking for the word at `call_name_index`
    /// being `call_name` (a call's arguments may be spread over several
    /// lines). The queue special case: when that word resolves to nothing, or
    /// to a local variable, and it is itself inside a `…queue(…)` call, the
    /// queue's *first argument* names the queue script that is really being
    /// called, so that is resolved instead.
    pub fn get_call_identifier<'a>(
        &'a self,
        path: &Path,
        identifiers: &'a IdentifierCache,
        line: u32,
        call_name: &str,
        call_name_index: u32,
    ) -> Option<&'a Identifier> {
        if !self.is_for(path) {
            return None;
        }
        let lowest = line.saturating_sub(CALL_LOOKBACK_LINES);
        for current in (lowest..=line).rev() {
            let words = self.words.get(&current);
            let Some(call_word) = words.and_then(|w| w.get(call_name_index as usize)) else {
                continue;
            };
            if call_word.value != call_name {
                continue;
            }
            let item = self.match_at(current, call_word.start).map(|result| Item {
                result,
                identifier: self.identifier_of(result, identifiers),
            });
            let unresolved = match item {
                None => true,
                Some(item) => {
                    item.identifier.is_none()
                        || item.result.context.match_type == MatchTypeId::LocalVar
                }
            };
            if unresolved && is_queue_call(call_word.call_name.as_deref().unwrap_or("")) {
                // `(callNameIndex ?? -2) + 1` — an absent index yields -1,
                // which indexes nothing and ends the lookup.
                let queue_name = words?.get(call_word.call_name_index? as usize + 1)?;
                return identifiers.get(&queue_name.value, MatchTypeId::Queue);
            }
            return item.and_then(|item| item.identifier);
        }
        None
    }

    /// `getLocalVariableNames` — `activeFileCache.ts:443-458`.
    ///
    /// **Correction to the task brief**, which omits the identifier cache: the
    /// block a line belongs to is only known by resolving the block match's
    /// identifier, exactly as `getBlockScopeIdentifier` does.
    ///
    /// Variables declared *below* `line` are excluded, so completion does not
    /// offer a variable that does not exist yet.
    pub fn local_var_names(
        &self,
        path: &Path,
        line: u32,
        identifiers: &IdentifierCache,
    ) -> Vec<(String, String)> {
        if !self.is_for(path) {
            return Vec::new();
        }
        let Some(key) = self.block_scope_key(line, identifiers) else {
            return Vec::new();
        };
        let Some(vars) = self.local_vars.get(&key) else {
            return Vec::new();
        };
        vars.values()
            .filter_map(|var| {
                let (_, (declared_on, _, _)) = var.declaration.as_ref()?;
                if *declared_on > line {
                    return None;
                }
                let type_name = var.extra.type_name.clone().unwrap_or_default();
                let desc = if var.extra.param {
                    format!("parameter ({type_name})")
                } else {
                    format!("local variable ({type_name})")
                };
                Some((var.name.clone(), desc))
            })
            .collect()
    }

    /// The parsed words of a line — `getAllParsedWords`.
    pub fn words(&self, line: u32) -> &[Word] {
        self.words.get(&line).map_or(&[], Vec::as_slice)
    }

    /// `getParsedWordByDocPosition` — `activeFileCache.ts:82-87`.
    pub fn word_at(&self, line: u32, col: u32) -> Option<&Word> {
        self.words
            .get(&line)?
            .iter()
            .find(|word| col >= word.start && col <= word.end)
    }

    /// `getOperatorByDocPosition` — `activeFileCache.ts:95-100`. The
    /// reference's range is `[index, index + token.length]`, inclusive of the
    /// character just past the operator.
    pub fn operator_at(&self, line: u32, col: u32) -> Option<&OperatorToken> {
        self.operators.get(&line)?.iter().find(|operator| {
            col >= operator.index && col <= operator.index + operator.token.len() as u32
        })
    }

    /// `getStringRangeByDocPosition` — `activeFileCache.ts:107-112`.
    pub fn string_range_at(&self, line: u32, col: u32) -> Option<(u32, u32)> {
        self.strings
            .get(&line)?
            .iter()
            .find(|(start, end)| col >= *start && col <= *end)
            .copied()
    }

    /// `getInterpolationRangeByDocPosition` — `activeFileCache.ts:119-124`.
    pub fn interpolation_range_at(&self, line: u32, col: u32) -> Option<(u32, u32)> {
        self.interpolations
            .get(&line)?
            .iter()
            .find(|(start, end)| col >= *start && col <= *end)
            .copied()
    }

    pub fn matches_on_line(&self, line: u32) -> &[DataRange<MatchResult>] {
        self.matches.get(&line).map_or(&[], Vec::as_slice)
    }

    /// `getAllMatches` — `activeFileCache.ts:190-192`.
    pub fn all_matches(&self) -> Vec<&MatchResult> {
        self.matches
            .values()
            .flat_map(|line| line.iter().map(|range| &range.data))
            .collect()
    }

    /// `resolveKeyFromIdentifier(getBlockScopeIdentifier(line))` —
    /// `cacheUtils.ts:9-11`, which keys on the identifier's (possibly
    /// post-processed) `name`, not on its cache key.
    fn block_scope_key(&self, line: u32, identifiers: &IdentifierCache) -> Option<IdentifierKey> {
        let identifier = self.block_scope_of(line, identifiers)?;
        Some((identifier.name.clone(), identifier.match_id))
    }

    /// `cacheCodeBlock` — `activeFileCache.ts:487-505`.
    fn cache_code_block(&mut self, result: &MatchResult) {
        let line = result.context.line.number;
        if result.context.file.is_rs2_family() {
            // A trigger arms the flag; the word at index 1 on the same line is
            // the script name, and so the block.
            if result.context.match_type == MatchTypeId::Trigger {
                self.new_codeblock_flag = Some(line);
            } else if self.new_codeblock_flag == Some(line) && result.context.word.index == 1 {
                self.code_blocks.put(line, result.clone());
                self.new_codeblock_flag = None;
            }
        } else if result.context.line.text.starts_with('[')
            && has_config_declaration(&result.context.line.text)
        {
            self.code_blocks.put(line, result.clone());
        }
    }

    /// `cacheSwitchStmt` — `activeFileCache.ts:527-535`.
    fn cache_switch_stmt(&mut self, result: &MatchResult) {
        if result.context.match_type != MatchTypeId::Keyword {
            return;
        }
        let Some(type_name) = result.word.strip_prefix("switch_") else {
            return;
        };
        // The keyword sits one brace level above the block it introduces.
        let brace_depth = result.context.word.brace_depth + 1;
        self.switch_stmts
            .entry(brace_depth)
            .or_default()
            .put(result.context.line.number, data_type_to_match_id(type_name));
    }

    /// `cacheLocalVariable` — `activeFileCache.ts:381-406`.
    fn cache_local_variable(&mut self, result: &MatchResult, identifiers: &IdentifierCache) {
        if result.context.match_type != MatchTypeId::LocalVar {
            return;
        }
        let line = result.context.line.number;
        let Some(block_key) = self.block_scope_key(line, identifiers) else {
            return;
        };
        if result.context.declaration {
            let identifier = local_variable_identifier(result);
            self.local_vars
                .entry(block_key)
                .or_default()
                .insert(identifier.name.clone(), identifier);
        } else {
            // References are only recorded once the declaration has been seen;
            // declarations always come first.
            let Some(identifier) = self
                .local_vars
                .get_mut(&block_key)
                .and_then(|vars| vars.get_mut(&result.word))
            else {
                return;
            };
            identifier
                .references
                .entry(result.context.uri.clone())
                .or_default()
                .insert(result.range());
        }
    }
}

/// `createLocalVariableIdentifier` — `activeFileCache.ts:413-423`.
///
/// The local-var specialisation of the identifier factory: a synthetic
/// one-line "declaration" (`int $count`, plus ` (parameter)` for trigger
/// parameters) which, with `blockSkipLines: 0`, is exactly the hover code
/// block; and `localVarPostProcessor` (`postProcessors.ts:27-29`) turning the
/// declared type into the comparison type.
fn local_variable_identifier(result: &MatchResult) -> Identifier {
    let type_name = result.context.extra.type_name.clone().unwrap_or_default();
    let mut code = format!("{type_name} ${}", result.word);
    if result.context.extra.param {
        code.push_str(" (parameter)");
    }
    let mut identifier = Identifier::for_declaration(
        &result.word,
        MatchTypeId::LocalVar,
        &result.context.uri,
        result.range(),
    );
    identifier.block = Some(code);
    identifier.extra = result.context.extra.clone();
    // The reference stores the raw type string; a non-keyword type simply has
    // no comparison type here.
    identifier.comparison_types = type_from_str(&type_name).into_iter().collect();
    identifier
        .references
        .entry(result.context.uri.clone())
        .or_default()
        .insert(result.range());
    identifier
}

/// `QUEUE_REGEX` — `src/enum/regex.ts:24`: `/^\.?\w*queue\*?$/`.
fn is_queue_call(name: &str) -> bool {
    let rest = name.strip_prefix('.').unwrap_or(name);
    let rest = rest.strip_suffix('*').unwrap_or(rest);
    let Some(head) = rest.strip_suffix("queue") else {
        return false;
    };
    head.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}
