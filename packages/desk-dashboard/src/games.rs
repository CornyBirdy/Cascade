//! The games on this PC a deck button can start: Steam's (each library's
//! `appmanifest_<id>.acf`) and Epic's (the launcher's `.item` manifests),
//! read from disk only. A button keeps a short key (`steam:570`,
//! `epic:Fortnite`), and the launch link is made from it here, so the page
//! never sends something to run.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[path = "../../steam/src/vdf.rs"]
#[allow(dead_code)]
mod vdf;

/// A game a button can start.
#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    /// `steam:<appid>` or `epic:<AppName>`.
    pub key: String,
    pub name: String,
    /// What's opened to start it.
    pub link: String,
}

impl Game {
    pub fn json(&self) -> Value {
        json!({"key": self.key, "name": self.name})
    }
}

/// A Steam library's game, from its `appmanifest_*.acf`.
pub fn steam_game(acf: &str) -> Option<Game> {
    let v = vdf::parse(acf);
    let app = v.get("AppState")?;
    let id: u64 = app.str("appid")?.parse().ok()?;
    let name = app.str("name").filter(|n| !n.is_empty())?.to_string();
    // Steam's own pieces (runtimes, redistributables) aren't games.
    let low = name.to_ascii_lowercase();
    if id == 228980 || low.starts_with("steamworks") || low.starts_with("proton") || low.contains("redistributable") {
        return None;
    }
    Some(Game { key: format!("steam:{id}"), name, link: format!("steam://rungameid/{id}") })
}

/// An Epic game, from one of the launcher's `.item` manifests.
pub fn epic_game(item: &str) -> Option<Game> {
    let v: Value = serde_json::from_str(item).ok()?;
    let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty());
    // DLC and engine bits have no executable of their own.
    s("LaunchExecutable")?;
    if v["bIsApplication"].as_bool() == Some(false) {
        return None;
    }
    let app = s("AppName")?;
    let name = s("DisplayName").unwrap_or(app);
    let link = match (s("CatalogNamespace"), s("CatalogItemId")) {
        (Some(ns), Some(id)) => format!("com.epicgames.launcher://apps/{ns}%3A{id}%3A{app}?action=launch&silent=true"),
        _ => format!("com.epicgames.launcher://apps/{app}?action=launch&silent=true"),
    };
    Some(Game { key: format!("epic:{app}"), name: name.to_string(), link })
}

/// Steam's own folder.
fn steam_dir() -> Option<PathBuf> {
    let p = reg::text("Software\\Valve\\Steam", "SteamPath")
        .map(|s| PathBuf::from(s.replace('/', "\\")))
        .unwrap_or_else(|| PathBuf::from("C:\\Program Files (x86)\\Steam"));
    p.is_dir().then_some(p)
}

/// Every Steam library's `steamapps` folder.
fn steam_libraries(steam: &Path) -> Vec<PathBuf> {
    let mut out = vec![steam.join("steamapps")];
    if let Ok(text) = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        let v = vdf::parse(&text);
        if let Some(list) = v.get("libraryfolders") {
            for (_, lib) in list.entries() {
                if let Some(p) = lib.str("path") {
                    let apps = PathBuf::from(p).join("steamapps");
                    if !out.iter().any(|o| o.as_os_str().eq_ignore_ascii_case(apps.as_os_str())) {
                        out.push(apps);
                    }
                }
            }
        }
    }
    out
}

/// The games installed now, by name.
pub fn scan() -> Vec<Game> {
    let mut out = Vec::new();
    if let Some(steam) = steam_dir() {
        for lib in steam_libraries(&steam) {
            for f in std::fs::read_dir(&lib).into_iter().flatten().flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                if name.starts_with("appmanifest_") && name.ends_with(".acf") {
                    if let Some(g) = std::fs::read_to_string(f.path()).ok().and_then(|t| steam_game(&t)) {
                        out.push(g);
                    }
                }
            }
        }
    }
    let data = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\ProgramData"));
    let epic = data.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
    for f in std::fs::read_dir(epic).into_iter().flatten().flatten() {
        if f.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("item")) {
            if let Some(g) = std::fs::read_to_string(f.path()).ok().and_then(|t| epic_game(&t)) {
                out.push(g);
            }
        }
    }
    out.sort_by_key(|g| g.name.to_lowercase());
    out.dedup_by(|a, b| a.key == b.key);
    out
}

/// Starts a game (its link goes to Steam or Epic).
pub fn launch(g: &Game) {
    shell::open(&g.link);
}

mod reg {
    #[cfg(windows)]
    pub fn text(key: &str, name: &str) -> Option<String> {
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (k, n) = (wide(key), wide(name));
        let mut buf = vec![0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if r != 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..(len as usize / 2)]).trim_end_matches('\0').to_string();
        (!s.is_empty()).then_some(s)
    }

    #[cfg(not(windows))]
    pub fn text(_: &str, _: &str) -> Option<String> {
        None
    }
}

pub mod shell {
    /// Opens a link with whatever handles it.
    #[cfg(windows)]
    pub fn open(link: &str) {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let w: Vec<u16> = link.encode_utf16().chain(std::iter::once(0)).collect();
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        unsafe {
            ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), w.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
        }
    }

    #[cfg(not(windows))]
    pub fn open(link: &str) {
        kit::log(&format!("would open {link}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_and_epic_games() {
        let g = steam_game("\"AppState\"\n{\n\t\"appid\"\t\t\"570\"\n\t\"name\"\t\t\"Dota 2\"\n}\n").unwrap();
        assert_eq!(g, Game { key: "steam:570".into(), name: "Dota 2".into(), link: "steam://rungameid/570".into() });
        assert!(steam_game("\"AppState\"\n{\n\t\"appid\"\t\t\"228980\"\n\t\"name\"\t\t\"Steamworks Common Redistributables\"\n}\n").is_none());
        let e = epic_game(
            r#"{"DisplayName":"Rocket League","AppName":"Sugar","LaunchExecutable":"Binaries/Win64/RocketLeague.exe",
                "CatalogNamespace":"9773aa1aa54f4f7b80e44bef04986cea","CatalogItemId":"530145df28a24424923f5828cc9031a1","bIsApplication":true}"#,
        )
        .unwrap();
        assert_eq!(e.key, "epic:Sugar");
        assert_eq!(e.name, "Rocket League");
        assert!(e.link.starts_with("com.epicgames.launcher://apps/9773aa1aa54f4f7b80e44bef04986cea%3A530145df28a24424923f5828cc9031a1%3ASugar?"));
        assert!(epic_game(r#"{"DisplayName":"A DLC","AppName":"x","LaunchExecutable":""}"#).is_none());
    }
}
