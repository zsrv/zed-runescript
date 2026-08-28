//! The RuneScript type system and the static lookup tables built on it.
//!
//! Transliterated from the reference extension:
//!
//! * [`Type`] — `src/enum/type.ts`
//! * [`match_types`] — `src/matching/matchType.ts`, `src/resource/dataTypeToMatchId.ts`
//! * [`config_keys`] — `src/resource/configKeys.ts`
//! * [`triggers`] — `src/resource/triggers.ts`
//!
//! Everything here is data: `const`/`static` tables with no runtime
//! initialisation, except the compiled regex list in [`config_keys`] (a
//! `OnceLock`, because `regex::Regex` cannot be built in a const).

pub mod config_keys;
pub mod match_types;
pub mod triggers;

pub use config_keys::{config_key_data, ConfigKeyData, IdenSrc, VarArgs};
pub use match_types::{
    all_match_types, data_type_to_match_id, match_type, HoverConfig, HoverItem, MatchType,
    MatchTypeId, PostProcessor,
};
pub use triggers::{all_trigger_names, trigger, TriggerInfo};

/// A RuneScript type keyword — `src/enum/type.ts:1-50`.
///
/// The reference's enum values are the keywords as they appear in source
/// (`npc_mode`, `player_uid`, …); [`Type::as_str`] returns exactly those.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Type {
    Int,
    String,
    Boolean,
    Seq,
    Hunt,
    Flo,
    Locshape,
    Component,
    Idk,
    Midi,
    NpcMode,
    Namedobj,
    Synth,
    Stat,
    NpcStat,
    Fontmetrics,
    Enum,
    Loc,
    Model,
    Npc,
    Obj,
    PlayerUid,
    Spotanim,
    NpcUid,
    Inv,
    Category,
    Struct,
    Dbrow,
    Interface,
    Dbtable,
    Coord,
    Mesanim,
    Param,
    Queue,
    Weakqueue,
    Timer,
    Softtimer,
    Var,
    Walktrigger,
    Idkit,
    Ob2,
    Char,
    Dbcolumn,
    Proc,
    Label,
    None,
    Unknown,
    Null,
}

/// Every [`Type`], in `src/enum/type.ts` declaration order.
pub const ALL_TYPES: [Type; 48] = [
    Type::Int,
    Type::String,
    Type::Boolean,
    Type::Seq,
    Type::Hunt,
    Type::Flo,
    Type::Locshape,
    Type::Component,
    Type::Idk,
    Type::Midi,
    Type::NpcMode,
    Type::Namedobj,
    Type::Synth,
    Type::Stat,
    Type::NpcStat,
    Type::Fontmetrics,
    Type::Enum,
    Type::Loc,
    Type::Model,
    Type::Npc,
    Type::Obj,
    Type::PlayerUid,
    Type::Spotanim,
    Type::NpcUid,
    Type::Inv,
    Type::Category,
    Type::Struct,
    Type::Dbrow,
    Type::Interface,
    Type::Dbtable,
    Type::Coord,
    Type::Mesanim,
    Type::Param,
    Type::Queue,
    Type::Weakqueue,
    Type::Timer,
    Type::Softtimer,
    Type::Var,
    Type::Walktrigger,
    Type::Idkit,
    Type::Ob2,
    Type::Char,
    Type::Dbcolumn,
    Type::Proc,
    Type::Label,
    Type::None,
    Type::Unknown,
    Type::Null,
];

impl Type {
    /// The source keyword for this type — the reference enum's *value*.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Type::Int => "int",
            Type::String => "string",
            Type::Boolean => "boolean",
            Type::Seq => "seq",
            Type::Hunt => "hunt",
            Type::Flo => "flo",
            Type::Locshape => "locshape",
            Type::Component => "component",
            Type::Idk => "idk",
            Type::Midi => "midi",
            Type::NpcMode => "npc_mode",
            Type::Namedobj => "namedobj",
            Type::Synth => "synth",
            Type::Stat => "stat",
            Type::NpcStat => "npc_stat",
            Type::Fontmetrics => "fontmetrics",
            Type::Enum => "enum",
            Type::Loc => "loc",
            Type::Model => "model",
            Type::Npc => "npc",
            Type::Obj => "obj",
            Type::PlayerUid => "player_uid",
            Type::Spotanim => "spotanim",
            Type::NpcUid => "npc_uid",
            Type::Inv => "inv",
            Type::Category => "category",
            Type::Struct => "struct",
            Type::Dbrow => "dbrow",
            Type::Interface => "interface",
            Type::Dbtable => "dbtable",
            Type::Coord => "coord",
            Type::Mesanim => "mesanim",
            Type::Param => "param",
            Type::Queue => "queue",
            Type::Weakqueue => "weakqueue",
            Type::Timer => "timer",
            Type::Softtimer => "softtimer",
            Type::Var => "var",
            Type::Walktrigger => "walktrigger",
            Type::Idkit => "idkit",
            Type::Ob2 => "ob2",
            Type::Char => "char",
            Type::Dbcolumn => "dbcolumn",
            Type::Proc => "proc",
            Type::Label => "label",
            Type::None => "none",
            Type::Unknown => "unknown",
            Type::Null => "null",
        }
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `isTypeKeyword` — `src/enum/type.ts:52-56`.
///
/// The reference builds a `Set` of the enum values; this is the same
/// membership test, and is case sensitive exactly as `Set.has` is.
pub fn is_type_keyword(value: &str) -> bool {
    type_from_str(value).is_some()
}

/// The [`Type`] a keyword names, if it names one.
pub fn type_from_str(value: &str) -> Option<Type> {
    // A linear scan over 48 short strings; the first byte discriminates most
    // of them, so this is cheaper than hashing and needs no runtime init.
    ALL_TYPES.into_iter().find(|t| t.as_str() == value)
}

#[cfg(test)]
mod tests;
