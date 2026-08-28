//! The identifier factory — `src/resource/identifierFactory.ts` and
//! `src/resource/postProcessors.ts`.
//!
//! Turns a [`MatchResult`] into an [`Identifier`] and hands it to the caches:
//! a declaration carries the source lines from which the hover signature, code
//! block and `// desc:` line are parsed; a reference carries only its
//! position, unless its match type is reference-only (a file name), in which
//! case it is processed like a declaration.
//!
//! The post-processors are the per-match-type fix-ups that run last. They are
//! what turns `type=npc` in a varp block into a comparison type, an
//! `inputtype`/`outputtype` pair into an enum signature, and `table:column`
//! into a display name plus a table note.

use super::matchers::{info_comment, is_end_of_block_line};
use super::{MatchContext, MatchResult};
use crate::cache::{
    CompletionCache, IdCache, Identifier, IdentifierCache, ReferenceSite, SigParam, Signature,
};
use crate::types::{
    data_type_to_match_id, match_type, type_from_str, HoverItem, MatchTypeId, PostProcessor, Type,
};

/// `IdentifierText` — `src/types.ts:160-161`: the declaration's line plus
/// everything after it, and the index of the declaration line within them.
#[derive(Debug, Clone, Copy)]
pub struct Text<'a> {
    pub lines: &'a [String],
    pub start: usize,
}

/// `buildAndCacheIdentifier` — `identifierFactory.ts:11-21`.
pub fn build_and_cache_identifier(
    result: &MatchResult,
    lines: &[String],
    identifiers: &mut IdentifierCache,
    completion: &mut CompletionCache,
    ids: &mut IdCache,
) {
    if !match_type(result.context.match_type).cache {
        return;
    }
    let line_num = result.context.line.number;
    if result.context.declaration {
        let start_index = line_num.saturating_sub(1) as usize;
        let text = Text {
            lines: lines.get(start_index..).unwrap_or_default(),
            start: (line_num as usize) - start_index,
        };
        let identifier = build_from_declaration(&result.word, &result.context, Some(text));
        identifiers.put_declaration(identifier, completion, ids);
    } else {
        // A `table:column` written as `table:column` points at the column
        // half; one that `response()` prefixed still points at the word.
        let mut index = result.context.word.start;
        if result.context.original_word.is_none() {
            if let Some(colon) = result.word.find(':') {
                if colon > 0 {
                    index += (colon + 1) as u32;
                }
            }
        }
        let site = ReferenceSite {
            name: &result.word,
            match_id: result.context.match_type,
            path: &result.context.uri,
            range: (line_num, index, result.context.word.end),
            pack_id: result.context.pack_id.as_deref(),
        };
        identifiers.put_reference(
            site,
            || build_from_reference(&result.word, &result.context),
            completion,
            ids,
        );
    }
}

/// `buildFromDeclaration` — `identifierFactory.ts:23-35`.
///
/// `text` is `None` for the hover provider's on-the-fly build of a match type
/// that is never cached (`hoverProvider.ts:35`), which still wants the
/// post-processor's `info`/`value`.
pub fn build_from_declaration(
    name: &str,
    context: &MatchContext,
    text: Option<Text<'_>>,
) -> Identifier {
    let mut identifier = Identifier::for_declaration(
        name,
        context.match_type,
        &context.uri,
        (context.line.number, context.word.start, context.word.end),
    );
    // `addReference` (`:55-58`) puts the pack id on the identifier when the
    // declaration site is itself recorded as a reference.
    identifier.pack_id = context.pack_id.clone();
    process(&mut identifier, context, text);
    identifier
}

/// `buildFromReference` — `identifierFactory.ts:37-50`.
pub fn build_from_reference(name: &str, context: &MatchContext) -> Identifier {
    let mut identifier = Identifier::for_reference(name, context.match_type);
    if match_type(context.match_type).reference_only {
        process(&mut identifier, context, None);
    }
    identifier
}

/// `process` — `identifierFactory.ts:62-93`.
fn process(identifier: &mut Identifier, context: &MatchContext, text: Option<Text<'_>>) {
    if let Some(comparison) = match_type(context.match_type).comparison_type {
        identifier.comparison_types = vec![comparison];
    }
    // The reference copies each key of `context.extraData` onto a fresh
    // `identifier.extraData`; the identifier is always fresh here, so this is
    // the same assignment.
    if !context.extra.is_empty() {
        identifier.extra = context.extra.clone();
    }

    if let Some(text) = text {
        if identifier.declaration.is_some() {
            process_info_text(identifier, text);
        }
        // `resolveAllHoverItems` — the union of both hover item lists.
        let hover = match_type(context.match_type).hover;
        let wants = |item: HoverItem| {
            hover.declaration_items.contains(&item) || hover.reference_items.contains(&item)
        };
        if wants(HoverItem::Signature) {
            process_signature(identifier, text);
        }
        if wants(HoverItem::Codeblock) {
            process_code_block(identifier, context.match_type, text);
        }
    }

    if let Some(post) = match_type(context.match_type).post {
        run_post_processor(post, identifier);
    }
}

/// `processSignature` — `identifierFactory.ts:95-128`.
///
/// The declaration line's first `(…)` is the parameter list and its second is
/// the return list: `[proc,do_thing](int $count)(int)`.
fn process_signature(identifier: &mut Identifier, text: Text<'_>) {
    let Some(line) = text.lines.get(text.start) else {
        return;
    };
    let line = line.as_str();

    let mut params: Vec<SigParam> = Vec::new();
    let opening = index_of(line, '(');
    let closing = index_of(line, ')');
    if opening >= 0 && closing >= 0 && opening + 1 != closing {
        for param in js_substring(line, opening + 1, closing).split(',') {
            let param = param.strip_prefix(' ').unwrap_or(param);
            let split: Vec<&str> = param.split(' ').collect();
            if split.len() == 2 {
                params.push(SigParam {
                    type_name: split[0].to_string(),
                    name: split[1].to_string(),
                    match_id: data_type_to_match_id(split[0]),
                });
            }
        }
    }

    let mut returns: Vec<MatchTypeId> = Vec::new();
    let mut returns_text = String::new();
    let rest = js_substring_from(line, closing + 1);
    let opening = index_of(rest, '(');
    let closing = index_of(rest, ')');
    if opening >= 0 && closing >= 0 && opening + 1 != closing {
        returns_text = js_substring(rest, opening + 1, closing).to_string();
        returns = returns_text
            .split(',')
            .map(|item| data_type_to_match_id(item.trim()))
            .collect();
    }

    let params_text = params
        .iter()
        .map(|param| format!("{} {}", param.type_name, param.name))
        .collect::<Vec<_>>()
        .join(", ");
    identifier.signature = Some(Signature {
        params,
        returns,
        params_text,
        returns_text,
    });
}

/// `processCodeBlock` — `identifierFactory.ts:130-147`.
fn process_code_block(identifier: &mut Identifier, match_id: MatchTypeId, text: Text<'_>) {
    let hover = match_type(match_id).hover;
    let start_index = text.start + hover.block_skip_lines as usize;
    let inclusions = hover.config_inclusions;
    let mut block: Vec<&str> = Vec::new();

    // A constant's value is on the declaration line itself, which the loop
    // below would immediately stop at.
    if match_id == MatchTypeId::Constant {
        if let Some(line) = text.lines.get(start_index) {
            block.push(line.as_str());
        }
    }
    for line in text.lines.iter().skip(start_index) {
        if is_end_of_block_line(line) {
            break;
        }
        if line.starts_with("//") {
            continue;
        }
        if !inclusions.is_empty() && !inclusions.iter().any(|tag| line.starts_with(tag)) {
            continue;
        }
        block.push(line.as_str());
    }
    identifier.block = Some(block.join("\n"));
}

/// `processInfoText` — `identifierFactory.ts:149-157`.
fn process_info_text(identifier: &mut Identifier, text: Text<'_>) {
    if text.start < 1 {
        return;
    }
    let Some(line) = text.lines.get(text.start - 1) else {
        return;
    };
    if let Some(info) = info_comment(line) {
        identifier.info = Some(info.trim().to_string());
    }
}

// --------------------------------------------------------------------------
// post processors — `src/resource/postProcessors.ts`
// --------------------------------------------------------------------------

fn run_post_processor(post: PostProcessor, identifier: &mut Identifier) {
    match post {
        PostProcessor::Coord => coord_post(identifier),
        PostProcessor::Enum => enum_post(identifier),
        PostProcessor::LocalVar => local_var_post(identifier),
        PostProcessor::GlobalVar => global_var_post(identifier),
        PostProcessor::Param => param_post(identifier),
        PostProcessor::Proc | PostProcessor::Command => returns_comparison_post(identifier),
        PostProcessor::ConfigKey => config_key_post(identifier),
        PostProcessor::Trigger => trigger_post(identifier),
        PostProcessor::Category => category_post(identifier),
        PostProcessor::Component => component_post(identifier),
        PostProcessor::Row => row_post(identifier),
        PostProcessor::Column => column_post(identifier),
        PostProcessor::FileName => file_name_post(identifier),
    }
}

/// `coordPostProcessor` — `postProcessors.ts:11-16`.
fn coord_post(identifier: &mut Identifier) {
    let parts: Vec<i64> = identifier
        .name
        .split('_')
        .map(|part| part.parse::<i64>().unwrap_or(0))
        .collect();
    let at = |index: usize| parts.get(index).copied().unwrap_or(0);
    let x = (at(1) << 6) + at(3);
    let z = (at(2) << 6) + at(4);
    identifier.value = Some(format!("Absolute coordinates: ({x}, {z})"));
}

/// `enumPostProcessor` — `postProcessors.ts:18-25`.
///
/// The synthetic params carry only their type; `matchTypeId` is `''` in the
/// reference, which `getMatchTypeById` resolves to `undefined` and every
/// consumer then falls back to `SKIP` — so it is stored as `SKIP` here.
fn enum_post(identifier: &mut Identifier) {
    let code = identifier.block.clone().unwrap_or_default();
    let input_type = tail_of_key(&code, "inputtype=");
    let output_type = tail_of_key(&code, "outputtype=");
    identifier.signature = Some(Signature {
        params: vec![
            SigParam {
                type_name: input_type,
                name: String::new(),
                match_id: MatchTypeId::Skip,
            },
            SigParam {
                type_name: output_type.clone(),
                name: String::new(),
                match_id: MatchTypeId::Skip,
            },
        ],
        ..Signature::default()
    });
    identifier.comparison_types = type_from_str(&output_type).into_iter().collect();
}

/// `localVarPostProcessor` — `postProcessors.ts:27-29`.
fn local_var_post(identifier: &mut Identifier) {
    let type_name = identifier.extra.type_name.clone().unwrap_or_default();
    identifier.comparison_types = type_from_str(&type_name).into_iter().collect();
}

/// `globalVarPostProcessor` — `postProcessors.ts:31-36`.
fn global_var_post(identifier: &mut Identifier) {
    let data_type = block_type_key(identifier);
    identifier.extra = crate::matching::Extra {
        data_type: Some(data_type.clone()),
        ..crate::matching::Extra::default()
    };
    identifier.comparison_types = type_from_str(&data_type).into_iter().collect();
}

/// `paramPostProcessor` — `postProcessors.ts:38-43`.
fn param_post(identifier: &mut Identifier) {
    let data_type = block_type_key(identifier);
    identifier.signature = Some(Signature {
        params: vec![SigParam {
            type_name: data_type.clone(),
            name: String::new(),
            match_id: MatchTypeId::Skip,
        }],
        ..Signature::default()
    });
    identifier.comparison_types = type_from_str(&data_type).into_iter().collect();
}

/// `procPostProcessor` / `commandPostProcessor` — `postProcessors.ts:45-51`.
fn returns_comparison_post(identifier: &mut Identifier) {
    let returns_text = identifier
        .signature
        .as_ref()
        .map(|signature| signature.returns_text.clone())
        .unwrap_or_default();
    identifier.comparison_types = returns_text.split(", ").filter_map(type_from_str).collect();
}

/// `configKeyPostProcessor` — `postProcessors.ts:53-60`.
fn config_key_post(identifier: &mut Identifier) {
    match config_key_info(&identifier.name, &identifier.file_type) {
        Some(info) => identifier.info = Some(info.replace("$TYPE", &identifier.file_type)),
        None => identifier.hide_display = true,
    }
}

/// `triggerPostProcessor` — `postProcessors.ts:62-67`.
fn trigger_post(identifier: &mut Identifier) {
    if identifier.extra.is_empty() {
        return;
    }
    let trigger_name = identifier.extra.trigger_name.clone().unwrap_or_default();
    if let Some(info) = trigger_info(&identifier.name) {
        identifier.info = Some(info.replace("NAME", &trigger_name));
    }
}

/// `categoryPostProcessor` — `postProcessors.ts:69-74`.
///
/// The post-processors below build hover text, so their emphasis is `**…**`
/// where the reference wrote `<b>…</b>` — see [`crate::features::hover`]. Both
/// the value and the info they set are dropped into the hover markdown as-is:
/// the value plainly, the info wrapped in `*…*`, which nests around `**…**`
/// exactly as intended.
fn category_post(identifier: &mut Identifier) {
    let (Some(match_id), Some(name)) = (
        identifier.extra.match_id,
        identifier.extra.category_name.clone(),
    ) else {
        return;
    };
    identifier.value = Some(format!(
        "This script applies to all **{match_id}** with `category={name}`"
    ));
}

/// `componentPostProcessor` — `postProcessors.ts:76-80`.
fn component_post(identifier: &mut Identifier) {
    let Some((interface, component)) = identifier.name.split_once(':') else {
        // Unreachable: `response()` guarantees the colon for COMPONENT.
        return;
    };
    identifier.info = Some(format!("A component of the **{interface}** interface"));
    identifier.name = component.to_string();
}

/// `rowPostProcessor` — `postProcessors.ts:82-89`.
fn row_post(identifier: &mut Identifier) {
    let Some(code) = identifier.block.clone() else {
        return;
    };
    let table = code.split('=').nth(1).unwrap_or_default().to_string();
    identifier.info = Some(format!("A row in the **{table}** table"));
    identifier.block = None;
    identifier.extra = crate::matching::Extra {
        table: Some(table),
        ..crate::matching::Extra::default()
    };
}

/// `columnIgnoreTypes` — `postProcessors.ts:91`.
const COLUMN_IGNORE_TYPES: [&str; 3] = ["LIST", "INDEXED", "REQUIRED"];

/// `columnPostProcessor` — `postProcessors.ts:92-104`.
fn column_post(identifier: &mut Identifier) {
    let Some((table, column)) = identifier.name.split_once(':') else {
        return;
    };
    identifier.info = Some(format!("A column of the **{table}** table"));
    identifier.name = column.to_string();

    let Some(code) = identifier.block.clone() else {
        return;
    };
    // The block runs on into the following lines; the field types end at the
    // first newline, and start after `column=<name>,`.
    let Some(end_of_line) = end_of_line_index(&code) else {
        return;
    };
    let types: Vec<String> = js_substring(
        &code,
        (8 + identifier.name.len()) as isize,
        end_of_line as isize,
    )
    .split(',')
    .map(|item| item.trim().to_string())
    .filter(|item| !COLUMN_IGNORE_TYPES.contains(&item.as_str()))
    .collect();
    identifier.signature = Some(Signature {
        params: types
            .iter()
            .map(|type_name| SigParam {
                type_name: type_name.clone(),
                name: String::new(),
                match_id: MatchTypeId::Skip,
            })
            .collect(),
        ..Signature::default()
    });
    identifier.block = Some(format!("Field types: {}", types.join(", ")));
}

/// `fileNamePostProcessor` — `postProcessors.ts:106-108`.
fn file_name_post(identifier: &mut Identifier) {
    identifier.info = Some(format!(
        "Refers to the file **{}.{}**",
        identifier.name, identifier.file_type
    ));
}

/// The `type=` of a config block, defaulting to `int` — `postProcessors.ts:32,
/// :39`. `indexOf` returning -1 becomes `substring(0)` in the reference, so a
/// block without `type=` still yields *something*; the guard above it means
/// that path is only taken when the key really is absent.
fn block_type_key(identifier: &Identifier) -> String {
    let code = identifier.block.clone().unwrap_or_default();
    match code.find("type=") {
        None => Type::Int.as_str().to_string(),
        Some(index) => js_substring_from(get_line_text(&code[index..]), 5).to_string(),
    }
}

/// `getLineText(code.substring(code.indexOf(key))).substring(key.len())`.
fn tail_of_key(code: &str, key: &str) -> String {
    let index = code.find(key).unwrap_or(0);
    js_substring_from(get_line_text(&code[index..]), key.len() as isize).to_string()
}

// --------------------------------------------------------------------------
// info tables — `src/resource/configKeyInfo.ts`, `src/resource/triggerInfo.ts`
// --------------------------------------------------------------------------
//
// The reference's emphasis in these texts is `<b>…</b>`; here it is `**…**`,
// for the reason [`crate::features::hover`] gives — these strings end up in
// `identifier.info`, and the hover markdown is CommonMark with no HTML.

/// `configKeyInfo` — `configKeyInfo.ts:119-136`, with the CSV keys expanded.
static CONFIG_KEY_INFO: [(&str, &[(&str, &str)]); 16] = [
    ("type", &[("varp", "The data type of this player variable")]),
    ("param", &[("any", "A param value in the format \"paramName,value\"")]),
    ("inputtype", &[("enum", "The input data type for the enum")]),
    ("outputtype", &[("enum", "The output data type for the enum")]),
    (
        "val",
        &[("enum", "A data value for the enum in the format \"inputData,outputData\"")],
    ),
    (
        "scope",
        &[("varp", "The lifetime of a player variable\n\nBy default it is temporary and reset on logout/login. You can make it persist by setting scope=perm")],
    ),
    (
        "protect",
        &[("varp", "If the player variable should require protected access\n\nDefault value **true** (acceptable values: true/yes, false/no)\n\nProtected means a script can not **write** to it without sole access, but a varp can always be **read** regardless of the protection.")],
    ),
    (
        "clientcode",
        &[
            ("varp", "Ties this to specific client-side code logic\n\nAcceptable value defined in client source, if you actually need this you should already know what to put."),
            ("if", "Ties this to specific client-side code logic\n\nAcceptable value defined in client source, if you actually need this you should already know what to put."),
        ],
    ),
    (
        "transmit",
        &[("varp", "If a player variable should be transmitted to the client\n\nDefault value **false** (acceptable values: true/yes, false/no)\n\nThe main use for this property is in conjunction with interfaces.")],
    ),
    (
        "stock",
        &[("inv", "Stock of an item in a shop, format \"object,stock,restock_ticks\"")],
    ),
    (
        "count",
        &[("obj", "Object to use when the based on the stack size of an item")],
    ),
    (
        "respawnrate",
        &[
            ("obj", "Respawn rate of this $TYPE, in game ticks"),
            ("npc", "Respawn rate of this $TYPE, in game ticks"),
        ],
    ),
    (
        "category",
        &[("any", "The category this $TYPE belongs to, multiple categories are possible\n\nCan be used with category engine commands such as **inv_totalcat**\n\nAlso can be used in triggers by preceeding the category with an underscore (_)\n\nEx: [oplocu,_watersource] is a script which applies to all items with the category 'watersource'")],
    ),
    ("basevar", &[("varbit", "The base varp backing this varbit.")]),
    (
        "startbit",
        &[("varbit", "The starting bit range on the basevar to limit this view to.")],
    ),
    (
        "endbit",
        &[("varbit", "The ending bit range on the basevar to limit this view to.")],
    ),
];

/// `matchConfigKeyInfo` — `configKeyInfo.ts:139-149`.
///
/// A trailing run of digits is stripped so `stock1` finds `stock`; the
/// reference does that with `indexOf` on the digit run, which cuts at its
/// *first* occurrence — `script1op2` becomes `script1op`, quirk included.
pub fn config_key_info(key: &str, file_type: &str) -> Option<&'static str> {
    let trimmed = key.trim_end_matches(|c: char| c.is_ascii_digit());
    let key = if trimmed.len() == key.len() {
        key
    } else {
        let digits = &key[trimmed.len()..];
        &key[..key.find(digits).unwrap_or(trimmed.len())]
    };
    let entry = CONFIG_KEY_INFO.iter().find(|(name, _)| *name == key)?.1;
    entry
        .iter()
        .find(|(scope, _)| *scope == file_type)
        .or_else(|| entry.iter().find(|(scope, _)| *scope == "any"))
        .map(|(_, info)| *info)
}

/// `triggerInfo` — `triggerInfo.ts:93-96`.
static TRIGGER_INFO: [(&str, &str); 2] = [
    ("logout", "The script that executes when the user logs out"),
    (
        "debugproc",
        "Proc that only runs for users with cheats enabled, run with ::NAME",
    ),
];

/// `matchTriggerInfo` — `triggerInfo.ts:98-101`.
pub fn trigger_info(key: &str) -> Option<&'static str> {
    TRIGGER_INFO
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, info)| *info)
}

// --------------------------------------------------------------------------
// JavaScript string helpers
// --------------------------------------------------------------------------

/// `String.prototype.indexOf` for one ASCII character — `-1` when absent.
fn index_of(text: &str, needle: char) -> isize {
    text.find(needle).map_or(-1, |index| index as isize)
}

/// `String.prototype.substring(start)`: clamps into range.
fn js_substring_from(text: &str, start: isize) -> &str {
    let start = clamp_index(text, start);
    &text[start..]
}

/// `String.prototype.substring(start, end)`: clamps both ends into range and
/// swaps them if they are the wrong way round.
fn js_substring(text: &str, start: isize, end: isize) -> &str {
    let mut start = clamp_index(text, start);
    let mut end = clamp_index(text, end);
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    &text[start..end]
}

fn clamp_index(text: &str, index: isize) -> usize {
    if index <= 0 {
        return 0;
    }
    let mut index = (index as usize).min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// `getLineText` — `stringUtils.ts:4-7`: everything before the first line
/// break (`END_OF_LINE_REGEX`, `\r\n|\r|\n`).
fn get_line_text(text: &str) -> &str {
    match end_of_line_index(text) {
        Some(index) => &text[..index],
        None => text,
    }
}

/// The index of the first `\r\n`, `\r` or `\n`.
fn end_of_line_index(text: &str) -> Option<usize> {
    text.find(['\r', '\n'])
}
