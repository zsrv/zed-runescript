//! Operator type inference — `src/matching/operatorMatching.ts`.
//!
//! A second pass over each rs2 line, run once its words have all been matched.
//! When a comparison has a known type on one side and an unrecognised word on
//! the other, the word takes the known side's type: `if (%exchange_npc = goblin)`
//! makes `goblin` an NPC reference even though nothing about the word itself
//! says so.
//!
//! Note what this pass does *not* do: the results it produces never go through
//! [`super::response`] (`operatorMatching.ts:36` builds the result literally),
//! so an inferred COMPONENT is not prefixed with its file name and an inferred
//! OBJ keeps a `cert_` prefix.

use std::path::Path;

use super::{Extra, FileInfo, LineInfo, MatchContext, MatchResult};
use crate::cache::{ActiveFileCache, IdentifierCache};
use crate::tokenizer::{OperatorToken, Word};
use crate::types::{data_type_to_match_id, match_type, MatchTypeId, Type};

/// `comparisonOperators` — `operatorMatching.ts:9`.
const COMPARISON_OPERATORS: [&str; 6] = ["<=", ">=", "=", "<", ">", "!"];

/// `matchFromOperators` — `operatorMatching.ts:11-39`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn match_from_operators(
    file: &FileInfo,
    path: &Path,
    line_num: u32,
    line_text: &str,
    words: &[Word],
    operators: &[OperatorToken],
    active: &ActiveFileCache,
    identifiers: &IdentifierCache,
) -> Vec<MatchResult> {
    let mut results = Vec::new();
    if words.is_empty() {
        return results;
    }
    for operator in operators
        .iter()
        .filter(|operator| COMPARISON_OPERATORS.contains(&operator.token.as_str()))
    {
        let end = operator.index + operator.token.len() as u32 - 1;
        let (Some(left), Some(right)) = (
            find_word_before(words, operator.index),
            find_word_after(words, end),
        ) else {
            continue;
        };

        let left_item = active.get_by_line_index(path, line_num, left.start);
        let right_item = active.get_by_line_index(path, line_num, right.start);
        // Both sides already have a type; there is nothing to infer.
        if left_item.is_some() && right_item.is_some() {
            continue;
        }
        let (known, unknown) = match left_item {
            Some(known) => (known, right),
            None => match right_item {
                Some(known) => (known, left),
                None => continue,
            },
        };
        if unknown.in_string || unknown.in_interpolation {
            continue;
        }

        // The identifier's own comparison types win; a match type with a fixed
        // comparison type is the fallback for a word whose identifier has not
        // been built (`operatorMatching.ts:29`).
        let identifier = active.identifier_for(path, known, identifiers);
        let comparison_types: Vec<Type> = match identifier {
            Some(identifier) if !identifier.comparison_types.is_empty() => {
                identifier.comparison_types.clone()
            }
            _ => match_type(known.context.match_type)
                .comparison_type
                .into_iter()
                .collect(),
        };
        let Some(resolved) = resolve_comparison_match_type(&comparison_types) else {
            continue;
        };
        let resolved_type = match_type(resolved);
        if resolved_type.noop || resolved == MatchTypeId::Skip {
            continue;
        }

        results.push(MatchResult {
            word: unknown.value.clone(),
            context: MatchContext {
                uri: path.to_path_buf(),
                file: file.clone(),
                line: LineInfo {
                    text: line_text.to_string(),
                    number: line_num,
                },
                word: unknown.clone(),
                match_type: resolved,
                declaration: false,
                cert: false,
                pack_id: None,
                extra: Extra::default(),
                original_word: None,
                original_prefix: None,
                original_suffix: None,
            },
        });
    }
    results
}

/// `findWordBefore` — `operatorMatching.ts:41-46`.
fn find_word_before(words: &[Word], index: u32) -> Option<&Word> {
    words.iter().rev().find(|word| word.end < index)
}

/// `findWordAfter` — `operatorMatching.ts:48-53`.
fn find_word_after(words: &[Word], index: u32) -> Option<&Word> {
    words.iter().find(|word| word.start > index)
}

/// `resolveComparisonMatchType` — `operatorMatching.ts:55-70`.
///
/// Several comparison types only resolve when they all name the same match
/// type — a proc returning `(npc, npc)` types its comparison, one returning
/// `(npc, obj)` cannot.
fn resolve_comparison_match_type(types: &[Type]) -> Option<MatchTypeId> {
    let first = types.first()?;
    let resolved = data_type_to_match_id(first.as_str());
    for other in &types[1..] {
        if data_type_to_match_id(other.as_str()) != resolved {
            return None;
        }
    }
    Some(resolved)
}
