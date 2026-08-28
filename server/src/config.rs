//! Server settings, mirroring the reference extension's VS Code settings
//! (`src/core/settings.ts`): `runescript.hover.enabled` and
//! `runescript.diagnostics.enabled`, both defaulting to `true`.
//!
//! They arrive as LSP `initializationOptions` and may later be refreshed via
//! `workspace/configuration`, in either case shaped as
//! `{"hover": {"enabled": bool}, "diagnostics": {"enabled": bool}}`.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub hover_enabled: bool,
    pub diagnostics_enabled: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            hover_enabled: true,
            diagnostics_enabled: true,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawSettings {
    #[serde(default)]
    hover: Option<Toggle>,
    #[serde(default)]
    diagnostics: Option<Toggle>,
}

#[derive(Debug, Default, Deserialize)]
struct Toggle {
    #[serde(default)]
    enabled: Option<bool>,
}

impl Settings {
    /// Parse `initializationOptions`. Anything missing or malformed keeps the
    /// default (`true`), matching the reference's `get(key, true)` behaviour.
    pub fn from_value(value: Option<&Value>) -> Settings {
        let defaults = Settings::default();
        let Some(value) = value else {
            return defaults;
        };
        // Tolerate the settings being nested under a "runescript" section, as
        // a VS Code-shaped configuration object would deliver them.
        let value = value.get("runescript").unwrap_or(value);
        let raw: RawSettings = match serde_json::from_value(value.clone()) {
            Ok(raw) => raw,
            Err(_) => return defaults,
        };
        Settings {
            hover_enabled: raw
                .hover
                .and_then(|h| h.enabled)
                .unwrap_or(defaults.hover_enabled),
            diagnostics_enabled: raw
                .diagnostics
                .and_then(|d| d.enabled)
                .unwrap_or(defaults.diagnostics_enabled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_to_everything_enabled() {
        assert_eq!(
            Settings::default(),
            Settings {
                hover_enabled: true,
                diagnostics_enabled: true
            }
        );
        assert_eq!(Settings::from_value(None), Settings::default());
        assert_eq!(
            Settings::from_value(Some(&Value::Null)),
            Settings::default()
        );
        assert_eq!(Settings::from_value(Some(&json!({}))), Settings::default());
    }

    #[test]
    fn reads_both_toggles() {
        let s = Settings::from_value(Some(&json!({
            "hover": { "enabled": false },
            "diagnostics": { "enabled": false },
        })));
        assert_eq!(
            s,
            Settings {
                hover_enabled: false,
                diagnostics_enabled: false
            }
        );
    }

    #[test]
    fn partial_options_keep_defaults_for_the_rest() {
        let s = Settings::from_value(Some(&json!({ "diagnostics": { "enabled": false } })));
        assert!(s.hover_enabled);
        assert!(!s.diagnostics_enabled);
    }

    #[test]
    fn accepts_a_runescript_section_wrapper() {
        let s = Settings::from_value(Some(&json!({
            "runescript": { "hover": { "enabled": false } }
        })));
        assert!(!s.hover_enabled);
        assert!(s.diagnostics_enabled);
    }

    #[test]
    fn malformed_options_fall_back_to_defaults() {
        assert_eq!(
            Settings::from_value(Some(&json!({ "hover": "yes please" }))),
            Settings::default()
        );
        assert_eq!(
            Settings::from_value(Some(&json!("nonsense"))),
            Settings::default()
        );
    }
}
