//! The fourteen matchers — `src/matching/matchers/*.ts`.
//!
//! Each matcher is a function that inspects a [`Ctx`] and, if it recognises
//! the word, stamps a match type on it with [`Ctx::reference`] or
//! [`Ctx::declaration`]. The engine ([`super::match_word`]) runs them in
//! ascending priority order and stops at the first one that sets anything
//! other than `UNKNOWN`.
//!
//! Two ported details are worth stating up front:
//!
//! * Where the reference gates on `file.type === 'rs2'` this port gates on the
//!   rs2 *family* ([`FileInfo::is_rs2_family`]), for the reason given on that
//!   method: the reference registered providers for `.rs2` only, this server
//!   binds all five script languages, and the tokenizer already made the same
//!   choice.
//! * `context.words` is a borrowed slice rather than a field of the context,
//!   and `prevChar`/`nextChar`/`prevWord`/`lineIndex` are computed accessors —
//!   see the module docs of [`super`].

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use super::{ConfigLineData, Extra, FileInfo};
use crate::cache::{ActiveFileCache, Identifier, IdentifierCache, ProjectFiles};
use crate::filetype::FileKind;
use crate::tokenizer::Word;
use crate::types::{
    all_match_types, config_key_data, data_type_to_match_id, is_type_keyword, match_type, trigger,
    IdenSrc, MatchTypeId,
};

// --------------------------------------------------------------------------
// the ported regular expressions — `src/enum/regex.ts`
// --------------------------------------------------------------------------

/// `(?-u)` restores JavaScript's ASCII-only `\w`, `\d` and `\b`.
fn re(pattern: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("ported regex is valid"))
}

macro_rules! regex_fn {
    ($name:ident, $pattern:literal, $doc:literal) => {
        #[doc = $doc]
        pub(crate) fn $name(text: &str) -> bool {
            static CELL: OnceLock<Regex> = OnceLock::new();
            re($pattern, &CELL).is_match(text)
        }
    };
}

regex_fn!(
    is_number,
    r"(?-u)^(?:0x[0-9a-fA-F]+|\d+(?:\.\d+)?)$",
    "`NUMBER_REGEX` — `regex.ts:8`."
);
regex_fn!(
    is_coordinate,
    r"(?-u)(\d+_){4}\d+",
    "`COORD_REGEX` — `regex.ts:1`. Unanchored, as in the reference."
);
regex_fn!(
    is_switch_type,
    r"(?-u)switch_[a-z]+",
    "`SWITCH_TYPE_REGEX` — `regex.ts:20`."
);
regex_fn!(
    is_keyword,
    r"(?-u)\b(?:if|while|for|return|else|case)\b",
    "`KEYWORD_REGEX` — `regex.ts:3`."
);
regex_fn!(
    is_boolean,
    r"(?-u)\b(?:true|false)\b",
    "`BOOLEAN_REGEX` — `regex.ts:4`."
);
regex_fn!(
    is_type_word,
    r"(?-u)\b(?:def_)?(?:int|string|boolean|seq|locshape|component|idk|midi|npc_mode|namedobj|synth|stat|npc_stat|fontmetrics|enum|loc|model|npc|obj|player_uid|spotanim|npc_uid|inv|category|struct|dbrow|interface|dbtable|coord|mesanim|param|queue|weakqueue|timer|softtimer|char|dbcolumn|proc|label)\b",
    "`TYPE_REGEX` — `regex.ts:5`."
);
regex_fn!(
    is_trigger_line,
    r"(?-u)\[\w+,(\.)?[\w*-]+(:[\w*-]+)?\]",
    "`TRIGGER_LINE_REGEX` — `regex.ts:17`."
);
regex_fn!(
    is_trigger_definition,
    // `.` cannot be matched in the crate's ASCII mode (it would admit
    // invalid UTF-8), so `\w` is spelled out instead of using `(?-u)`.
    r"\[.+,.+\](\([0-9A-Za-z_, :\.$]*\))?(\([0-9A-Za-z_, :\.$]*\))?",
    "`TRIGGER_DEFINITION_REGEX` — `regex.ts:18`. Used for rs2 line hoisting."
);
regex_fn!(
    has_config_declaration,
    r"\[[^\]]+\]",
    "`CONFIG_DECLARATION_REGEX` — `regex.ts:16`."
);
regex_fn!(
    is_switch_case_line,
    r"\s*case.+ :",
    "`SWITCH_CASE_REGEX` — `regex.ts:21`."
);
regex_fn!(
    is_map_file_name,
    r"(?-u)(?i)^[lm]\d+_\d+$",
    "`MAP_FILE_REGEX` — `mapFileMatcher.ts:5`."
);
regex_fn!(
    is_interface_script_op_key,
    r"(?-u)^script\d+op\d+$",
    "`isInterfaceScriptOpKey` — `configMatcher.ts:104-106`."
);

/// `END_OF_BLOCK_LINE_REGEX` — `regex.ts:10`: `/^(\[|\^|\d+=)/`.
pub(crate) fn is_end_of_block_line(line: &str) -> bool {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(r"(?-u)^(\[|\^|\d+=)", &CELL).is_match(line)
}

/// `INFO_MATCHER_REGEX` — `regex.ts:19`: the `// desc:` / `// info:` comment
/// above a declaration. Returns the text after the colon, untrimmed.
pub(crate) fn info_comment(line: &str) -> Option<&str> {
    static CELL: OnceLock<Regex> = OnceLock::new();
    let captures = re(r"//[ ]{0,1}(desc|info):(.+)", &CELL).captures(line)?;
    captures.get(2).map(|m| m.as_str())
}

// --------------------------------------------------------------------------
// match context
// --------------------------------------------------------------------------

/// The caches a matcher may read — the module-level singletons the reference's
/// matchers import directly.
#[derive(Clone, Copy)]
pub(crate) struct Env<'a> {
    pub identifiers: &'a IdentifierCache,
    /// The file being matched. Every active-file getter takes it and answers
    /// `None` when the cache belongs to another file — the reference's
    /// `if (file !== uri.fsPath)` guard (`activeFileCache.ts:166-168`).
    pub path: &'a Path,
    pub active: &'a ActiveFileCache,
    pub project: &'a ProjectFiles,
}

/// `MatchContext` while it is still being matched — `matchUtils.ts:57-71`.
pub(crate) struct Ctx<'a> {
    pub file: &'a FileInfo,
    pub line_text: &'a str,
    pub line_num: u32,
    pub words: &'a [Word],
    /// `context.lineIndex` — `matchUtils.ts:66`. Captured when the context is
    /// built, so a matcher that rewrites `word.start` (only `packMatcher`
    /// does) does not move it.
    pub line_index: u32,
    /// A copy of `words[word_index]`, because `packMatcher` and `response()`
    /// both rewrite it.
    pub word: Word,
    pub match_type: MatchTypeId,
    pub declaration: bool,
    pub extra: Extra,
    pub pack_id: Option<String>,
}

impl<'a> Ctx<'a> {
    pub fn new(
        file: &'a FileInfo,
        line_text: &'a str,
        line_num: u32,
        words: &'a [Word],
        word_index: usize,
    ) -> Ctx<'a> {
        let word = words[word_index].clone();
        Ctx {
            file,
            line_text,
            line_num,
            words,
            line_index: word.start,
            word,
            match_type: MatchTypeId::Unknown,
            declaration: false,
            extra: Extra::default(),
            pack_id: None,
        }
    }

    /// `reference` — `matchUtils.ts:73-76`.
    pub(crate) fn reference(&mut self, match_type: MatchTypeId) {
        self.match_type = match_type;
        self.declaration = false;
    }

    /// `declaration` — `matchUtils.ts:78-81`.
    pub(crate) fn declaration(&mut self, match_type: MatchTypeId) {
        self.match_type = match_type;
        self.declaration = true;
    }

    /// `context.prevWord` — `matchUtils.ts:67`.
    fn prev_word(&self) -> Option<&Word> {
        let index = self.word.index as usize;
        if index == 0 {
            None
        } else {
            self.words.get(index - 1)
        }
    }

    /// `context.prevChar` — `matchUtils.ts:68`. `None` is the reference's `''`
    /// (`String.charAt` out of range), which never equals any tested char.
    fn prev_byte(&self) -> Option<u8> {
        byte_at(self.line_text, self.word.start as isize - 1)
    }

    /// `context.nextChar` — `matchUtils.ts:69`.
    fn next_byte(&self) -> Option<u8> {
        byte_at(self.line_text, self.word.end as isize + 1)
    }
}

/// `lineText.charAt(index)` for the ASCII characters the matchers test.
fn byte_at(text: &str, index: isize) -> Option<u8> {
    if index < 0 {
        return None;
    }
    text.as_bytes().get(index as usize).copied()
}

/// `String.prototype.indexOf` — `-1` when absent.
fn index_of(text: &str, needle: &str) -> isize {
    text.find(needle).map_or(-1, |index| index as isize)
}

// --------------------------------------------------------------------------
// the matcher table
// --------------------------------------------------------------------------

pub(crate) type MatcherFn = fn(&mut Ctx<'_>, &Env<'_>);

/// `Matcher` — `src/types.ts:249-252`.
pub struct Matcher {
    pub priority: u32,
    pub name: &'static str,
    pub(crate) run: MatcherFn,
}

macro_rules! matcher {
    ($priority:expr, $name:ident) => {
        Matcher {
            priority: $priority,
            name: stringify!($name),
            run: $name,
        }
    };
}

/// `engines[Engine.Config].fullMatchers` — `matchingEngine.ts:41-50`, sorted.
pub(crate) static CONFIG_FULL: [Matcher; 8] = [
    matcher!(1000, pack_matcher),
    matcher!(2000, column_declaration_matcher),
    matcher!(3000, config_declaration_matcher),
    matcher!(4000, const_declaration_matcher),
    matcher!(5000, regex_word_matcher),
    matcher!(7000, prev_char_matcher),
    matcher!(10000, config_matcher),
    matcher!(12500, map_file_matcher),
];

/// `engines[Engine.Config].declarationMatchers` — `matchingEngine.ts:36-40`.
pub(crate) static CONFIG_DECLARATIONS: [Matcher; 3] = [
    matcher!(2000, column_declaration_matcher),
    matcher!(3000, config_declaration_matcher),
    matcher!(4000, const_declaration_matcher),
];

/// `engines[Engine.Runescript].fullMatchers` — `matchingEngine.ts:57-68`.
pub(crate) static RUNESCRIPT_FULL: [Matcher; 10] = [
    matcher!(5000, regex_word_matcher),
    matcher!(6000, local_var_matcher),
    matcher!(7000, prev_char_matcher),
    matcher!(7500, trigger_matcher),
    matcher!(8000, command_matcher),
    matcher!(11000, switch_case_matcher),
    matcher!(11500, boolean_matcher),
    matcher!(12000, parameters_matcher),
    matcher!(12500, map_file_matcher),
    matcher!(13000, keyword_type_matcher),
];

/// `engines[Engine.Runescript].declarationMatchers` — `matchingEngine.ts:53-56`.
pub(crate) static RUNESCRIPT_DECLARATIONS: [Matcher; 2] = [
    matcher!(7500, trigger_matcher),
    matcher!(8000, command_matcher),
];

// --------------------------------------------------------------------------
// packMatcher — priority 1000
// --------------------------------------------------------------------------

fn pack_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if ctx.file.file_type != "pack" || ctx.word.index != 1 {
        return;
    }
    // The pack value is taken verbatim from after the `=`, not from the
    // tokenizer, so names containing separators survive (packMatcher.ts:12-22).
    if let Some(eq_index) = ctx.line_text.find('=') {
        let value = &ctx.line_text[eq_index + 1..];
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            let leading = value.find(trimmed).unwrap_or(0);
            ctx.word.start = (eq_index + 1 + leading) as u32;
            ctx.word.end = ctx.word.start + trimmed.len() as u32 - 1;
            ctx.word.value = trimmed.to_string();
        }
    }

    let mut match_id = if ctx.word.value.starts_with("null") {
        MatchTypeId::Skip
    } else if match_type(MatchTypeId::GlobalVar)
        .file_types
        .contains(&ctx.file.name.as_str())
    {
        MatchTypeId::GlobalVar
    } else if ctx.file.name == "interface" && ctx.word.value.contains(':') {
        MatchTypeId::Component
    } else {
        data_type_to_match_id(&ctx.file.name)
    };
    let unresolved = matches!(match_id, MatchTypeId::Skip | MatchTypeId::Unknown);
    if unresolved && is_map_file_name(&ctx.word.value) {
        match_id = MatchTypeId::Mapfile;
    }
    if !matches!(
        match_id,
        MatchTypeId::Skip | MatchTypeId::Unknown | MatchTypeId::Mapfile
    ) {
        ctx.pack_id = ctx.words.first().map(|word| word.value.clone());
    }
    ctx.reference(match_id);
}

// --------------------------------------------------------------------------
// columnDeclarationMatcher — priority 2000
// --------------------------------------------------------------------------

fn column_declaration_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if ctx.file.kind() != Some(FileKind::DbTable) {
        return;
    }
    if ctx.word.index == 1 {
        ctx.declaration(MatchTypeId::Dbcolumn);
    } else if ctx.word.index > 1 {
        ctx.declaration(MatchTypeId::Skip);
    }
}

// --------------------------------------------------------------------------
// configDeclarationMatcher — priority 3000
// --------------------------------------------------------------------------

fn config_declaration_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if ctx.file.is_rs2_family()
        || !ctx.line_text.starts_with('[')
        || !has_config_declaration(ctx.line_text)
    {
        return;
    }
    let Some(kind) = ctx.file.kind() else {
        return;
    };
    let match_id = match kind {
        FileKind::Varp | FileKind::Varbit | FileKind::Varn | FileKind::Vars => {
            MatchTypeId::GlobalVar
        }
        FileKind::Obj => MatchTypeId::Obj,
        FileKind::Loc => MatchTypeId::Loc,
        FileKind::Npc => MatchTypeId::Npc,
        FileKind::Param => MatchTypeId::Param,
        FileKind::Seq => MatchTypeId::Seq,
        FileKind::Struct => MatchTypeId::Struct,
        FileKind::DbRow => MatchTypeId::Dbrow,
        FileKind::DbTable => MatchTypeId::Dbtable,
        FileKind::Enum => MatchTypeId::Enum,
        FileKind::Hunt => MatchTypeId::Hunt,
        FileKind::Flo => MatchTypeId::Flo,
        FileKind::Inv => MatchTypeId::Inv,
        FileKind::Spotanim => MatchTypeId::Spotanim,
        FileKind::Idk => MatchTypeId::Idk,
        FileKind::Mesanim => MatchTypeId::Mesanim,
        FileKind::Interface => MatchTypeId::Component,
        _ => return,
    };
    ctx.declaration(match_id);
}

// --------------------------------------------------------------------------
// constDeclarationMatcher — priority 4000
// --------------------------------------------------------------------------

fn const_declaration_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if ctx.prev_byte() == Some(b'^') && ctx.file.kind() == Some(FileKind::Constant) {
        ctx.declaration(MatchTypeId::Constant);
    }
}

// --------------------------------------------------------------------------
// regexWordMatcher — priority 5000
// --------------------------------------------------------------------------

fn regex_word_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    let word = ctx.word.value.as_str();
    let match_id = if is_number(word) {
        MatchTypeId::Number
    } else if is_coordinate(word) {
        MatchTypeId::Coordinates
    } else if is_switch_type(word) {
        MatchTypeId::Keyword
    } else {
        return;
    };
    ctx.reference(match_id);
}

// --------------------------------------------------------------------------
// matchLocalVar — priority 6000
// --------------------------------------------------------------------------

fn local_var_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if ctx.prev_byte() != Some(b'$') {
        return;
    }
    let Some(prev) = ctx.prev_word() else {
        return ctx.reference(MatchTypeId::LocalVar);
    };
    let type_name = prev
        .value
        .strip_prefix("def_")
        .unwrap_or(prev.value.as_str())
        .to_string();
    if is_type_keyword(&type_name) {
        ctx.extra.param = is_trigger_line(ctx.line_text);
        ctx.extra.type_name = Some(type_name);
        ctx.declaration(MatchTypeId::LocalVar);
    } else {
        ctx.reference(MatchTypeId::LocalVar);
    }
}

// --------------------------------------------------------------------------
// prevCharMatcher — priority 7000
// --------------------------------------------------------------------------

fn prev_char_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    match ctx.prev_byte() {
        Some(b'^') => ctx.reference(MatchTypeId::Constant),
        Some(b'%') => ctx.reference(MatchTypeId::GlobalVar),
        Some(b'@') => label_matcher(ctx),
        Some(b'~') => ctx.reference(MatchTypeId::Proc),
        // `p` is the mesanim tag of `~chatnpc("<p,happy>…")`.
        Some(b',') if ctx.prev_word().is_some_and(|prev| prev.value == "p") => {
            ctx.reference(MatchTypeId::Mesanim)
        }
        _ => {}
    }
}

/// `labelMatcher` — `prevCharMatcher.ts:19-32`.
///
/// Both declines exist to keep `@red@`-style colour tags out of the label
/// namespace: the tag itself (three characters between two `@`), and the word
/// immediately after a complete tag.
fn label_matcher(ctx: &mut Ctx<'_>) {
    if ctx.next_byte() == Some(b'@') && ctx.word.value.chars().count() == 3 {
        return;
    }
    if let Some(prev) = ctx.prev_word() {
        let leading_at = byte_at(ctx.line_text, prev.start as isize - 1) == Some(b'@');
        let trailing_at = byte_at(ctx.line_text, prev.end as isize + 1) == Some(b'@');
        let touches = prev.end as isize + 1 == ctx.word.start as isize - 1;
        if leading_at && trailing_at && touches {
            return;
        }
    }
    ctx.reference(MatchTypeId::Label);
}

// --------------------------------------------------------------------------
// triggerMatcher — priority 7500
// --------------------------------------------------------------------------

fn trigger_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if !ctx.file.is_rs2_family() || !is_trigger_line(ctx.line_text) {
        return;
    }
    let Some(name_word) = ctx.words.get(1) else {
        return;
    };
    if ctx.word.index <= 1 {
        let Some(first) = ctx.words.first() else {
            return;
        };
        let Some(info) = trigger(&first.value.to_lowercase()) else {
            return;
        };
        if ctx.word.index == 0 {
            ctx.extra.trigger_name = Some(name_word.value.clone());
            return ctx.reference(MatchTypeId::Trigger);
        }
        if let Some(category) = ctx.word.value.strip_prefix('_') {
            ctx.extra.match_id = Some(info.match_id);
            ctx.extra.category_name = Some(category.to_string());
            return ctx.reference(MatchTypeId::Category);
        }
        if info.declaration {
            ctx.declaration(info.match_id);
        } else {
            ctx.reference(info.match_id);
        }
        return;
    }
    // Beyond the name: the trigger's parameter and return type lists.
    if byte_at(ctx.line_text, name_word.end as isize + 2) != Some(b'(') {
        return;
    }
    let end_params = index_of(ctx.line_text, ")");
    if (ctx.word.start as isize) < end_params {
        // Odd indices are the parameter *names*, left to matchLocalVar.
        if ctx.word.index.is_multiple_of(2) {
            ctx.reference(MatchTypeId::TypeKw);
        }
        return;
    }
    if byte_at(ctx.line_text, end_params + 1) == Some(b'(') {
        let after = &ctx.line_text[(end_params + 1) as usize..];
        let end_returns = match after.find(')') {
            Some(offset) => end_params + 1 + offset as isize,
            None => -1,
        };
        if (ctx.word.start as isize) < end_returns {
            ctx.reference(MatchTypeId::TypeKw);
        }
    }
}

// --------------------------------------------------------------------------
// commandMatcher — priority 8000
// --------------------------------------------------------------------------

fn command_matcher(ctx: &mut Ctx<'_>, env: &Env<'_>) {
    let Some(command) = env.identifiers.get(&ctx.word.value, MatchTypeId::Command) else {
        return;
    };
    if is_trigger_line(ctx.line_text) && ctx.word.index == 1 {
        return ctx.declaration(MatchTypeId::Command);
    }
    // A command that takes arguments is only a command when it is called.
    let takes_params = command
        .signature
        .as_ref()
        .is_some_and(|signature| !signature.params.is_empty());
    if takes_params && ctx.next_byte() != Some(b'(') {
        return;
    }
    ctx.reference(MatchTypeId::Command);
}

// --------------------------------------------------------------------------
// configMatcher — priority 10000
// --------------------------------------------------------------------------

fn config_matcher(ctx: &mut Ctx<'_>, env: &Env<'_>) {
    get_config_line_match(ctx, env);
}

/// `getConfigLineMatch` — `configMatcher.ts:16-100`.
///
/// Returns the resolved config line shape, which signature help renders; the
/// matcher itself only cares about the match type stamped on the context.
pub(crate) fn get_config_line_match(ctx: &mut Ctx<'_>, env: &Env<'_>) -> Option<ConfigLineData> {
    // `key=` — the key itself. `learnConfigKey` is not called here: the engine
    // records every CONFIG_KEY match instead, which is the same set of keys
    // (this is the only branch that produces one).
    if ctx.word.index == 0 && ctx.next_byte() == Some(b'=') {
        ctx.reference(MatchTypeId::ConfigKey);
        return None;
    }

    let config_key = ctx.word.config_key.clone()?;
    let param_index = ctx.word.param_index?;
    // The reference compares `context.file.type` as a raw string. Asking for
    // the file *kind* instead means a file whose second dot segment names no
    // kind (`a.b.obj`, whose `fileInfo.type` is `b`) stops here rather than
    // consulting the static key table — such a file matches no config key
    // regex in the reference either, and only a static key could differ.
    let kind = ctx.file.kind()?;

    if kind == FileKind::Interface && is_interface_script_op_key(&config_key) {
        let opcode = ctx
            .words
            .iter()
            .find(|word| {
                word.config_key.as_deref() == Some(config_key.as_str())
                    && word.param_index == Some(0)
            })
            .map(|word| word.value.clone());
        let resolved = opcode.and_then(|name| resolve_script_op_match_type(&name, param_index));
        return match resolved {
            Some(match_id) => {
                ctx.reference(match_id);
                Some(ConfigLineData {
                    key: config_key,
                    params: Vec::new(),
                    index: ctx.word.index,
                })
            }
            None => {
                ctx.reference(MatchTypeId::Skip);
                None
            }
        };
    }

    // `.param default=` and `.enum default=` are typed by their own block.
    let block_signature_type = |position: usize| -> Option<String> {
        env.active
            .block_scope_identifier(env.path, ctx.line_num, env.identifiers)
            .and_then(|iden| iden.signature.as_ref())
            .and_then(|signature| signature.params.get(position))
            .map(|param| param.type_name.clone())
    };
    let own_type_position = match (kind, config_key.as_str(), param_index) {
        (FileKind::Param, "default", 0) => Some(0),
        (FileKind::Enum, "default", 0) => Some(1),
        _ => None,
    };
    if let Some(position) = own_type_position {
        return match block_signature_type(position) {
            Some(type_name) => {
                ctx.reference(data_type_to_match_id(&type_name));
                Some(ConfigLineData {
                    key: config_key,
                    params: vec![type_name],
                    index: ctx.word.index,
                })
            }
            None => {
                ctx.reference(MatchTypeId::Skip);
                None
            }
        };
    }

    let Some(data) = config_key_data(&config_key, kind) else {
        ctx.reference(MatchTypeId::Skip);
        return None;
    };
    if data.ignore_values.contains(&ctx.word.value.as_str()) {
        ctx.reference(MatchTypeId::Skip);
        return None;
    }

    if let Some(var_args) = data.var_args {
        if param_index >= var_args.start_index {
            let source: Option<&Identifier> = match var_args.iden_src {
                IdenSrc::BlockName => {
                    env.active
                        .block_scope_identifier(env.path, ctx.line_num, env.identifiers)
                }
                IdenSrc::FirstParam => ctx.words.get(1).and_then(|word| {
                    env.active
                        .item_at(env.path, ctx.line_num, word.start, env.identifiers)
                        .and_then(|item| item.identifier)
                }),
            };
            let var_arg_index = (param_index - var_args.start_index) as usize;
            let signature = source.and_then(|iden| iden.signature.as_ref())?;
            let mut params = signature.params.as_slice();
            // `[my_enum] val=` with an `autoint` input has no input column.
            if kind == FileKind::Enum
                && config_key == "val"
                && params.first().is_some_and(|p| p.type_name == "autoint")
            {
                params = &params[1..];
            }
            let mut line_params: Vec<String> = data
                .params
                .iter()
                .map(|param| param.to_string())
                .chain(params.iter().map(|param| param.type_name.clone()))
                .collect();
            if var_args.iden_src == IdenSrc::FirstParam {
                if let (Some(slot), Some(word)) = (line_params.first_mut(), ctx.words.get(1)) {
                    *slot = word.value.clone();
                }
            }
            let line_data = ConfigLineData {
                key: config_key,
                params: line_params,
                index: ctx.word.index,
            };
            let Some(param) = params.get(var_arg_index) else {
                return Some(line_data);
            };
            ctx.reference(data_type_to_match_id(&param.type_name));
            return Some(line_data);
        }
    }

    if (param_index as usize) < data.params.len() {
        let type_name = data.params[param_index as usize];
        ctx.reference(data_type_to_match_id(type_name));
        return Some(ConfigLineData {
            key: config_key,
            params: data.params.iter().map(|param| param.to_string()).collect(),
            index: ctx.word.index,
        });
    }
    None
}

/// `resolveScriptOpMatchType` — `configMatcher.ts:113-128`.
fn resolve_script_op_match_type(opcode: &str, param_index: u32) -> Option<MatchTypeId> {
    match opcode.to_lowercase().as_str() {
        "inv_count" | "inv_contains" => match param_index {
            1 => Some(MatchTypeId::Component),
            2 => Some(MatchTypeId::Obj),
            _ => None,
        },
        "pushvar" | "testbit" | "push_varbit" => {
            (param_index == 1).then_some(MatchTypeId::GlobalVar)
        }
        _ => None,
    }
}

// --------------------------------------------------------------------------
// switchCaseMatcher — priority 11000
// --------------------------------------------------------------------------

fn switch_case_matcher(ctx: &mut Ctx<'_>, env: &Env<'_>) {
    if ctx.word.index == 0
        || !is_switch_case_line(ctx.line_text)
        || (ctx.line_index as isize) >= index_of(ctx.line_text, " :")
    {
        return;
    }
    if ctx.word.value == "default" {
        return ctx.reference(MatchTypeId::Skip);
    }
    match env
        .active
        .get_switch_type(env.path, ctx.line_num, ctx.word.brace_depth)
    {
        Some(match_id) => ctx.reference(match_id),
        None => ctx.reference(MatchTypeId::Skip),
    }
}

// --------------------------------------------------------------------------
// booleanMatcher — priority 11500
// --------------------------------------------------------------------------

fn boolean_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if is_boolean(&ctx.word.value) {
        ctx.reference(MatchTypeId::Boolean);
    }
}

// --------------------------------------------------------------------------
// parametersMatcher — priority 12000
// --------------------------------------------------------------------------

fn parameters_matcher(ctx: &mut Ctx<'_>, env: &Env<'_>) {
    if !ctx.file.is_rs2_family() {
        return;
    }
    let (Some(call_name), Some(call_name_index), Some(param_index)) = (
        ctx.word.call_name.clone(),
        ctx.word.call_name_index,
        ctx.word.param_index,
    ) else {
        return;
    };
    let param_index = param_index as usize;

    if call_name == "return" {
        let returns = env
            .active
            .block_scope_identifier(env.path, ctx.line_num, env.identifiers)
            .and_then(|iden| iden.signature.as_ref())
            .map(|signature| signature.returns.clone())
            .unwrap_or_default();
        if let Some(match_id) = returns.get(param_index) {
            ctx.reference(*match_id);
        }
        return;
    }

    let param_match = env
        .active
        .get_call_identifier(
            env.path,
            env.identifiers,
            ctx.line_num,
            &call_name,
            call_name_index,
        )
        .and_then(|iden| iden.signature.as_ref())
        .and_then(|signature| signature.params.get(param_index))
        .map(|param| param.match_id);
    if let Some(match_id) = param_match {
        return ctx.reference(match_id);
    }

    // A label call's arguments have no signature to consult, so the argument
    // is resolved by name — but only when exactly one match type claims it.
    if is_label_call(ctx, call_name_index) {
        if let Some(match_id) = resolve_by_identifier(&ctx.word.value, env.identifiers) {
            ctx.reference(match_id);
        }
    }
}

/// `isLabelCall` — `parametersMatcher.ts:44-50`.
fn is_label_call(ctx: &Ctx<'_>, call_name_index: u32) -> bool {
    let Some(call_word) = ctx.words.get(call_name_index as usize) else {
        return false;
    };
    byte_at(ctx.line_text, call_word.start as isize - 1) == Some(b'@')
}

/// `resolveByIdentifier` — `parametersMatcher.ts:52-63`.
fn resolve_by_identifier(name: &str, identifiers: &IdentifierCache) -> Option<MatchTypeId> {
    let mut resolved: Option<MatchTypeId> = None;
    for match_type in all_match_types() {
        if !match_type.cache || match_type.noop {
            continue;
        }
        if !identifiers.contains(name, match_type.id) {
            continue;
        }
        if resolved.is_some() {
            return None;
        }
        resolved = Some(match_type.id);
    }
    resolved
}

// --------------------------------------------------------------------------
// mapFileMatcher — priority 12500
// --------------------------------------------------------------------------

fn map_file_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    if ctx.word.in_string || ctx.word.in_interpolation {
        return;
    }
    if is_map_file_name(&ctx.word.value) {
        ctx.reference(MatchTypeId::Mapfile);
    }
}

// --------------------------------------------------------------------------
// keywordTypeMatcher — priority 13000
// --------------------------------------------------------------------------

fn keyword_type_matcher(ctx: &mut Ctx<'_>, _env: &Env<'_>) {
    let word = ctx.word.value.as_str();
    let match_id = if is_keyword(word) {
        MatchTypeId::Keyword
    } else if is_type_word(word) {
        MatchTypeId::TypeKw
    } else {
        return;
    };
    ctx.reference(match_id);
}
