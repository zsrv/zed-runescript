//! The line tokenizer — a transliteration of `src/parsing/lineParser.ts`.
//!
//! The reference is a hand-written, single-pass, stateful scanner: it walks a
//! line character by character carrying string / interpolation / comment /
//! paren / brace state, and emits words annotated with the call (or config key)
//! they belong to. Everything downstream — matching, hover, completion,
//! diagnostics — is built on those annotations, so this port follows the
//! original statement for statement, quirks included; each quirk that the code
//! cannot explain on its own is called out in a comment with its source lines.
//!
//! Columns are UTF-8 byte offsets (see `crate::text`). The scan is byte-wise
//! rather than char-wise, which is equivalent because every character the
//! scanner reacts to is ASCII.

pub mod exceptions;
pub mod state;

pub use exceptions::{find_file_exception_words, is_standard_word, ExceptionTrie, Trie};
pub use state::ParserState;

use crate::filetype::FileKind;

/// Which dialect a line is tokenized as.
///
/// The reference derives this from `getFileInfo(uri).type !== 'rs2'`: rs2-family
/// files are code, *everything* else is `key=value` config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Script,
    Config,
}

impl Mode {
    pub fn for_kind(kind: FileKind) -> Mode {
        if kind.is_rs2_family() {
            Mode::Script
        } else {
            Mode::Config
        }
    }
}

/// One tokenized word. All columns are UTF-8 byte offsets into the line, and
/// `end` is **inclusive** (as in the reference).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub value: String,
    /// Position of this word among the line's words.
    pub index: u32,
    pub start: u32,
    pub end: u32,
    pub paren_depth: u32,
    pub brace_depth: u32,
    pub in_string: bool,
    pub in_interpolation: bool,
    pub config_key: Option<String>,
    pub param_index: Option<u32>,
    pub call_name: Option<String>,
    /// The word index of `call_name` — or, for a config value, the word index
    /// of `config_key` (the reference reuses the field for both).
    pub call_name_index: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorToken {
    pub token: String,
    pub index: u32,
    pub paren_depth: u32,
}

/// Everything one line yields. Ranges are `(start, end)` byte columns with
/// `end` inclusive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineTokens {
    pub words: Vec<Word>,
    pub operators: Vec<OperatorToken>,
    pub string_ranges: Vec<(u32, u32)>,
    pub interpolation_ranges: Vec<(u32, u32)>,
    pub block_comment_ranges: Vec<(u32, u32)>,
}

/// The word currently being accumulated (`lineParser.ts:326-334`).
#[derive(Debug, Default)]
struct Pending {
    /// Byte offset of the word's first character, or `-1` for "no word".
    start: isize,
    has_colon: bool,
    paren_depth: u32,
    brace_depth: u32,
    in_interpolation: bool,
    call_name: Option<String>,
    call_name_index: Option<u32>,
    param_index: Option<u32>,
    config_key: Option<String>,
}

impl Pending {
    fn none() -> Pending {
        Pending {
            start: -1,
            ..Pending::default()
        }
    }
}

/// `lineParser.ts:349-382` — close the pending word at `end_index` (inclusive).
fn finalize_word(
    line: &str,
    pending: &mut Pending,
    words: &mut Vec<Word>,
    last_word: &mut Option<(String, u32)>,
    end_index: isize,
) {
    if pending.start < 0 || end_index < pending.start {
        pending.start = -1;
        pending.has_colon = false;
        pending.call_name = None;
        pending.call_name_index = None;
        pending.param_index = None;
        // NB: the reference does not clear `wordConfigKey` on this path.
        return;
    }
    let start = pending.start as usize;
    let end = end_index as usize;
    let value = line[start..=end].to_string();
    let index = words.len() as u32;
    words.push(Word {
        value: value.clone(),
        index,
        start: start as u32,
        end: end as u32,
        paren_depth: pending.paren_depth,
        brace_depth: pending.brace_depth,
        in_string: false,
        in_interpolation: pending.in_interpolation,
        config_key: pending.config_key.take(),
        param_index: pending.param_index,
        call_name: pending.call_name.take(),
        call_name_index: pending.call_name_index,
    });
    *last_word = Some((value, index));
    pending.start = -1;
    pending.has_colon = false;
    pending.call_name_index = None;
    pending.param_index = None;
}

/// `/[A-Za-z0-9_+\-.]/`
fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-' | b'.')
}

/// `/[A-Za-z0-9_]/` — JavaScript's `\w`.
fn is_word_start_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `lineParser.ts:385-386`.
fn can_start_word(byte: u8, next: u8) -> bool {
    is_word_start_char(byte) || (matches!(byte, b'.' | b'+') && is_word_start_char(next))
}

/// Tokenize one line, advancing `state` to the line's end-state.
///
/// `line_num` is unused (the reference threads it through as `_lineNum` too);
/// it is kept in the signature so callers read naturally.
pub fn parse_line(
    line: &str,
    line_num: u32,
    mode: Mode,
    state: &mut ParserState,
    exceptions: &ExceptionTrie,
) -> LineTokens {
    let _ = line_num;

    // lineParser.ts:308-310 — message text is data, not code, and the check is
    // a raw prefix test that also skips every state transition on the line.
    if line.starts_with("text=") || line.starts_with("activetext=") {
        return LineTokens::default();
    }

    let is_config = mode == Mode::Config;
    let bytes = line.as_bytes();
    let mut out = LineTokens::default();

    // `state` doubles as the reference's `nextState`; the only thing read off
    // `startState` beyond these is `isConfig`, which is `mode`.
    let mut paren_depth = state.paren_depth;
    let mut brace_depth = state.brace_depth;

    let mut pending = Pending::none();
    let mut last_word: Option<(String, u32)> = None;

    let mut config_key_value: Option<String> = None;
    let mut config_key_index: Option<u32> = None;
    let mut config_param_index: u32 = 0;
    let mut in_config_value = false;

    let mut string_start: Option<usize> = if state.in_string { Some(0) } else { None };
    let mut string_word_start: Option<usize> = None;
    let mut string_word_call_name: Option<String> = None;
    let mut string_word_call_name_index: Option<u32> = None;
    let mut string_word_param_index: Option<u32> = None;
    let mut string_had_interpolation = false;
    let mut interp_start_stack: Vec<usize> = Vec::new();
    let mut block_start: Option<usize> = if state.in_block_comment {
        Some(0)
    } else {
        None
    };

    let mut i = 0usize;
    while i < bytes.len() {
        let ch = bytes[i];
        let next = bytes.get(i + 1).copied().unwrap_or(0);
        // `advance` is the reference's loop increment plus any in-body `i++`;
        // `break 'body` is its `continue`.
        let mut advance = 1usize;
        let mut stop = false;

        'body: {
            if state.in_block_comment {
                if ch == b'*' && next == b'/' {
                    out.block_comment_ranges
                        .push((block_start.unwrap_or(0) as u32, (i + 1) as u32));
                    block_start = None;
                    state.in_block_comment = false;
                    advance = 2;
                }
                break 'body;
            }

            if !state.in_string && ch == b'/' && next == b'/' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                stop = true;
                break 'body;
            }

            if !state.in_string && ch == b'/' && next == b'*' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                state.in_block_comment = true;
                block_start = Some(i);
                advance = 2;
                break 'body;
            }

            // A quote inside interpolated code opens/closes a nested string.
            if state.in_string && state.interp_depth > 0 && ch == b'"' {
                state.in_interpolation_string = !state.in_interpolation_string;
                if state.in_interpolation_string {
                    // Quirk (lineParser.ts:422): this overwrites the enclosing
                    // literal's start, so the outer string loses its range.
                    string_start = Some(i);
                } else if let Some(start) = string_start.take() {
                    out.string_ranges.push((start as u32, i as u32));
                }
                break 'body;
            }

            if !state.in_interpolation_string && ch == b'"' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                if state.in_string {
                    if let Some(start) = string_start.take() {
                        out.string_ranges.push((start as u32, i as u32));
                    }
                    // A string with no interpolation contributes one word
                    // covering its whole content (lineParser.ts:437-458).
                    if !is_config && !string_had_interpolation {
                        if let Some(content_start) = string_word_start {
                            let content_end = i as isize - 1;
                            if content_end >= content_start as isize {
                                let index = out.words.len() as u32;
                                out.words.push(Word {
                                    value: line[content_start..i].to_string(),
                                    index,
                                    start: content_start as u32,
                                    end: content_end as u32,
                                    paren_depth,
                                    brace_depth,
                                    in_string: true,
                                    in_interpolation: false,
                                    config_key: None,
                                    param_index: string_word_param_index,
                                    call_name: string_word_call_name.clone(),
                                    call_name_index: string_word_call_name_index,
                                });
                            }
                        }
                    }
                    state.in_string = false;
                    string_word_start = None;
                    string_word_call_name = None;
                    string_word_call_name_index = None;
                    string_word_param_index = None;
                    string_had_interpolation = false;
                } else {
                    state.in_string = true;
                    string_start = Some(i);
                    if !is_config {
                        // Note: line-local, so a string opened on a previous
                        // line never produces a content word.
                        string_word_start = Some(i + 1);
                        string_had_interpolation = false;
                        if paren_depth > 0 {
                            string_word_call_name =
                                state.call_stack.last().map(|(name, _)| name.clone());
                            string_word_call_name_index =
                                state.call_stack.last().map(|(_, index)| *index);
                            string_word_param_index = state.param_index_stack.last().copied();
                        } else {
                            string_word_call_name = None;
                            string_word_call_name_index = None;
                            string_word_param_index = None;
                        }
                    }
                }
                break 'body;
            }

            if state.in_string && !state.in_interpolation_string && ch == b'<' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                if !is_config {
                    string_had_interpolation = true;
                }
                interp_start_stack.push(i);
                state.interp_depth += 1;
                state.interp_paren_depth_stack.push(paren_depth);
                break 'body;
            }
            if state.in_string
                && !state.in_interpolation_string
                && state.interp_depth > 0
                && ch == b'>'
            {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                if let Some(start) = interp_start_stack.pop() {
                    out.interpolation_ranges.push((start as u32, i as u32));
                }
                state.interp_depth = state.interp_depth.saturating_sub(1);
                state.interp_paren_depth_stack.pop();
                break 'body;
            }

            let in_interpolation_code = state.interp_depth > 0 && !state.in_interpolation_string;
            let in_code = !state.in_string || in_interpolation_code;
            if !in_code {
                break 'body;
            }

            if ch == b'{' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                brace_depth += 1;
                break 'body;
            }
            if ch == b'}' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                brace_depth = brace_depth.saturating_sub(1);
                break 'body;
            }

            if !is_config && (ch == b'<' || ch == b'>') {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                if next == b'=' {
                    out.operators.push(OperatorToken {
                        token: format!("{}{}", ch as char, next as char),
                        index: i as u32,
                        paren_depth,
                    });
                    advance = 2;
                    break 'body;
                }
                out.operators.push(OperatorToken {
                    token: (ch as char).to_string(),
                    index: i as u32,
                    paren_depth,
                });
                break 'body;
            }
            // Quirk (lineParser.ts:530-565): `==`, `!=`, `&&` and `||` are
            // skipped *without* closing the pending word, so `a==b` is one
            // word. Only the single-character forms are operators.
            if !is_config && matches!(ch, b'=' | b'!' | b'&' | b'|') {
                let pair = match ch {
                    b'=' | b'!' => b'=',
                    _ => ch,
                };
                if next == pair {
                    advance = 2;
                    break 'body;
                }
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                out.operators.push(OperatorToken {
                    token: (ch as char).to_string(),
                    index: i as u32,
                    paren_depth,
                });
                break 'body;
            }

            // An exception word wins over every rule below it — but not over
            // the operator rules above, so an exception starting with `<`, `=`,
            // `!`, `&` or `|` can only ever match in config mode.
            if pending.start < 0 {
                if let Some(length) = exceptions.match_longest(line, i) {
                    pending.start = i as isize;
                    pending.paren_depth = paren_depth;
                    pending.brace_depth = brace_depth;
                    pending.in_interpolation = state.interp_depth > 0;
                    if is_config && in_config_value {
                        pending.config_key = config_key_value.clone();
                        pending.call_name_index = config_key_index;
                        pending.param_index = Some(config_param_index);
                    } else {
                        // Quirk (lineParser.ts:579-580): unlike the ordinary
                        // word-start branch, this one never sets
                        // `wordCallNameIndex`.
                        pending.call_name = if paren_depth > 0 {
                            state.call_stack.last().map(|(name, _)| name.clone())
                        } else {
                            None
                        };
                        pending.param_index = if paren_depth > 0 {
                            state.param_index_stack.last().copied()
                        } else {
                            None
                        };
                    }
                    finalize_word(
                        line,
                        &mut pending,
                        &mut out.words,
                        &mut last_word,
                        (i + length) as isize - 1,
                    );
                    advance = length;
                    break 'body;
                }
            }

            if is_config && ch == b'=' && !state.in_string && !state.in_interpolation_string {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                config_key_value = last_word.as_ref().map(|(value, _)| value.clone());
                config_key_index = last_word.as_ref().map(|(_, index)| *index);
                config_param_index = 0;
                in_config_value = true;
                break 'body;
            }
            if is_config
                && in_config_value
                && ch == b','
                && !state.in_string
                && !state.in_interpolation_string
            {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                config_param_index += 1;
                break 'body;
            }

            if ch == b'(' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                if let Some((value, index)) = last_word.clone() {
                    state.call_stack.push((value, index));
                }
                paren_depth += 1;
                state.param_index_stack.push(0);
                break 'body;
            }
            if ch == b')' {
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                paren_depth = paren_depth.saturating_sub(1);
                state.call_stack.pop();
                state.param_index_stack.pop();
                break 'body;
            }
            if ch == b',' && paren_depth > 0 {
                if state.in_string && in_interpolation_code {
                    // A comma at or below the depth the interpolation opened at
                    // separates tag arguments (`<p,happy>`), not call ones.
                    let interp_paren_depth = state
                        .interp_paren_depth_stack
                        .last()
                        .copied()
                        .unwrap_or(paren_depth);
                    if paren_depth <= interp_paren_depth {
                        finalize_word(
                            line,
                            &mut pending,
                            &mut out.words,
                            &mut last_word,
                            i as isize - 1,
                        );
                        break 'body;
                    }
                } else if state.in_string && !in_interpolation_code {
                    // Unreachable: `in_code` already skipped this case.
                    break 'body;
                }
                finalize_word(
                    line,
                    &mut pending,
                    &mut out.words,
                    &mut last_word,
                    i as isize - 1,
                );
                if let Some(top) = state.param_index_stack.last_mut() {
                    *top += 1;
                }
                break 'body;
            }

            if pending.start < 0 {
                if can_start_word(ch, next) {
                    pending.start = i as isize;
                    pending.paren_depth = paren_depth;
                    pending.brace_depth = brace_depth;
                    pending.in_interpolation = state.interp_depth > 0;
                    if is_config && in_config_value {
                        pending.config_key = config_key_value.clone();
                        pending.call_name_index = config_key_index;
                        pending.param_index = Some(config_param_index);
                    } else if paren_depth > 0 {
                        pending.call_name = state.call_stack.last().map(|(name, _)| name.clone());
                        pending.call_name_index = state.call_stack.last().map(|(_, index)| *index);
                        pending.param_index = state.param_index_stack.last().copied();
                    } else {
                        pending.call_name = None;
                        pending.call_name_index = None;
                        pending.param_index = None;
                    }
                }
                break 'body;
            }

            if is_word_char(ch) {
                break 'body;
            }
            if ch == b':' && !pending.has_colon && is_word_start_char(next) {
                pending.has_colon = true;
                break 'body;
            }

            finalize_word(
                line,
                &mut pending,
                &mut out.words,
                &mut last_word,
                i as isize - 1,
            );
        }

        if stop {
            break;
        }
        i += advance;
    }

    finalize_word(
        line,
        &mut pending,
        &mut out.words,
        &mut last_word,
        bytes.len() as isize - 1,
    );

    if state.in_string && !bytes.is_empty() {
        if let Some(start) = string_start {
            out.string_ranges
                .push((start as u32, (bytes.len() - 1) as u32));
        }
    }
    if state.in_block_comment && !bytes.is_empty() {
        if let Some(start) = block_start {
            out.block_comment_ranges
                .push((start as u32, (bytes.len() - 1) as u32));
        }
    }

    state.paren_depth = paren_depth;
    state.brace_depth = brace_depth;
    out
}

/// `parseLineWithStateSnapshot` — `lineParser.ts:250-268`.
///
/// Tokenize one line from a *borrowed* start state, without advancing it. The
/// reference reads that start state out of its own `endStateByLine` cache;
/// here the caller supplies it (`states[line_num - 1]` from [`parse_file`], or
/// [`ParserState::new`] for line 0), which is what makes this a snapshot: the
/// caller's state is untouched.
///
/// Used for transient parses — completion and signature help re-tokenize the
/// line the cursor is on, which may not be the line the caches were built from.
pub fn parse_line_with_state_snapshot(
    line: &str,
    line_num: u32,
    mode: Mode,
    start_state: &ParserState,
    exceptions: &ExceptionTrie,
) -> Vec<Word> {
    let mut state = start_state.clone();
    parse_line(line, line_num, mode, &mut state, exceptions).words
}

/// `CallStateSnapshot` — `lineParser.ts:270-275`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallState {
    pub call_name: Option<String>,
    pub call_name_index: Option<u32>,
    pub param_index: Option<u32>,
    pub paren_depth: u32,
}

/// `getCallStateAtPosition` — `lineParser.ts:277-305`.
///
/// Tokenizes the line *up to* `character` and reports the call the cursor is
/// inside. This is how signature help works when the cursor is somewhere that
/// produces no word at all — inside a string, or on the whitespace after a
/// comma.
///
/// The reference returns `undefined` when it has no cached start state; here
/// the start state is an argument, so the answer is always defined. `character`
/// is a byte offset and is clamped to the line, and rounded *down* to a
/// character boundary (the reference slices UTF-16 units and cannot split a
/// character either).
pub fn get_call_state_at_position(
    line: &str,
    line_num: u32,
    character: u32,
    mode: Mode,
    start_state: &ParserState,
    exceptions: &ExceptionTrie,
) -> CallState {
    let mut clamped = (character as usize).min(line.len());
    while clamped > 0 && !line.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let mut state = start_state.clone();
    parse_line(&line[..clamped], line_num, mode, &mut state, exceptions);
    CallState {
        call_name: state.call_stack.last().map(|(name, _)| name.clone()),
        call_name_index: state.call_stack.last().map(|(_, index)| *index),
        param_index: state.param_index_stack.last().copied(),
        paren_depth: state.paren_depth,
    }
}

/// Tokenize a whole file, returning per-line tokens and per-line end-states.
///
/// The end-states are what makes the incremental re-parse of
/// `applyLineChanges` possible: re-parsing from line *n* with
/// `states[n - 1]` reproduces the rest of the file exactly, and a re-parsed
/// line whose end-state equals the cached one ends the cascade.
pub fn parse_file(
    lines: &[String],
    mode: Mode,
    exceptions: &ExceptionTrie,
) -> (Vec<LineTokens>, Vec<ParserState>) {
    let mut state = ParserState::new();
    let mut tokens = Vec::with_capacity(lines.len());
    let mut states = Vec::with_capacity(lines.len());
    for (line_num, line) in lines.iter().enumerate() {
        tokens.push(parse_line(
            line,
            line_num as u32,
            mode,
            &mut state,
            exceptions,
        ));
        states.push(state.clone());
    }
    (tokens, states)
}

#[cfg(test)]
mod tests;
