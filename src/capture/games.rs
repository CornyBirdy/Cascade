//! Which programs are games, from what's on this PC only: the folders game
//! launchers install into (Steam, Epic, GOG, Ubisoft, EA, Xbox), the games
//! Windows' Game Bar has seen, and the user's own list. Read once when game
//! clips turn on (and again when their settings change), never by watching
//! processes: the check on each change of window in front is a lookup.

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY};

use super::settings::{names, Settings};
use crate::winset::{reg_text, subkeys};

/// Programs that live in game folders but aren't the game.
const NOT_GAMES: &[&str] = &[
    "unitycrashhandler64",
    "unitycrashhandler32",
    "crashreportclient",
    "crashpad_handler",
    "easyanticheat_setup",
    "easyanticheat",
    "beservice",
    "steamwebhelper",
    "steam",
    "epicgameslauncher",
    "galaxyclient",
    "upc",
    "eadesktop",
    "battle.net",
    "vc_redist.x64",
    "vc_redist.x86",
    "dxsetup",
    "uninstall",
    "unins000",
];

#[derive(Default, Clone)]
pub struct Games {
    /// Install folders, lowercased, each ending in a backslash.
    roots: Vec<String>,
    /// Full paths of games Windows knows (Game Bar's list), lowercased.
    known: Vec<String>,
    /// The user's own (exe names, lowercased, no ".exe").
    extra: Vec<String>,
    blocked: Vec<String>,
}

fn folder(path: &str) -> Option<String> {
    let p = path.trim().trim_matches('"').replace('/', "\\").to_ascii_lowercase();
    if p.len() < 4 {
        return None;
    }
    Some(if p.ends_with('\\') { p } else { p + "\\" })
}

/// The file name of `path`, lowercased, without ".exe".
pub fn stem(path: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase();
    file.strip_suffix(".exe").map(str::to_string).unwrap_or(file)
}

impl Games {
    pub fn load(s: &Settings) -> Self {
        let mut g = Games { extra: names(&s.games), blocked: names(&s.blocked), ..Default::default() };
        if s.launchers {
            g.roots = launcher_folders();
            g.known = game_bar_list();
        }
        g
    }

    /// Whether the program at `path` (its full path) is a game.
    pub fn is_game(&self, path: &str) -> bool {
        let name = stem(path);
        if self.blocked.contains(&name) {
            return false;
        }
        if self.extra.contains(&name) {
            return true;
        }
        if NOT_GAMES.contains(&name.as_str()) {
            return false;
        }
        let lower = path.to_ascii_lowercase();
        self.known.contains(&lower) || self.roots.iter().any(|r| lower.starts_with(r.as_str()))
    }

    /// Whether the program at `path` is on the "never record" list.
    pub fn is_blocked(&self, path: &str) -> bool {
        self.blocked.contains(&stem(path))
    }

    /// How many places were found (for the log).
    pub fn summary(&self) -> String {
        format!("{} game folders, {} known games, {} added", self.roots.len(), self.known.len(), self.extra.len())
    }
}

/// Every launcher's install folders.
fn launcher_folders() -> Vec<String> {
    let mut out = Vec::new();
    out.extend(steam());
    out.extend(epic());
    // GOG Galaxy: a key per game with its folder.
    for id in subkeys(HKEY_LOCAL_MACHINE, "SOFTWARE\\GOG.com\\Games", KEY_WOW64_32KEY) {
        if let Some(p) = reg_text(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\WOW6432Node\\GOG.com\\Games\\{id}"), "path") {
            out.extend(folder(&p));
        }
    }
    // Ubisoft Connect.
    for id in subkeys(HKEY_LOCAL_MACHINE, "SOFTWARE\\Ubisoft\\Launcher\\Installs", KEY_WOW64_32KEY) {
        let key = format!("SOFTWARE\\WOW6432Node\\Ubisoft\\Launcher\\Installs\\{id}");
        if let Some(p) = reg_text(HKEY_LOCAL_MACHINE, &key, "InstallDir") {
            out.extend(folder(&p));
        }
    }
    // EA app: its games' own keys.
    for name in subkeys(HKEY_LOCAL_MACHINE, "SOFTWARE\\EA Games", KEY_WOW64_32KEY) {
        if let Some(p) = reg_text(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\WOW6432Node\\EA Games\\{name}"), "Install Dir") {
            out.extend(folder(&p));
        }
    }
    // Xbox app / Game Pass and the usual library folders on every drive.
    for d in b'C'..=b'Z' {
        for sub in ["XboxGames", "Games", "SteamLibrary\\steamapps\\common", "Epic Games", "Riot Games"] {
            let p = format!("{}:\\{sub}", d as char);
            if std::path::Path::new(&p).is_dir() {
                out.extend(folder(&p));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Steam's libraries: `libraryfolders.vdf` lists each one's path.
pub(super) fn steam() -> Vec<String> {
    let mut out = Vec::new();
    let Some(base) = reg_text(HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath") else { return out };
    let base = base.replace('/', "\\");
    out.extend(folder(&format!("{base}\\steamapps\\common")));
    let vdf = std::fs::read_to_string(format!("{base}\\steamapps\\libraryfolders.vdf")).unwrap_or_default();
    for path in vdf_paths(&vdf) {
        out.extend(folder(&format!("{path}\\steamapps\\common")));
    }
    out
}

/// The `"path"  "D:\\SteamLibrary"` values of a libraryfolders.vdf.
fn vdf_paths(vdf: &str) -> Vec<String> {
    vdf.lines()
        .filter_map(|l| {
            let mut parts = l.split('"').filter(|p| !p.trim().is_empty());
            (parts.next()? == "path").then(|| parts.next().map(|p| p.replace("\\\\", "\\")))?
        })
        .collect()
}

/// Epic Games: a manifest per installed game, with its folder.
fn epic() -> Vec<String> {
    let mut out = Vec::new();
    let data = std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".into());
    let dir = format!("{data}\\Epic\\EpicGamesLauncher\\Data\\Manifests");
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for e in entries.flatten() {
        if e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("item")) {
            let text = std::fs::read_to_string(e.path()).unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(p) = v.get("InstallLocation").and_then(|p| p.as_str()) {
                    out.extend(folder(p));
                }
            }
        }
    }
    out
}

/// The games Windows' Game Bar has recognised, by their full path.
fn game_bar_list() -> Vec<String> {
    let base = "System\\GameConfigStore\\Children";
    subkeys(HKEY_CURRENT_USER, base, KEY_WOW64_64KEY)
        .into_iter()
        .filter_map(|k| reg_text(HKEY_CURRENT_USER, &format!("{base}\\{k}"), "MatchedExeFullPath"))
        .map(|p| p.to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_libraries() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t\t\"label\"\t\t\"\"\n\t}\n}";
        assert_eq!(vdf_paths(vdf), vec!["C:\\Program Files (x86)\\Steam", "D:\\SteamLibrary"]);
    }

    #[test]
    fn tells_games() {
        let g = Games {
            roots: vec!["d:\\steamlibrary\\steamapps\\common\\".into()],
            known: vec!["c:\\riot games\\valorant\\live\\valorant.exe".into()],
            extra: vec!["minecraft".into()],
            blocked: vec!["wallpaper64".into()],
        };
        assert!(g.is_game("D:\\SteamLibrary\\steamapps\\common\\Portal 2\\portal2.exe"));
        assert!(!g.is_game("D:\\SteamLibrary\\steamapps\\common\\wallpaper_engine\\wallpaper64.exe"));
        assert!(!g.is_game("D:\\SteamLibrary\\steamapps\\common\\Game\\UnityCrashHandler64.exe"));
        assert!(g.is_game("C:\\Riot Games\\VALORANT\\live\\VALORANT.exe"));
        assert!(g.is_game("C:\\Somewhere\\Minecraft.exe"));
        assert!(!g.is_game("C:\\Program Files\\Google\\Chrome\\chrome.exe"));
    }
}
