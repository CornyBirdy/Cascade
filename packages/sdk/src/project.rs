//! A package's folder as the tool sees it: its manifest, whether it's a
//! cargo project, building it and where its exe ends up.

use std::path::{Path, PathBuf};
use std::process::Command;

use cascade_manifest::Manifest;

pub struct Project {
    pub dir: PathBuf,
    pub m: Manifest,
    /// It has a Cargo.toml: `cargo build` makes its exe.
    pub cargo: bool,
}

pub fn open(dir: &Path) -> Result<Project, String> {
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    let dir = plain(&dir);
    let text = std::fs::read_to_string(dir.join("package.json"))
        .map_err(|_| format!("There's no package.json in {}. Start one with cascade-pkg new <id>", dir.display()))?;
    let m = Manifest::parse(&text)?;
    let cargo = dir.join("Cargo.toml").is_file();
    Ok(Project { dir, m, cargo })
}

/// Windows' canonical paths start with \\?\, which some programs can't take.
pub fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p.to_path_buf(),
    }
}

/// `cargo build`, its output shown as it goes.
pub fn build(p: &Project, release: bool) -> Result<(), String> {
    if !p.cargo {
        return Ok(());
    }
    let mut cmd = Command::new("cargo");
    cmd.arg("build").current_dir(&p.dir);
    if release {
        cmd.arg("--release");
    }
    let status =
        cmd.status().map_err(|e| format!("cargo couldn't start ({e}). Is Rust installed? https://rustup.rs"))?;
    if !status.success() {
        return Err("The build failed (see above)".into());
    }
    Ok(())
}

/// Where cargo puts what it builds (a workspace's target folder may be elsewhere).
pub fn target_dir(p: &Project) -> PathBuf {
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(&p.dir)
        .output()
        .ok()
        .filter(|o| o.status.success());
    out.and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .and_then(|v| v.get("target_directory").and_then(|t| t.as_str()).map(PathBuf::from))
        .unwrap_or_else(|| p.dir.join("target"))
}

/// The exe that runs it: the built one for a cargo project, else its entry.
pub fn exe(p: &Project, release: bool) -> PathBuf {
    if !p.cargo {
        return p.dir.join(&p.m.entry);
    }
    let name = Path::new(&p.m.entry).file_name().map(PathBuf::from).unwrap_or_default();
    target_dir(p).join(if release { "release" } else { "debug" }).join(name)
}

/// The name cargo gives the package's binary (`[package] name`), read simply.
pub fn cargo_name(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(v) = line.strip_prefix("name") {
                let v = v.trim_start().strip_prefix('=')?.trim().trim_matches('"');
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cargo_names_and_paths() {
        let dir = std::env::temp_dir().join(format!("cascade-pkg-proj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\n\n[package]\nname = \"hello\"\nversion = \"1.0.0\"\n")
            .unwrap();
        assert_eq!(cargo_name(&dir).as_deref(), Some("hello"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(plain(Path::new(r"\\?\C:\a\b")), PathBuf::from(r"C:\a\b"));
        assert_eq!(plain(Path::new(r"\\?\UNC\srv\x")), PathBuf::from(r"\\?\UNC\srv\x"));
    }
}
