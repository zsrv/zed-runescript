//! Feature gating — `src/utils/featureAvailability.ts`.
//!
//! Every smart feature (hover, definition, references, rename, completion,
//! signature help, semantic tokens, diagnostics) asks this first: a file only
//! gets them when the workspace actually looks like a RuneScript project for
//! that file's type.

use crate::cache::ProjectFiles;
use crate::filetype::FileKind;

/// `noPackRequired` — `featureAvailability.ts:6-9`.
const NO_PACK_REQUIRED: [&str; 2] = ["constant", "pack"];

/// `packAliases` — `featureAvailability.ts:11-19`.
const PACK_ALIASES: [(&str, &str); 7] = [
    ("if", "interface"),
    ("varp", "var"),
    ("varbit", "var"),
    ("vars", "var"),
    ("varn", "var"),
    ("mid", "midi"),
    ("ob2", "model"),
];

/// `isAdvancedFeaturesEnabled` — `featureAvailability.ts:31-43`.
pub fn advanced_features_enabled(
    kind: FileKind,
    project: &ProjectFiles,
    in_workspace: bool,
) -> bool {
    advanced_features_enabled_for_type(kind.suffix(), project, in_workspace)
}

/// The same gate keyed by a raw file type, for the asset suffixes that have no
/// [`FileKind`] (`mid`, `ob2`, `synth`).
pub fn advanced_features_enabled_for_type(
    file_type: &str,
    project: &ProjectFiles,
    in_workspace: bool,
) -> bool {
    // `:32` — outside a workspace folder nothing is available.
    if !in_workspace {
        return false;
    }
    let file_type = file_type.to_ascii_lowercase();

    // `:36-38`. Per the controller's ruling the whole rs2 family takes this
    // branch: `.cs2`/`.ls2`/`.ss2`/`.gs2` are RuneScript too, and there is no
    // `cs2.pack` in a Lost City project.
    if FileKind::from_suffix(&file_type).is_some_and(|kind| kind.is_rs2_family()) {
        return project.exists("engine.rs2") && project.exists("script.pack");
    }

    // `:22` — no file type, or one that needs no pack, is always enabled.
    if file_type.is_empty() || NO_PACK_REQUIRED.contains(&file_type.as_str()) {
        return true;
    }

    // `:23-24, :27-29` — the type's own name plus its aliases.
    std::iter::once(file_type.as_str())
        .chain(
            PACK_ALIASES
                .into_iter()
                .filter(|(name, _)| *name == file_type)
                .map(|(_, alias)| alias),
        )
        .any(|name| project.exists(&format!("{name}.pack")))
}

#[cfg(test)]
mod tests;
