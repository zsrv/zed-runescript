//! Tokenizer tests.
//!
//! Every expectation here was derived by hand-tracing
//! `src/parsing/lineParser.ts` against the input; where a behaviour looks
//! surprising the test names it a "quirk" and cites the reference lines.

use super::*;
use crate::filetype::FileKind;

// --------------------------------------------------------------------------
// helpers
// --------------------------------------------------------------------------

fn trie(words: &[&str]) -> ExceptionTrie {
    let mut t = Trie::new();
    for w in words {
        t.insert(w);
    }
    t
}

fn parse(line: &str, mode: Mode) -> LineTokens {
    let mut state = ParserState::new();
    parse_line(line, 0, mode, &mut state, &Trie::new())
}

fn parse_with(line: &str, mode: Mode, exceptions: &ExceptionTrie) -> LineTokens {
    let mut state = ParserState::new();
    parse_line(line, 0, mode, &mut state, exceptions)
}

fn values(tokens: &LineTokens) -> Vec<&str> {
    tokens.words.iter().map(|w| w.value.as_str()).collect()
}

fn ops(tokens: &LineTokens) -> Vec<(&str, u32)> {
    tokens
        .operators
        .iter()
        .map(|o| (o.token.as_str(), o.index))
        .collect()
}

fn word<'a>(tokens: &'a LineTokens, value: &str) -> &'a Word {
    tokens
        .words
        .iter()
        .find(|w| w.value == value)
        .unwrap_or_else(|| panic!("no word {value:?} in {:?}", values(tokens)))
}

// --------------------------------------------------------------------------
// script mode: words, calls, params, operators
// --------------------------------------------------------------------------

#[test]
fn declaration_with_arithmetic_call() {
    let t = parse("def_int $total = calc($count + 1);", Mode::Script);
    assert_eq!(values(&t), ["def_int", "total", "calc", "count", "1"]);

    let def_int = word(&t, "def_int");
    assert_eq!((def_int.index, def_int.start, def_int.end), (0, 0, 6));
    assert_eq!(def_int.call_name, None);
    assert_eq!(def_int.param_index, None);

    // The '$' sigil is not a word character, so the word starts after it.
    let total = word(&t, "total");
    assert_eq!((total.index, total.start, total.end), (1, 9, 13));

    let calc = word(&t, "calc");
    assert_eq!((calc.index, calc.start, calc.end), (2, 17, 20));

    let count = word(&t, "count");
    assert_eq!((count.index, count.start, count.end), (3, 23, 27));
    assert_eq!(count.call_name.as_deref(), Some("calc"));
    assert_eq!(count.call_name_index, Some(2));
    assert_eq!(count.param_index, Some(0));
    assert_eq!(count.paren_depth, 1);

    let one = word(&t, "1");
    assert_eq!(one.call_name.as_deref(), Some("calc"));
    assert_eq!(one.param_index, Some(0));

    // '=' is an operator; '+' is not in the operator set at all, and does not
    // start a word because the next character is a space.
    assert_eq!(ops(&t), [("=", 15)]);
}

#[test]
fn braces_and_nested_call() {
    let t = parse("if ($a > 5) { return(1); }", Mode::Script);
    assert_eq!(values(&t), ["if", "a", "5", "return", "1"]);
    assert_eq!(ops(&t), [(">", 7)]);
    assert_eq!(t.operators[0].paren_depth, 1);

    // `(` pushes the *previous* word, so `if` becomes a call name too.
    let a = word(&t, "a");
    assert_eq!(a.call_name.as_deref(), Some("if"));
    assert_eq!(a.call_name_index, Some(0));
    assert_eq!(a.param_index, Some(0));
    assert_eq!(a.brace_depth, 0);

    let ret = word(&t, "return");
    assert_eq!((ret.index, ret.start, ret.end), (3, 14, 19));
    assert_eq!(ret.brace_depth, 1);

    let one = word(&t, "1");
    assert_eq!(one.call_name.as_deref(), Some("return"));
    assert_eq!(one.call_name_index, Some(3));
    assert_eq!(one.param_index, Some(0));
    assert_eq!(one.brace_depth, 1);

    let mut state = ParserState::new();
    parse_line("if ($a > 5) {", 0, Mode::Script, &mut state, &Trie::new());
    assert_eq!(state.brace_depth, 1);
    parse_line("}", 1, Mode::Script, &mut state, &Trie::new());
    assert_eq!(state.brace_depth, 0);
}

#[test]
fn word_character_rules() {
    // A word may start with a letter/digit/underscore, or with '.'/'+' when a
    // letter/digit/underscore follows; '-' and '.' continue a word; exactly one
    // ':' is allowed mid-word.
    let t = parse(".foo +bar a:b:c x-y.z 5", Mode::Script);
    assert_eq!(values(&t), [".foo", "+bar", "a:b", "c", "x-y.z", "5"]);
    assert_eq!((word(&t, ".foo").start, word(&t, ".foo").end), (0, 3));
    assert_eq!((word(&t, "+bar").start, word(&t, "+bar").end), (5, 8));
    assert_eq!((word(&t, "a:b").start, word(&t, "a:b").end), (10, 12));
    assert_eq!((word(&t, "x-y.z").start, word(&t, "x-y.z").end), (16, 20));
}

#[test]
fn operator_set_and_skipped_pairs() {
    assert_eq!(ops(&parse("$a <= $b", Mode::Script)), [("<=", 3)]);
    assert_eq!(ops(&parse("$a >= $b", Mode::Script)), [(">=", 3)]);
    assert_eq!(ops(&parse("$a < $b", Mode::Script)), [("<", 3)]);
    assert_eq!(ops(&parse("$a = $b", Mode::Script)), [("=", 3)]);
    assert_eq!(
        ops(&parse("!$a & $b | $c", Mode::Script)),
        [("!", 0), ("&", 4), ("|", 9)]
    );

    // `==`, `!=`, `&&`, `||` are skipped entirely.
    for line in ["$a == $b", "$a != $b", "$a && $b", "$a || $b"] {
        let t = parse(line, Mode::Script);
        assert_eq!(ops(&t), [], "{line}");
        assert_eq!(values(&t), ["a", "b"], "{line}");
    }
}

#[test]
fn quirk_skipped_operator_pair_does_not_break_a_word() {
    // lineParser.ts:530-537 skips `==` *without* finalizing the pending word,
    // so an unspaced comparison fuses into a single word.
    let t = parse("a==b", Mode::Script);
    assert_eq!(values(&t), ["a==b"]);
    assert_eq!(ops(&t), []);
}

#[test]
fn quirk_open_paren_without_a_call_name() {
    // `(` always pushes onto the param-index stack but only pushes onto the
    // call stack when a word precedes it (lineParser.ts:602-614).
    let t = parse("(1);", Mode::Script);
    assert_eq!(values(&t), ["1"]);
    let one = word(&t, "1");
    assert_eq!(one.call_name, None);
    assert_eq!(one.call_name_index, None);
    assert_eq!(one.param_index, Some(0));
    assert_eq!(one.paren_depth, 1);
}

// --------------------------------------------------------------------------
// comments
// --------------------------------------------------------------------------

#[test]
fn line_comment_ends_the_line() {
    assert_eq!(values(&parse("foo // bar", Mode::Script)), ["foo"]);
    assert_eq!(values(&parse("foo// bar", Mode::Script)), ["foo"]);
    assert_eq!(values(&parse("// foo", Mode::Script)), Vec::<&str>::new());
}

#[test]
fn block_comment_spans_lines() {
    let lines = ["foo /* start", "still comment", "end */ bar"].map(String::from);
    let (tokens, states) = parse_file(&lines, Mode::Script, &Trie::new());

    assert_eq!(values(&tokens[0]), ["foo"]);
    assert_eq!(tokens[0].block_comment_ranges, [(4, 11)]);
    assert!(states[0].in_block_comment);

    assert_eq!(values(&tokens[1]), Vec::<&str>::new());
    assert_eq!(tokens[1].block_comment_ranges, [(0, 12)]);
    assert!(states[1].in_block_comment);

    assert_eq!(values(&tokens[2]), ["bar"]);
    assert_eq!(tokens[2].block_comment_ranges, [(0, 5)]);
    assert!(!states[2].in_block_comment);
}

// --------------------------------------------------------------------------
// strings and interpolation
// --------------------------------------------------------------------------

#[test]
fn plain_string_becomes_one_in_string_word() {
    // lineParser.ts:437-458: a string with no interpolation yields exactly one
    // word covering the whole literal content.
    let t = parse(r#"mes("hello world");"#, Mode::Script);
    assert_eq!(values(&t), ["mes", "hello world"]);
    assert_eq!(t.string_ranges, [(4, 16)]);
    assert_eq!(t.interpolation_ranges, []);

    let content = word(&t, "hello world");
    assert_eq!((content.index, content.start, content.end), (1, 5, 15));
    assert!(content.in_string);
    assert!(!content.in_interpolation);
    assert_eq!(content.call_name.as_deref(), Some("mes"));
    assert_eq!(content.call_name_index, Some(0));
    assert_eq!(content.param_index, Some(0));
    assert_eq!(content.paren_depth, 1);
}

#[test]
fn interpolated_string_suppresses_the_string_word() {
    let t = parse(r#"mes("hi <tostring(%var)> x");"#, Mode::Script);
    // "hi" and "x" are NOT words: once a string contains an interpolation the
    // whole-literal word is suppressed (lineParser.ts:437, :487).
    assert_eq!(values(&t), ["mes", "tostring", "var"]);
    assert_eq!(t.string_ranges, [(4, 26)]);
    assert_eq!(t.interpolation_ranges, [(8, 23)]);

    let tostring = word(&t, "tostring");
    assert_eq!((tostring.index, tostring.start, tostring.end), (1, 9, 16));
    assert!(tostring.in_interpolation);
    assert!(!tostring.in_string);
    assert_eq!(tostring.call_name.as_deref(), Some("mes"));
    assert_eq!(tostring.call_name_index, Some(0));
    assert_eq!(tostring.param_index, Some(0));

    let var = word(&t, "var");
    assert!(var.in_interpolation);
    assert_eq!(var.call_name.as_deref(), Some("tostring"));
    assert_eq!(var.call_name_index, Some(1));
    assert_eq!(var.param_index, Some(0));
    assert_eq!(var.paren_depth, 2);
}

#[test]
fn interpolation_tag_commas_do_not_advance_the_param_index() {
    let t = parse(r#"~chatnpc("<p,happy>text");"#, Mode::Script);
    assert_eq!(values(&t), ["chatnpc", "p", "happy"]);
    assert_eq!(t.string_ranges, [(9, 23)]);
    assert_eq!(t.interpolation_ranges, [(10, 18)]);

    // '~' is not a word character, so the call name starts at 1.
    let chatnpc = word(&t, "chatnpc");
    assert_eq!((chatnpc.index, chatnpc.start, chatnpc.end), (0, 1, 7));

    for name in ["p", "happy"] {
        let w = word(&t, name);
        assert!(w.in_interpolation, "{name}");
        assert_eq!(w.call_name.as_deref(), Some("chatnpc"), "{name}");
        // The comma sits at or below the interpolation's paren depth, so it
        // separates tag arguments, not call arguments (lineParser.ts:624-633).
        assert_eq!(w.param_index, Some(0), "{name}");
    }
}

#[test]
fn quirk_nested_string_inside_interpolation_steals_the_outer_range() {
    // The inner string overwrites `stringStart` (lineParser.ts:419-427), so the
    // outer literal never produces a range.
    let t = parse(r#"mes("a<tostring("b")>c");"#, Mode::Script);
    assert_eq!(values(&t), ["mes", "tostring"]);
    assert_eq!(t.string_ranges, [(16, 18)]);
    assert_eq!(t.interpolation_ranges, [(6, 20)]);

    let mut state = ParserState::new();
    parse_line(
        r#"mes("a<tostring("b")>c");"#,
        0,
        Mode::Script,
        &mut state,
        &Trie::new(),
    );
    assert_eq!(state, ParserState::new());
}

#[test]
fn slashes_inside_a_string_are_not_a_comment() {
    let t = parse(r#"mes("a//b");"#, Mode::Script);
    assert_eq!(values(&t), ["mes", "a//b"]);
    assert!(word(&t, "a//b").in_string);
}

#[test]
fn quirk_string_continued_from_a_previous_line_yields_no_word() {
    // `stringWordStart` is line-local, so the closing line of a multi-line
    // string emits a range but no content word.
    let lines = [r#"mes("start"#, r#"end");"#].map(String::from);
    let (tokens, states) = parse_file(&lines, Mode::Script, &Trie::new());

    assert_eq!(values(&tokens[0]), ["mes"]);
    assert_eq!(tokens[0].string_ranges, [(4, 9)]);
    assert!(states[0].in_string);
    assert_eq!(states[0].paren_depth, 1);
    assert_eq!(states[0].call_stack, [("mes".to_string(), 0)]);

    assert_eq!(values(&tokens[1]), Vec::<&str>::new());
    assert_eq!(tokens[1].string_ranges, [(0, 3)]);
    assert!(!states[1].in_string);
    assert_eq!(states[1].paren_depth, 0);
    assert!(states[1].call_stack.is_empty());
}

// --------------------------------------------------------------------------
// config mode
// --------------------------------------------------------------------------

#[test]
fn config_key_and_param_indexes() {
    let t = parse("stock1=bronze_axe,10,50", Mode::Config);
    assert_eq!(values(&t), ["stock1", "bronze_axe", "10", "50"]);

    let key = word(&t, "stock1");
    assert_eq!((key.index, key.start, key.end), (0, 0, 5));
    assert_eq!(key.config_key, None);
    assert_eq!(key.param_index, None);

    for (value, index, param) in [("bronze_axe", 1u32, 0u32), ("10", 2, 1), ("50", 3, 2)] {
        let w = word(&t, value);
        assert_eq!(w.index, index, "{value}");
        assert_eq!(w.config_key.as_deref(), Some("stock1"), "{value}");
        assert_eq!(w.param_index, Some(param), "{value}");
        // Config value words reuse `callNameIndex` for the key's word index.
        assert_eq!(w.call_name_index, Some(0), "{value}");
        assert_eq!(w.call_name, None, "{value}");
    }
}

#[test]
fn config_mode_has_no_operators_and_rekeys_on_each_equals() {
    let t = parse("name=<col=ff0000>hi", Mode::Config);
    assert_eq!(values(&t), ["name", "col", "ff0000", "hi"]);
    assert_eq!(ops(&t), []);

    assert_eq!(word(&t, "col").config_key.as_deref(), Some("name"));
    assert_eq!(word(&t, "col").call_name_index, Some(0));
    for value in ["ff0000", "hi"] {
        assert_eq!(
            word(&t, value).config_key.as_deref(),
            Some("col"),
            "{value}"
        );
        assert_eq!(word(&t, value).call_name_index, Some(1), "{value}");
        assert_eq!(word(&t, value).param_index, Some(0), "{value}");
    }
}

#[test]
fn config_strings_produce_no_content_word() {
    // lineParser.ts:437 / :468 gate the string-content word on `!isConfig`.
    let t = parse(r#"desc="a jug of water""#, Mode::Config);
    assert_eq!(values(&t), ["desc"]);
    assert_eq!(t.string_ranges, [(5, 20)]);
}

#[test]
fn text_lines_produce_nothing_and_leave_state_untouched() {
    for mode in [Mode::Config, Mode::Script] {
        for line in ["text=hello world", "activetext=hello, <p,angry>there"] {
            let t = parse(line, mode);
            assert_eq!(t, LineTokens::default(), "{line} {mode:?}");
        }
    }

    // Even an unterminated block comment carries through untouched.
    let mut state = ParserState::new();
    state.in_block_comment = true;
    let before = state.clone();
    parse_line("text=*/ foo", 0, Mode::Config, &mut state, &Trie::new());
    assert_eq!(state, before);

    // The check is a raw prefix test: indented text= lines are normal lines.
    assert_eq!(values(&parse(" text=hi", Mode::Config)), ["text", "hi"]);
}

// --------------------------------------------------------------------------
// exception words
// --------------------------------------------------------------------------

#[test]
fn exception_word_overrides_normal_tokenization() {
    let exceptions = trie(&["mystic_robe_(dark)"]);
    let line = "foo(mystic_robe_(dark), 5);";

    let plain = parse(line, Mode::Script);
    assert_eq!(values(&plain), ["foo", "mystic_robe_", "dark", "5"]);

    let t = parse_with(line, Mode::Script, &exceptions);
    assert_eq!(values(&t), ["foo", "mystic_robe_(dark)", "5"]);

    let name = word(&t, "mystic_robe_(dark)");
    assert_eq!((name.index, name.start, name.end), (1, 4, 21));
    assert_eq!(name.paren_depth, 1);
    assert_eq!(name.call_name.as_deref(), Some("foo"));
    // Quirk: the exception branch (lineParser.ts:574-581) never sets
    // `wordCallNameIndex` outside config mode.
    assert_eq!(name.call_name_index, None);
    assert_eq!(name.param_index, Some(0));

    // The parens inside the name did not disturb the paren depth, so the
    // following comma still advances `foo`'s param index.
    assert_eq!(word(&t, "5").param_index, Some(1));
    assert_eq!(word(&t, "5").call_name.as_deref(), Some("foo"));
}

#[test]
fn exception_word_matches_only_at_a_word_start() {
    let exceptions = trie(&["mystic_robe_(dark)"]);
    let t = parse_with("xmystic_robe_(dark)", Mode::Script, &exceptions);
    assert_eq!(values(&t), ["xmystic_robe_", "dark"]);
}

#[test]
fn exception_lookup_runs_after_the_operator_rules() {
    // In script mode '<' is consumed as an operator before the trie is ever
    // consulted, so an exception starting with an operator character can only
    // match in config mode (lineParser.ts:519-565 precede :567).
    let exceptions = trie(&["<col=ff0000>"]);

    let script = parse_with("<col=ff0000>", Mode::Script, &exceptions);
    assert_eq!(values(&script), ["col", "ff0000"]);
    assert_eq!(ops(&script), [("<", 0), ("=", 4), (">", 11)]);

    let config = parse_with("<col=ff0000>", Mode::Config, &exceptions);
    assert_eq!(values(&config), ["<col=ff0000>"]);
    assert_eq!(ops(&config), []);
}

#[test]
fn exception_word_in_config_values_keeps_the_config_key() {
    let exceptions = trie(&["mystic_robe_(dark)"]);
    let t = parse_with("stock1=mystic_robe_(dark),10", Mode::Config, &exceptions);
    assert_eq!(values(&t), ["stock1", "mystic_robe_(dark)", "10"]);
    let name = word(&t, "mystic_robe_(dark)");
    assert_eq!(name.config_key.as_deref(), Some("stock1"));
    assert_eq!(name.param_index, Some(0));
    assert_eq!(name.call_name_index, Some(0));
    assert_eq!(word(&t, "10").param_index, Some(1));
}

#[test]
fn header_words_are_collected_and_filtered() {
    let text = concat!(
        "[obj,mystic_robe_(dark)]\n",
        "[proc,foo]\n",
        "[label,bar]  [trigger,baz]\n",
        "[.dot] [a:b] [obj, spaced ] []\n",
        "[unclosed\n",
        "[opheld1,my name]\n",
    );
    assert_eq!(
        find_file_exception_words(text),
        [
            "mystic_robe_(dark)",
            "foo",
            "bar",
            "baz",
            ".dot",
            "a:b",
            "spaced",
            "my name",
        ]
    );

    // Only the non-standard ones reach the trie.
    let mut t = Trie::new();
    for w in find_file_exception_words(text) {
        t.add_exception_word(&w);
    }
    assert_eq!(t.all_words(), ["my name", "mystic_robe_(dark)"]);

    assert!(is_standard_word("foo"));
    assert!(is_standard_word(".dot"));
    assert!(is_standard_word("a:b"));
    assert!(!is_standard_word("a:b:c"));
    assert!(!is_standard_word("mystic_robe_(dark)"));
    assert!(!is_standard_word(""));

    // A bracket may not span lines.
    assert_eq!(
        find_file_exception_words("[obj,\nfoo]"),
        Vec::<String>::new()
    );
}

#[test]
fn trie_basics() {
    let mut t = Trie::new();
    assert!(t.is_empty());
    assert!(t.insert("cat"));
    assert!(t.insert("cattle"));
    assert!(t.insert("dog"));
    assert!(!t.insert("cat"));
    assert!(!t.insert(""));
    assert_eq!(t.len(), 3);

    assert!(t.has_word("cat"));
    assert!(!t.has_word("ca"));
    assert!(!t.has_word(""));

    assert_eq!(t.match_longest("cattle dog", 0), Some(6));
    assert_eq!(t.match_longest("cats", 0), Some(3));
    assert_eq!(t.match_longest("cattle dog", 7), Some(3));
    assert_eq!(t.match_longest("scat", 0), None);
    assert_eq!(t.match_longest("cat", 3), None);
    assert_eq!(t.match_longest("", 0), None);

    assert_eq!(t.find_all_with_prefix("cat"), ["cat", "cattle"]);
    assert_eq!(t.find_all_with_prefix("z"), Vec::<String>::new());
    assert_eq!(t.all_words(), ["cat", "cattle", "dog"]);

    t.clear();
    assert!(t.is_empty());
    assert_eq!(t.all_words(), Vec::<String>::new());
}

// --------------------------------------------------------------------------
// cross-line state
// --------------------------------------------------------------------------

#[test]
fn end_states_support_incremental_reparse() {
    let lines = [
        r#"[proc,greet](string $name)"#,
        r#"mes("hello "#,
        r#"<$name>!"); /* trailing"#,
        r#"still comment */ return;"#,
    ]
    .map(String::from);

    let (full_tokens, full_states) = parse_file(&lines, Mode::Script, &Trie::new());

    // Line 1 leaves an open string; line 2 closes it and opens a block comment.
    assert!(full_states[1].in_string);
    assert!(!full_states[2].in_string);
    assert!(full_states[2].in_block_comment);
    assert!(!full_states[3].in_block_comment);

    // Re-parsing the tail from the saved end-state of line 0 reproduces both
    // the tokens and the end-states exactly.
    for resume in 1..lines.len() {
        let mut state = full_states[resume - 1].clone();
        for (offset, line) in lines[resume..].iter().enumerate() {
            let n = (resume + offset) as u32;
            let tokens = parse_line(line, n, Mode::Script, &mut state, &Trie::new());
            assert_eq!(tokens, full_tokens[n as usize], "line {n} from {resume}");
            assert_eq!(state, full_states[n as usize], "state {n} from {resume}");
        }
    }
}

#[test]
fn parser_state_round_trips_through_clone_and_eq() {
    let lines = [r#"chatnpc("<p,happy>hi "#, r#"there");"#].map(String::from);
    let (_, states) = parse_file(&lines, Mode::Script, &Trie::new());

    let saved = states[0].clone();
    assert_eq!(saved, states[0]);
    assert!(saved.in_string);
    assert_eq!(saved.paren_depth, 1);
    assert_eq!(saved.call_stack, [("chatnpc".to_string(), 0)]);
    assert_eq!(saved.param_index_stack, [0]);
    assert_eq!(saved.interp_depth, 0);
    assert!(saved.interp_paren_depth_stack.is_empty());
    assert_ne!(saved, states[1]);
    assert_eq!(states[1], ParserState::new());
}

#[test]
fn multibyte_characters_never_split_a_slice() {
    // The scan is byte-wise, so this guards the slicing: a non-ASCII byte is
    // not a word character, exactly as a non-ASCII char is not in the
    // reference, and every reported column stays a character boundary.
    let t = parse("mes(\"h\u{e9}llo w\u{f6}rld\");", Mode::Script);
    assert_eq!(values(&t), ["mes", "h\u{e9}llo w\u{f6}rld"]);
    let content = word(&t, "h\u{e9}llo w\u{f6}rld");
    assert_eq!((content.start, content.end), (5, 17));
    assert_eq!(t.string_ranges, [(4, 18)]);

    // Outside a string a multi-byte character just ends the word.
    let t = parse("d\u{e9}f", Mode::Script);
    assert_eq!(values(&t), ["d", "f"]);
    assert_eq!((word(&t, "f").start, word(&t, "f").end), (3, 3));
}

#[test]
fn mode_follows_the_file_kind() {
    assert_eq!(Mode::for_kind(FileKind::Rs2), Mode::Script);
    assert_eq!(Mode::for_kind(FileKind::Cs2), Mode::Script);
    assert_eq!(Mode::for_kind(FileKind::Obj), Mode::Config);
    assert_eq!(Mode::for_kind(FileKind::Pack), Mode::Config);
}

// --------------------------------------------------------------------------
// tokenizer quirks the matchers depend on (task 2 carry)
// --------------------------------------------------------------------------

#[test]
fn quirk_bare_paren_after_a_completed_call_repushes_the_last_word() {
    // `(` pushes `lastWord` onto the call stack unconditionally
    // (lineParser.ts:602-610), and `lastWord` is whatever word was finalized
    // last — including one finalized by the *previous* call's `)`. So the
    // arguments of a parenthesised group that follows a completed call are
    // attributed to that call's last argument.
    let t = parse("~foo(bar) (baz);", Mode::Script);
    assert_eq!(values(&t), ["foo", "bar", "baz"]);

    let bar = word(&t, "bar");
    assert_eq!(bar.call_name.as_deref(), Some("foo"));
    assert_eq!(bar.call_name_index, Some(0));

    let baz = word(&t, "baz");
    assert_eq!(baz.call_name.as_deref(), Some("bar"));
    assert_eq!(baz.call_name_index, Some(1));
    assert_eq!(baz.param_index, Some(0));
    assert_eq!(baz.paren_depth, 1);
}

#[test]
fn interpolation_commas_above_the_tag_depth_do_advance_the_param_index() {
    // The positive half of lineParser.ts:624-633: the interpolation opened at
    // paren depth 1 (inside `mes(`), and `tostring(` took the depth to 2, so
    // this comma separates *call* arguments and advances the param index.
    let t = parse(r#"mes("<tostring($a, $b)>");"#, Mode::Script);
    assert_eq!(values(&t), ["mes", "tostring", "a", "b"]);

    let a = word(&t, "a");
    assert_eq!(a.call_name.as_deref(), Some("tostring"));
    assert_eq!(a.param_index, Some(0));
    assert!(a.in_interpolation);

    let b = word(&t, "b");
    assert_eq!(b.call_name.as_deref(), Some("tostring"));
    assert_eq!(b.param_index, Some(1));
    assert!(b.in_interpolation);
}

// --------------------------------------------------------------------------
// snapshot parsing (lineParser.ts:250-305)
// --------------------------------------------------------------------------

#[test]
fn state_snapshot_parse_leaves_the_start_state_untouched() {
    let lines = vec![
        "[proc,demo]".to_string(),
        "~inner(\"open".to_string(),
        "still open\");".to_string(),
    ];
    let (_, states) = parse_file(&lines, Mode::Script, &Trie::new());
    let before = states[1].clone();
    assert!(before.in_string);

    let words = parse_line_with_state_snapshot(
        &lines[2],
        2,
        Mode::Script,
        &states[1],
        &Trie::new(),
    );
    // The line begins inside the string opened on line 1, so its text is
    // string content rather than code.
    assert!(words.iter().all(|w| w.value != "still"));
    assert_eq!(states[1], before, "the snapshot must not mutate the state");
}

#[test]
fn call_state_at_position_reports_the_enclosing_call() {
    let line = "~do_thing(1, ";
    let state = ParserState::new();
    let call = get_call_state_at_position(line, 0, 13, Mode::Script, &state, &Trie::new());
    assert_eq!(call.call_name.as_deref(), Some("do_thing"));
    assert_eq!(call.call_name_index, Some(0));
    assert_eq!(call.param_index, Some(1));
    assert_eq!(call.paren_depth, 1);
    assert_eq!(state, ParserState::new());

    // Before the `(` there is no call at all.
    let call = get_call_state_at_position(line, 0, 5, Mode::Script, &state, &Trie::new());
    assert_eq!(call.call_name, None);
    assert_eq!(call.paren_depth, 0);
}

#[test]
fn call_state_clamps_the_character_offset() {
    let line = "mes(\"hi\");";
    let state = ParserState::new();
    // Past the end of the line, and into the middle of a multi-byte char.
    let call = get_call_state_at_position(line, 0, 999, Mode::Script, &state, &Trie::new());
    assert_eq!(call.paren_depth, 0);

    let line = "mes(\u{e9}";
    let call = get_call_state_at_position(line, 0, 5, Mode::Script, &state, &Trie::new());
    assert_eq!(call.call_name.as_deref(), Some("mes"));
    assert_eq!(call.paren_depth, 1);
}
