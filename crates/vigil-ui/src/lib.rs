//! Vigil interface crate: theme, catalogs, formatting and the five screens.

pub mod format;
pub mod i18n;
pub mod screens;
pub mod theme;

pub use i18n::Lang;
pub use screens::{DetailData, Layout, Screen, UiAction, UiState, ViewModel, show};
pub use theme::apply_theme;
