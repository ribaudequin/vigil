//! Vigil interface crate: theme, catalogs, formatting and the five screens.

pub mod format;
pub mod i18n;
mod logos;
pub mod screens;
pub mod theme;

pub use i18n::Lang;
pub use screens::{AssetSummary, DetailData, Layout, Screen, UiAction, UiState, ViewModel, show};
pub use theme::apply_theme;
