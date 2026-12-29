//! Vigil B smooth app icon for the window, taskbar and Dock.

/// 256 px RGBA PNG from the selected B smooth set.
const ICON_256: &[u8] = include_bytes!("../../../assets/logo/chosen/app-b-smooth/icon-256.png");

/// Runtime window icon. Inside a macOS `.app` bundle the Dock uses the bundle `.icns`,
/// so the runtime icon is left empty there.
pub fn viewport_icon(exe: Option<&std::path::Path>) -> craft::egui::IconData {
    if cfg!(target_os = "macos") && exe.is_some_and(in_app_bundle) {
        return craft::egui::IconData::default();
    }
    match eframe::icon_data::from_png_bytes(ICON_256) {
        Ok(icon) => icon,
        Err(err) => {
            log::warn!("app icon: {err}");
            craft::egui::IconData::default()
        }
    }
}

fn in_app_bundle(exe: &std::path::Path) -> bool {
    let mut components = exe.components().rev();
    matches!(
        (components.next(), components.next(), components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), Some(std::path::Component::Normal(macos)), Some(std::path::Component::Normal(contents)), Some(std::path::Component::Normal(_)))
            if macos == "MacOS" && contents == "Contents"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_decodes_to_256px_rgba() {
        let icon = eframe::icon_data::from_png_bytes(ICON_256).expect("icon png");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }

    #[test]
    fn app_bundle_detection() {
        assert!(in_app_bundle(std::path::Path::new(
            "/Applications/Vigil.app/Contents/MacOS/vigil"
        )));
        assert!(!in_app_bundle(std::path::Path::new("/usr/bin/vigil")));
    }
}
