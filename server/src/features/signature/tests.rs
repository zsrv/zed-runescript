//! Signature help — `src/provider/signatureHelp/*.ts`.
//!
//! The workspace fixture is the completion one; see
//! [`crate::features::completion::tests`].

use tower_lsp::lsp_types::{ParameterLabel, SignatureHelp};

use super::signature_help;
use crate::features::completion::tests::{after, Fixture};

fn label(help: &SignatureHelp) -> String {
    assert_eq!(help.active_signature, Some(0));
    assert_eq!(help.signatures.len(), 1, "{:?}", help.signatures);
    help.signatures[0].label.clone()
}

fn parameter_labels(help: &SignatureHelp) -> Vec<ParameterLabel> {
    help.signatures[0]
        .parameters
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|parameter| parameter.label)
        .collect()
}

fn active(help: &SignatureHelp) -> Option<u32> {
    help.signatures[0].active_parameter
}

// --------------------------------------------------------------------------
// runescript — V§7.1
// --------------------------------------------------------------------------

#[test]
fn a_call_shows_its_signature_and_the_parameter_being_typed() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n~do_thing(1, 2);\n";
    let world = fixture.typing("scripts/typing.rs2", text);
    let uri = fixture.url("scripts/typing.rs2");

    let help = signature_help(&world, &uri, after(text, 1, "~do_thing("))
        .expect("a signature inside the call");
    assert_eq!(label(&help), "do_thing(int $count): int");
    assert_eq!(
        parameter_labels(&help),
        vec![ParameterLabel::Simple("int $count".to_string())]
    );
    assert_eq!(active(&help), Some(0));

    let help = signature_help(&world, &uri, after(text, 1, "~do_thing(1,"))
        .expect("a signature after the comma");
    assert_eq!(label(&help), "do_thing(int $count): int");
    assert_eq!(
        active(&help),
        Some(1),
        "activeParameter is the call state's paramIndex"
    );
}

#[test]
fn a_command_without_parameters_says_so() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\nnoop_cmd();\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let help = signature_help(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "noop_cmd("),
    )
    .expect("the warning signature");
    assert_eq!(
        label(&help),
        "COMMAND noop_cmd has no parameters, remove the parenthesis"
    );
    assert!(parameter_labels(&help).is_empty());
}

#[test]
fn a_trigger_line_shows_the_script_header_signature() {
    let fixture = Fixture::build();
    let text = "[proc,]\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let help = signature_help(&world, &fixture.url("scripts/typing.rs2"), after(text, 0, "[proc,"))
        .expect("the trigger signature");
    assert_eq!(label(&help), "script [proc,script_name]");
    assert_eq!(
        parameter_labels(&help),
        vec![
            ParameterLabel::Simple("proc".to_string()),
            ParameterLabel::Simple("script_name".to_string()),
        ]
    );
    assert_eq!(active(&help), Some(1));
}

#[test]
fn a_bare_bracket_shows_the_generic_script_header_signature() {
    let fixture = Fixture::build();
    let text = "[]\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let help = signature_help(&world, &fixture.url("scripts/typing.rs2"), after(text, 0, "["))
        .expect("the generic trigger signature");
    assert_eq!(label(&help), "script [trigger,value]");
    assert_eq!(
        parameter_labels(&help),
        vec![
            ParameterLabel::Simple("trigger".to_string()),
            ParameterLabel::Simple("value".to_string()),
        ]
    );
    assert_eq!(active(&help), Some(0));
}

#[test]
fn a_referencing_trigger_names_the_match_type_it_takes() {
    let fixture = Fixture::build();
    let text = "[opheld1,]\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    let help = signature_help(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 0, "[opheld1,"),
    )
    .expect("the trigger signature");
    assert_eq!(label(&help), "script [opheld1,obj]");
    assert_eq!(active(&help), Some(1));
}

#[test]
fn a_header_line_without_a_closing_bracket_has_no_trigger_signature() {
    // `position.character > str.indexOf(']')` — an absent `]` yields -1, so
    // every cursor position bails out (`runescriptSignatureHelpProvider.ts:39`).
    let fixture = Fixture::build();
    let text = "[proc,\n";
    let world = fixture.typing("scripts/typing.rs2", text);

    assert!(
        signature_help(
            &world,
            &fixture.url("scripts/typing.rs2"),
            after(text, 0, "[proc,")
        )
        .is_none()
    );
}

// --------------------------------------------------------------------------
// config — V§7.2
// --------------------------------------------------------------------------

#[test]
fn a_config_line_shows_its_key_signature() {
    let fixture = Fixture::build();
    let text = "[bank]\nstock1=bones,\n";
    let world = fixture.typing("data/bank.inv", text);

    let help = signature_help(
        &world,
        &fixture.url("data/bank.inv"),
        after(text, 1, "stock1=bones,"),
    )
    .expect("the config line signature");

    assert_eq!(label(&help), "stock1=obj,int,int");
    assert_eq!(
        parameter_labels(&help),
        vec![
            ParameterLabel::LabelOffsets([7, 10]),
            ParameterLabel::LabelOffsets([11, 14]),
            ParameterLabel::LabelOffsets([15, 18]),
        ],
        "ParameterInformation carries numeric offsets into the label"
    );
    assert_eq!(
        active(&help),
        Some(1),
        "activeParameter is `config.index - 1`, the word index quirk"
    );
}

#[test]
fn a_vararg_config_key_substitutes_its_first_parameter_name() {
    let fixture = Fixture::build();
    fixture.write(
        "data/weight.param",
        "[weight]\ntype=int\ndefault=0\n",
    );
    fixture.write("data/param.pack", "0=weight\n");
    let text = "[goblin]\nname=Goblin\nparam=weight,5\n";
    let world = fixture.typing("data/goblin.npc", text);

    let help = signature_help(
        &world,
        &fixture.url("data/goblin.npc"),
        after(text, 2, "param=weight,"),
    )
    .expect("the config line signature");
    assert_eq!(
        label(&help),
        "param=weight,int",
        "`param=`'s first slot is replaced by the named param (`configMatcher.ts:85`)"
    );
    assert_eq!(active(&help), Some(1));
}

/// As for completion: a file in neither family gets neither provider
/// (`core/providers.ts:51-57`). `category=` is a *static* config key, which
/// applies in every file type, so without the guard a `.constant` file would
/// be handed a config signature.
#[test]
fn a_file_in_neither_family_has_no_signature() {
    let fixture = Fixture::build();
    let text = "^max_hp = 99\ncategory=\n";
    let world = fixture.typing("defs.constant", text);

    assert!(signature_help(
        &world,
        &fixture.url("defs.constant"),
        after(text, 1, "category=")
    )
    .is_none());
}

#[test]
fn a_document_the_client_never_opened_has_no_signature() {
    let fixture = Fixture::build();
    let text = "[proc,typing]()\n~do_thing(1);\n";
    fixture.write("scripts/typing.rs2", text);
    let mut world = crate::scan::World::new();
    world.roots = vec![fixture.root().to_path_buf()];
    crate::scan::full_scan(fixture.root(), &mut world);

    assert!(signature_help(
        &world,
        &fixture.url("scripts/typing.rs2"),
        after(text, 1, "~do_thing(")
    )
    .is_none());
}
