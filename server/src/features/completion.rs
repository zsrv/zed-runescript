//! `textDocument/completion` — `src/provider/completion/runescriptCompletionProvider.ts`,
//! `configCompletionProvider.ts` and their shared `completetionCommon.ts`.
//!
//! Both providers are one dispatch on **the character before the word being
//! typed**: `~` completes procs, `^` constants, `` ` `` opens a type selector,
//! and anything else falls through to `searchForMatchType`, which splices a
//! `"temp"` sentinel into the line at the cursor, matches that one word with
//! the ordinary matcher engine, and completes whatever match type comes back.
//! The sentinel is what makes a half-typed line matchable at all: `stock1=`
//! has no value word to match, `stock1=temp` does.
//!
//! **Which provider runs is decided by file family, not by language id**
//! (controller ruling): rs2-family files (`.rs2`, `.cs2`, `.ls2`, `.ss2`,
//! `.gs2`) get V§6.1, everything else V§6.2. The reference registers the
//! runescript provider for the `runescript` language alone and the config one
//! for `*config` + `interface` (`core/providers.ts:60-65`), so the other four
//! script languages simply had no completion there.
//!
//! **Trigger inference.** VS Code tells a provider whether a trigger character
//! fired the request; Zed does too, but the plan requires this to work without
//! it (Z§B), so [`Trigger::Unknown`] — a client that sent no context at all —
//! is resolved by looking at the character before the cursor. That is exact
//! for every trigger but the space: "typed a space" and "invoked after a
//! space" produce different answers in the reference (`:18-25` versus the
//! word-range path), and only the client can tell them apart. Hence the
//! three-state enum rather than the brief's `Option<char>`, which cannot.

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use tower_lsp::lsp_types::{
    Command, CompletionContext, CompletionItem, CompletionItemKind, CompletionItemLabelDetails,
    CompletionTriggerKind, Position, Range, TextEdit, Url,
};

use crate::matching::{single_word_match, FileInfo, WordMatch};
use crate::scan::World;
use crate::text::{to_lsp_position, Document};
use crate::types::{all_trigger_names, MatchTypeId};

/// `completionTriggers` — `runescriptCompletionProvider.ts:7`.
const RUNESCRIPT_TRIGGERS: [char; 11] = ['$', '^', '%', '~', '@', '`', '>', ',', '[', '(', ' '];

/// `completionTriggers` — `configCompletionProvider.ts:7`.
const CONFIG_TRIGGERS: [char; 4] = ['=', ',', '`', '>'];

/// `autoTriggeredTypeIds` — `completetionCommon.ts:13-19`: the types that have
/// a prefix character of their own, and so are never worth selecting by name.
const AUTO_TRIGGERED: [MatchTypeId; 5] = [
    MatchTypeId::Constant,
    MatchTypeId::GlobalVar,
    MatchTypeId::LocalVar,
    MatchTypeId::Proc,
    MatchTypeId::Label,
];

/// The sentinel `searchForMatchType` splices in at the cursor
/// (`completetionCommon.ts:60`).
const SENTINEL: &str = "temp";

/// What fired this request — `context.triggerKind` / `context.triggerCharacter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The client named the character it auto-triggered on.
    Character(char),
    /// The client said the user asked for completions explicitly.
    Invoked,
    /// The client sent no completion context; the trigger is inferred from the
    /// text before the cursor.
    Unknown,
}

impl Trigger {
    /// The trigger a `CompletionParams.context` describes.
    pub fn from_context(context: Option<&CompletionContext>) -> Trigger {
        let Some(context) = context else {
            return Trigger::Unknown;
        };
        match context.trigger_kind {
            CompletionTriggerKind::TRIGGER_CHARACTER => context
                .trigger_character
                .as_deref()
                .and_then(|characters| characters.chars().next())
                .map_or(Trigger::Invoked, Trigger::Character),
            // TRIGGER_FOR_INCOMPLETE_COMPLETIONS is a re-query of a list we
            // never mark incomplete, so it can only be an explicit invocation.
            _ => Trigger::Invoked,
        }
    }
}

/// The trigger as this file's dispatch needs it, once the family's trigger set
/// has had its say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
    /// `context.triggerKind === TriggerCharacter` with this character.
    Character(char),
    /// The word-range path — `runescriptCompletionProvider.ts:28-31`.
    Invoked,
    /// A trigger this family does not register: the reference's provider would
    /// never have been called at all (controller ruling).
    Ignore,
}

/// Everything both providers read, resolved once.
struct Cx<'a> {
    world: &'a World,
    uri: &'a Url,
    path: &'a Path,
    doc: &'a Document,
    file: FileInfo,
    line: u32,
    /// The cursor's byte column within [`Cx::text`].
    col: u32,
    /// The text of the line the cursor is on.
    text: &'a str,
}

/// `provideCompletionItems` — `runescriptCompletionProvider.ts:10-32` and
/// `configCompletionProvider.ts:10-24`, routed by file family.
pub fn completion(
    world: &World,
    uri: &Url,
    position: Position,
    trigger: Trigger,
) -> Vec<CompletionItem> {
    // `isAdvancedFeaturesEnabled` (`:11-13`), plus the open-document
    // requirement every feature in this module shares.
    let Some(request) = super::request(world, uri, position) else {
        return Vec::new();
    };
    let cx = Cx {
        world,
        uri,
        path: &request.path,
        doc: request.doc,
        file: FileInfo::from_path(&request.path),
        line: request.line,
        col: request.col,
        text: request.doc.line(request.line),
    };
    // Three-way, because the two families do not partition the file kinds:
    // `.constant`, `.pack`, `.order`, `.opt` and `.jm2` are in neither, and
    // the reference registers a completion provider for neither of them
    // (`core/providers.ts:60-65`). They pass the feature gate — a `.pack` file
    // needs no pack file of its own — so without this they would fall into the
    // config provider and be offered the whole observed-config-key set.
    if cx.file.is_rs2_family() {
        runescript(&cx, trigger)
    } else if cx.file.is_config_family() {
        config(&cx, trigger)
    } else {
        Vec::new()
    }
}

// --------------------------------------------------------------------------
// the two providers
// --------------------------------------------------------------------------

/// `runescriptCompletionProvider.ts:10-32`.
fn runescript(cx: &Cx<'_>, trigger: Trigger) -> Vec<CompletionItem> {
    match resolve(cx, trigger, &RUNESCRIPT_TRIGGERS) {
        Resolved::Ignore => Vec::new(),
        // `:15-17`.
        Resolved::Character('`') if double_backtick(cx) => {
            search_for_match_type(cx, MatchTypeId::Command, true)
        }
        // `:18-25` — a space only completes where a comma precedes it.
        Resolved::Character(' ') => {
            let index = find_trigger_index(cx.text, cx.col as isize - 1);
            match byte_at(cx.text, index) {
                Some(b',') => invoke(cx, index, "", runescript_case),
                _ => Vec::new(),
            }
        }
        Resolved::Character(_) => invoke(cx, cx.col as isize - 1, "", runescript_case),
        Resolved::Invoked => invoked(cx, runescript_case),
    }
}

/// `configCompletionProvider.ts:10-24`.
fn config(cx: &Cx<'_>, trigger: Trigger) -> Vec<CompletionItem> {
    match resolve(cx, trigger, &CONFIG_TRIGGERS) {
        Resolved::Ignore => Vec::new(),
        // `:15-17`.
        Resolved::Character('`') if double_backtick(cx) => {
            search_for_match_type(cx, MatchTypeId::ConfigKey, true)
        }
        Resolved::Character(_) => invoke(cx, cx.col as isize - 1, "", config_case),
        Resolved::Invoked => invoked(cx, config_case),
    }
}

/// The shared tail of both providers' `triggerKind !== TriggerCharacter` path
/// (`runescriptCompletionProvider.ts:28-31`, `configCompletionProvider.ts:20-23`):
/// the word being typed is the completion prefix, and the character in front of
/// *it* is the trigger.
fn invoked(cx: &Cx<'_>, case: fn(u8) -> Case) -> Vec<CompletionItem> {
    match word_range_at(cx.text, cx.col as usize) {
        Some((start, end)) => invoke(cx, start as isize - 1, &cx.text[start..end], case),
        None => invoke(cx, cx.col as isize - 1, "", case),
    }
}

/// What the character at the trigger index selects.
enum Case {
    TypeSelector,
    ByType,
    /// `completionWithMatchid(word, <id>, line)` with no text edits.
    Direct(MatchTypeId),
    /// `searchForMatchType(document, position, <default>)`.
    Search(MatchTypeId),
}

/// `invoke` — `runescriptCompletionProvider.ts:35-49`.
fn runescript_case(trigger: u8) -> Case {
    match trigger {
        b'`' => Case::TypeSelector,
        b'>' => Case::ByType,
        // `:39` — the reference tests `fsPath.endsWith('.rs2')`; under the
        // family ruling every file that reaches this provider is a script, so
        // the `searchForMatchType` half is unreachable here exactly as it is
        // unreachable there.
        b'[' => Case::Direct(MatchTypeId::Trigger),
        b'^' => Case::Direct(MatchTypeId::Constant),
        b'%' => Case::Direct(MatchTypeId::GlobalVar),
        b'~' => Case::Direct(MatchTypeId::Proc),
        b'@' => Case::Direct(MatchTypeId::Label),
        b'$' => Case::Direct(MatchTypeId::LocalVar),
        b',' | b'(' => Case::Search(MatchTypeId::Skip),
        _ => Case::Search(MatchTypeId::Command),
    }
}

/// `invoke` — `configCompletionProvider.ts:27-35`.
fn config_case(trigger: u8) -> Case {
    match trigger {
        b'`' => Case::TypeSelector,
        b'>' => Case::ByType,
        b',' | b'=' => Case::Search(MatchTypeId::Skip),
        _ => Case::Search(MatchTypeId::ConfigKey),
    }
}

/// The `switch` both providers share, once the case has been chosen.
fn invoke(
    cx: &Cx<'_>,
    trigger_index: isize,
    word: &str,
    case: fn(u8) -> Case,
) -> Vec<CompletionItem> {
    // `charAt` out of range is `''`, which matches no case — the default.
    let trigger = byte_at(cx.text, trigger_index).unwrap_or(0);
    match case(trigger) {
        Case::TypeSelector => type_selector(cx),
        Case::ByType => completion_by_type(cx, trigger_index, word),
        Case::Direct(match_id) => completion_with_matchid(cx, word, match_id, Vec::new()),
        Case::Search(default_id) => search_for_match_type(cx, default_id, false),
    }
}

// --------------------------------------------------------------------------
// completetionCommon.ts
// --------------------------------------------------------------------------

/// `searchForMatchType` — `completetionCommon.ts:54-69`.
///
/// The `"temp"` sentinel is spliced in at the cursor (two characters earlier
/// when a trigger typed the two characters that fired this), the resulting
/// word is matched, and its match type decides what is offered. The prefix is
/// that word with the sentinel cut back off — including any decoration
/// `response()` stripped, since the reference reads `originalWord` first.
///
/// **Not ported: the debounce guard** (`:55-57`). It exists because the
/// provider awaits `waitForActiveFileRebuild`, so two keystrokes can be in
/// flight at once and the older one must lose. Nothing here awaits: the answer
/// is computed under one read guard, from caches that cannot change while it
/// is held, so there is no second request to lose to. (For the same reason
/// this never *forces* a rebuild — controller ruling: an unrebuilt active file
/// degrades, exactly as the reference degrades when its wait times out.)
fn search_for_match_type(
    cx: &Cx<'_>,
    default_id: MatchTypeId,
    from_trigger: bool,
) -> Vec<CompletionItem> {
    let offset = if from_trigger { 2 } else { 0 };
    let cut = (cx.col as usize).saturating_sub(offset);
    let tail = (cx.col as usize).min(cx.text.len());
    let spliced = format!("{}{SENTINEL}{}", &cx.text[..cut], &cx.text[tail..]);

    let start_state = cx.world.docs.state_before(cx.uri, cx.line);
    let result = single_word_match(
        WordMatch {
            path: cx.path,
            line: &spliced,
            line_num: cx.line,
            column: cx.col,
            start_state: &start_state,
            declarations_only: false,
            engine: None,
        },
        &cx.world.caches,
        &cx.world.project_files,
        &cx.world.exceptions,
    );

    // `:64-65` — a SKIP match is indistinguishable from no match (`response()`
    // drops it), so only a SKIP *default* ends the search.
    let match_id = result
        .as_ref()
        .map_or(default_id, |result| result.context.match_type);
    if match_id == MatchTypeId::Skip {
        return Vec::new();
    }

    let prefix = result.as_ref().map_or(String::new(), |result| {
        let word = result
            .context
            .original_word
            .as_deref()
            .unwrap_or(&result.word);
        drop_sentinel(word)
    });
    // `:67` — with no trigger characters to remove this is a delete of the
    // empty range, i.e. nothing. Only the real edit is sent.
    let edits = match offset {
        0 => Vec::new(),
        _ => vec![delete(cx, cx.col - offset as u32, cx.col)],
    };
    completion_with_matchid(cx, &prefix, match_id, edits)
}

/// `completionWithMatchid` — `completetionCommon.ts:71-94`.
fn completion_with_matchid(
    cx: &Cx<'_>,
    prefix: &str,
    match_id: MatchTypeId,
    edits: Vec<TextEdit>,
) -> Vec<CompletionItem> {
    let caches = &cx.world.caches;
    let names: Vec<(String, String)> = match match_id {
        // The observed-key set the matcher fills in as it goes
        // (`configKeys.ts:78-93`); this port records it in `Caches` when a
        // CONFIG_KEY match is produced (`matching/mod.rs:304-310`).
        MatchTypeId::ConfigKey => caches
            .observed_config_keys
            .iter()
            .map(|key| (key.clone(), MatchTypeId::ConfigKey.to_string()))
            .collect(),
        MatchTypeId::Trigger => all_trigger_names()
            .iter()
            .map(|trigger| ((*trigger).to_string(), MatchTypeId::Trigger.to_string()))
            .collect(),
        MatchTypeId::LocalVar => {
            caches
                .active
                .local_var_names(cx.path, cx.line, &caches.identifiers)
        }
        // `:85` — the description is the variable's own file type (`varp`,
        // `varn`, …), not the match id. The reference asserts the identifier
        // exists; a trie entry with no identifier falls back to the id here
        // rather than throwing.
        MatchTypeId::GlobalVar => caches
            .completion
            .all_with_prefix(prefix, match_id)
            .unwrap_or_default()
            .into_iter()
            .map(|name| {
                let description = caches
                    .identifiers
                    .get(&name, match_id)
                    .map_or_else(|| match_id.to_string(), |iden| iden.file_type.clone());
                (name, description)
            })
            .collect(),
        _ => caches
            .completion
            .all_with_prefix(prefix, match_id)
            .unwrap_or_default()
            .into_iter()
            .map(|name| (name, match_id.to_string()))
            .collect(),
    };

    let kind = completion_item_kind(match_id);
    names
        .into_iter()
        .map(|(name, description)| build_item(name, kind, &description, edits.clone(), None))
        .collect()
}

/// `completionTypeSelector` — `completetionCommon.ts:45-51`.
///
/// One item per populated trie, each of which deletes the backtick that opened
/// the selector and asks the editor to re-open the list — so `` ` `` then
/// `OBJ>` completes an obj by type.
fn type_selector(cx: &Cx<'_>) -> Vec<CompletionItem> {
    // `position.translate(0, -1)`: with the cursor at column 0 there is no
    // backtick to delete (and VS Code would throw), so nothing is deleted.
    let edits = match cx.col {
        0 => Vec::new(),
        _ => vec![delete(cx, cx.col - 1, cx.col)],
    };
    cx.world
        .caches
        .completion
        .types()
        .into_iter()
        .filter(|match_id| !AUTO_TRIGGERED.contains(match_id))
        .map(|match_id| {
            build_item(
                format!("{match_id}>"),
                CompletionItemKind::ENUM,
                match_id.as_str(),
                edits.clone(),
                Some(trigger_suggest()),
            )
        })
        .collect()
}

/// `completionByType` — `completetionCommon.ts:96-104`: the word before the
/// `>` names the match type to complete, and selecting an item replaces the
/// whole `TYPE>` selector.
fn completion_by_type(cx: &Cx<'_>, trigger_index: isize, word: &str) -> Vec<CompletionItem> {
    let Some((start, end)) = word_range_at(cx.text, trigger_index.max(0) as usize) else {
        return Vec::new();
    };
    let Some(match_id) = MatchTypeId::from_id(&cx.text[start..end]) else {
        return Vec::new();
    };
    let edits = vec![delete(cx, start as u32, cx.col)];
    completion_with_matchid(cx, word, match_id, edits)
}

/// `doubleBacktickTrigger` — `completetionCommon.ts:106-108`.
fn double_backtick(cx: &Cx<'_>) -> bool {
    cx.col > 1 && byte_at(cx.text, cx.col as isize - 2) == Some(b'`')
}

/// `getCompletionItemKind` — `completetionCommon.ts:21-34`.
fn completion_item_kind(match_id: MatchTypeId) -> CompletionItemKind {
    match match_id {
        MatchTypeId::Constant => CompletionItemKind::CONSTANT,
        MatchTypeId::LocalVar | MatchTypeId::GlobalVar => CompletionItemKind::VARIABLE,
        MatchTypeId::Queue
        | MatchTypeId::Command
        | MatchTypeId::Proc
        | MatchTypeId::Label => CompletionItemKind::FUNCTION,
        MatchTypeId::Mesanim | MatchTypeId::Enum => CompletionItemKind::ENUM,
        _ => CompletionItemKind::TEXT,
    }
}

/// `buildCompletionItem` — `completetionCommon.ts:36-43`.
///
/// VS Code's `CompletionItemLabel { label, description }` is LSP's `label` +
/// `labelDetails.description`, which Zed renders (Z§B).
fn build_item(
    label: String,
    kind: CompletionItemKind,
    description: &str,
    edits: Vec<TextEdit>,
    command: Option<Command>,
) -> CompletionItem {
    CompletionItem {
        label,
        kind: Some(kind),
        label_details: Some(CompletionItemLabelDetails {
            detail: None,
            description: Some(description.to_lowercase()),
        }),
        additional_text_edits: (!edits.is_empty()).then_some(edits),
        command,
        ..CompletionItem::default()
    }
}

/// `{ command: 'editor.action.triggerSuggest' }` — `completetionCommon.ts:48`.
///
/// Kept for fidelity, and inert in Zed: a completion item's command is only
/// run when the server advertises it in `executeCommandProvider.commands`
/// (`crates/editor/src/completions.rs:1036-1056`), which this server does not.
/// Zed re-opens the completion list after accepting an item anyway.
fn trigger_suggest() -> Command {
    Command {
        title: "Trigger Suggest".to_string(),
        command: "editor.action.triggerSuggest".to_string(),
        arguments: None,
    }
}

// --------------------------------------------------------------------------
// line arithmetic
// --------------------------------------------------------------------------

/// The trigger this request really has, given the family's trigger set.
fn resolve(cx: &Cx<'_>, trigger: Trigger, set: &[char]) -> Resolved {
    match trigger {
        // A character this family does not register: VS Code would not have
        // called this provider (`core/providers.ts:60-65`).
        Trigger::Character(character) if !set.contains(&character) => Resolved::Ignore,
        Trigger::Character(character) => Resolved::Character(character),
        Trigger::Invoked => Resolved::Invoked,
        // No context at all: the character before the cursor is the trigger if
        // it is one, and otherwise this is an explicit invocation.
        Trigger::Unknown => match byte_at(cx.text, cx.col as isize - 1) {
            Some(byte) if byte.is_ascii() && set.contains(&(byte as char)) => {
                Resolved::Character(byte as char)
            }
            _ => Resolved::Invoked,
        },
    }
}

/// `findTriggerIndex` — `runescriptCompletionProvider.ts:51-55`.
fn find_trigger_index(text: &str, start: isize) -> isize {
    let mut index = start;
    while index >= 0 && byte_at(text, index) == Some(b' ') {
        index -= 1;
    }
    index
}

/// `String.charAt` for the ASCII characters the dispatch tests.
fn byte_at(text: &str, index: isize) -> Option<u8> {
    if index < 0 {
        return None;
    }
    text.as_bytes().get(index as usize).copied()
}

/// `word.slice(0, -4)` — the sentinel back off the matched word.
fn drop_sentinel(word: &str) -> String {
    let mut chars = word.chars().collect::<Vec<_>>();
    if chars.len() < SENTINEL.len() {
        return String::new();
    }
    chars.truncate(chars.len() - SENTINEL.len());
    chars.into_iter().collect()
}

/// `TextEdit.delete` over a byte range of the cursor's line, in LSP terms.
fn delete(cx: &Cx<'_>, start: u32, end: u32) -> TextEdit {
    TextEdit {
        range: Range {
            start: to_lsp_position(cx.line, start, cx.doc),
            end: to_lsp_position(cx.line, end, cx.doc),
        },
        new_text: String::new(),
    }
}

/// The `wordPattern` of the extension's three language configurations
/// (`language-configuration/{runescript,confscript,pack}.language-configuration.json`),
/// which is what `getWordRangeAtPosition` matches with. All three are
/// identical; note that it excludes `$`, `^`, `~`, `@` and `%`, so a prefixed
/// word's range starts *after* the prefix — which is exactly what makes the
/// character before the word the trigger.
fn word_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(
            r#"(\.[0-9A-Za-z_]+)|([0-9A-Za-z_]+:[0-9A-Za-z_]+)|([^`~!@#%\^&*()\-\$=+\[{\]}\\|;:'",.<>/?\s]+)"#,
        )
        .expect("the word pattern is a valid regex")
    })
}

/// `TextDocument.getWordRangeAtPosition` — `vs/editor/common/core/wordHelper.ts`:
/// the first word whose range *encloses* the position, a position at either
/// end of a word counting as inside it.
fn word_range_at(text: &str, column: usize) -> Option<(usize, usize)> {
    word_pattern()
        .find_iter(text)
        .map(|found| (found.start(), found.end()))
        .find(|(start, end)| *start <= column && *end >= column)
}

#[cfg(test)]
pub(crate) mod tests;
