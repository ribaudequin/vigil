//! `ui.ron` beside `config.toml`, written atomically with `craft-atomic`.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Persistent window and navigation state.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UiState {
    /// Last window width in logical pixels.
    pub window_width: f32,
    /// Last window height in logical pixels.
    pub window_height: f32,
    /// Selected screen: dashboard, detail, alerts, settings, about.
    pub screen: String,
    /// Dashboard layout: cards or table.
    pub layout: String,
    /// Selected language override: auto, en, pt-pt.
    pub language: String,
    /// Asset key opened on the Detail screen, if any.
    pub selected_asset: Option<String>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            window_width: 1440.0,
            window_height: 900.0,
            screen: "dashboard".to_owned(),
            layout: "cards".to_owned(),
            language: "auto".to_owned(),
            selected_asset: None,
        }
    }
}

impl UiState {
    /// Read state from `path`; a missing or unreadable file yields defaults.
    pub fn load(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            return Self::default();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| ron::from_str::<Self>(&text).ok())
            .map(Self::sanitize)
            .unwrap_or_default()
    }

    /// Write state atomically when a path is enabled.
    pub fn save(&self, path: Option<&Path>) -> Result<(), String> {
        let Some(path) = path else { return Ok(()) };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let clean = self.clone().sanitize();
        let text = ron::ser::to_string_pretty(&clean, ron::ser::PrettyConfig::default())
            .map_err(|e| format!("ui.ron encode: {e}"))?;
        craft::atomic::atomic_write(path, text.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn sanitize(mut self) -> Self {
        self.window_width = self.window_width.clamp(960.0, 7680.0);
        self.window_height = self.window_height.clamp(640.0, 4320.0);
        if !matches!(
            self.screen.as_str(),
            "dashboard" | "detail" | "alerts" | "settings" | "about"
        ) {
            self.screen = "dashboard".to_owned();
        }
        if !matches!(self.layout.as_str(), "cards" | "table") {
            self.layout = "cards".to_owned();
        }
        if !matches!(self.language.as_str(), "auto" | "en" | "pt-pt") {
            self.language = "auto".to_owned();
        }
        self.selected_asset = self.selected_asset.filter(|asset| !asset.trim().is_empty());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_of_missing_file_is_default() {
        assert_eq!(
            UiState::load(Some(Path::new("/definitely/not/here/ui.ron"))),
            UiState::default()
        );
        assert_eq!(UiState::load(None), UiState::default());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("vigil-ui-state-test-{}", std::process::id()));
        let path = dir.join("ui.ron");
        let state = UiState {
            window_width: 1200.0,
            window_height: 760.0,
            screen: "alerts".to_owned(),
            layout: "table".to_owned(),
            language: "pt-pt".to_owned(),
            selected_asset: Some("BTC".to_owned()),
        };
        state.save(Some(&path)).expect("save ui.ron");
        assert_eq!(UiState::load(Some(&path)), state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_ui_ron_without_selected_asset_loads_none() {
        let text = r#"(
            window_width: 1200.0,
            window_height: 760.0,
            screen: "detail",
            layout: "cards",
            language: "en",
        )"#;
        let state: UiState = ron::from_str(text).expect("old ui.ron");
        let state = state.sanitize();
        assert_eq!(state.selected_asset, None);
        assert_eq!(state.screen, "detail");
    }

    #[test]
    fn unknown_values_are_sanitized() {
        let state = UiState {
            window_width: 10.0,
            window_height: 99999.0,
            screen: "nope".to_owned(),
            layout: "grid".to_owned(),
            language: "fr".to_owned(),
            selected_asset: Some("  ".to_owned()),
        };
        let clean = state.sanitize();
        assert_eq!((clean.window_width, clean.window_height), (960.0, 4320.0));
        assert_eq!(clean.screen, "dashboard");
        assert_eq!(clean.layout, "cards");
        assert_eq!(clean.language, "auto");
        assert_eq!(clean.selected_asset, None);
    }
}
