//! Path resolution with explicit isolation: flags override environment, empty disables a layer.

use std::path::PathBuf;

/// Path flags parsed by the binary (`--config-dir`, `--data-dir`, `--log-dir`, `--isolated`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliPaths {
    /// `--config-dir`; `Some("")` disables configuration persistence.
    pub config_dir: Option<PathBuf>,
    /// `--data-dir`; `Some("")` disables SQLite/UI-state persistence.
    pub data_dir: Option<PathBuf>,
    /// `--log-dir`; `Some("")` disables the file log.
    pub log_dir: Option<PathBuf>,
    /// `--isolated`: disables every layer.
    pub isolated: bool,
}

/// Resolved folders and files. `None` means that layer is disabled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// Configuration folder.
    pub config_dir: Option<PathBuf>,
    /// Data folder.
    pub data_dir: Option<PathBuf>,
    /// Log folder.
    pub log_dir: Option<PathBuf>,
    /// `config.toml` path.
    pub config_file: Option<PathBuf>,
    /// `ui.ron` path beside `config.toml`.
    pub ui_state_file: Option<PathBuf>,
    /// `vigil.db` path.
    pub db_file: Option<PathBuf>,
}

impl Paths {
    /// Resolve flags against the process environment.
    pub fn resolve(cli: &CliPaths) -> Self {
        Self::resolve_with(cli, |key| std::env::var(key).ok())
    }

    /// Resolve flags against an injected environment (used by tests).
    pub fn resolve_with(cli: &CliPaths, env: impl Fn(&str) -> Option<String>) -> Self {
        let isolated = cli.isolated || env("VIGIL_ISOLATED").as_deref() == Some("1");
        if isolated {
            return Self::disabled();
        }
        let config_dir = pick(cli.config_dir.clone(), "VIGIL_CONFIG_DIR", &env, || {
            platform_config_dir(&env)
        });
        let data_dir = pick(cli.data_dir.clone(), "VIGIL_DATA_DIR", &env, || {
            platform_data_dir(&env)
        });
        let log_dir = pick(cli.log_dir.clone(), "VIGIL_LOG_DIR", &env, || {
            config_dir.as_ref().map(|d| d.join("logs"))
        });
        Self {
            config_file: config_dir.as_ref().map(|d| d.join("config.toml")),
            ui_state_file: config_dir.as_ref().map(|d| d.join("ui.ron")),
            db_file: data_dir.as_ref().map(|d| d.join("vigil.db")),
            config_dir,
            data_dir,
            log_dir,
        }
    }

    /// All layers disabled.
    pub fn disabled() -> Self {
        Self {
            config_dir: None,
            data_dir: None,
            log_dir: None,
            config_file: None,
            ui_state_file: None,
            db_file: None,
        }
    }
}

/// `flag` wins, then the named environment variable (empty disables), then the platform default.
fn pick(
    flag: Option<PathBuf>,
    env_key: &str,
    env: &impl Fn(&str) -> Option<String>,
    platform: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(path) = flag {
        return non_empty(path);
    }
    if let Some(value) = env(env_key) {
        return non_empty(PathBuf::from(value));
    }
    platform()
}

fn non_empty(path: PathBuf) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

fn home(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("HOME").filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn platform_config_dir(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        return env("APPDATA")
            .filter(|s| !s.is_empty())
            .map(|p| PathBuf::from(p).join("vigil"));
    }
    if cfg!(target_os = "macos") {
        return home(env).map(|h| h.join("Library/Application Support/vigil"));
    }
    env("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| home(env).map(|h| h.join(".config")))
        .map(|p| p.join("vigil"))
}

fn platform_data_dir(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        return env("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .map(|p| PathBuf::from(p).join("vigil"));
    }
    if cfg!(target_os = "macos") {
        return home(env).map(|h| h.join("Library/Application Support/vigil"));
    }
    env("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| home(env).map(|h| h.join(".local/share")))
        .map(|p| p.join("vigil"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn flags_override_environment_and_empty_flag_disables() {
        let cli = CliPaths {
            config_dir: Some(PathBuf::from("/tmp/cfg")),
            data_dir: Some(PathBuf::from("")),
            log_dir: None,
            isolated: false,
        };
        let paths = Paths::resolve_with(
            &cli,
            env(&[
                ("VIGIL_CONFIG_DIR", "/env/cfg"),
                ("VIGIL_DATA_DIR", "/env/data"),
                ("VIGIL_LOG_DIR", "/tmp/log"),
            ]),
        );
        assert_eq!(paths.config_dir, Some(PathBuf::from("/tmp/cfg")));
        assert_eq!(paths.data_dir, None);
        assert_eq!(paths.db_file, None);
        assert_eq!(paths.log_dir, Some(PathBuf::from("/tmp/log")));
        assert_eq!(paths.ui_state_file, Some(PathBuf::from("/tmp/cfg/ui.ron")));
    }

    #[test]
    fn isolated_disables_every_layer_even_with_flags() {
        let cli = CliPaths {
            config_dir: Some(PathBuf::from("/tmp/cfg")),
            data_dir: Some(PathBuf::from("/tmp/data")),
            log_dir: Some(PathBuf::from("/tmp/log")),
            isolated: true,
        };
        assert_eq!(Paths::resolve_with(&cli, env(&[])), Paths::disabled());
        let cli = CliPaths::default();
        assert_eq!(
            Paths::resolve_with(
                &cli,
                env(&[("VIGIL_ISOLATED", "1"), ("VIGIL_CONFIG_DIR", "/tmp/cfg")])
            ),
            Paths::disabled()
        );
    }

    #[test]
    fn empty_environment_variable_disables_layer() {
        let paths = Paths::resolve_with(
            &CliPaths::default(),
            env(&[("VIGIL_CONFIG_DIR", ""), ("HOME", "/home/tester")]),
        );
        assert_eq!(paths.config_dir, None);
        assert_eq!(paths.log_dir, None);
        // Data still resolves from the platform default (Linux/XDG assertion; other platforms
        // read LOCALAPPDATA or HOME instead).
        if !cfg!(any(target_os = "windows", target_os = "macos")) {
            assert_eq!(
                paths.data_dir,
                Some(PathBuf::from("/home/tester/.local/share/vigil"))
            );
        }
    }

    #[test]
    fn xdg_defaults_are_used_on_linux() {
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            return;
        }
        let paths = Paths::resolve_with(
            &CliPaths::default(),
            env(&[
                ("HOME", "/home/tester"),
                ("XDG_CONFIG_HOME", "/home/tester/cfg"),
                ("XDG_DATA_HOME", "/home/tester/data"),
            ]),
        );
        assert_eq!(
            paths.config_dir,
            Some(PathBuf::from("/home/tester/cfg/vigil"))
        );
        assert_eq!(
            paths.data_dir,
            Some(PathBuf::from("/home/tester/data/vigil"))
        );
        assert_eq!(
            paths.log_dir,
            Some(PathBuf::from("/home/tester/cfg/vigil/logs"))
        );
        assert_eq!(
            paths.db_file,
            Some(PathBuf::from("/home/tester/data/vigil/vigil.db"))
        );
    }
}
