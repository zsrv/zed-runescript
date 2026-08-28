//! `textDocument/semanticTokens/full` and `.../full/delta` —
//! `src/provider/semanticTokensProvider.ts`, the V§3.2 `semanticTokenConfig`
//! flags and the V§12 gate.
//!
//! The reference's legend is the whole of `SemanticTokenType`
//! (`src/enum/semanticTokens.ts`) — the 22 standard LSP types, in **its**
//! order, which is not the order `lsp-types` declares them in. The order is
//! the wire format: a token's type is an index into this list, so
//! [`TOKEN_TYPES`] is written out longhand rather than derived from anything.
//!
//! Only four match types ever produce a token (`matchType.ts:85, 101, 119,
//! 149`): LOC, INV and DBROW mark their *declaration* as `function`, and
//! COMMAND marks both its declaration and its references. Everything else
//! relies on the one blanket rule at `:42-44` — a reference-only match type
//! inside a string is a `property` — or produces nothing at all.
//!
//! **Two dropped VS Code mechanics.** The reference's `enabled` flag and
//! `cachedTokens` (`:13-14, 34-37`) exist because VS Code *pulls* tokens
//! whenever it feels like it and the extension can only nudge it with
//! `onDidChangeSemanticTokens`; `rebuildSemanticTokens()` sets the flag so
//! that the next pull recomputes and every other pull replays the cache. An
//! LSP client asks when it wants an answer and the world is consistent at that
//! moment, so the answer is simply computed. The cache that remains here
//! ([`TokenCache`]) is a different thing: it holds the last *response* so a
//! delta can be diffed against it.

use std::collections::HashMap;
use std::sync::Mutex;

use tower_lsp::lsp_types::{
    SemanticToken, SemanticTokenType, SemanticTokens, SemanticTokensDelta, SemanticTokensEdit,
    SemanticTokensLegend, Url,
};

use crate::matching::matchers::{is_keyword, is_switch_type, is_type_word};
use crate::scan::World;
use crate::text::{byte_to_utf16, Document};
use crate::types::match_type;

/// `Object.values(SemanticTokenType)` — `src/enum/semanticTokens.ts:1-24`, in
/// that exact order, because the index is the wire format.
pub static TOKEN_TYPES: [SemanticTokenType; 22] = [
    SemanticTokenType::NAMESPACE,
    SemanticTokenType::CLASS,
    SemanticTokenType::ENUM,
    SemanticTokenType::INTERFACE,
    SemanticTokenType::STRUCT,
    SemanticTokenType::TYPE_PARAMETER,
    SemanticTokenType::TYPE,
    SemanticTokenType::PARAMETER,
    SemanticTokenType::VARIABLE,
    SemanticTokenType::PROPERTY,
    SemanticTokenType::ENUM_MEMBER,
    SemanticTokenType::EVENT,
    SemanticTokenType::FUNCTION,
    SemanticTokenType::METHOD,
    SemanticTokenType::MACRO,
    SemanticTokenType::KEYWORD,
    SemanticTokenType::MODIFIER,
    SemanticTokenType::COMMENT,
    SemanticTokenType::STRING,
    SemanticTokenType::NUMBER,
    SemanticTokenType::REGEXP,
    SemanticTokenType::OPERATOR,
];

/// `SemanticTokenType.Function`'s index in [`TOKEN_TYPES`].
const FUNCTION: u32 = 12;
/// `SemanticTokenType.Property`'s index in [`TOKEN_TYPES`].
const PROPERTY: u32 = 9;

/// `semanticTokensLegend` — `semanticTokensProvider.ts:16`. No modifiers:
/// `tokenModifiers` is `[]` (`:11`).
pub fn legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: TOKEN_TYPES.to_vec(),
        token_modifiers: Vec::new(),
    }
}

/// `provideDocumentSemanticTokens` — `semanticTokensProvider.ts:20-54`.
///
/// **The accessor guard.** This is the first consumer of the active-file
/// cache's unguarded whole-file accessors (`all_matches`, `words`), which
/// answer with whatever file the cache currently holds. Both branches below
/// therefore open with `is_for(&path)` — which is not a precaution added here
/// but the reference's own `document.uri.fsPath !== getActiveCacheFile()`
/// (`:25-27, 31-33`), the check that makes those accessors safe to call.
pub fn semantic_tokens(world: &World, uri: &Url) -> Vec<SemanticToken> {
    let Ok(path) = uri.to_file_path() else {
        return Vec::new();
    };
    let Some(doc) = world.docs.borrow(uri) else {
        return Vec::new();
    };
    if !world.caches.active.is_for(&path) {
        // `:25-27` and `:31-33` — the active cache describes another file, so
        // there is nothing this provider may say about this one.
        return Vec::new();
    }

    // `:21-29` — without the gate, an rs2 still gets the degraded fallback and
    // everything else gets nothing.
    if !world.features_enabled(&path) {
        let Some(kind) = crate::filetype::FileKind::from_path(&path) else {
            return Vec::new();
        };
        if !kind.is_rs2_family() {
            return Vec::new();
        }
        return encode(command_candidates(world, doc));
    }

    // `:38-50` — every match the file's own pass produced, in document order.
    let mut absolute = Vec::new();
    for result in world.caches.active.all_matches() {
        let context = &result.context;
        let match_type = match_type(context.match_type);
        let token = if context.declaration {
            match_type.sem_decl_function.then_some(FUNCTION)
        } else {
            match_type.sem_ref_function.then_some(FUNCTION)
        };
        // `:42-44` — a reference-only type quoted inside a string is a
        // property. `referenceOnly` is the match type's flag, not the match's:
        // INTERFACE, MAPFILE, SYNTH, MIDI, MODEL and CATEGORY.
        let token = match token {
            Some(token) => token,
            None if context.word.in_string && match_type.reference_only => PROPERTY,
            None => continue,
        };
        absolute.push((
            context.line.number,
            context.word.start,
            // `:48` — `end - start + 1`, the reference's inclusive end.
            context.word.end + 1,
            token,
        ));
    }
    encode(utf16(doc, absolute))
}

/// `buildCommandCandidateTokens` — `semanticTokensProvider.ts:62-80`.
///
/// With no `engine.rs2`/`script.pack` there is no command list, so nothing can
/// be *resolved*; the fallback marks anything shaped like a call instead — a
/// parsed word, outside a string and outside an interpolation, that is neither
/// a keyword nor a type nor a `switch_…`, and whose next non-whitespace
/// character is `(`.
///
/// **Widened to the rs2 family.** The reference tests `type !== 'rs2'` because
/// it registers no providers for `.cs2`/`.ls2`/`.ss2`/`.gs2`; this server is
/// bound to all five and they share RuneScript's syntax, exactly as
/// [`crate::filetype::FileKind::is_rs2_family`] records for the matcher.
fn command_candidates(world: &World, doc: &Document) -> Vec<(u32, u32, u32, u32)> {
    let mut tokens = Vec::new();
    for line in 0..doc.line_count() {
        let text = doc.line(line);
        for word in world.caches.active.words(line) {
            if word.in_string || word.in_interpolation {
                continue;
            }
            if is_keyword(&word.value) || is_type_word(&word.value) || is_switch_type(&word.value) {
                continue;
            }
            let after = word.end as usize + 1;
            let Some(rest) = text.get(after..) else {
                continue;
            };
            // `:72-75` — the first non-whitespace character after the word
            // must be `(`, with nothing else in between.
            let Some(offset) = rest.find(|character: char| !character.is_whitespace()) else {
                continue;
            };
            if rest[offset..].starts_with('(') {
                tokens.push((
                    line,
                    byte_to_utf16(text, word.start as usize),
                    byte_to_utf16(text, word.end as usize + 1),
                    FUNCTION,
                ));
            }
        }
    }
    tokens
}

/// Turn cached byte columns into the UTF-16 ones the wire speaks.
///
/// The reference never does this because VS Code hands its provider UTF-16
/// offsets to begin with; here the tokenizer works in bytes, and a token's
/// `length` is a *count of code units*, not of bytes.
fn utf16(doc: &Document, tokens: Vec<(u32, u32, u32, u32)>) -> Vec<(u32, u32, u32, u32)> {
    tokens
        .into_iter()
        .map(|(line, start, end, token)| {
            let text = doc.line(line);
            (
                line,
                byte_to_utf16(text, start as usize),
                byte_to_utf16(text, end as usize),
                token,
            )
        })
        .collect()
}

/// `SemanticTokensBuilder.build()` — the relative encoding of LSP 3.16.
///
/// Tokens arrive in document order (the active cache is a `BTreeMap` by line,
/// each line's matches sorted by column), which is what the encoding requires.
/// The third field is an *exclusive* end column, turned into a length here.
fn encode(tokens: Vec<(u32, u32, u32, u32)>) -> Vec<SemanticToken> {
    let mut encoded = Vec::with_capacity(tokens.len());
    let mut previous: Option<(u32, u32)> = None;
    for (line, start, end, token_type) in tokens {
        let (delta_line, delta_start) = match previous {
            Some((last_line, last_start)) if last_line == line => (0, start - last_start),
            Some((last_line, _)) => (line - last_line, start),
            None => (line, start),
        };
        encoded.push(SemanticToken {
            delta_line,
            delta_start,
            length: end.saturating_sub(start),
            token_type,
            token_modifiers_bitset: 0,
        });
        previous = Some((line, start));
    }
    encoded
}

// --------------------------------------------------------------------------
// delta
// --------------------------------------------------------------------------

/// The edits that turn `previous` into `current`.
///
/// **A single spliced edit, not a longest-common-subsequence diff.** The
/// protocol allows any number of edits, and a smarter diff would send fewer
/// integers when an edit lands in the middle of a large file. It is not worth
/// it here: the encoding is *relative*, so inserting one token near the top
/// changes the `deltaLine` of the token after it and nothing else — a
/// common-prefix / common-suffix trim already lands on exactly the changed
/// span in the overwhelmingly common cases (a token appended, removed, or
/// edited in place), and where it does not, the fallback is one edit covering
/// the difference, which is still strictly smaller than the full response the
/// alternative would be. The cost is bounded by the token count, and the
/// result is always correct by construction: `previous[..start] + data +
/// previous[start + delete_count..] == current`.
pub fn delta(previous: &[SemanticToken], current: &[SemanticToken]) -> Vec<SemanticTokensEdit> {
    let prefix = previous
        .iter()
        .zip(current)
        .take_while(|(left, right)| left == right)
        .count();
    let remaining = previous.len().min(current.len()) - prefix;
    let suffix = previous
        .iter()
        .rev()
        .zip(current.iter().rev())
        .take(remaining)
        .take_while(|(left, right)| left == right)
        .count();
    if prefix == previous.len() && prefix == current.len() {
        return Vec::new();
    }
    let inserted = current[prefix..current.len() - suffix].to_vec();
    vec![SemanticTokensEdit {
        // The protocol counts in `u32`s, five per token — `:286-288`.
        start: prefix as u32 * 5,
        delete_count: (previous.len() - suffix - prefix) as u32 * 5,
        data: Some(inserted),
    }]
}

/// The last response sent for each document, so the next request can be
/// answered with a delta.
///
/// Keyed by document and by `resultId`: a client that asks for a delta against
/// a result id this server no longer holds gets a full response instead, which
/// is what the protocol prescribes.
#[derive(Debug, Default)]
pub struct TokenCache {
    entries: Mutex<HashMap<Url, (String, Vec<SemanticToken>)>>,
    next_id: Mutex<u64>,
}

impl TokenCache {
    pub fn new() -> TokenCache {
        TokenCache::default()
    }

    /// Store `tokens` as the answer for `uri` and return the full response.
    pub fn full(&self, uri: &Url, tokens: Vec<SemanticToken>) -> SemanticTokens {
        let result_id = self.remember(uri, tokens.clone());
        SemanticTokens {
            result_id: Some(result_id),
            data: tokens,
        }
    }

    /// Answer a delta request: a [`SemanticTokensDelta`] when the client's
    /// `previous_result_id` is the one last handed out for `uri`, and the full
    /// tokens otherwise.
    pub fn delta(
        &self,
        uri: &Url,
        previous_result_id: &str,
        tokens: Vec<SemanticToken>,
    ) -> Result<SemanticTokensDelta, SemanticTokens> {
        let previous = {
            let entries = self.entries.lock().expect("token cache is not poisoned");
            match entries.get(uri) {
                Some((id, previous)) if id == previous_result_id => Some(previous.clone()),
                _ => None,
            }
        };
        match previous {
            Some(previous) => {
                let edits = delta(&previous, &tokens);
                let result_id = self.remember(uri, tokens);
                Ok(SemanticTokensDelta {
                    result_id: Some(result_id),
                    edits,
                })
            }
            None => Err(self.full(uri, tokens)),
        }
    }

    /// Drop a closed document's entry.
    pub fn forget(&self, uri: &Url) {
        self.entries
            .lock()
            .expect("token cache is not poisoned")
            .remove(uri);
    }

    fn remember(&self, uri: &Url, tokens: Vec<SemanticToken>) -> String {
        let result_id = {
            let mut next = self.next_id.lock().expect("token cache is not poisoned");
            *next += 1;
            next.to_string()
        };
        self.entries
            .lock()
            .expect("token cache is not poisoned")
            .insert(uri.clone(), (result_id.clone(), tokens));
        result_id
    }
}

#[cfg(test)]
mod tests;
