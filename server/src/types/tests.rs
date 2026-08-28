//! Type-system tests.
//!
//! Every expectation cites the reference file and line it was read from; this
//! module is a data port, so the tests are mostly "the table says exactly
//! this".

use super::*;
use crate::filetype::FileKind;
use std::collections::HashSet;

// --------------------------------------------------------------------------
// Type — src/enum/type.ts
// --------------------------------------------------------------------------

#[test]
fn type_enum_has_every_reference_member() {
    // `src/enum/type.ts:1-50` declares 48 members (V§3.1 says "49 members",
    // which is a miscount of the same list).
    assert_eq!(ALL_TYPES.len(), 48);
    let names: HashSet<&str> = ALL_TYPES.iter().map(|t| t.as_str()).collect();
    assert_eq!(names.len(), 48, "type keywords must be unique");
    for keyword in [
        "int",
        "string",
        "boolean",
        "seq",
        "hunt",
        "flo",
        "locshape",
        "component",
        "idk",
        "midi",
        "npc_mode",
        "namedobj",
        "synth",
        "stat",
        "npc_stat",
        "fontmetrics",
        "enum",
        "loc",
        "model",
        "npc",
        "obj",
        "player_uid",
        "spotanim",
        "npc_uid",
        "inv",
        "category",
        "struct",
        "dbrow",
        "interface",
        "dbtable",
        "coord",
        "mesanim",
        "param",
        "queue",
        "weakqueue",
        "timer",
        "softtimer",
        "var",
        "walktrigger",
        "idkit",
        "ob2",
        "char",
        "dbcolumn",
        "proc",
        "label",
        "none",
        "unknown",
        "null",
    ] {
        assert!(names.contains(keyword), "missing type keyword {keyword}");
    }
}

#[test]
fn type_keyword_lookup_round_trips() {
    for t in ALL_TYPES {
        assert!(is_type_keyword(t.as_str()), "{t:?}");
        assert_eq!(type_from_str(t.as_str()), Some(t), "{t:?}");
    }
    // `frame` is used as a config-key param type but is deliberately not a
    // Type (`configKeys.ts:57`), so it resolves to SKIP downstream.
    assert!(!is_type_keyword("frame"));
    assert_eq!(type_from_str("frame"), None);
    assert!(!is_type_keyword("Int"), "lookup is case sensitive");
}

// --------------------------------------------------------------------------
// MatchTypeId / registry — src/matching/matchType.ts
// --------------------------------------------------------------------------

#[test]
fn registry_holds_every_reference_match_type() {
    let all = all_match_types();
    assert_eq!(all.len(), 48);
    let ids: HashSet<&str> = all.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids.len(), 48, "match type ids must be unique");
    for id in [
        "LOCAL_VAR",
        "GLOBAL_VAR",
        "CONSTANT",
        "LABEL",
        "PROC",
        "TIMER",
        "SOFTTIMER",
        "QUEUE",
        "SEQ",
        "SPOTANIM",
        "HUNT",
        "FLO",
        "LOC",
        "NPC",
        "OBJ",
        "INV",
        "ENUM",
        "DBCOLUMN",
        "DBROW",
        "DBTABLE",
        "INTERFACE",
        "COMPONENT",
        "PARAM",
        "COMMAND",
        "MAPFILE",
        "SYNTH",
        "MIDI",
        "MODEL",
        "WALKTRIGGER",
        "IDK",
        "MESANIM",
        "STRUCT",
        "CATEGORY",
        "COORDINATES",
        "CONFIG_KEY",
        "TRIGGER",
        "STAT",
        "NPC_STAT",
        "NPC_MODE",
        "LOCSHAPE",
        "FONTMETRICS",
        "UNKNOWN",
        "SKIP",
        "NUMBER",
        "KEYWORD",
        "TYPE",
        "BOOLEAN",
        "NULL",
    ] {
        assert!(ids.contains(id), "missing match type {id}");
    }
}

#[test]
fn match_type_lookup_is_self_consistent() {
    for m in all_match_types() {
        assert_eq!(match_type(m.id).id, m.id, "{:?}", m.id);
    }
}

#[test]
fn match_type_ids_are_the_reference_strings() {
    // Hover titles print the id verbatim; diagnostics print it lowercased
    // ("Unknown proc: foo").
    assert_eq!(MatchTypeId::Proc.as_str(), "PROC");
    assert_eq!(MatchTypeId::Proc.as_str().to_lowercase(), "proc");
    assert_eq!(MatchTypeId::LocalVar.as_str(), "LOCAL_VAR");
    assert_eq!(MatchTypeId::GlobalVar.as_str(), "GLOBAL_VAR");
    assert_eq!(MatchTypeId::ConfigKey.as_str(), "CONFIG_KEY");
    assert_eq!(MatchTypeId::NpcStat.as_str(), "NPC_STAT");
    assert_eq!(MatchTypeId::NpcMode.as_str(), "NPC_MODE");
    assert_eq!(MatchTypeId::Coordinates.as_str(), "COORDINATES");
    assert_eq!(MatchTypeId::Mapfile.as_str(), "MAPFILE");
    // The reference calls this one `TYPE`; `Type` is taken in Rust.
    assert_eq!(MatchTypeId::TypeKw.as_str(), "TYPE");
}

#[test]
fn match_type_flags_match_the_reference() {
    // matchType.ts:128-132
    let iface = match_type(MatchTypeId::Interface);
    assert!(iface.reference_only);
    assert!(!iface.allow_rename);
    assert!(!iface.rename_file);
    assert!(iface.cache);
    assert_eq!(iface.types, &[Type::Interface]);
    assert_eq!(iface.file_types, &["if"]);
    assert_eq!(iface.comparison_type, Some(Type::Interface));
    assert_eq!(iface.post, Some(PostProcessor::FileName));

    // matchType.ts:146-151
    let cmd = match_type(MatchTypeId::Command);
    assert!(!cmd.allow_rename);
    assert!(cmd.callable);
    assert!(cmd.cache);
    assert!(cmd.types.is_empty());
    assert_eq!(cmd.file_types, &["rs2"]);
    assert_eq!(cmd.comparison_type, None);
    assert!(cmd.sem_decl_function);
    assert!(cmd.sem_ref_function);
    assert_eq!(cmd.post, Some(PostProcessor::Command));

    // matchType.ts:171-174
    let model = match_type(MatchTypeId::Model);
    assert!(model.rename_file);
    assert!(model.reference_only);
    assert!(model.allow_rename);
    assert_eq!(model.types, &[Type::Ob2, Type::Model]);
    assert_eq!(model.file_types, &["ob2"]);
    assert_eq!(model.comparison_type, Some(Type::Model));
    assert_eq!(model.post, None, "MODEL has no postProcessor");

    // matchType.ts:19-23 — the only non-cached renameable type.
    let local = match_type(MatchTypeId::LocalVar);
    assert!(!local.cache);
    assert!(local.allow_rename);
    assert_eq!(local.post, Some(PostProcessor::LocalVar));

    // matchType.ts:250-256 — the noop block.
    for id in [
        MatchTypeId::Unknown,
        MatchTypeId::Skip,
        MatchTypeId::Number,
        MatchTypeId::Keyword,
        MatchTypeId::TypeKw,
        MatchTypeId::Boolean,
        MatchTypeId::Null,
    ] {
        let m = match_type(id);
        assert!(m.noop, "{id:?} must be noop");
        assert!(!m.cache);
        assert!(!m.allow_rename);
        assert!(m.hover.declaration_items.is_empty());
        assert!(m.hover.reference_items.is_empty());
    }
    assert_eq!(
        match_type(MatchTypeId::Number).comparison_type,
        Some(Type::Int)
    );
    assert_eq!(
        match_type(MatchTypeId::Boolean).comparison_type,
        Some(Type::Boolean)
    );
    assert_eq!(
        match_type(MatchTypeId::Null).comparison_type,
        Some(Type::Null)
    );
    // Everything outside the noop block is a real match type.
    assert_eq!(all_match_types().iter().filter(|m| m.noop).count(), 7);
}

#[test]
fn semantic_token_overrides_are_exactly_four_types() {
    // matchType.ts:85, 101, 119, 149
    let decl: HashSet<&str> = all_match_types()
        .iter()
        .filter(|m| m.sem_decl_function)
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        decl,
        HashSet::from(["LOC", "INV", "DBROW", "COMMAND"]),
        "declaration=function overrides"
    );
    let refs: HashSet<&str> = all_match_types()
        .iter()
        .filter(|m| m.sem_ref_function)
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(refs, HashSet::from(["COMMAND"]));
}

#[test]
fn file_name_post_processor_is_assigned_to_four_types() {
    // matchType.ts:131, 156, 162, 168
    let ids: HashSet<&str> = all_match_types()
        .iter()
        .filter(|m| m.post == Some(PostProcessor::FileName))
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        ids,
        HashSet::from(["INTERFACE", "MAPFILE", "SYNTH", "MIDI"])
    );
    for m in all_match_types() {
        assert_eq!(
            m.file_name_post(),
            m.post == Some(PostProcessor::FileName),
            "{:?}",
            m.id
        );
    }
}

#[test]
fn every_reference_post_processor_is_assigned() {
    // The 14 post processors imported by matchType.ts:2-7.
    let assigned: HashSet<PostProcessor> =
        all_match_types().iter().filter_map(|m| m.post).collect();
    assert_eq!(assigned.len(), 14);
    assert_eq!(
        match_type(MatchTypeId::Enum).post,
        Some(PostProcessor::Enum)
    );
    assert_eq!(
        match_type(MatchTypeId::Dbcolumn).post,
        Some(PostProcessor::Column)
    );
    assert_eq!(
        match_type(MatchTypeId::Dbrow).post,
        Some(PostProcessor::Row)
    );
    assert_eq!(
        match_type(MatchTypeId::Coordinates).post,
        Some(PostProcessor::Coord)
    );
    assert_eq!(
        match_type(MatchTypeId::ConfigKey).post,
        Some(PostProcessor::ConfigKey)
    );
    assert_eq!(
        match_type(MatchTypeId::Trigger).post,
        Some(PostProcessor::Trigger)
    );
    assert_eq!(
        match_type(MatchTypeId::Category).post,
        Some(PostProcessor::Category)
    );
    assert_eq!(
        match_type(MatchTypeId::Param).post,
        Some(PostProcessor::Param)
    );
    assert_eq!(
        match_type(MatchTypeId::Component).post,
        Some(PostProcessor::Component)
    );
    assert_eq!(
        match_type(MatchTypeId::GlobalVar).post,
        Some(PostProcessor::GlobalVar)
    );
    assert_eq!(
        match_type(MatchTypeId::Proc).post,
        Some(PostProcessor::Proc)
    );
    assert_eq!(match_type(MatchTypeId::Constant).post, None);
}

#[test]
fn hover_language_is_stored_already_resolved() {
    // `getHoverLanguage` (`hoverConfigResolver.ts:12-14`) is
    // `match.hoverConfig?.language ?? 'runescript'`, and every consumer goes
    // through it (`identifierFactory.ts:31, :44`). This table stores the
    // resolved value, exactly as it stores the resolved `blockSkipLines`
    // default from the sibling `getBlockSkipLines` (`:16-18`), so no match type
    // may carry an empty language sentinel.
    for m in all_match_types() {
        assert!(
            !m.hover.language.is_empty(),
            "{:?} has an unresolved hover language",
            m.id
        );
    }

    // `matchType.ts` writes `language:` 21 times, twice as 'runescript'
    // (LOCAL_VAR :21, DBCOLUMN :112); the other 19 are the config languages
    // below. Every remaining match type leaves it undefined and so resolves to
    // 'runescript'.
    let explicit: HashSet<&str> = all_match_types()
        .iter()
        .filter(|m| m.hover.language != "runescript")
        .map(|m| m.hover.language)
        .collect();
    assert_eq!(
        explicit,
        HashSet::from([
            "varpconfig",
            "constants",
            "seqconfig",
            "spotanimconfig",
            "huntconfig",
            "floconfig",
            "locconfig",
            "npcconfig",
            "objconfig",
            "invconfig",
            "enumconfig",
            "dbrowconfig",
            "dbtableconfig",
            "interface",
            "paramconfig",
            "idkconfig",
            "mesanimconfig",
            "structconfig",
        ]),
        "the non-runescript hover languages"
    );
    // INTERFACE and COMPONENT share 'interface' (matchType.ts:130, :136), so
    // 19 explicit non-runescript entries collapse to 18 distinct languages.
    assert_eq!(
        all_match_types()
            .iter()
            .filter(|m| m.hover.language != "runescript")
            .count(),
        19
    );
    assert_eq!(
        all_match_types()
            .iter()
            .filter(|m| m.hover.language == "runescript")
            .count(),
        29,
        "2 explicit + 20 undefined with a hoverConfig + 7 noop without one"
    );
}

#[test]
fn hover_configs_match_the_reference() {
    use HoverItem::*;

    // matchType.ts:31-34 — blockSkipLines is explicitly 0 here.
    let c = &match_type(MatchTypeId::Constant).hover;
    assert_eq!(c.declaration_items, &[Title, Info, Value]);
    assert_eq!(c.reference_items, &[Title, Info, Value, Codeblock]);
    assert_eq!(c.language, "constants");
    assert_eq!(c.block_skip_lines, 0);
    assert!(c.config_inclusions.is_empty());

    // matchType.ts:19-23
    let lv = &match_type(MatchTypeId::LocalVar).hover;
    assert_eq!(lv.language, "runescript");
    assert_eq!(lv.block_skip_lines, 0);

    // hoverConfigResolver.ts:17 — blockSkipLines defaults to 1.
    assert_eq!(match_type(MatchTypeId::Label).hover.block_skip_lines, 1);
    assert_eq!(match_type(MatchTypeId::Proc).hover.block_skip_lines, 1);
    // ...and hoverConfigResolver.ts:13 — language defaults to "runescript".
    assert_eq!(match_type(MatchTypeId::Proc).hover.language, "runescript");
    assert_eq!(
        match_type(MatchTypeId::Proc).hover.declaration_items,
        &[Title, Info, Signature]
    );

    // matchType.ts:82-86
    let loc = &match_type(MatchTypeId::Loc).hover;
    assert_eq!(loc.language, "locconfig");
    assert_eq!(loc.reference_items, &[Title, Info, Codeblock]);
    assert_eq!(loc.config_inclusions, &["name", "desc", "category"]);

    // matchType.ts:98-102 / 104-108 / 72-75 / 116-121
    assert_eq!(
        match_type(MatchTypeId::Inv).hover.config_inclusions,
        &["scope", "size"]
    );
    assert_eq!(
        match_type(MatchTypeId::Enum).hover.config_inclusions,
        &["inputtype", "outputtype"]
    );
    assert_eq!(
        match_type(MatchTypeId::Hunt).hover.config_inclusions,
        &["type"]
    );
    assert_eq!(
        match_type(MatchTypeId::Dbrow).hover.config_inclusions,
        &["table"]
    );

    // referenceOnly types have no declaration items (matchType.ts:130, 155,
    // 161, 167, 173, 198, 207).
    for id in [
        MatchTypeId::Interface,
        MatchTypeId::Mapfile,
        MatchTypeId::Synth,
        MatchTypeId::Midi,
        MatchTypeId::Model,
        MatchTypeId::Category,
        MatchTypeId::Coordinates,
    ] {
        assert!(
            match_type(id).hover.declaration_items.is_empty(),
            "{id:?} should have no declarationItems"
        );
        assert!(!match_type(id).hover.reference_items.is_empty(), "{id:?}");
    }
    assert_eq!(
        match_type(MatchTypeId::Category).hover.reference_items,
        &[Title, Value]
    );
    // matchType.ts:223-246 — the hover-only stat family shows a title only.
    for id in [
        MatchTypeId::Stat,
        MatchTypeId::NpcStat,
        MatchTypeId::NpcMode,
        MatchTypeId::Locshape,
        MatchTypeId::Fontmetrics,
    ] {
        assert_eq!(match_type(id).hover.reference_items, &[Title], "{id:?}");
    }
}

// --------------------------------------------------------------------------
// dataTypeToMatchId — src/resource/dataTypeToMatchId.ts
// --------------------------------------------------------------------------

#[test]
fn data_type_to_match_id_maps_the_brief_cases() {
    assert_eq!(data_type_to_match_id("namedobj"), MatchTypeId::Obj);
    assert_eq!(data_type_to_match_id("obj"), MatchTypeId::Obj);
    assert_eq!(data_type_to_match_id("ob2"), MatchTypeId::Model);
    assert_eq!(data_type_to_match_id("model"), MatchTypeId::Model);
    assert_eq!(data_type_to_match_id("idkit"), MatchTypeId::Idk);
    assert_eq!(data_type_to_match_id("idk"), MatchTypeId::Idk);
    assert_eq!(data_type_to_match_id("var"), MatchTypeId::GlobalVar);
    assert_eq!(data_type_to_match_id("proc"), MatchTypeId::Proc);
    assert_eq!(data_type_to_match_id("label"), MatchTypeId::Label);
}

#[test]
fn data_type_to_match_id_falls_back_to_skip() {
    // Types no match type claims (dataTypeToMatchId.ts:13).
    for keyword in [
        "weakqueue",
        "player_uid",
        "npc_uid",
        "char",
        "int",
        "string",
        "none",
        "unknown",
        "frame",
        "",
        "not_a_type",
    ] {
        assert_eq!(
            data_type_to_match_id(keyword),
            MatchTypeId::Skip,
            "{keyword}"
        );
    }
}

#[test]
fn no_type_is_claimed_by_two_match_types() {
    // The reference builds the map by overwriting, so a duplicate would make
    // declaration order significant; assert it never is.
    let mut seen: HashSet<Type> = HashSet::new();
    for m in all_match_types() {
        for t in m.types {
            assert!(seen.insert(*t), "{t:?} claimed twice");
        }
    }
}

// --------------------------------------------------------------------------
// Config keys — src/resource/configKeys.ts
// --------------------------------------------------------------------------

fn params(key: &str, kind: FileKind) -> Vec<&'static str> {
    config_key_data(key, kind)
        .unwrap_or_else(|| panic!("no config data for {key} in {kind:?}"))
        .params
        .to_vec()
}

#[test]
fn static_config_keys_are_file_type_independent() {
    // configKeys.ts:26-49 — `configKeys[configKey]` is consulted before the
    // per-file-type regex list, with no file type filter at all.
    assert_eq!(params("category", FileKind::Npc), vec!["category"]);
    assert_eq!(params("category", FileKind::Loc), vec!["category"]);
    assert_eq!(params("category", FileKind::Obj), vec!["category"]);
    assert_eq!(
        params("walkanim", FileKind::Seq),
        vec!["seq", "seq", "seq", "seq"]
    );
    assert_eq!(params("multivar", FileKind::Varp), vec!["var"]);
    assert_eq!(params("basevar", FileKind::Varbit), vec!["var"]);
    assert_eq!(params("multiloc", FileKind::Loc), vec!["int", "loc"]);
    assert_eq!(params("multinpc", FileKind::Npc), vec!["int", "npc"]);
    assert_eq!(params("certlink", FileKind::Obj), vec!["obj"]);
    assert_eq!(params("certtemplate", FileKind::Obj), vec!["obj"]);
    assert_eq!(params("huntmode", FileKind::Npc), vec!["hunt"]);
    assert_eq!(params("table", FileKind::DbRow), vec!["dbtable"]);
    assert_eq!(params("check_category", FileKind::Hunt), vec!["category"]);
    assert_eq!(params("check_inv", FileKind::Hunt), vec!["inv", "namedobj"]);
    assert_eq!(params("check_npc", FileKind::Hunt), vec!["npc"]);
    assert_eq!(params("check_obj", FileKind::Hunt), vec!["obj"]);
    assert_eq!(params("check_loc", FileKind::Hunt), vec!["loc"]);
    assert_eq!(
        params("check_invparam", FileKind::Hunt),
        vec!["inv", "param"]
    );
    assert_eq!(params("extracheck_var", FileKind::Hunt), vec!["var"]);
}

#[test]
fn static_keys_win_over_regex_keys() {
    // `walkanim` matches /\w*anim\w*/ in npc files (configKeys.ts:61), but
    // getConfigData consults the static table first (configKeys.ts:72).
    assert_eq!(
        params("walkanim", FileKind::Npc),
        vec!["seq", "seq", "seq", "seq"]
    );
}

#[test]
fn var_arg_config_keys() {
    // configKeys.ts:46-48
    let p = config_key_data("param", FileKind::Obj).unwrap();
    assert_eq!(p.params, &["param"]);
    assert_eq!(
        p.var_args,
        Some(VarArgs {
            start_index: 1,
            iden_src: IdenSrc::FirstParam,
            iden_type: MatchTypeId::Param,
        })
    );
    // Static, so the same data in any config file type.
    assert_eq!(config_key_data("param", FileKind::Loc), Some(p));

    let v = config_key_data("val", FileKind::Enum).unwrap();
    assert!(v.params.is_empty());
    assert_eq!(
        v.var_args,
        Some(VarArgs {
            start_index: 0,
            iden_src: IdenSrc::BlockName,
            iden_type: MatchTypeId::Enum,
        })
    );

    let d = config_key_data("data", FileKind::DbRow).unwrap();
    assert_eq!(d.params, &["dbcolumn"]);
    assert_eq!(
        d.var_args,
        Some(VarArgs {
            start_index: 1,
            iden_src: IdenSrc::FirstParam,
            iden_type: MatchTypeId::Dbcolumn,
        })
    );

    assert!(config_key_data("category", FileKind::Npc)
        .unwrap()
        .var_args
        .is_none());
}

#[test]
fn regex_config_keys_are_gated_on_file_type() {
    // configKeys.ts:55-62 + groupByFileType (:111-123).
    assert_eq!(params("stock3", FileKind::Inv), vec!["obj", "int", "int"]);
    assert_eq!(config_key_data("stock3", FileKind::Obj), None);

    assert_eq!(params("count1", FileKind::Obj), vec!["obj", "int"]);
    assert_eq!(config_key_data("count1", FileKind::Inv), None);

    assert_eq!(params("frame12", FileKind::Seq), vec!["frame"]);
    assert_eq!(config_key_data("frame12", FileKind::Npc), None);
    // `frame` is not a Type, so the matcher resolves it to SKIP.
    assert_eq!(data_type_to_match_id("frame"), MatchTypeId::Skip);

    assert_eq!(params("len1", FileKind::Mesanim), vec!["seq"]);
    assert_eq!(config_key_data("len1", FileKind::Seq), None);
    // /^len\d+$/ is anchored.
    assert_eq!(config_key_data("mylen1", FileKind::Mesanim), None);
    assert_eq!(config_key_data("len1x", FileKind::Mesanim), None);
    assert_eq!(config_key_data("len", FileKind::Mesanim), None);

    assert_eq!(params("layer", FileKind::Interface), vec!["component"]);
    assert_eq!(params("overlayer", FileKind::Interface), vec!["component"]);
    // /^(layer|overlayer)$/ is anchored.
    assert_eq!(config_key_data("layers", FileKind::Interface), None);

    assert_eq!(params("model2", FileKind::Npc), vec!["ob2"]);
    assert_eq!(params("model", FileKind::Loc), vec!["ob2"]);
    assert_eq!(params("model1", FileKind::Idk), vec!["ob2"]);
    assert_eq!(params("head1", FileKind::Idk), vec!["ob2"]);
    assert_eq!(params("womanwear", FileKind::Idk), vec!["ob2"]);
    assert_eq!(params("manwear", FileKind::Idk), vec!["ob2"]);
    assert_eq!(params("womanhead", FileKind::Idk), vec!["ob2"]);
    assert_eq!(params("manhead", FileKind::Idk), vec!["ob2"]);
    assert_eq!(params("activemodel", FileKind::Spotanim), vec!["ob2"]);
    assert_eq!(config_key_data("model1", FileKind::Seq), None);

    assert_eq!(params("attackanim", FileKind::Npc), vec!["seq"]);
    assert_eq!(params("anim", FileKind::Spotanim), vec!["seq"]);
    assert_eq!(params("readyanim", FileKind::Loc), vec!["seq"]);
    assert_eq!(config_key_data("attackanim", FileKind::Idk), None);
}

#[test]
fn regex_config_keys_are_tried_in_declaration_order() {
    // The model regex (configKeys.ts:60) is registered before the anim regex
    // (:61), and `checkRegexConfigKeys` returns the first hit (:101-105).
    // `headanim` matches both in npc files.
    assert_eq!(params("headanim", FileKind::Npc), vec!["ob2"]);
    // In idk files only the model regex is registered at all.
    assert_eq!(params("model1", FileKind::Idk), vec!["ob2"]);
}

#[test]
fn ignore_values_are_carried_through() {
    // configKeys.ts:62
    let left = config_key_data("replaceheldleft", FileKind::Seq).unwrap();
    assert_eq!(left.params, &["obj"]);
    assert_eq!(left.ignore_values, &["hide"]);
    let right = config_key_data("replaceheldright", FileKind::Seq).unwrap();
    assert_eq!(right.ignore_values, &["hide"]);
    assert!(config_key_data("stock1", FileKind::Inv)
        .unwrap()
        .ignore_values
        .is_empty());
}

#[test]
fn unknown_config_keys_have_no_data() {
    assert_eq!(config_key_data("name", FileKind::Npc), None);
    assert_eq!(config_key_data("", FileKind::Npc), None);
    assert_eq!(config_key_data("stock3", FileKind::Rs2), None);
}

// --------------------------------------------------------------------------
// Triggers — src/resource/triggers.ts
// --------------------------------------------------------------------------

fn trig(name: &str) -> TriggerInfo {
    *trigger(name).unwrap_or_else(|| panic!("no trigger {name}"))
}

#[test]
fn trigger_table_is_complete() {
    // 26 statics (triggers.ts:22-49) + 17 x (5 + u + t) + ai_queue's 20 +
    // inv_button's (5 + d) = 171 (triggers.ts:53-83).
    assert_eq!(all_trigger_names().len(), 171);
    let unique: HashSet<&str> = all_trigger_names().iter().copied().collect();
    assert_eq!(unique.len(), 171);
    for name in all_trigger_names() {
        assert!(trigger(name).is_some(), "{name}");
    }
    assert_eq!(trigger("not_a_trigger"), None);
    assert_eq!(trigger(""), None);
}

#[test]
fn static_triggers_match_the_reference() {
    // triggers.ts:22-49
    assert_eq!(
        trig("proc"),
        TriggerInfo {
            match_id: MatchTypeId::Proc,
            declaration: true
        }
    );
    assert_eq!(
        trig("debugproc"),
        TriggerInfo {
            match_id: MatchTypeId::Proc,
            declaration: true
        }
    );
    assert_eq!(
        trig("label"),
        TriggerInfo {
            match_id: MatchTypeId::Label,
            declaration: true
        }
    );
    for name in ["queue", "weakqueue", "longqueue", "strongqueue"] {
        assert_eq!(
            trig(name),
            TriggerInfo {
                match_id: MatchTypeId::Queue,
                declaration: true
            },
            "{name}"
        );
    }
    assert_eq!(
        trig("softtimer"),
        TriggerInfo {
            match_id: MatchTypeId::Softtimer,
            declaration: true
        }
    );
    assert_eq!(
        trig("timer"),
        TriggerInfo {
            match_id: MatchTypeId::Timer,
            declaration: true
        }
    );
    assert_eq!(
        trig("ai_timer"),
        TriggerInfo {
            match_id: MatchTypeId::Npc,
            declaration: false
        }
    );
    assert_eq!(
        trig("if_button"),
        TriggerInfo {
            match_id: MatchTypeId::Component,
            declaration: false
        }
    );
    assert_eq!(
        trig("if_close"),
        TriggerInfo {
            match_id: MatchTypeId::Interface,
            declaration: false
        }
    );
    assert_eq!(
        trig("walktrigger"),
        TriggerInfo {
            match_id: MatchTypeId::Walktrigger,
            declaration: true
        }
    );
    for name in ["ai_walktrigger", "ai_spawn", "ai_despawn"] {
        assert_eq!(
            trig(name),
            TriggerInfo {
                match_id: MatchTypeId::Npc,
                declaration: false
            },
            "{name}"
        );
    }
    for name in [
        "login",
        "logout",
        "tutorial",
        "mapzone",
        "mapzoneexit",
        "zone",
        "zoneexit",
    ] {
        assert_eq!(
            trig(name),
            TriggerInfo {
                match_id: MatchTypeId::Unknown,
                declaration: true
            },
            "{name}"
        );
    }
    for name in ["advancestat", "changestat"] {
        assert_eq!(
            trig(name),
            TriggerInfo {
                match_id: MatchTypeId::Stat,
                declaration: false
            },
            "{name}"
        );
    }
    // triggers.ts:48 — the engine-command declaration (V§4).
    assert_eq!(
        trig("command"),
        TriggerInfo {
            match_id: MatchTypeId::Command,
            declaration: true
        }
    );
}

#[test]
fn incrementing_triggers_cover_1_through_n_plus_u_t_d() {
    // triggers.ts:53-83. Numbered and `u` variants take the default match; the
    // `t` variant is always COMPONENT (:81); none are declarations (:78-82).
    assert_eq!(
        trig("opheld1"),
        TriggerInfo {
            match_id: MatchTypeId::Obj,
            declaration: false
        }
    );
    assert_eq!(
        trig("opheld5"),
        TriggerInfo {
            match_id: MatchTypeId::Obj,
            declaration: false
        }
    );
    assert_eq!(trigger("opheld6"), None);
    assert_eq!(trigger("opheld0"), None);
    assert_eq!(
        trig("opheldu"),
        TriggerInfo {
            match_id: MatchTypeId::Obj,
            declaration: false
        }
    );
    assert_eq!(
        trig("opheldt"),
        TriggerInfo {
            match_id: MatchTypeId::Component,
            declaration: false
        }
    );
    assert_eq!(trigger("opheldd"), None);

    for prefix in ["opnpc", "apnpc", "ai_apnpc", "ai_opnpc"] {
        assert_eq!(
            trig(&format!("{prefix}3")),
            TriggerInfo {
                match_id: MatchTypeId::Npc,
                declaration: false
            },
            "{prefix}"
        );
        assert_eq!(
            trig(&format!("{prefix}t")),
            TriggerInfo {
                match_id: MatchTypeId::Component,
                declaration: false
            },
            "{prefix}"
        );
    }
    for prefix in ["opobj", "apobj", "ai_apobj", "ai_opobj"] {
        assert_eq!(
            trig(&format!("{prefix}u")),
            TriggerInfo {
                match_id: MatchTypeId::Obj,
                declaration: false
            },
            "{prefix}"
        );
    }
    for prefix in ["oploc", "aploc", "ai_aploc", "ai_oploc"] {
        assert_eq!(
            trig(&format!("{prefix}1")),
            TriggerInfo {
                match_id: MatchTypeId::Loc,
                declaration: false
            },
            "{prefix}"
        );
    }

    // triggers.ts:66-69 — the player variants split: the player-side ones
    // default to UNKNOWN, the ai_ ones to NPC.
    assert_eq!(
        trig("opplayer2"),
        TriggerInfo {
            match_id: MatchTypeId::Unknown,
            declaration: false
        }
    );
    assert_eq!(
        trig("applayer2"),
        TriggerInfo {
            match_id: MatchTypeId::Unknown,
            declaration: false
        }
    );
    assert_eq!(
        trig("ai_applayer2"),
        TriggerInfo {
            match_id: MatchTypeId::Npc,
            declaration: false
        }
    );
    assert_eq!(
        trig("ai_opplayer2"),
        TriggerInfo {
            match_id: MatchTypeId::Npc,
            declaration: false
        }
    );

    // triggers.ts:70 — 20 increments, no u/t/d.
    assert_eq!(
        trig("ai_queue1"),
        TriggerInfo {
            match_id: MatchTypeId::Npc,
            declaration: false
        }
    );
    assert_eq!(
        trig("ai_queue20"),
        TriggerInfo {
            match_id: MatchTypeId::Npc,
            declaration: false
        }
    );
    assert_eq!(trigger("ai_queue21"), None);
    assert_eq!(trigger("ai_queueu"), None);
    assert_eq!(trigger("ai_queuet"), None);

    // triggers.ts:72 — the only includeD trigger, and it has no u/t.
    assert_eq!(
        trig("inv_button1"),
        TriggerInfo {
            match_id: MatchTypeId::Component,
            declaration: false
        }
    );
    assert_eq!(
        trig("inv_button5"),
        TriggerInfo {
            match_id: MatchTypeId::Component,
            declaration: false
        }
    );
    assert_eq!(
        trig("inv_buttond"),
        TriggerInfo {
            match_id: MatchTypeId::Component,
            declaration: false
        }
    );
    assert_eq!(trigger("inv_buttonu"), None);
    assert_eq!(trigger("inv_buttont"), None);
}

#[test]
fn only_declaring_triggers_are_declarations() {
    let decls: HashSet<&str> = all_trigger_names()
        .iter()
        .copied()
        .filter(|n| trigger(n).unwrap().declaration)
        .collect();
    assert_eq!(
        decls,
        HashSet::from([
            "proc",
            "label",
            "queue",
            "weakqueue",
            "longqueue",
            "strongqueue",
            "softtimer",
            "timer",
            "walktrigger",
            "debugproc",
            "login",
            "logout",
            "tutorial",
            "mapzone",
            "mapzoneexit",
            "zone",
            "zoneexit",
            "command",
        ])
    );
}
