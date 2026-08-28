//! The data the matching engine produces — `src/types.ts:66-106, 241-246`.
//!
//! Task 5 fills this module in with the matcher table itself; the types below
//! live here because both the matchers that produce them and the caches that
//! store them need them, and the plan places them in `matching/`.
//!
//! Two deliberate departures from the reference's `MatchContext`:
//!
//! * `words` (the whole line's parsed words) is not a field. The reference
//!   shares one array by reference; Rust would have to clone it into every
//!   `MatchResult` the caches keep alive. Matchers take the line's words as a
//!   separate argument, and the active-file cache already stores them per line.
//! * `lineIndex`, `prevWord`, `prevChar` and `nextChar` are all derived from
//!   the line text plus the word, so matchers compute them; nothing that
//!   *outlives* a match ever reads them.

pub mod factory;
pub mod matchers;
pub mod operators;

use std::path::{Path, PathBuf};

use crate::cache::{Caches, IdentifierCache, ProjectFiles};
use crate::filetype::FileKind;
use crate::tokenizer::{
    parse_line_with_state_snapshot, ExceptionTrie, LineTokens, Mode, ParserState, Word,
};
use crate::types::{match_type, MatchTypeId, Type};

use matchers::{Ctx, Env, Matcher};

/// `getFileInfo` — `src/utils/fileUtils.ts:32-35`.
///
/// The reference splits the basename on `.` and keeps segments 0 and 1, so
/// `m50_50.jm2` is `{name: "m50_50", type: "jm2"}` and a doubly-suffixed
/// `a.b.rs2` is `{name: "a", type: "b"}`. That is replicated exactly, quirk
/// included, because `file.name` is what names id-cache buckets and interface
/// components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub name: String,
    pub file_type: String,
}

impl FileInfo {
    pub fn from_path(path: &Path) -> FileInfo {
        let base = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let mut split = base.split('.');
        FileInfo {
            name: split.next().unwrap_or_default().to_string(),
            file_type: split.next().unwrap_or_default().to_string(),
        }
    }

    /// The [`FileKind`] this file's type names, when it names one. Asset
    /// suffixes the server only ever *references* (`synth`, `mid`, `ob2`) are
    /// not kinds, so this is `None` for them.
    pub fn kind(&self) -> Option<FileKind> {
        FileKind::from_suffix(&self.file_type)
    }

    /// Whether this file is tokenized and matched as RuneScript code.
    ///
    /// The reference tests `fileInfo.type === 'rs2'` because it registered no
    /// providers for the other four script languages; this server binds all
    /// five, exactly as [`crate::tokenizer::Mode::for_kind`] already does.
    pub fn is_rs2_family(&self) -> bool {
        self.kind().is_some_and(|kind| kind.is_rs2_family())
    }

    /// Whether this file is one of the `key=value` config types — the
    /// reference's `language.endsWith('config') || language === 'interface'`
    /// (`core/providers.ts:51-65`).
    ///
    /// **Not the complement of [`FileInfo::is_rs2_family`].** `.constant`,
    /// `.pack`, `.order`, `.opt` and `.jm2` are in neither family, and the
    /// reference registers no completion or signature-help provider for them.
    pub fn is_config_family(&self) -> bool {
        self.kind().is_some_and(|kind| kind.is_config_family())
    }
}

/// `context.line` — `src/types.ts:83`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineInfo {
    pub text: String,
    pub number: u32,
}

/// `context.extraData` / `identifier.extraData` — `src/types.ts:101, 153`.
///
/// The reference uses an untyped `Record<string, any>`; every key it ever
/// writes is enumerated here, with the site that writes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extra {
    /// `type` — a local variable's declared type keyword, verbatim
    /// (`localVarMatcher.ts:18`). `localVarPostProcessor`
    /// (`postProcessors.ts:27-29`) turns it into the comparison type.
    pub type_name: Option<String>,
    /// `param` — the local variable is a trigger parameter
    /// (`localVarMatcher.ts:18`).
    pub param: bool,
    /// `dataType` — set by `globalVarPostProcessor` (`postProcessors.ts:34`).
    pub data_type: Option<String>,
    /// `triggerName` — the second word of a trigger line
    /// (`triggerMatcher.ts:19`).
    pub trigger_name: Option<String>,
    /// `matchId` — the match type a category trigger applies to
    /// (`triggerMatcher.ts:23`).
    pub match_id: Option<MatchTypeId>,
    /// `categoryName` — the category a `_category` trigger applies to
    /// (`triggerMatcher.ts:23`).
    pub category_name: Option<String>,
    /// `table` — a dbrow's table (`dbrowPostProcessor`,
    /// `postProcessors.ts:87`).
    pub table: Option<String>,
}

impl Extra {
    /// Whether any key is set — the reference's `if (extraData)` guard.
    pub fn is_empty(&self) -> bool {
        *self == Extra::default()
    }
}

/// `MatchContext` — `src/types.ts:71-106`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchContext {
    /// `context.uri` — the file the match was found in.
    pub uri: PathBuf,
    pub file: FileInfo,
    pub line: LineInfo,
    /// The parsed word, **after** `response()`'s normalization: for a cert obj
    /// or a `_category` its `value` and `start` are the stripped ones
    /// (`matchingEngine.ts:187-200`).
    pub word: Word,
    pub match_type: MatchTypeId,
    /// `false` means the match is a reference.
    pub declaration: bool,
    pub cert: bool,
    /// Only ever set while matching a `.pack` file (`obj.pack` line `4=…`).
    pub pack_id: Option<String>,
    pub extra: Extra,
    pub original_word: Option<String>,
    pub original_prefix: Option<String>,
    pub original_suffix: Option<String>,
}

/// `MatchResult` — `src/types.ts:241-246`.
///
/// **Correction to the task brief**, which types `word` as the parsed [`Word`]:
/// the reference's `word` is the normalized *string*
/// (`matchingEngine.ts:208` — `{ context, word: context.word.value }`), and it
/// is that string that is used as the identifier name
/// (`identifierFactory.ts:11-21`), looked up in the identifier cache
/// (`activeFileCache.ts:183`) and prefix-tested for `switch_`
/// (`activeFileCache.ts:528`). The parsed word lives on at `context.word`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchResult {
    pub word: String,
    pub context: MatchContext,
}

impl MatchResult {
    /// The line this match is on.
    pub fn line(&self) -> u32 {
        self.context.line.number
    }

    /// The `(line, start, end)` reference this match encodes
    /// (`cacheUtils.ts:17-19`, `end` inclusive).
    pub fn range(&self) -> (u32, u32, u32) {
        (
            self.context.line.number,
            self.context.word.start,
            self.context.word.end,
        )
    }
}

/// `ConfigLineData` — `src/types.ts:323-327`: the shape of one config line,
/// as far as it could be resolved. Signature help renders it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLineData {
    pub key: String,
    /// The type keyword of each parameter — with the first slot replaced by
    /// the literal first-parameter word for `FirstParam` vararg keys.
    pub params: Vec<String>,
    /// The word index the line data was resolved for.
    pub index: u32,
}

/// `Engine` — `matchingEngine.ts:29-32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Config,
    Runescript,
}

impl Engine {
    /// The engine a file kind is matched with. The reference derives this from
    /// `fileInfo.type === 'rs2'`; see [`FileInfo::is_rs2_family`] for why this
    /// port asks the family instead.
    pub fn for_file(file: &FileInfo) -> Engine {
        if file.is_rs2_family() {
            Engine::Runescript
        } else {
            Engine::Config
        }
    }

    /// The matcher list for a pass — `matchingEngine.ts:157`.
    pub fn matchers(self, declarations_only: bool) -> &'static [Matcher] {
        match (self, declarations_only) {
            (Engine::Config, false) => &matchers::CONFIG_FULL,
            (Engine::Config, true) => &matchers::CONFIG_DECLARATIONS,
            (Engine::Runescript, false) => &matchers::RUNESCRIPT_FULL,
            (Engine::Runescript, true) => &matchers::RUNESCRIPT_DECLARATIONS,
        }
    }
}

/// The arguments of `matchFile` — `matchingEngine.ts:81`.
///
/// `tokens` is what the reference calls the `ParsedFile`. It is cloned into
/// the active-file cache by [`match_file`], exactly as `parseFile` +
/// `initActiveFilecache` do (`manager.ts:89-90`).
pub struct FileMatch<'a> {
    pub path: &'a Path,
    pub lines: &'a [String],
    pub tokens: &'a [LineTokens],
    pub declarations_only: bool,
    /// An explicit engine, overriding the one the file kind implies.
    pub engine: Option<Engine>,
}

/// `matchFile` — `matchingEngine.ts:81-122`.
///
/// Finds every match in a file, records it in the active-file cache, and
/// builds and caches the identifiers it names. The active-file cache is
/// re-initialised for this file first, because every matcher that asks a
/// question about the file's structure — block scope, switch statement type,
/// call signature — asks it of that cache.
///
/// **Engine-selection fix.** `matchingEngine.ts:85` reads
/// `engineOverride ?? isRunescript ? Runescript : Config`, which JavaScript
/// parses as `(engineOverride ?? isRunescript) ? Runescript : Config` — so any
/// override, *including `Engine.Config`*, selects the RuneScript engine. The
/// intent is plainly the parenthesisation below, and that is what this port
/// implements. Nothing in the reference passes an override, so the bug is
/// unobservable there.
pub fn match_file(
    request: FileMatch<'_>,
    caches: &mut Caches,
    project: &ProjectFiles,
) -> Vec<MatchResult> {
    let file = FileInfo::from_path(request.path);
    let is_runescript = file.is_rs2_family();
    let engine = request.engine.unwrap_or_else(|| Engine::for_file(&file));

    caches
        .active
        .init(request.path.to_path_buf(), request.tokens.to_vec());

    // Scripts may be referenced above their own declaration, so every trigger
    // definition line is matched before anything else (`:89-98`).
    let numbered: Vec<u32> = request
        .tokens
        .iter()
        .enumerate()
        .filter(|(_, tokens)| !tokens.words.is_empty())
        .map(|(line, _)| line as u32)
        .collect();
    let line_order: Vec<u32> = if is_runescript {
        let is_trigger_line = |line: &u32| {
            request
                .lines
                .get(*line as usize)
                .is_some_and(|text| text.starts_with('[') && matchers::is_trigger_definition(text))
        };
        let (triggers, others): (Vec<u32>, Vec<u32>) =
            numbered.into_iter().partition(is_trigger_line);
        triggers.into_iter().chain(others).collect()
    } else {
        numbered
    };

    let mut file_matches: Vec<MatchResult> = Vec::new();
    let Caches {
        identifiers,
        ids,
        completion,
        active,
        observed_config_keys,
    } = caches;

    for line_num in line_order {
        let line_text = request
            .lines
            .get(line_num as usize)
            .map_or("", String::as_str);
        let words = &request.tokens[line_num as usize].words;

        for word_index in 0..words.len() {
            let ctx = Ctx::new(&file, line_text, line_num, words, word_index);
            let env = Env {
                identifiers,
                path: request.path,
                active,
                project,
            };
            let Some(result) =
                match_word(ctx, request.path, engine, request.declarations_only, &env)
            else {
                continue;
            };
            // `learnConfigKey` — `configMatcher.ts:19`. The reference calls it
            // from inside the matcher; the CONFIG_KEY branch there is the only
            // one that produces a CONFIG_KEY match, so recording every such
            // match learns exactly the same set of keys.
            if result.context.match_type == MatchTypeId::ConfigKey {
                observed_config_keys.insert(result.word.clone());
            }
            active.process_match(result.clone(), identifiers);
            factory::build_and_cache_identifier(
                &result,
                request.lines,
                identifiers,
                completion,
                ids,
            );
            file_matches.push(result);
        }

        if is_runescript {
            let inferred = operators::match_from_operators(
                &file,
                request.path,
                line_num,
                line_text,
                words,
                &request.tokens[line_num as usize].operators,
                active,
                identifiers,
            );
            if inferred.is_empty() {
                continue;
            }
            active.insert_line_matches(inferred.clone());
            for result in &inferred {
                factory::build_and_cache_identifier(
                    result,
                    request.lines,
                    identifiers,
                    completion,
                    ids,
                );
            }
            file_matches.extend(inferred);
        }
    }

    set_constant_types(&file_matches, identifiers);
    file_matches
}

/// The arguments of `singleWordMatch` — `matchingEngine.ts:135`.
pub struct WordMatch<'a> {
    pub path: &'a Path,
    pub line: &'a str,
    pub line_num: u32,
    /// The byte column of the word to match.
    pub column: u32,
    /// The tokenizer state at the end of the previous line — `states[n - 1]`
    /// from [`crate::tokenizer::parse_file`], or the default for line 0.
    pub start_state: &'a ParserState,
    pub declarations_only: bool,
    pub engine: Option<Engine>,
}

/// `singleWordMatch` — `matchingEngine.ts:135-140`, composed with
/// `parseLineWithStateSnapshot` and `getWordAtIndex` the way its callers are.
///
/// Matches one word without recording anything: completion and signature help
/// use it to resolve a line the caches were not built from (a sentinel word
/// the user has not finished typing, say).
pub fn single_word_match(
    request: WordMatch<'_>,
    caches: &Caches,
    project: &ProjectFiles,
    exceptions: &ExceptionTrie,
) -> Option<MatchResult> {
    let file = FileInfo::from_path(request.path);
    let mode = file.kind().map_or(Mode::Config, Mode::for_kind);
    let words = parse_line_with_state_snapshot(
        request.line,
        request.line_num,
        mode,
        request.start_state,
        exceptions,
    );
    let word_index = words
        .iter()
        .position(|word| request.column >= word.start && request.column <= word.end)?;

    let engine = request.engine.unwrap_or_else(|| Engine::for_file(&file));
    let ctx = Ctx::new(&file, request.line, request.line_num, &words, word_index);
    let env = Env {
        identifiers: &caches.identifiers,
        path: request.path,
        active: &caches.active,
        project,
    };
    match_word(ctx, request.path, engine, request.declarations_only, &env)
}

/// The arguments of the `getConfigLineMatch` call in
/// `configSignatureHelpProvider.ts:26-31`.
pub struct ConfigLine<'a> {
    pub path: &'a Path,
    /// The line as the document holds it — what the reference passes as
    /// `context.line.text` (`:31`).
    pub line: &'a str,
    /// The line the words are parsed from: the same line with the `"temp"`
    /// sentinel spliced in at the cursor (`:27`).
    pub parsed_line: &'a str,
    pub line_num: u32,
    /// The byte column of the cursor, into **both** lines (the splice is at
    /// the cursor, so every column up to it is unchanged).
    pub column: u32,
    /// The tokenizer state at the end of the previous line.
    pub start_state: &'a ParserState,
}

/// `getConfigLineMatch(buildMatchContext(…))` —
/// `configSignatureHelpProvider.ts:26-32`, the shape of the config line the
/// cursor is on.
///
/// Nothing is recorded: like [`single_word_match`] this resolves a line the
/// caches were not built from. The quirk of passing the *unspliced* line as
/// the context's line text while the words come from the spliced one is the
/// reference's, and is preserved — `getConfigLineMatch` reads `nextChar` off
/// that text (`configMatcher.ts:18`), so with the sentinel in place a `key=`
/// at the cursor would stop looking like one.
pub fn config_line_data(
    request: ConfigLine<'_>,
    caches: &Caches,
    project: &ProjectFiles,
    exceptions: &ExceptionTrie,
) -> Option<ConfigLineData> {
    let file = FileInfo::from_path(request.path);
    let mode = file.kind().map_or(Mode::Config, Mode::for_kind);
    let words = parse_line_with_state_snapshot(
        request.parsed_line,
        request.line_num,
        mode,
        request.start_state,
        exceptions,
    );
    let word_index = words
        .iter()
        .position(|word| request.column >= word.start && request.column <= word.end)?;

    let mut ctx = Ctx::new(&file, request.line, request.line_num, &words, word_index);
    let env = Env {
        identifiers: &caches.identifiers,
        path: request.path,
        active: &caches.active,
        project,
    };
    matchers::get_config_line_match(&mut ctx, &env)
}

/// `matchWord` — `matchingEngine.ts:149-164`.
fn match_word(
    mut ctx: Ctx<'_>,
    path: &Path,
    engine: Engine,
    declarations_only: bool,
    env: &Env<'_>,
) -> Option<MatchResult> {
    // `null` is a literal of every type, and is short-circuited before any
    // matcher can claim it.
    if ctx.word.value == "null" {
        ctx.reference(MatchTypeId::Null);
        return response(ctx, path, env);
    }
    for matcher in engine.matchers(declarations_only) {
        (matcher.run)(&mut ctx, env);
        if ctx.match_type != MatchTypeId::Unknown {
            return response(ctx, path, env);
        }
    }
    None
}

/// `response` — `matchingEngine.ts:169-209`.
///
/// The word normalization that everything downstream depends on: an identifier
/// is keyed by the name this produces, and `originalWord`/`originalPrefix`/
/// `originalSuffix` are what rename uses to put the decoration back.
fn response(ctx: Ctx<'_>, path: &Path, env: &Env<'_>) -> Option<MatchResult> {
    if ctx.match_type == MatchTypeId::Skip {
        return None;
    }
    let mut word = ctx.word;
    let mut original_word: Option<String> = None;
    let mut original_prefix: Option<String> = None;
    let mut original_suffix: Option<String> = None;
    let mut cert = false;

    match ctx.match_type {
        MatchTypeId::Component if !word.value.contains(':') => {
            original_word = Some(word.value.clone());
            word.value = format!("{}:{}", ctx.file.name, word.value);
        }
        MatchTypeId::Dbcolumn if !word.value.contains(':') => {
            // A column only exists inside its table's (or row's) block; with
            // no such block the match is dropped entirely.
            let required = if ctx.file.kind() == Some(FileKind::DbTable) {
                MatchTypeId::Dbtable
            } else {
                MatchTypeId::Dbrow
            };
            let identifier =
                env.active
                    .block_scope_identifier(env.path, ctx.line_num, env.identifiers)?;
            if identifier.match_id != required {
                return None;
            }
            let table = if ctx.file.kind() == Some(FileKind::DbRow) {
                identifier.extra.table.clone().unwrap_or_default()
            } else {
                identifier.name.clone()
            };
            original_word = Some(word.value.clone());
            word.value = format!("{table}:{}", word.value);
        }
        MatchTypeId::Obj if word.value.starts_with("cert_") => {
            original_word = Some(word.value.clone());
            word.value = word.value["cert_".len()..].to_string();
            word.start += "cert_".len() as u32;
            original_prefix = Some("cert_".to_string());
            cert = true;
        }
        MatchTypeId::Category if word.value.starts_with('_') => {
            original_word = Some(word.value.clone());
            word.value = word.value[1..].to_string();
            word.start += 1;
            original_prefix = Some("_".to_string());
        }
        MatchTypeId::Model => {
            if let Some((base, suffix)) = split_loc_model_reference(&word.value, env.project) {
                original_suffix = Some(suffix);
                original_word = Some(word.value.clone());
                word.value = base;
            }
        }
        _ => {}
    }

    let value = word.value.clone();
    Some(MatchResult {
        word: value,
        context: MatchContext {
            uri: path.to_path_buf(),
            file: ctx.file.clone(),
            line: LineInfo {
                text: ctx.line_text.to_string(),
                number: ctx.line_num,
            },
            word,
            match_type: ctx.match_type,
            declaration: ctx.declaration,
            cert,
            pack_id: ctx.pack_id,
            extra: ctx.extra,
            original_word,
            original_prefix,
            original_suffix,
        },
    })
}

/// `MODEL_SUFFIXES` — `modelUtils.ts:3`.
const MODEL_SUFFIXES: &str = "abcdefghijklmnopqrstuvwxyz0123456789";

/// `splitLocModelReference` — `modelUtils.ts:6-13`.
///
/// Locs name their models by shape: `bank_booth_a.ob2`, `bank_booth_b.ob2`.
/// A reference to any one of them is normalized to the shared base name, but
/// only when some shape file really exists — otherwise `willow_1` would lose
/// its `_1` and stop resolving.
pub fn split_loc_model_reference(name: &str, project: &ProjectFiles) -> Option<(String, String)> {
    let last_underscore = name.rfind('_')?;
    if last_underscore == 0 {
        return None;
    }
    let suffix = &name[last_underscore + 1..];
    let base = &name[..last_underscore];
    let is_shape_suffix = suffix.len() == 1
        && suffix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if !is_shape_suffix || !has_shape_file(base, project) {
        return None;
    }
    Some((base.to_string(), format!("_{suffix}")))
}

/// `hasShapeFile` — `modelUtils.ts:19-24`.
pub fn has_shape_file(base: &str, project: &ProjectFiles) -> bool {
    MODEL_SUFFIXES
        .chars()
        .any(|suffix| project.exists(&format!("{base}_{suffix}.ob2")))
}

/// `setConstantTypes` — `matchingEngine.ts:211-227`.
///
/// A constant has no declared type; its type is inferred from whatever follows
/// it on its declaration line — `^max_hp = 99` is an int, `^greeting = hello`
/// falls back to a string.
fn set_constant_types(results: &[MatchResult], identifiers: &mut IdentifierCache) {
    match results.first() {
        Some(first) if first.context.file.kind() == Some(FileKind::Constant) => {}
        _ => return,
    }
    for (index, result) in results.iter().enumerate() {
        if result.context.match_type != MatchTypeId::Constant {
            continue;
        }
        if identifiers
            .get(&result.word, MatchTypeId::Constant)
            .is_none()
        {
            continue;
        }
        let mut comparison = Type::String;
        if let Some(next) = results.get(index + 1) {
            if next.context.line.number == result.context.line.number {
                comparison = match_type(next.context.match_type)
                    .comparison_type
                    .unwrap_or(Type::String);
            }
        }
        if comparison == Type::None {
            comparison = Type::String;
        }
        if let Some(constant) = identifiers.get_mut(&result.word, MatchTypeId::Constant) {
            constant.comparison_types = vec![comparison];
            constant.value = Some(format!("Type: {comparison}"));
        }
    }
}

#[cfg(test)]
mod tests;
