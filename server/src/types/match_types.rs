//! The match-type registry — `src/matching/matchType.ts`.
//!
//! The reference registers each match type into a `Map` keyed by its id; here
//! the registry is a `static` array indexed by [`MatchTypeId`], so lookup is
//! an array index and the whole table is built at compile time.
//!
//! Fields the reference leaves `undefined` are stored here already resolved to
//! the value `src/resource/hoverConfigResolver.ts` substitutes, so consumers
//! never have to re-apply a default: `types`/`fileTypes`/`configInclusions`
//! become empty slices (`:5, :9, :21`), the optional booleans become `false`,
//! `hoverConfig.blockSkipLines` becomes `1` (`:17`, documented at
//! `src/types.ts:232`) and `hoverConfig.language` becomes `"runescript"`
//! (`:13`).

use super::Type;

/// Identifies one match type. [`MatchTypeId::as_str`] returns the reference's
/// `id` string verbatim, because those strings are user visible: the hover
/// title prints the id, and diagnostics interpolate it lowercased ("Unknown
/// proc: foo").
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MatchTypeId {
    LocalVar,
    GlobalVar,
    Constant,
    Label,
    Proc,
    Timer,
    Softtimer,
    Queue,
    Seq,
    Spotanim,
    Hunt,
    Flo,
    Loc,
    Npc,
    Obj,
    Inv,
    Enum,
    Dbcolumn,
    Dbrow,
    Dbtable,
    Interface,
    Component,
    Param,
    Command,
    Mapfile,
    Synth,
    Midi,
    Model,
    Walktrigger,
    Idk,
    Mesanim,
    Struct,
    Category,
    Coordinates,
    ConfigKey,
    Trigger,
    Stat,
    NpcStat,
    NpcMode,
    Locshape,
    Fontmetrics,
    Unknown,
    Skip,
    Number,
    Keyword,
    /// The reference id is `TYPE`; `Type` is taken by the type keyword enum.
    TypeKw,
    Boolean,
    Null,
}

impl MatchTypeId {
    /// The reference `MatchType.id`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            MatchTypeId::LocalVar => "LOCAL_VAR",
            MatchTypeId::GlobalVar => "GLOBAL_VAR",
            MatchTypeId::Constant => "CONSTANT",
            MatchTypeId::Label => "LABEL",
            MatchTypeId::Proc => "PROC",
            MatchTypeId::Timer => "TIMER",
            MatchTypeId::Softtimer => "SOFTTIMER",
            MatchTypeId::Queue => "QUEUE",
            MatchTypeId::Seq => "SEQ",
            MatchTypeId::Spotanim => "SPOTANIM",
            MatchTypeId::Hunt => "HUNT",
            MatchTypeId::Flo => "FLO",
            MatchTypeId::Loc => "LOC",
            MatchTypeId::Npc => "NPC",
            MatchTypeId::Obj => "OBJ",
            MatchTypeId::Inv => "INV",
            MatchTypeId::Enum => "ENUM",
            MatchTypeId::Dbcolumn => "DBCOLUMN",
            MatchTypeId::Dbrow => "DBROW",
            MatchTypeId::Dbtable => "DBTABLE",
            MatchTypeId::Interface => "INTERFACE",
            MatchTypeId::Component => "COMPONENT",
            MatchTypeId::Param => "PARAM",
            MatchTypeId::Command => "COMMAND",
            MatchTypeId::Mapfile => "MAPFILE",
            MatchTypeId::Synth => "SYNTH",
            MatchTypeId::Midi => "MIDI",
            MatchTypeId::Model => "MODEL",
            MatchTypeId::Walktrigger => "WALKTRIGGER",
            MatchTypeId::Idk => "IDK",
            MatchTypeId::Mesanim => "MESANIM",
            MatchTypeId::Struct => "STRUCT",
            MatchTypeId::Category => "CATEGORY",
            MatchTypeId::Coordinates => "COORDINATES",
            MatchTypeId::ConfigKey => "CONFIG_KEY",
            MatchTypeId::Trigger => "TRIGGER",
            MatchTypeId::Stat => "STAT",
            MatchTypeId::NpcStat => "NPC_STAT",
            MatchTypeId::NpcMode => "NPC_MODE",
            MatchTypeId::Locshape => "LOCSHAPE",
            MatchTypeId::Fontmetrics => "FONTMETRICS",
            MatchTypeId::Unknown => "UNKNOWN",
            MatchTypeId::Skip => "SKIP",
            MatchTypeId::Number => "NUMBER",
            MatchTypeId::Keyword => "KEYWORD",
            MatchTypeId::TypeKw => "TYPE",
            MatchTypeId::Boolean => "BOOLEAN",
            MatchTypeId::Null => "NULL",
        }
    }

    /// The match type one of those id strings names, if it names one.
    ///
    /// The reference has no such function: its match-type ids *are* strings,
    /// so `completionByType` (`completetionCommon.ts:96-104`) can hand the
    /// word before a `>` straight to `getAllWithPrefix`, and a word that names
    /// no match type simply finds no trie. This port keys its tries by
    /// [`MatchTypeId`], so the same word has to be resolved back to one; `None`
    /// is that "finds no trie" case.
    pub fn from_id(id: &str) -> Option<MatchTypeId> {
        all_match_types()
            .iter()
            .map(|match_type| match_type.id)
            .find(|candidate| candidate.as_str() == id)
    }
}

impl std::fmt::Display for MatchTypeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which post-processor runs after an identifier of a match type is built.
///
/// This is the *assignment* half of `src/resource/postProcessors.ts`; the
/// behaviour lives with the identifier builder.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum PostProcessor {
    LocalVar,
    GlobalVar,
    Proc,
    Command,
    Enum,
    Column,
    Row,
    Component,
    Param,
    Category,
    Coord,
    ConfigKey,
    Trigger,
    FileName,
}

/// One renderable line of a hover popup — `src/enum/hoverDisplayItems.ts`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum HoverItem {
    /// `matchType.id` in bold, then `identifier.name` — the reference's
    /// `<img>fileType.png</img> <b>matchType.id</b> identifier.name`, whose
    /// icon is not ported and whose bold is markdown here
    /// ([`crate::features::hover`]).
    Title,
    /// `identifier.info`, italicised.
    Info,
    /// `identifier.value`, plain.
    Value,
    /// `identifier.signature`, as code.
    Signature,
    /// `identifier.block`, as code.
    Codeblock,
}

/// `HoverConfig` — `src/types.ts:225-236`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct HoverConfig {
    /// Fenced-code language for the code block. Already resolved: where the
    /// reference leaves `language` undefined, `getHoverLanguage`
    /// (`hoverConfigResolver.ts:12-14`) substitutes `"runescript"`, and that is
    /// what this field holds.
    pub language: &'static str,
    /// Items shown when hovering a declaration.
    pub declaration_items: &'static [HoverItem],
    /// Items shown when hovering a reference.
    pub reference_items: &'static [HoverItem],
    /// Lines to skip before the code block (reference default: 1, which skips
    /// the declaration line).
    pub block_skip_lines: u32,
    /// Config keys to keep in the code block; empty means "keep all".
    pub config_inclusions: &'static [&'static str],
}

/// `MatchType` — `src/types.ts:193-220`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct MatchType {
    pub id: MatchTypeId,
    /// Whether identifiers of this type are cached.
    pub cache: bool,
    /// Detected, then discarded: never cached, never displayed.
    pub noop: bool,
    /// Has references but no declaration (types that name a file).
    pub reference_only: bool,
    /// Whether the identifier's occurrences may be renamed.
    pub allow_rename: bool,
    /// Whether renaming also renames the backing file.
    pub rename_file: bool,
    /// Whether this type can take parameters / be called.
    pub callable: bool,
    /// The type keywords that resolve to this match type.
    pub types: &'static [Type],
    /// File suffixes this type may be declared in. Not all of these are
    /// [`crate::filetype::FileKind`]s — `synth`, `mid` and `ob2` are asset
    /// files the server never opens, only names.
    pub file_types: &'static [&'static str],
    /// The comparison type always used for this match type.
    pub comparison_type: Option<Type>,
    pub hover: HoverConfig,
    /// `semanticTokenConfig.declaration === SemanticTokenType.Function`.
    pub sem_decl_function: bool,
    /// `semanticTokenConfig.reference === SemanticTokenType.Function`.
    pub sem_ref_function: bool,
    /// The post-processor run when an identifier of this type is created.
    pub post: Option<PostProcessor>,
}

impl MatchType {
    /// Whether `fileNamePostProcessor` runs for this match type
    /// (`matchType.ts:131, 156, 162, 168`).
    pub const fn file_name_post(&self) -> bool {
        matches!(self.post, Some(PostProcessor::FileName))
    }
}

const TITLE: HoverItem = HoverItem::Title;
const INFO: HoverItem = HoverItem::Info;
const VALUE: HoverItem = HoverItem::Value;
const SIGNATURE: HoverItem = HoverItem::Signature;
const CODEBLOCK: HoverItem = HoverItem::Codeblock;

/// Every field at its reference default; entries below override what the
/// reference sets explicitly, so each one reads like its TS literal.
const DEFAULTS: MatchType = MatchType {
    id: MatchTypeId::Unknown,
    cache: false,
    noop: false,
    reference_only: false,
    allow_rename: false,
    rename_file: false,
    callable: false,
    types: &[],
    file_types: &[],
    comparison_type: None,
    hover: HOVER_DEFAULTS,
    sem_decl_function: false,
    sem_ref_function: false,
    post: None,
};

/// Every hover field at the value `hoverConfigResolver.ts` resolves it to when
/// the reference leaves it undefined — `'runescript'` for `language` (`:13`)
/// and `1` for `blockSkipLines` (`:17`).
const HOVER_DEFAULTS: HoverConfig = HoverConfig {
    language: "runescript",
    declaration_items: &[],
    reference_items: &[],
    block_skip_lines: 1,
    config_inclusions: &[],
};

/// The registry, in `matchType.ts` declaration order — which is also
/// [`MatchTypeId`] discriminant order, so [`match_type`] can index directly.
static MATCH_TYPES: [MatchType; 48] = [
    // matchType.ts:19-23
    MatchType {
        id: MatchTypeId::LocalVar,
        file_types: &["rs2"],
        allow_rename: true,
        hover: HoverConfig {
            declaration_items: &[TITLE, CODEBLOCK],
            reference_items: &[TITLE, CODEBLOCK],
            language: "runescript",
            block_skip_lines: 0,
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::LocalVar),
        ..DEFAULTS
    },
    // matchType.ts:25-29
    MatchType {
        id: MatchTypeId::GlobalVar,
        types: &[Type::Var],
        file_types: &["varp", "varbit", "vars", "varn"],
        cache: true,
        allow_rename: true,
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "varpconfig",
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::GlobalVar),
        ..DEFAULTS
    },
    // matchType.ts:31-34
    MatchType {
        id: MatchTypeId::Constant,
        file_types: &["constant"],
        cache: true,
        allow_rename: true,
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO, VALUE],
            reference_items: &[TITLE, INFO, VALUE, CODEBLOCK],
            language: "constants",
            block_skip_lines: 0,
            ..HOVER_DEFAULTS
        },
        ..DEFAULTS
    },
    // matchType.ts:36-39
    MatchType {
        id: MatchTypeId::Label,
        types: &[Type::Label],
        file_types: &["rs2"],
        cache: true,
        allow_rename: true,
        callable: true,
        comparison_type: Some(Type::Label),
        hover: SIGNATURE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:41-45 — PROC's comparison type comes from its returns.
    MatchType {
        id: MatchTypeId::Proc,
        types: &[Type::Proc],
        file_types: &["rs2"],
        cache: true,
        allow_rename: true,
        callable: true,
        hover: SIGNATURE_HOVER,
        post: Some(PostProcessor::Proc),
        ..DEFAULTS
    },
    // matchType.ts:47-50
    MatchType {
        id: MatchTypeId::Timer,
        types: &[Type::Timer],
        file_types: &["rs2"],
        cache: true,
        allow_rename: true,
        callable: true,
        comparison_type: Some(Type::Timer),
        hover: SIGNATURE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:52-55
    MatchType {
        id: MatchTypeId::Softtimer,
        types: &[Type::Softtimer],
        file_types: &["rs2"],
        cache: true,
        allow_rename: true,
        callable: true,
        comparison_type: Some(Type::Softtimer),
        hover: SIGNATURE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:57-60
    MatchType {
        id: MatchTypeId::Queue,
        types: &[Type::Queue],
        file_types: &["rs2"],
        cache: true,
        allow_rename: true,
        callable: true,
        comparison_type: Some(Type::Queue),
        hover: SIGNATURE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:62-65
    MatchType {
        id: MatchTypeId::Seq,
        types: &[Type::Seq],
        file_types: &["seq"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Seq),
        hover: config_hover("seqconfig"),
        ..DEFAULTS
    },
    // matchType.ts:67-70
    MatchType {
        id: MatchTypeId::Spotanim,
        types: &[Type::Spotanim],
        file_types: &["spotanim"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Spotanim),
        hover: config_hover("spotanimconfig"),
        ..DEFAULTS
    },
    // matchType.ts:72-75
    MatchType {
        id: MatchTypeId::Hunt,
        types: &[Type::Hunt],
        file_types: &["hunt"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Hunt),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "huntconfig",
            config_inclusions: &["type"],
            ..HOVER_DEFAULTS
        },
        ..DEFAULTS
    },
    // matchType.ts:77-80
    MatchType {
        id: MatchTypeId::Flo,
        types: &[Type::Flo],
        file_types: &["flo"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Flo),
        hover: config_hover("floconfig"),
        ..DEFAULTS
    },
    // matchType.ts:82-86
    MatchType {
        id: MatchTypeId::Loc,
        types: &[Type::Loc],
        file_types: &["loc"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Loc),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "locconfig",
            config_inclusions: &["name", "desc", "category"],
            ..HOVER_DEFAULTS
        },
        sem_decl_function: true,
        ..DEFAULTS
    },
    // matchType.ts:88-91
    MatchType {
        id: MatchTypeId::Npc,
        types: &[Type::Npc],
        file_types: &["npc"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Npc),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "npcconfig",
            config_inclusions: &["name", "desc", "category"],
            ..HOVER_DEFAULTS
        },
        ..DEFAULTS
    },
    // matchType.ts:93-96
    MatchType {
        id: MatchTypeId::Obj,
        types: &[Type::Namedobj, Type::Obj],
        file_types: &["obj"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Obj),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "objconfig",
            config_inclusions: &["name", "desc", "category"],
            ..HOVER_DEFAULTS
        },
        ..DEFAULTS
    },
    // matchType.ts:98-102
    MatchType {
        id: MatchTypeId::Inv,
        types: &[Type::Inv],
        file_types: &["inv"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Inv),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "invconfig",
            config_inclusions: &["scope", "size"],
            ..HOVER_DEFAULTS
        },
        sem_decl_function: true,
        ..DEFAULTS
    },
    // matchType.ts:104-108 — ENUM's comparison type comes from `outputtype`.
    MatchType {
        id: MatchTypeId::Enum,
        types: &[Type::Enum],
        file_types: &["enum"],
        cache: true,
        allow_rename: true,
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "enumconfig",
            config_inclusions: &["inputtype", "outputtype"],
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::Enum),
        ..DEFAULTS
    },
    // matchType.ts:110-114 — declared inside a .dbtable block, so the hover
    // block is code, not config.
    MatchType {
        id: MatchTypeId::Dbcolumn,
        types: &[Type::Dbcolumn],
        file_types: &["dbtable"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Dbcolumn),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO, CODEBLOCK],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "runescript",
            block_skip_lines: 0,
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::Column),
        ..DEFAULTS
    },
    // matchType.ts:116-121
    MatchType {
        id: MatchTypeId::Dbrow,
        types: &[Type::Dbrow],
        file_types: &["dbrow"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Dbrow),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "dbrowconfig",
            config_inclusions: &["table"],
            ..HOVER_DEFAULTS
        },
        sem_decl_function: true,
        post: Some(PostProcessor::Row),
        ..DEFAULTS
    },
    // matchType.ts:123-126
    MatchType {
        id: MatchTypeId::Dbtable,
        types: &[Type::Dbtable],
        file_types: &["dbtable"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Dbtable),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "dbtableconfig",
            ..HOVER_DEFAULTS
        },
        ..DEFAULTS
    },
    // matchType.ts:128-132 — named by its file, so it is renamed by renaming
    // the file, which the reference does not support for interfaces.
    MatchType {
        id: MatchTypeId::Interface,
        types: &[Type::Interface],
        file_types: &["if"],
        cache: true,
        reference_only: true,
        comparison_type: Some(Type::Interface),
        hover: HoverConfig {
            reference_items: &[TITLE, INFO],
            language: "interface",
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::FileName),
        ..DEFAULTS
    },
    // matchType.ts:134-138
    MatchType {
        id: MatchTypeId::Component,
        types: &[Type::Component],
        file_types: &["if"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Component),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO],
            language: "interface",
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::Component),
        ..DEFAULTS
    },
    // matchType.ts:140-144 — PARAM's comparison type comes from its `type=`.
    MatchType {
        id: MatchTypeId::Param,
        types: &[Type::Param],
        file_types: &["param"],
        cache: true,
        allow_rename: true,
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "paramconfig",
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::Param),
        ..DEFAULTS
    },
    // matchType.ts:146-151 — engine commands, declared in engine.rs2 (V§4).
    MatchType {
        id: MatchTypeId::Command,
        file_types: &["rs2"],
        cache: true,
        callable: true,
        hover: SIGNATURE_HOVER,
        sem_decl_function: true,
        sem_ref_function: true,
        post: Some(PostProcessor::Command),
        ..DEFAULTS
    },
    // matchType.ts:153-157
    MatchType {
        id: MatchTypeId::Mapfile,
        file_types: &["jm2"],
        cache: true,
        reference_only: true,
        hover: TITLE_INFO_HOVER,
        post: Some(PostProcessor::FileName),
        ..DEFAULTS
    },
    // matchType.ts:159-163
    MatchType {
        id: MatchTypeId::Synth,
        types: &[Type::Synth],
        file_types: &["synth"],
        cache: true,
        allow_rename: true,
        reference_only: true,
        rename_file: true,
        comparison_type: Some(Type::Synth),
        hover: TITLE_INFO_HOVER,
        post: Some(PostProcessor::FileName),
        ..DEFAULTS
    },
    // matchType.ts:165-169
    MatchType {
        id: MatchTypeId::Midi,
        types: &[Type::Midi],
        file_types: &["mid"],
        cache: true,
        allow_rename: true,
        reference_only: true,
        rename_file: true,
        comparison_type: Some(Type::Midi),
        hover: TITLE_INFO_HOVER,
        post: Some(PostProcessor::FileName),
        ..DEFAULTS
    },
    // matchType.ts:171-174 — unlike the other file-named types, MODEL has no
    // postProcessor.
    MatchType {
        id: MatchTypeId::Model,
        types: &[Type::Ob2, Type::Model],
        file_types: &["ob2"],
        cache: true,
        allow_rename: true,
        reference_only: true,
        rename_file: true,
        comparison_type: Some(Type::Model),
        hover: TITLE_INFO_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:176-179
    MatchType {
        id: MatchTypeId::Walktrigger,
        types: &[Type::Walktrigger],
        file_types: &["rs2"],
        cache: true,
        allow_rename: true,
        callable: true,
        comparison_type: Some(Type::Walktrigger),
        hover: SIGNATURE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:181-184
    MatchType {
        id: MatchTypeId::Idk,
        types: &[Type::Idk, Type::Idkit],
        file_types: &["idk"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Idkit),
        hover: HoverConfig {
            declaration_items: &[TITLE, INFO],
            reference_items: &[TITLE, INFO, CODEBLOCK],
            language: "idkconfig",
            ..HOVER_DEFAULTS
        },
        ..DEFAULTS
    },
    // matchType.ts:186-189
    MatchType {
        id: MatchTypeId::Mesanim,
        types: &[Type::Mesanim],
        file_types: &["mesanim"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Mesanim),
        hover: config_hover("mesanimconfig"),
        ..DEFAULTS
    },
    // matchType.ts:191-194
    MatchType {
        id: MatchTypeId::Struct,
        types: &[Type::Struct],
        file_types: &["struct"],
        cache: true,
        allow_rename: true,
        comparison_type: Some(Type::Struct),
        hover: config_hover("structconfig"),
        ..DEFAULTS
    },
    // matchType.ts:196-200 — categories exist only as config *values*, so
    // there is no file type and no declaration.
    MatchType {
        id: MatchTypeId::Category,
        types: &[Type::Category],
        cache: true,
        allow_rename: true,
        reference_only: true,
        comparison_type: Some(Type::Category),
        hover: HoverConfig {
            reference_items: &[TITLE, VALUE],
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::Category),
        ..DEFAULTS
    },
    // Hover-only match types (matchType.ts:202-246): detected to terminate
    // word matching early and to render a hover, never cached or resolved.
    // matchType.ts:205-209
    MatchType {
        id: MatchTypeId::Coordinates,
        types: &[Type::Coord],
        comparison_type: Some(Type::Coord),
        hover: HoverConfig {
            reference_items: &[TITLE, VALUE],
            ..HOVER_DEFAULTS
        },
        post: Some(PostProcessor::Coord),
        ..DEFAULTS
    },
    // matchType.ts:211-215
    MatchType {
        id: MatchTypeId::ConfigKey,
        hover: TITLE_INFO_HOVER,
        post: Some(PostProcessor::ConfigKey),
        ..DEFAULTS
    },
    // matchType.ts:217-221
    MatchType {
        id: MatchTypeId::Trigger,
        hover: TITLE_INFO_HOVER,
        post: Some(PostProcessor::Trigger),
        ..DEFAULTS
    },
    // matchType.ts:223-226
    MatchType {
        id: MatchTypeId::Stat,
        types: &[Type::Stat],
        comparison_type: Some(Type::Stat),
        hover: TITLE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:228-231
    MatchType {
        id: MatchTypeId::NpcStat,
        types: &[Type::NpcStat],
        comparison_type: Some(Type::NpcStat),
        hover: TITLE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:233-236
    MatchType {
        id: MatchTypeId::NpcMode,
        types: &[Type::NpcMode],
        comparison_type: Some(Type::NpcMode),
        hover: TITLE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:238-241
    MatchType {
        id: MatchTypeId::Locshape,
        types: &[Type::Locshape],
        comparison_type: Some(Type::Locshape),
        hover: TITLE_HOVER,
        ..DEFAULTS
    },
    // matchType.ts:243-246
    MatchType {
        id: MatchTypeId::Fontmetrics,
        types: &[Type::Fontmetrics],
        comparison_type: Some(Type::Fontmetrics),
        hover: TITLE_HOVER,
        ..DEFAULTS
    },
    // The noop block (matchType.ts:250-256): matched to terminate word
    // searching early, then dropped.
    MatchType {
        id: MatchTypeId::Unknown,
        noop: true,
        ..DEFAULTS
    },
    MatchType {
        id: MatchTypeId::Skip,
        noop: true,
        ..DEFAULTS
    },
    MatchType {
        id: MatchTypeId::Number,
        noop: true,
        comparison_type: Some(Type::Int),
        ..DEFAULTS
    },
    MatchType {
        id: MatchTypeId::Keyword,
        noop: true,
        ..DEFAULTS
    },
    MatchType {
        id: MatchTypeId::TypeKw,
        noop: true,
        ..DEFAULTS
    },
    MatchType {
        id: MatchTypeId::Boolean,
        noop: true,
        comparison_type: Some(Type::Boolean),
        ..DEFAULTS
    },
    MatchType {
        id: MatchTypeId::Null,
        noop: true,
        comparison_type: Some(Type::Null),
        ..DEFAULTS
    },
];

/// The hover shape shared by the callable types: title, info, signature.
const SIGNATURE_HOVER: HoverConfig = HoverConfig {
    declaration_items: &[TITLE, INFO, SIGNATURE],
    reference_items: &[TITLE, INFO, SIGNATURE],
    ..HOVER_DEFAULTS
};

/// The hover shape shared by the reference-only file types.
const TITLE_INFO_HOVER: HoverConfig = HoverConfig {
    reference_items: &[TITLE, INFO],
    ..HOVER_DEFAULTS
};

/// The hover shape shared by the hover-only value types.
const TITLE_HOVER: HoverConfig = HoverConfig {
    reference_items: &[TITLE],
    ..HOVER_DEFAULTS
};

/// The hover shape shared by the plain config types: title + info on both
/// sides, with no code block and no inclusion filter.
const fn config_hover(language: &'static str) -> HoverConfig {
    HoverConfig {
        declaration_items: &[TITLE, INFO],
        reference_items: &[TITLE, INFO],
        language,
        ..HOVER_DEFAULTS
    }
}

/// The full registry — `getAllMatchTypes` (`matchType.ts:262-264`).
pub fn all_match_types() -> &'static [MatchType] {
    &MATCH_TYPES
}

/// Look up one match type — `getMatchTypeById` (`matchType.ts:258-260`).
pub fn match_type(id: MatchTypeId) -> &'static MatchType {
    // MATCH_TYPES is in MatchTypeId discriminant order; the
    // `match_type_lookup_is_self_consistent` test holds that invariant.
    &MATCH_TYPES[id as usize]
}

/// `dataTypeToMatchId` — `src/resource/dataTypeToMatchId.ts:4-14`.
///
/// The reference flattens every match type's `types` array into one map and
/// falls back to `SKIP`. No type keyword is claimed by two match types (the
/// `no_type_is_claimed_by_two_match_types` test), so a forward scan is
/// equivalent to the reference's last-write-wins map build.
pub fn data_type_to_match_id(keyword: &str) -> MatchTypeId {
    for m in MATCH_TYPES.iter() {
        let mut i = 0;
        while i < m.types.len() {
            if m.types[i].as_str() == keyword {
                return m.id;
            }
            i += 1;
        }
    }
    MatchTypeId::Skip
}
