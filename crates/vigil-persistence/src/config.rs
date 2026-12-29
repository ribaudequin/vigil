//! `craft-settings` adapter for the core `Config` model.

use vigil_core::Config as CoreConfig;
pub use vigil_core::config::*;

use craft::settings::{DocumentMut, MigrateError, Settings};

/// Newtype that lets `vigil-persistence` implement `craft::settings::Settings` for the core model.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct StoredConfig(pub CoreConfig);

impl Settings for StoredConfig {
    const APP_ID: &'static str = "vigil";
    const SCHEMA_VERSION: u32 = 1;

    fn migrate(from: u32, doc: &mut DocumentMut) -> Result<(), MigrateError> {
        let _ = (from, doc);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_config_default_is_valid() {
        let stored = StoredConfig::default();
        assert!(stored.0.validate().is_empty());
        assert_eq!(stored.0, vigil_core::Config::default());
    }
}
