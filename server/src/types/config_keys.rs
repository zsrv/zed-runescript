//! Config key → parameter type tables — `src/resource/configKeys.ts`.
//!
//! Two tables: exact-name keys that apply in every config file type, and
//! regex keys that apply only in the file types they were registered for.
//! `getConfigData` (`configKeys.ts:71-73`) consults them in that order, so a
//! static key always beats a regex that would also have matched.

use std::sync::OnceLock;

use super::MatchTypeId;
use crate::filetype::FileKind;

/// `ConfigVarArgSrc` — `src/resource/configKeys.ts:8-11`.
///
/// Where the matcher finds the identifier whose signature supplies the
/// variadic parameter types.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum IdenSrc {
    /// The name of the config block the key is in (`[my_enum]`).
    BlockName,
    /// The key's own first parameter (`param=weight,5` → `weight`).
    FirstParam,
}

/// The `varArgs` block of a config key — `src/types.ts:313-320`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct VarArgs {
    /// The parameter index the variadic run starts at.
    pub start_index: u32,
    /// Where to find the identifier that types the variadic run.
    pub iden_src: IdenSrc,
    /// The match type of that identifier.
    pub iden_type: MatchTypeId,
}

/// `ConfigKeyData` — `src/types.ts:307-321`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ConfigKeyData {
    /// The type keyword of each fixed parameter, in order. These are resolved
    /// through [`super::data_type_to_match_id`], and are not all real types:
    /// `frame` (`configKeys.ts:57`) deliberately resolves to `SKIP`.
    pub params: &'static [&'static str],
    /// Present when the key takes a variadic tail.
    pub var_args: Option<VarArgs>,
    /// Values that are never treated as parameters for this key.
    pub ignore_values: &'static [&'static str],
}

const NO_VARARGS: ConfigKeyData = ConfigKeyData {
    params: &[],
    var_args: None,
    ignore_values: &[],
};

/// Static config keys — `configKeys.ts:26-49`. Matched by exact name, in every
/// file type: the reference indexes this record before it ever looks at the
/// file type.
static STATIC_CONFIG_KEYS: [(&str, ConfigKeyData); 20] = [
    (
        "walkanim",
        ConfigKeyData {
            params: &["seq", "seq", "seq", "seq"],
            ..NO_VARARGS
        },
    ),
    (
        "multivar",
        ConfigKeyData {
            params: &["var"],
            ..NO_VARARGS
        },
    ),
    (
        "multiloc",
        ConfigKeyData {
            params: &["int", "loc"],
            ..NO_VARARGS
        },
    ),
    (
        "multinpc",
        ConfigKeyData {
            params: &["int", "npc"],
            ..NO_VARARGS
        },
    ),
    (
        "basevar",
        ConfigKeyData {
            params: &["var"],
            ..NO_VARARGS
        },
    ),
    (
        "certlink",
        ConfigKeyData {
            params: &["obj"],
            ..NO_VARARGS
        },
    ),
    (
        "certtemplate",
        ConfigKeyData {
            params: &["obj"],
            ..NO_VARARGS
        },
    ),
    (
        "category",
        ConfigKeyData {
            params: &["category"],
            ..NO_VARARGS
        },
    ),
    (
        "huntmode",
        ConfigKeyData {
            params: &["hunt"],
            ..NO_VARARGS
        },
    ),
    (
        "table",
        ConfigKeyData {
            params: &["dbtable"],
            ..NO_VARARGS
        },
    ),
    (
        "check_category",
        ConfigKeyData {
            params: &["category"],
            ..NO_VARARGS
        },
    ),
    (
        "check_inv",
        ConfigKeyData {
            params: &["inv", "namedobj"],
            ..NO_VARARGS
        },
    ),
    (
        "check_npc",
        ConfigKeyData {
            params: &["npc"],
            ..NO_VARARGS
        },
    ),
    (
        "check_obj",
        ConfigKeyData {
            params: &["obj"],
            ..NO_VARARGS
        },
    ),
    (
        "check_loc",
        ConfigKeyData {
            params: &["loc"],
            ..NO_VARARGS
        },
    ),
    (
        "check_invparam",
        ConfigKeyData {
            params: &["inv", "param"],
            ..NO_VARARGS
        },
    ),
    (
        "extracheck_var",
        ConfigKeyData {
            params: &["var"],
            ..NO_VARARGS
        },
    ),
    // configKeys.ts:46 — `param=<param name>,<value…>`; the value types come
    // from the named param's own `type=`.
    (
        "param",
        ConfigKeyData {
            params: &["param"],
            var_args: Some(VarArgs {
                start_index: 1,
                iden_src: IdenSrc::FirstParam,
                iden_type: MatchTypeId::Param,
            }),
            ignore_values: &[],
        },
    ),
    // configKeys.ts:47 — `val=<in>,<out>` inside `[my_enum]`; both sides are
    // typed by the enum's own inputtype/outputtype.
    (
        "val",
        ConfigKeyData {
            params: &[],
            var_args: Some(VarArgs {
                start_index: 0,
                iden_src: IdenSrc::BlockName,
                iden_type: MatchTypeId::Enum,
            }),
            ignore_values: &[],
        },
    ),
    // configKeys.ts:48 — `data=<table>:<column>,<value…>`.
    (
        "data",
        ConfigKeyData {
            params: &["dbcolumn"],
            var_args: Some(VarArgs {
                start_index: 1,
                iden_src: IdenSrc::FirstParam,
                iden_type: MatchTypeId::Dbcolumn,
            }),
            ignore_values: &[],
        },
    ),
];

/// One regex config key — `configKeys.ts:54-63`.
struct RegexConfigKey {
    /// The pattern, in JavaScript source form. `(?-u)` restores JavaScript's
    /// ASCII-only `\w` and `\d`; like `RegExp.test`, matching is unanchored
    /// unless the pattern says otherwise.
    pattern: &'static str,
    file_types: &'static [&'static str],
    data: ConfigKeyData,
}

/// The regex keys, in reference declaration order. `checkRegexConfigKeys`
/// (`configKeys.ts:101-105`) returns the first hit, and `groupByFileType`
/// (`:111-123`) preserves this order within each file type, so declaration
/// order *is* precedence: the model regex is tried before the anim regex.
static REGEX_CONFIG_KEYS: [RegexConfigKey; 8] = [
    RegexConfigKey {
        pattern: r"(?-u)stock\d+",
        file_types: &["inv"],
        data: ConfigKeyData {
            params: &["obj", "int", "int"],
            ..NO_VARARGS
        },
    },
    RegexConfigKey {
        pattern: r"(?-u)count\d+",
        file_types: &["obj"],
        data: ConfigKeyData {
            params: &["obj", "int"],
            ..NO_VARARGS
        },
    },
    RegexConfigKey {
        // `frame` is not a Type keyword, so these values resolve to SKIP.
        pattern: r"(?-u)frame\d+",
        file_types: &["seq"],
        data: ConfigKeyData {
            params: &["frame"],
            ..NO_VARARGS
        },
    },
    RegexConfigKey {
        pattern: r"(?-u)^len\d+$",
        file_types: &["mesanim"],
        data: ConfigKeyData {
            params: &["seq"],
            ..NO_VARARGS
        },
    },
    RegexConfigKey {
        pattern: r"^(layer|overlayer)$",
        file_types: &["if"],
        data: ConfigKeyData {
            params: &["component"],
            ..NO_VARARGS
        },
    },
    RegexConfigKey {
        pattern: r"(?-u)(model|head|womanwear|manwear|womanhead|manhead|activemodel)\d*",
        file_types: &["npc", "loc", "obj", "spotanim", "if", "idk"],
        data: ConfigKeyData {
            params: &["ob2"],
            ..NO_VARARGS
        },
    },
    RegexConfigKey {
        pattern: r"(?-u)\w*anim\w*",
        file_types: &["loc", "npc", "if", "spotanim"],
        data: ConfigKeyData {
            params: &["seq"],
            ..NO_VARARGS
        },
    },
    RegexConfigKey {
        pattern: r"replaceheldleft|replaceheldright",
        file_types: &["seq"],
        data: ConfigKeyData {
            params: &["obj"],
            var_args: None,
            ignore_values: &["hide"],
        },
    },
];

/// The compiled patterns, parallel to [`REGEX_CONFIG_KEYS`]. A `OnceLock` only
/// because `regex::Regex` cannot be built in a const; the table itself is
/// static.
fn compiled() -> &'static [regex::Regex] {
    static COMPILED: OnceLock<Vec<regex::Regex>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        REGEX_CONFIG_KEYS
            .iter()
            .map(|k| regex::Regex::new(k.pattern).expect("config key regex is valid"))
            .collect()
    })
}

/// `getConfigData` — `configKeys.ts:71-73`.
///
/// The static table is file-type independent and is consulted first; only then
/// are the regexes registered for `file_kind` tried, in declaration order.
pub fn config_key_data(key: &str, file_kind: FileKind) -> Option<&'static ConfigKeyData> {
    if let Some((_, data)) = STATIC_CONFIG_KEYS.iter().find(|(name, _)| *name == key) {
        return Some(data);
    }
    let file_type = file_kind.suffix();
    let regexes = compiled();
    REGEX_CONFIG_KEYS
        .iter()
        .zip(regexes)
        .find(|(entry, re)| entry.file_types.contains(&file_type) && re.is_match(key))
        .map(|(entry, _)| &entry.data)
}
