//! The tokenizer's cross-line state (`lineParser.ts:9-22`).

/// Everything the tokenizer must carry from the end of one line to the start of
/// the next.
///
/// `fileKey` and `isConfig` from the reference's `ParserState` are absent: the
/// former was a cache key for a module-global parser (this port passes state
/// explicitly), and the latter is the `Mode` argument of
/// [`parse_line`](super::parse_line).
///
/// `PartialEq` is the port of `lineParser.ts:684-697` (`statesEqual`): the
/// incremental re-parse stops as soon as a re-parsed line reproduces the
/// end-state that was already cached for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParserState {
    pub in_block_comment: bool,
    pub in_string: bool,
    pub in_interpolation_string: bool,
    pub interp_depth: u32,
    pub paren_depth: u32,
    pub brace_depth: u32,
    /// The reference's `callStack` and `callIndexStack`, which are pushed and
    /// popped in lockstep, zipped into one stack of `(name, word index)`.
    pub call_stack: Vec<(String, u32)>,
    /// Pushed by every `(`, even one with no call name before it — which is
    /// why it is not part of `call_stack`.
    pub param_index_stack: Vec<u32>,
    /// The paren depth in force when each still-open `<` interpolation began;
    /// commas at or below it separate interpolation tag arguments rather than
    /// call arguments.
    pub interp_paren_depth_stack: Vec<u32>,
}

impl ParserState {
    /// `lineParser.ts:54-69` — `getDefaultState`.
    pub fn new() -> ParserState {
        ParserState::default()
    }
}
