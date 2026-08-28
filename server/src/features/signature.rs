//! `textDocument/signatureHelp` — `src/provider/signatureHelp/runescriptSignatureHelpProvider.ts`
//! and `configSignatureHelpProvider.ts`.
//!
//! Three shapes of help, routed by file family (controller ruling; the
//! reference registers the runescript provider for the `runescript` language
//! and the config one for `*config` + `interface`, `core/providers.ts:51-57`):
//!
//! * a script header line — `script [proc,script_name]`, which is really a
//!   hint about what the second word of `[trigger,name]` should be;
//! * a call — the called proc's or command's own signature, with the argument
//!   being typed highlighted;
//! * a config line — `key=type,type`, the parameter types the key takes.
//!
//! **Zed sends no `context`** (Z§B), and neither provider ever reads one: the
//! trigger characters only decide *when* the editor asks.

use tower_lsp::lsp_types::{
    ParameterInformation, ParameterLabel, Position, SignatureHelp, SignatureInformation, Url,
};

use crate::matching::{config_line_data, ConfigLine, FileInfo};
use crate::scan::World;
use crate::tokenizer::{get_call_state_at_position, Mode};
use crate::types::{trigger, MatchTypeId};

use super::Request;

/// `provideSignatureHelp` — `runescriptSignatureHelpProvider.ts:16-25`, plus
/// `configHelpProvider.provideSignatureHelp` (`configSignatureHelpProvider.ts:18-48`).
pub fn signature_help(world: &World, uri: &Url, position: Position) -> Option<SignatureHelp> {
    let request = super::request(world, uri, position)?;
    let file = FileInfo::from_path(&request.path);
    // Three-way, for the reason given in [`super::completion::completion`]:
    // the families do not partition the file kinds, and the reference
    // registers a signature-help provider only for `*config`, `interface` and
    // `runescript` (`core/providers.ts:51-57`). A static config key such as
    // `category=` applies in *every* file type, so a `.constant` file would
    // otherwise be handed a config signature.
    if file.is_rs2_family() {
        script_trigger_help(&request).or_else(|| parameters_help(world, uri, &request, &file))
    } else if file.is_config_family() {
        config_help(world, uri, &request)
    } else {
        None
    }
}

/// `getScriptTriggerHelp` — `runescriptSignatureHelpProvider.ts:34-68`.
///
/// **The `]` is load-bearing.** `position.character > str.indexOf(']')` with no
/// `]` on the line compares against `-1`, so *every* cursor position bails out:
/// a header line only gets this help once its closing bracket exists (which,
/// with bracket auto-closing, it does as soon as the `[` is typed).
fn script_trigger_help(request: &Request<'_>) -> Option<SignatureHelp> {
    let text = request.doc.line(request.line);
    if !text.starts_with('[') {
        return None;
    }
    let close = text.find(']').map_or(-1, |index| index as isize);
    if request.col as isize > close {
        return None;
    }

    let (label, parameters, active) = match text.split(',').count() {
        // `:42-53` — the trigger is already typed, so the hint is about what
        // its second word names.
        count if count > 1 => {
            let name = text.split(',').next().unwrap_or_default()[1..].to_string();
            let info = trigger(&name)?;
            // A declaring trigger names a new script; a referencing one names
            // an existing identifier of its match type. `UNKNOWN` reaches the
            // same branch as a declaration, which is what the reference's
            // `matchTypeId === UNKNOWN.id` test means.
            let match_label = if info.declaration || info.match_id == MatchTypeId::Unknown {
                "script_name".to_string()
            } else {
                info.match_id.to_string().to_lowercase()
            };
            (
                format!("script [{name},{match_label}]"),
                vec![name, match_label],
                1,
            )
        }
        // `:54-60`.
        _ => (
            "script [trigger,value]".to_string(),
            vec!["trigger".to_string(), "value".to_string()],
            0,
        ),
    };

    Some(one(SignatureInformation {
        label,
        documentation: None,
        parameters: Some(
            parameters
                .into_iter()
                .map(|name| ParameterInformation {
                    label: ParameterLabel::Simple(name),
                    documentation: None,
                })
                .collect(),
        ),
        active_parameter: Some(active),
    }))
}

/// `getParametersHelp` — `runescriptSignatureHelpProvider.ts:78-114`.
///
/// The call being typed is found by re-tokenizing the line *up to the cursor*
/// and reading the top of the parser's call stack, which is why this works
/// where there is no word at all — inside a string, or on the space after a
/// comma.
///
/// **Not ported: the debounce guard** (`:80-82`), for the reason given in
/// [`super::completion`]: nothing here awaits, so no second request can
/// overtake this one.
fn parameters_help(
    world: &World,
    uri: &Url,
    request: &Request<'_>,
    file: &FileInfo,
) -> Option<SignatureHelp> {
    let text = request.doc.line(request.line);
    let mode = file.kind().map_or(Mode::Config, Mode::for_kind);
    let state = get_call_state_at_position(
        text,
        request.line,
        request.col,
        mode,
        &world.docs.state_before(uri, request.line),
        &world.exceptions,
    );
    // `:86-88` — `callNameIndex < 0` cannot arise here: an absent index is
    // `None`, which this rejects just the same.
    let name = state.call_name?;
    let name_index = state.call_name_index?;
    let param_index = state.param_index?;

    // `:91` — the active-file cache, which answers only for the file it holds
    // (the request's document, since that is what `didOpen`/`didChange` made
    // active). For any other file this is where the feature degrades to
    // nothing, exactly as the reference degrades when its rebuild wait loses.
    let identifier = world.caches.active.get_call_identifier(
        &request.path,
        &world.caches.identifiers,
        request.line,
        &name,
        name_index,
    )?;
    let signature = identifier.signature.as_ref()?;

    // `:97-101` — a command that takes nothing at all, called with parens.
    if signature.params.is_empty() {
        return Some(message(format!(
            "{} {} has no parameters, remove the parenthesis",
            identifier.match_id, identifier.name
        )));
    }

    // `:104-107`.
    let returns = match signature.returns.is_empty() {
        true => String::new(),
        false => format!(": {}", signature.returns_text),
    };
    Some(one(SignatureInformation {
        label: format!("{}({}){returns}", identifier.name, signature.params_text),
        documentation: None,
        parameters: Some(
            signature
                .params_text
                .split(',')
                .map(|param| ParameterInformation {
                    label: ParameterLabel::Simple(param.trim().to_string()),
                    documentation: None,
                })
                .collect(),
        ),
        active_parameter: Some(param_index),
    }))
}

/// `configSignatureHelpProvider.ts:22-47`.
///
/// The same `"temp"` sentinel splice completion uses, so a line that is still
/// being typed (`stock1=bones,`) resolves to the config key's parameter list.
/// Two quirks are the reference's and are preserved:
///
/// * the parameter labels are **numeric offsets** into the signature label
///   (`:38`), which Zed supports (`label_offset_support`, Z§B);
/// * `activeParameter` is `config.index - 1` — the *word* index minus one, not
///   the parameter index (`:41`). They coincide for a plain `key=a,b,c` line
///   and diverge as soon as a value is itself a word pair.
fn config_help(world: &World, uri: &Url, request: &Request<'_>) -> Option<SignatureHelp> {
    let text = request.doc.line(request.line);
    let column = (request.col as usize).min(text.len());
    let spliced = format!("{}temp{}", &text[..column], &text[column..]);

    let data = config_line_data(
        ConfigLine {
            path: &request.path,
            line: text,
            parsed_line: &spliced,
            line_num: request.line,
            column: request.col,
            start_state: &world.docs.state_before(uri, request.line),
        },
        &world.caches,
        &world.project_files,
        &world.exceptions,
    )?;

    // `:35-40` — offsets are UTF-16 units into the label, as VS Code counts
    // them; `+ 1` for the `=` and for each `,`.
    let label = format!("{}={}", data.key, data.params.join(","));
    let mut offset = utf16_len(&data.key) + 1;
    let parameters = data
        .params
        .iter()
        .map(|param| {
            let length = utf16_len(param);
            let information = ParameterInformation {
                label: ParameterLabel::LabelOffsets([offset, offset + length]),
                documentation: None,
            };
            offset += length + 1;
            information
        })
        .collect();

    Some(one(SignatureInformation {
        label,
        documentation: None,
        parameters: Some(parameters),
        // `config.index` is a word index and is never 0 here: word 0 is the
        // key itself, which `getConfigLineMatch` returns nothing for.
        active_parameter: Some(data.index.saturating_sub(1)),
    }))
}

/// `displayMessage` — `runescriptSignatureHelpProvider.ts:120-126`.
fn message(text: String) -> SignatureHelp {
    one(SignatureInformation {
        label: text,
        documentation: None,
        parameters: None,
        active_parameter: None,
    })
}

/// One signature, active.
fn one(signature: SignatureInformation) -> SignatureHelp {
    SignatureHelp {
        signatures: vec![signature],
        active_signature: Some(0),
        active_parameter: None,
    }
}

fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

#[cfg(test)]
mod tests;
