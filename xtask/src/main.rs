//! Vigil repository tasks. Kept to the five commands named in `PLAN.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        eprintln!("usage: cargo xtask <ci|layers|pins|i18n|tag-check>");
        return ExitCode::from(2);
    };
    let root = workspace_root();
    let result = match command {
        "ci" => ci(&root),
        "layers" => layers(&root),
        "pins" => pins(&root),
        "i18n" => i18n(&root),
        "tag-check" => tag_check(&root, &args[1..]),
        other => Err(format!("unknown xtask command: {other}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("xtask {command}: {err}");
            ExitCode::FAILURE
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn run(root: &Path, program: &str, args: &[&str]) -> Result<(), String> {
    println!("+ {program} {}", args.join(" "));
    let status = Command::new(program)
        .current_dir(root)
        .args(args)
        .status()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} {} failed with {status}", args.join(" ")))
    }
}

fn ci(root: &Path) -> Result<(), String> {
    let cargo = cargo();
    run(root, &cargo, &["fmt", "--all", "--", "--check"])?;
    run(
        root,
        &cargo,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    run(root, &cargo, &["test", "--workspace", "--locked"])?;
    layers(root)?;
    pins(root)?;
    i18n(root)?;
    tag_check(root, &[])?;
    Ok(())
}

#[derive(Debug)]
struct Package {
    name: String,
    version: String,
    dependencies: Vec<String>,
}

fn metadata(root: &Path) -> Result<Vec<Package>, String> {
    let output = Command::new(cargo())
        .current_dir(root)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|e| format!("could not run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let doc: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("metadata json: {e}"))?;
    let mut packages = Vec::new();
    for pkg in doc
        .get("packages")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
    {
        let name = pkg
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let version = pkg
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let mut dependencies = BTreeSet::new();
        for dep in pkg
            .get("dependencies")
            .and_then(|d| d.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(dep_name) = dep.get("name").and_then(|v| v.as_str()) {
                dependencies.insert(dep_name.to_owned());
            }
        }
        packages.push(Package {
            name,
            version,
            dependencies: dependencies.into_iter().collect(),
        });
    }
    Ok(packages)
}

fn layers(root: &Path) -> Result<(), String> {
    let packages = metadata(root)?;
    let mut problems = Vec::new();
    let workspace: BTreeSet<&str> = packages.iter().map(|p| p.name.as_str()).collect();
    for pkg in &packages {
        let Some(layer) = layer_of(&pkg.name) else {
            continue;
        };
        let deps: BTreeSet<&str> = pkg.dependencies.iter().map(String::as_str).collect();
        let has = |name: &str| deps.contains(name);
        // No crate below the UI/app layer may pull egui, eframe, winit or the craft UI facade.
        if layer <= 2 {
            for forbidden in ["egui", "eframe", "winit", "craft-ui", "craft-ui-shell"] {
                if has(forbidden) {
                    problems.push(format!("{} (L{layer}) depends on {forbidden}", pkg.name));
                }
            }
        }
        // Workspace dependencies may only point down, except the build tool.
        for dep in &pkg.dependencies {
            if !workspace.contains(dep.as_str()) || dep == "xtask" {
                continue;
            }
            if let Some(dep_layer) = layer_of(dep)
                && dep_layer > layer
            {
                problems.push(format!(
                    "{} (L{layer}) depends upward on {dep} (L{dep_layer})",
                    pkg.name
                ));
            }
        }
        if pkg.name == "vigil-core"
            && pkg
                .dependencies
                .iter()
                .any(|d| workspace.contains(d.as_str()) && d != "xtask")
        {
            problems.push("vigil-core (L0) must not depend on workspace crates".to_owned());
        }
        // External crates each layer must not pull in directly.
        let forbidden: &[&str] = match pkg.name.as_str() {
            "vigil-core" => &["chrono", "ureq", "rusqlite", "craft", "serde_json", "tokio"],
            "vigil-providers" => &["rusqlite", "craft", "craft-settings"],
            "vigil-ui" => &[
                "rusqlite",
                "ureq",
                "ron",
                "toml",
                "chrono",
                "serde_json",
                "craft-settings",
                "craft-atomic",
            ],
            _ => &[],
        };
        for name in forbidden {
            if has(name) {
                problems.push(format!(
                    "{} (L{layer}) must not depend directly on {name}",
                    pkg.name
                ));
            }
        }
        if pkg.name == "vigil-ui" && !has("craft") {
            problems.push("vigil-ui (L3) must render through craft".to_owned());
        }
    }
    if problems.is_empty() {
        println!("layers: ok ({} workspace packages)", packages.len());
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

fn layer_of(name: &str) -> Option<u8> {
    match name {
        "vigil-core" => Some(0),
        "vigil-persistence" | "vigil-providers" => Some(1),
        "vigil-service" => Some(2),
        "vigil-ui" => Some(3),
        "vigil" | "vigil-backtest" => Some(4),
        _ => None,
    }
}

fn pins(root: &Path) -> Result<(), String> {
    let lock_path = root.join("Cargo.lock");
    let lock =
        std::fs::read_to_string(&lock_path).map_err(|e| format!("{}: {e}", lock_path.display()))?;
    craft::egui_fork::check_lockfile(&lock)?;
    // Reject duplicate egui-family/winit packages.
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for line in lock.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("name = \"")
            && let Some(name) = rest.strip_suffix('"')
            && (name == "winit" || craft::egui_fork::PACKAGES.contains(&name))
        {
            *counts.entry(name.to_owned()).or_default() += 1;
        }
    }
    let duplicates: Vec<String> = counts
        .iter()
        .filter(|(_, count)| **count > 1)
        .map(|(name, count)| format!("{name} x{count}"))
        .collect();
    if !duplicates.is_empty() {
        return Err(format!(
            "duplicate egui/winit packages in Cargo.lock: {}",
            duplicates.join(", ")
        ));
    }
    println!(
        "pins: ok (craft pin 957bfd9, egui fork {}, winit fork {})",
        craft::egui_fork::REV,
        craft::egui_fork::WINIT_REV
    );
    Ok(())
}

fn i18n(root: &Path) -> Result<(), String> {
    let path = root.join("locales/pt-pt/vigil.tsv");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut sources = BTreeSet::new();
    let mut rows = 0usize;
    for (index, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let columns: Vec<&str> = line.split('\t').collect();
        if columns.len() != 3 {
            return Err(format!(
                "{}: line {}: expected 3 tab-separated columns",
                path.display(),
                index + 1
            ));
        }
        let (context, source, translation) = (columns[0], columns[1], columns[2]);
        if source.is_empty() || translation.is_empty() {
            return Err(format!(
                "{}: line {}: empty source or translation",
                path.display(),
                index + 1
            ));
        }
        if line
            .chars()
            .any(|c| c != '\t' && (c.is_control() || c == '\u{feff}'))
        {
            return Err(format!(
                "{}: line {}: control character",
                path.display(),
                index + 1
            ));
        }
        if context.is_empty() && !sources.insert(source.to_owned()) {
            return Err(format!(
                "{}: line {}: duplicate source {source:?}",
                path.display(),
                index + 1
            ));
        }
        rows += 1;
    }
    if rows < 40 {
        return Err(format!("{}: too few rows ({rows})", path.display()));
    }
    // Every literal tr(lang, "...") in the UI crate must have a PT-PT row.
    let screens = root.join("crates/vigil-ui/src/screens.rs");
    let source_text =
        std::fs::read_to_string(&screens).map_err(|e| format!("{}: {e}", screens.display()))?;
    let mut missing = BTreeSet::new();
    let mut rest = source_text.as_str();
    while let Some(pos) = rest.find("tr(lang, \"") {
        rest = &rest[pos + "tr(lang, \"".len()..];
        if let Some(end) = rest.find('"') {
            let key = &rest[..end];
            if !key.is_empty() && !sources.contains(key) {
                missing.insert(key.to_owned());
            }
            rest = &rest[end..];
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "missing PT-PT catalog rows for: {}",
            missing.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    println!("i18n: ok ({rows} PT-PT rows)");
    Ok(())
}

fn tag_check(root: &Path, args: &[String]) -> Result<(), String> {
    let workspace_version = workspace_version(root)?;
    for pkg in metadata(root)? {
        if pkg.name.starts_with("vigil") && pkg.version != workspace_version {
            return Err(format!(
                "package {} has version {}, workspace has {workspace_version}",
                pkg.name, pkg.version
            ));
        }
    }
    let mut tag = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--tag" {
            tag = iter.next().cloned();
        } else if let Some(value) = arg.strip_prefix("--tag=") {
            tag = Some(value.to_owned());
        }
    }
    let env_tag = std::env::var("GITHUB_REF_NAME")
        .ok()
        .filter(|t| t.starts_with('v'));
    if let Some(tag) = tag.or(env_tag) {
        let expected = format!("v{workspace_version}");
        if tag != expected {
            return Err(format!(
                "tag {tag} does not match workspace version {workspace_version} (expected {expected})"
            ));
        }
        println!("tag-check: ok (tag {tag} matches {workspace_version})");
    } else {
        println!("tag-check: ok (workspace version {workspace_version}; no release tag)");
    }
    Ok(())
}

fn workspace_version(root: &Path) -> Result<String, String> {
    let manifest =
        std::fs::read_to_string(root.join("Cargo.toml")).map_err(|e| format!("Cargo.toml: {e}"))?;
    let mut in_workspace_package = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_workspace_package = trimmed == "[workspace.package]";
            continue;
        }
        if in_workspace_package
            && let Some(rest) = trimmed.strip_prefix("version")
            && let Some(value) = rest.split('=').nth(1)
        {
            return Ok(value.trim().trim_matches('"').to_owned());
        }
    }
    Err("version not found under [workspace.package]".to_owned())
}
