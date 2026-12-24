//! Installing, updating and removing packages. A package comes as a zip:
//! from a GitHub release (its latest release's zip asset) or a file on the
//! PC. It's unpacked into `packages\.incoming` with Windows' own tar.exe
//! (which won't write outside the folder it's given), checked, and only then
//! swapped in for the copy there was, which is stopped first. Slow: call
//! these off a window's thread.
//!
//! Room for later: a store would be a list of packages and their `Source`;
//! signing would check a hash from that list before `swap`; auto-update
//! would run `update` on a timer.

use std::path::{Path, PathBuf};

use super::{dir, Manifest, Package, Source};

/// `msg::PACKAGES`' wParam asking Cascade to stop what it runs from packages.
pub const LET_GO: usize = 1;
/// `msg::PACKAGES`' wParam saying a package's options changed (its settings window).
pub const OPTIONS: usize = 2;

/// What a link the user pasted points at.
#[derive(Debug, PartialEq)]
pub enum Link {
    /// A repo ("owner/repo"): its latest release.
    Repo(String),
    /// A zip to download as it is.
    Zip(String),
}

/// Reads "owner/repo", "github.com/owner/repo", a repo or release page's
/// address, or a direct link to a zip.
pub fn parse_link(text: &str) -> Option<Link> {
    let t = text.trim().trim_matches(['"', '\'', '<', '>']);
    if t.is_empty() {
        return None;
    }
    if t.to_lowercase().ends_with(".zip") && t.starts_with("https://") {
        return Some(Link::Zip(t.to_string()));
    }
    let rest = t
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("www.")
        .trim_start_matches("github.com/");
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let (owner, repo) = (parts.next()?, parts.next()?.trim_end_matches(".git"));
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (ok(owner) && ok(repo) && !rest.contains(' ')).then(|| Link::Repo(format!("{owner}/{repo}")))
}

/// A repo's latest release: its tag, and the download link of the zip
/// named `asset` (or, with none named, the first zip).
pub fn latest(repo: &str, asset: &str) -> Result<(String, String), String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let r = crate::http::get(&url, &[("Accept", "application/vnd.github+json")], true).ok_or("No connection")?;
    match r.status {
        200 => {}
        404 => return Err(format!("{repo} has no releases (or it's private)")),
        s => return Err(format!("GitHub said {s}")),
    }
    let v: serde_json::Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or("").to_string();
    let zip = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["name"].as_str()?, a["browser_download_url"].as_str()?)))
        .find(
            |(n, _)| if asset.is_empty() { n.to_lowercase().ends_with(".zip") } else { n.eq_ignore_ascii_case(asset) },
        )
        .map(|(_, u)| u.to_string())
        .ok_or_else(|| match asset {
            "" => format!("{repo}'s latest release has no zip in it"),
            a => format!("{repo}'s latest release has no {a}"),
        })?;
    Ok((tag, zip))
}

/// A newer version for `p`, if its source has one: (the release's tag).
pub fn check(p: &Package) -> Result<Option<String>, String> {
    let Some(Source { github, asset }) = p.m.source.clone().filter(|s| !s.github.is_empty()) else {
        return Ok(None);
    };
    let (tag, _) = latest(&github, &asset)?;
    Ok(super::newer(&tag, &p.m.version).then_some(tag))
}

fn incoming() -> PathBuf {
    dir().join(".incoming")
}

/// Installs from a link (see `parse_link`), calling `progress(done, total)`.
pub fn from_link(text: &str, progress: &dyn Fn(u64, u64)) -> Result<Manifest, String> {
    let url = match parse_link(text).ok_or("That isn't a GitHub repo or a link to a zip")? {
        Link::Zip(u) => u,
        Link::Repo(repo) => latest(&repo, "")?.1,
    };
    download_and_install(&url, progress)
}

/// Installs package `id` from Cascade's own list (see `catalog`).
pub fn from_catalog(id: &str, progress: &dyn Fn(u64, u64)) -> Result<Manifest, String> {
    let m = download_and_install(&super::catalog::url(id), progress)?;
    if m.id != id {
        return Err(format!("The download was a different package ({})", m.id));
    }
    Ok(m)
}

/// Updates `p` from its source.
pub fn update(p: &Package, progress: &dyn Fn(u64, u64)) -> Result<Manifest, String> {
    // One of Cascade's own: from beside this build.
    if p.m.source.as_ref().is_none_or(|s| s.github.is_empty()) && super::catalog::get(&p.m.id).is_some() {
        return from_catalog(&p.m.id, progress);
    }
    let s = p.m.source.clone().filter(|s| !s.github.is_empty()).ok_or("It doesn't say where updates come from")?;
    let (_, url) = latest(&s.github, &s.asset)?;
    let m = download_and_install(&url, progress)?;
    if m.id != p.m.id {
        return Err(format!("The update was a different package ({})", m.id));
    }
    Ok(m)
}

fn download_and_install(url: &str, progress: &dyn Fn(u64, u64)) -> Result<Manifest, String> {
    let _ = std::fs::create_dir_all(incoming());
    let zip = incoming().join(format!("download-{}.zip", std::process::id()));
    let r = crate::http::download(url, &zip, progress).and_then(|_| from_zip(&zip));
    let _ = std::fs::remove_file(&zip);
    r
}

/// Installs the package in a zip on the PC.
pub fn from_zip(zip: &Path) -> Result<Manifest, String> {
    let work = incoming().join(format!("unpack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let r = (|| {
        crate::tools::fetch::tar(&["-x".as_ref(), "-f".as_ref(), zip.as_os_str(), "-C".as_ref(), work.as_os_str()])
            .map_err(|e| format!("The zip couldn't be unpacked ({e})"))?;
        // package.json at the top, or in the one folder that's there.
        let root = if work.join("package.json").is_file() {
            work.clone()
        } else {
            let dirs: Vec<PathBuf> = std::fs::read_dir(&work)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            match dirs.as_slice() {
                [one] if one.join("package.json").is_file() => one.clone(),
                _ => return Err("There's no package.json in it, so it isn't a Cascade package".to_string()),
            }
        };
        let text = std::fs::read_to_string(root.join("package.json")).map_err(|e| e.to_string())?;
        let m = Manifest::parse(&text)?;
        let build = crate::update::current();
        if build != 0 && m.min_cascade > build {
            return Err(format!("{} needs Cascade build {} or later (this is {build})", m.name, m.min_cascade));
        }
        if !root.join(&m.entry).is_file() {
            return Err(format!("{} isn't in the package", m.entry));
        }
        swap(&root, &m.id)?;
        Ok(m)
    })();
    let _ = std::fs::remove_dir_all(&work);
    r
}

/// Puts the unpacked `from` in place of package `id`: the copy there is
/// stopped and kept aside until the new one is in, then deleted.
fn swap(from: &Path, id: &str) -> Result<(), String> {
    let to = dir().join(id);
    let old = dir().join(format!(".old-{id}"));
    let _ = std::fs::remove_dir_all(&old);
    if to.exists() {
        stop_in(&to);
        std::fs::rename(&to, &old).map_err(|e| format!("The installed copy is in use ({e})"))?;
    }
    if let Err(e) = std::fs::rename(from, &to) {
        if old.exists() {
            let _ = std::fs::rename(&old, &to);
        }
        return Err(format!("It couldn't be moved into place ({e})"));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Removes an installed package: stops it, deletes its folder and forgets its switch.
pub fn remove(p: &Package) -> Result<(), String> {
    let Some(d) = &p.dir else { return Err("It's part of Cascade: it can only be turned off".into()) };
    stop_in(d);
    let gone = dir().join(format!(".old-{}", p.m.id));
    let _ = std::fs::remove_dir_all(&gone);
    std::fs::rename(d, &gone).map_err(|e| format!("It's in use ({e})"))?;
    let _ = std::fs::remove_dir_all(&gone);
    let mut s = super::State::load();
    s.off.retain(|o| *o != p.m.id);
    s.save();
    // Its sign-ins and settings go with it.
    super::options::forget(&p.m.id);
    Ok(())
}

/// Ends every process running from `pkg`'s folder: Cascade is asked first
/// (its host packages get `quit`), and what's left after a few seconds is ended.
pub fn stop_in(pkg: &Path) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    let running = || -> Vec<u32> {
        let mut out = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snap, &mut e).is_ok();
            while ok {
                let pid = e.th32ProcessID;
                if pid != std::process::id()
                    && crate::dock::process_path(pid).is_some_and(|p| super::owns(Path::new(&p), pkg))
                {
                    out.push(pid);
                }
                ok = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        out
    };
    if running().is_empty() {
        return;
    }
    // Cascade lets go of what it started from packages first (see `host`):
    // host packages are told to quit, Clips' helper is stopped. It starts them
    // again when Settings' Packages page says it's done (`changed`).
    if let Some(main) = crate::helper::main_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(main),
                crate::msg::PACKAGES,
                windows::Win32::Foundation::WPARAM(LET_GO),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
    for _ in 0..60 {
        if running().is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    for pid in running() {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_links() {
        assert_eq!(parse_link("CornyBirdy/Cascade"), Some(Link::Repo("CornyBirdy/Cascade".into())));
        assert_eq!(parse_link("https://github.com/a/b"), Some(Link::Repo("a/b".into())));
        assert_eq!(parse_link("github.com/a/b.git"), Some(Link::Repo("a/b".into())));
        assert_eq!(parse_link("https://github.com/a/b/releases/tag/v1.0"), Some(Link::Repo("a/b".into())));
        assert_eq!(
            parse_link("https://github.com/a/b/releases/download/v1/x.zip"),
            Some(Link::Zip("https://github.com/a/b/releases/download/v1/x.zip".into()))
        );
        assert_eq!(parse_link("hello"), None);
        assert_eq!(parse_link(""), None);
    }
}
