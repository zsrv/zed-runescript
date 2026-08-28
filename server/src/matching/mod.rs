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

use std::path::{Path, PathBuf};

use crate::filetype::FileKind;
use crate::tokenizer::Word;
use crate::types::MatchTypeId;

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
