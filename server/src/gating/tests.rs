use super::*;
use crate::filetype::ALL_FILE_KINDS;
use crate::tokenizer::ExceptionTrie;

/// A project whose file list is exactly `names`.
fn project(names: &[&str]) -> ProjectFiles {
    let root = tempfile::tempdir().unwrap();
    for name in names {
        std::fs::write(root.path().join(name), "").unwrap();
    }
    let mut project = ProjectFiles::new();
    project.rebuild(root.path(), &mut ExceptionTrie::new());
    for name in names {
        assert!(project.exists(name), "fixture file {name} not picked up");
    }
    project
}

#[test]
fn outside_a_workspace_nothing_is_enabled() {
    let project = project(&["engine.rs2", "script.pack"]);
    for kind in ALL_FILE_KINDS {
        assert!(
            !advanced_features_enabled(kind, &project, false),
            "{kind:?}"
        );
    }
}

#[test]
fn scripts_need_both_engine_rs2_and_script_pack() {
    assert!(!advanced_features_enabled(
        FileKind::Rs2,
        &project(&["engine.rs2"]),
        true
    ));
    assert!(!advanced_features_enabled(
        FileKind::Rs2,
        &project(&["script.pack"]),
        true
    ));
    let both = project(&["engine.rs2", "script.pack"]);
    assert!(advanced_features_enabled(FileKind::Rs2, &both, true));
    // The controller's family ruling: the whole rs2 family takes the rs2 case.
    for kind in [FileKind::Cs2, FileKind::Ls2, FileKind::Ss2, FileKind::Gs2] {
        assert!(advanced_features_enabled(kind, &both, true), "{kind:?}");
        assert!(
            !advanced_features_enabled(kind, &project(&["cs2.pack", "ls2.pack"]), true),
            "{kind:?}"
        );
    }
}

#[test]
fn types_that_need_no_pack_are_always_enabled() {
    let empty = project(&[]);
    assert!(advanced_features_enabled(FileKind::Constant, &empty, true));
    assert!(advanced_features_enabled(FileKind::Pack, &empty, true));
}

#[test]
fn a_pack_file_of_the_matching_name_enables_a_config_type() {
    assert!(advanced_features_enabled(
        FileKind::Npc,
        &project(&["npc.pack"]),
        true
    ));
    assert!(!advanced_features_enabled(
        FileKind::Npc,
        &project(&["obj.pack"]),
        true
    ));
}

#[test]
fn the_pack_alias_table() {
    // featureAvailability.ts:11-19.
    let var = project(&["var.pack"]);
    for kind in [
        FileKind::Varp,
        FileKind::Varbit,
        FileKind::Varn,
        FileKind::Vars,
    ] {
        assert!(advanced_features_enabled(kind, &var, true), "{kind:?}");
    }
    // The type's own name still works, alias or not.
    assert!(advanced_features_enabled(
        FileKind::Varbit,
        &project(&["varbit.pack"]),
        true
    ));

    assert!(advanced_features_enabled(
        FileKind::Interface,
        &project(&["interface.pack"]),
        true
    ));
    assert!(advanced_features_enabled(
        FileKind::Interface,
        &project(&["if.pack"]),
        true
    ));

    // `mid` and `ob2` are asset suffixes with no FileKind of their own.
    assert!(advanced_features_enabled_for_type(
        "mid",
        &project(&["midi.pack"]),
        true
    ));
    assert!(!advanced_features_enabled_for_type(
        "mid",
        &project(&["obj.pack"]),
        true
    ));
    assert!(advanced_features_enabled_for_type(
        "ob2",
        &project(&["model.pack"]),
        true
    ));
}

#[test]
fn an_unknown_file_type_needs_a_pack_named_after_it() {
    let empty = project(&[]);
    assert!(!advanced_features_enabled(FileKind::Jm2, &empty, true));
    assert!(advanced_features_enabled_for_type(
        "jm2",
        &project(&["jm2.pack"]),
        true
    ));
    // featureAvailability.ts:22 — an empty file type needs no pack at all.
    assert!(advanced_features_enabled_for_type("", &empty, true));
}
