//! Configuration loading, path isolation, atomic window state and SQLite storage.

pub mod config;
pub mod db;
pub mod paths;
pub mod ui_state;

pub use config::{Config, StoredConfig, ValidationIssue};
pub use db::{
    BAR_RETENTION_SECONDS, HISTORY_RETENTION_SECONDS, QUOTE_RETENTION_SECONDS, Store, StoreError,
    StoredAlert,
};
pub use paths::{CliPaths, Paths};
