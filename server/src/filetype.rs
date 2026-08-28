//! The 30 file kinds this server understands.
//!
//! The set is exactly the 30 languages the Zed extension registers, which is
//! exactly the 30 languages the reference VS Code extension contributes
//! (`package.json` `contributes.languages`).

use std::path::Path;

/// One of the 30 recognised RuneScript project file types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileKind {
    // Script languages.
    /// `.rs2` — RuneScript.
    Rs2,
    /// `.cs2` — ClientScript.
    Cs2,
    /// `.ls2` — LobbyScript.
    Ls2,
    /// `.ss2` — ServerScript.
    Ss2,
    /// `.gs2` — GlobalScript.
    Gs2,

    // Config languages (`*config` in the reference, plus `interface`).
    /// `.obj` — Object Config.
    Obj,
    /// `.loc` — Location Config.
    Loc,
    /// `.npc` — NPC Config.
    Npc,
    /// `.dbtable` — Database Table Config.
    DbTable,
    /// `.dbrow` — Database Row Config.
    DbRow,
    /// `.param` — Param Config.
    Param,
    /// `.struct` — Struct Config.
    Struct,
    /// `.enum` — Enum Config.
    Enum,
    /// `.varp` — Var Player Config.
    Varp,
    /// `.varbit` — Var Bit Config.
    Varbit,
    /// `.varn` — Var NPC Config.
    Varn,
    /// `.vars` — Var Shared Config.
    Vars,
    /// `.inv` — Inventory Config.
    Inv,
    /// `.seq` — Sequence Config.
    Seq,
    /// `.spotanim` — Spot Animation Config.
    Spotanim,
    /// `.mesanim` — Message Animation Config.
    Mesanim,
    /// `.idk` — Identity Kit Config.
    Idk,
    /// `.hunt` — Hunt Mode Config.
    Hunt,
    /// `.flo` — Floor Config.
    Flo,
    /// `.if` — Interface.
    Interface,

    // Everything else.
    /// `.constant` — Constants.
    Constant,
    /// `.pack` — Pack File.
    Pack,
    /// `.order` — Pack Order File.
    Order,
    /// `.opt` — Image Options.
    Opt,
    /// `.jm2` — Map.
    Jm2,
}

/// Every kind, in declaration order.
pub const ALL_FILE_KINDS: [FileKind; 30] = [
    FileKind::Rs2,
    FileKind::Cs2,
    FileKind::Ls2,
    FileKind::Ss2,
    FileKind::Gs2,
    FileKind::Obj,
    FileKind::Loc,
    FileKind::Npc,
    FileKind::DbTable,
    FileKind::DbRow,
    FileKind::Param,
    FileKind::Struct,
    FileKind::Enum,
    FileKind::Varp,
    FileKind::Varbit,
    FileKind::Varn,
    FileKind::Vars,
    FileKind::Inv,
    FileKind::Seq,
    FileKind::Spotanim,
    FileKind::Mesanim,
    FileKind::Idk,
    FileKind::Hunt,
    FileKind::Flo,
    FileKind::Interface,
    FileKind::Constant,
    FileKind::Pack,
    FileKind::Order,
    FileKind::Opt,
    FileKind::Jm2,
];

impl FileKind {
    /// The file suffix (without the dot) this kind is identified by.
    ///
    /// This is also the reference extension's `fileInfo.type`, which the
    /// matcher and config-key tables key off.
    pub fn suffix(&self) -> &'static str {
        match self {
            FileKind::Rs2 => "rs2",
            FileKind::Cs2 => "cs2",
            FileKind::Ls2 => "ls2",
            FileKind::Ss2 => "ss2",
            FileKind::Gs2 => "gs2",
            FileKind::Obj => "obj",
            FileKind::Loc => "loc",
            FileKind::Npc => "npc",
            FileKind::DbTable => "dbtable",
            FileKind::DbRow => "dbrow",
            FileKind::Param => "param",
            FileKind::Struct => "struct",
            FileKind::Enum => "enum",
            FileKind::Varp => "varp",
            FileKind::Varbit => "varbit",
            FileKind::Varn => "varn",
            FileKind::Vars => "vars",
            FileKind::Inv => "inv",
            FileKind::Seq => "seq",
            FileKind::Spotanim => "spotanim",
            FileKind::Mesanim => "mesanim",
            FileKind::Idk => "idk",
            FileKind::Hunt => "hunt",
            FileKind::Flo => "flo",
            FileKind::Interface => "if",
            FileKind::Constant => "constant",
            FileKind::Pack => "pack",
            FileKind::Order => "order",
            FileKind::Opt => "opt",
            FileKind::Jm2 => "jm2",
        }
    }

    /// The LSP `languageId` the Zed extension sends for this kind (identical
    /// to the reference extension's VS Code language id).
    pub fn language_id(&self) -> &'static str {
        match self {
            FileKind::Rs2 => "runescript",
            FileKind::Cs2 => "clientscript",
            FileKind::Ls2 => "lobbyscript",
            FileKind::Ss2 => "serverscript",
            FileKind::Gs2 => "globalscript",
            FileKind::Obj => "objconfig",
            FileKind::Loc => "locconfig",
            FileKind::Npc => "npcconfig",
            FileKind::DbTable => "dbtableconfig",
            FileKind::DbRow => "dbrowconfig",
            FileKind::Param => "paramconfig",
            FileKind::Struct => "structconfig",
            FileKind::Enum => "enumconfig",
            FileKind::Varp => "varpconfig",
            FileKind::Varbit => "varbitconfig",
            FileKind::Varn => "varnconfig",
            FileKind::Vars => "varsconfig",
            FileKind::Inv => "invconfig",
            FileKind::Seq => "seqconfig",
            FileKind::Spotanim => "spotanimconfig",
            FileKind::Mesanim => "mesanimconfig",
            FileKind::Idk => "idkconfig",
            FileKind::Hunt => "huntconfig",
            FileKind::Flo => "floconfig",
            FileKind::Interface => "interface",
            FileKind::Constant => "constants",
            FileKind::Pack => "pack",
            FileKind::Order => "packorder",
            FileKind::Opt => "opt",
            FileKind::Jm2 => "jm2",
        }
    }

    /// Recognise a kind from a path's extension. Case-insensitive.
    pub fn from_path(path: &Path) -> Option<FileKind> {
        let ext = path.extension()?.to_str()?;
        FileKind::from_suffix(ext)
    }

    /// Recognise a kind from a bare suffix (no dot). Case-insensitive.
    pub fn from_suffix(suffix: &str) -> Option<FileKind> {
        let lower = suffix.to_ascii_lowercase();
        ALL_FILE_KINDS.into_iter().find(|k| k.suffix() == lower)
    }

    /// Recognise a kind from an LSP `languageId`.
    pub fn from_language_id(language_id: &str) -> Option<FileKind> {
        ALL_FILE_KINDS
            .into_iter()
            .find(|k| k.language_id() == language_id)
    }

    /// Script files written in RuneScript syntax, driven by the reference's
    /// `Engine.Runescript` matcher list (V§1.1).
    ///
    /// The reference only ever tested `fileInfo.type === 'rs2'` because it
    /// registered no providers for `.cs2`/`.ls2`/`.ss2`/`.gs2`. The Zed
    /// extension does bind this server to those languages, so they are
    /// included here: it is strictly additive (those files previously got no
    /// smart features at all) and they share RuneScript's syntax.
    pub fn is_rs2_family(&self) -> bool {
        matches!(
            self,
            FileKind::Rs2 | FileKind::Cs2 | FileKind::Ls2 | FileKind::Ss2 | FileKind::Gs2
        )
    }

    /// Config files: the reference's `language.endsWith('config') || language
    /// === 'interface'` grouping, which selects the config completion /
    /// signature-help / color providers.
    pub fn is_config_family(&self) -> bool {
        matches!(
            self,
            FileKind::Obj
                | FileKind::Loc
                | FileKind::Npc
                | FileKind::DbTable
                | FileKind::DbRow
                | FileKind::Param
                | FileKind::Struct
                | FileKind::Enum
                | FileKind::Varp
                | FileKind::Varbit
                | FileKind::Varn
                | FileKind::Vars
                | FileKind::Inv
                | FileKind::Seq
                | FileKind::Spotanim
                | FileKind::Mesanim
                | FileKind::Idk
                | FileKind::Hunt
                | FileKind::Flo
                | FileKind::Interface
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;

    #[test]
    fn thirty_kinds_with_unique_suffixes_and_language_ids() {
        assert_eq!(ALL_FILE_KINDS.len(), 30);
        let suffixes: HashSet<_> = ALL_FILE_KINDS.iter().map(|k| k.suffix()).collect();
        assert_eq!(suffixes.len(), 30);
        let ids: HashSet<_> = ALL_FILE_KINDS.iter().map(|k| k.language_id()).collect();
        assert_eq!(ids.len(), 30);
    }

    #[test]
    fn round_trips_through_suffix_and_language_id() {
        for kind in ALL_FILE_KINDS {
            assert_eq!(FileKind::from_suffix(kind.suffix()), Some(kind));
            assert_eq!(FileKind::from_language_id(kind.language_id()), Some(kind));
        }
    }

    #[test]
    fn from_path_handles_case_and_unknowns() {
        assert_eq!(
            FileKind::from_path(&PathBuf::from("/w/src/engine.rs2")),
            Some(FileKind::Rs2)
        );
        assert_eq!(
            FileKind::from_path(&PathBuf::from("/w/Woodcutting.RS2")),
            Some(FileKind::Rs2)
        );
        assert_eq!(
            FileKind::from_path(&PathBuf::from("/w/pack/obj.pack")),
            Some(FileKind::Pack)
        );
        assert_eq!(
            FileKind::from_path(&PathBuf::from("/w/inter/bank.if")),
            Some(FileKind::Interface)
        );
        assert_eq!(FileKind::from_path(&PathBuf::from("/w/readme.md")), None);
        assert_eq!(FileKind::from_path(&PathBuf::from("/w/noext")), None);
    }

    #[test]
    fn families_partition_as_expected() {
        assert!(FileKind::Rs2.is_rs2_family());
        assert!(FileKind::Cs2.is_rs2_family());
        assert!(!FileKind::Rs2.is_config_family());

        assert!(FileKind::Obj.is_config_family());
        assert!(FileKind::Interface.is_config_family());
        assert!(!FileKind::Obj.is_rs2_family());

        // Neither family.
        for kind in [
            FileKind::Constant,
            FileKind::Pack,
            FileKind::Order,
            FileKind::Opt,
            FileKind::Jm2,
        ] {
            assert!(!kind.is_rs2_family(), "{kind:?}");
            assert!(!kind.is_config_family(), "{kind:?}");
        }

        assert_eq!(
            ALL_FILE_KINDS.iter().filter(|k| k.is_rs2_family()).count(),
            5
        );
        assert_eq!(
            ALL_FILE_KINDS
                .iter()
                .filter(|k| k.is_config_family())
                .count(),
            20
        );
        // The two families are disjoint.
        assert!(!ALL_FILE_KINDS
            .iter()
            .any(|k| k.is_rs2_family() && k.is_config_family()));
    }
}
