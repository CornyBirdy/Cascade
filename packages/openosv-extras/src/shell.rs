//! What the package adds to Windows for the signed-in user while it's on:
//! the covers of .osv files as their thumbnails (and icons), and the viewer
//! in "Open with". It's what OpenOSV Extras' own Install.ps1 adds, under the
//! same names, so a default set for .osv with that keeps working.
//!
//! Each value's old content is written down before it's changed (`Kept`), and
//! put back when the package is turned off: another app's icon for .osv, or
//! OpenOSV Extras installed by itself, are then as they were.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const CLASSES: &str = "Software\\Classes";
/// The shell extension's two classes (see thumb/src/lib.rs).
const THUMB: &str = "{6B1F0F5A-7C1E-4A58-9A43-0E5A1B9C0D21}";
const ICON: &str = "{6B1F0F5A-7C1E-4A58-9A43-0E5A1B9C0D22}";
/// What Windows looks for thumbnail makers under (IThumbnailProvider).
const THUMB_FACE: &str = "{E357FCCD-A995-4576-B01F-234630154E96}";
/// The viewer's file type.
const TYPE: &str = "OpenOSV.Viewer.osv";
const APP: &str = "Applications\\openosv-extras.exe";

/// A registry value as it is: its type and bytes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Value {
    kind: u32,
    data: Vec<u8>,
}

const SZ: u32 = 1;

impl Value {
    pub fn text(s: &str) -> Value {
        Value { kind: SZ, data: s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() }
    }

    /// Its text (empty for a value that isn't any).
    fn read(&self) -> String {
        let wide: Vec<u16> = self.data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&wide).trim_end_matches('\0').to_string()
    }
}

/// The current user's registry, or a stand-in for one (tests). Keys are
/// under HKEY_CURRENT_USER; a value's name is empty for a key's default.
pub trait Reg {
    fn get(&self, key: &str, name: &str) -> Option<Value>;
    fn set(&mut self, key: &str, name: &str, v: &Value) -> bool;
    fn delete(&mut self, key: &str, name: &str);
    /// Deletes `key` if there's nothing in it; true if it did.
    fn prune(&mut self, key: &str) -> bool;
}

/// Where a value is: its key and name.
type At = (String, String);

/// The values as they were before the package changed them (None: not there).
#[derive(Default, Debug, PartialEq)]
pub struct Kept(BTreeMap<At, Option<Value>>);

impl Kept {
    fn parse(text: &str) -> Kept {
        let list: Vec<(String, String, Option<Value>)> = serde_json::from_str(text).unwrap_or_default();
        Kept(list.into_iter().map(|(k, n, v)| ((k, n), v)).collect())
    }

    fn json(&self) -> String {
        let list: Vec<(&String, &String, &Option<Value>)> = self.0.iter().map(|((k, n), v)| (k, n, v)).collect();
        serde_json::to_string(&list).unwrap_or_default()
    }
}

/// What should be there: `exe` opens .osv files, `dll` (if there is one)
/// makes their thumbnails, and their icons with `icons`. `others`: the file
/// types other apps gave .osv, whose icon would show instead.
fn wanted(exe: &Path, dll: Option<&Path>, icons: bool, others: &[String]) -> BTreeMap<At, Value> {
    let mut out = BTreeMap::new();
    let mut add = |key: String, name: &str, v: &str| {
        out.insert((format!("{CLASSES}\\{key}"), name.to_string()), Value::text(v));
    };
    let exe = exe.display();
    let open = format!("\"{exe}\" \"%1\"");
    add(TYPE.into(), "", "DJI Osmo 360 video");
    add(format!("{TYPE}\\DefaultIcon"), "", &format!("{exe},0"));
    add(format!("{TYPE}\\shell\\open\\command"), "", &open);
    add(".osv\\OpenWithProgids".into(), TYPE, "");
    add(APP.into(), "FriendlyAppName", "OpenOSV Viewer");
    add(format!("{APP}\\shell\\open\\command"), "", &open);
    add(format!("{APP}\\SupportedTypes"), ".osv", "");
    let Some(dll) = dll else { return out };
    let dll = dll.display().to_string();
    let mut class = |id: &str, name: &str| {
        add(format!("CLSID\\{id}"), "", name);
        add(format!("CLSID\\{id}\\InprocServer32"), "", &dll);
        add(format!("CLSID\\{id}\\InprocServer32"), "ThreadingModel", "Both");
    };
    class(THUMB, "OpenOSV Thumbnail Handler");
    if icons {
        class(ICON, "OpenOSV Icon Handler");
    }
    for base in [".osv", "SystemFileAssociations\\.osv"] {
        add(format!("{base}\\ShellEx\\{THUMB_FACE}"), "", THUMB);
    }
    if icons {
        // Windows asks an icon handler only when the type's icon is "%1".
        let types = [TYPE, APP].into_iter().chain(others.iter().map(String::as_str));
        for t in types {
            add(format!("{t}\\ShellEx\\IconHandler"), "", ICON);
            add(format!("{t}\\DefaultIcon"), "", "%1");
        }
        for base in [".osv", "SystemFileAssociations\\.osv"] {
            add(format!("{base}\\ShellEx\\IconHandler"), "", ICON);
        }
    }
    out
}

/// Whether a kept value is OpenOSV Extras' own (installed by itself), which
/// is only worth putting back while that's still installed.
fn standalone(at: &At, v: &Value) -> bool {
    let text = v.read();
    let marks = [&THUMB[..THUMB.len() - 2], "OpenOSV", "osv-viewer.exe"];
    marks.iter().any(|m| at.0.contains(m) || at.1.contains(m) || text.contains(m))
        || (at.0.ends_with("\\DefaultIcon") && text == "%1")
}

/// Makes the registry have `want`, keeping what it replaces, and puts back
/// what was changed before and isn't wanted any more. `save` is called with
/// what's kept before anything changes. True if anything did.
fn apply(
    reg: &mut dyn Reg,
    kept: &mut Kept,
    want: &BTreeMap<At, Value>,
    has_standalone: bool,
    save: &mut dyn FnMut(&Kept),
) -> bool {
    let todo: Vec<(&At, &Value)> = want.iter().filter(|(at, v)| reg.get(&at.0, &at.1).as_ref() != Some(*v)).collect();
    let over: Vec<At> = kept.0.keys().filter(|at| !want.contains_key(*at)).cloned().collect();
    let new: Vec<At> = want.keys().filter(|at| !kept.0.contains_key(*at)).cloned().collect();
    if todo.is_empty() && over.is_empty() && new.is_empty() {
        return false;
    }
    for at in new {
        // All in place, but not written down: the file's gone, and it's ours.
        let was = if todo.is_empty() { None } else { reg.get(&at.0, &at.1) };
        kept.0.insert(at, was);
    }
    save(kept);
    if todo.is_empty() && over.is_empty() {
        return false;
    }
    for (at, v) in todo {
        reg.set(&at.0, &at.1, v);
    }
    for at in over {
        match kept.0.remove(&at).flatten().filter(|v| has_standalone || !standalone(&at, v)) {
            Some(was) => {
                reg.set(&at.0, &at.1, &was);
            }
            None => {
                reg.delete(&at.0, &at.1);
                // The keys it was in, up to the first with something in it.
                let mut key = at.0.as_str();
                while key.len() > CLASSES.len() && reg.prune(key) {
                    key = key.rsplit_once('\\').map_or("", |(up, _)| up);
                }
            }
        }
    }
    save(kept);
    true
}

/// OpenOSV Extras' folder in %LOCALAPPDATA% (its cache, log and window).
fn folder() -> PathBuf {
    crate::viewer::local_appdata().unwrap_or_else(std::env::temp_dir).join("OpenOSV")
}

/// The DLL to register: a copy of the package's, named after what's in it.
/// Programs that showed a thumbnail keep it open, and the package's own
/// folder has to stay free to update or remove.
fn dll_copy() -> Option<PathBuf> {
    let name = "openosv_extras_thumb.dll";
    let exe = std::env::current_exe().ok()?;
    let from = [package_dir(), exe.parent().map(Path::to_path_buf)]
        .into_iter()
        .flatten()
        .map(|d| d.join(name))
        .find(|p| p.is_file())?;
    let bytes = std::fs::read(from).ok()?;
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3));
    let to = folder().join(format!("thumbs-{hash:016x}.dll"));
    if std::fs::metadata(&to).map(|m| m.len()).ok() != Some(bytes.len() as u64) {
        let _ = std::fs::create_dir_all(folder());
        std::fs::write(&to, &bytes).ok()?;
    }
    clear_copies(Some(&to));
    Some(to)
}

/// Deletes the DLL's copies but `keep` (one in use stays until next time).
fn clear_copies(keep: Option<&Path>) {
    for e in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("thumbs-") && name.ends_with(".dll") && Some(e.path().as_path()) != keep {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn package_dir() -> Option<PathBuf> {
    std::env::var_os("CASCADE_PACKAGE_DIR").map(PathBuf::from)
}

/// The viewer's exe as others should start it.
fn exe() -> Option<PathBuf> {
    package_dir().map(|d| d.join("openosv-extras.exe")).filter(|p| p.is_file()).or_else(|| std::env::current_exe().ok())
}

fn kept_file() -> PathBuf {
    let dir = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("Cascade\\openosv-extras\\windows-before.json")
}

/// Adds the package to Windows, or changes it to these options. Does
/// nothing when it's all there already.
pub fn add(reg: &mut dyn Reg, thumbs: bool, icons: bool) -> bool {
    let Some(exe) = exe() else { return false };
    let dll = if thumbs || icons { dll_copy() } else { None };
    if dll.is_none() && (thumbs || icons) {
        kit::log("there's no openosv_extras_thumb.dll beside it, so .osv files get no pictures");
    }
    let mut want = wanted(&exe, dll.as_deref(), icons, &others(reg));
    if !thumbs {
        want.retain(|at, _| !at.0.contains(THUMB) && !at.0.ends_with(THUMB_FACE));
    }
    run(reg, &want)
}

/// Takes the package out of Windows: everything's as it was before it.
pub fn remove(reg: &mut dyn Reg) -> bool {
    let changed = run(reg, &BTreeMap::new());
    clear_copies(None);
    changed
}

fn run(reg: &mut dyn Reg, want: &BTreeMap<At, Value>) -> bool {
    let mut kept = Kept::parse(&std::fs::read_to_string(kept_file()).unwrap_or_default());
    let changed = apply(reg, &mut kept, want, standalone_installed(), &mut |k| {
        let _ = kept_file().parent().map(std::fs::create_dir_all);
        let _ = if k.0.is_empty() { std::fs::remove_file(kept_file()) } else { std::fs::write(kept_file(), k.json()) };
    });
    if changed {
        tell_windows();
    }
    changed
}

/// OpenOSV Extras is also installed by itself (its Install.cmd).
fn standalone_installed() -> bool {
    crate::viewer::local_appdata().is_some_and(|d| d.join("Programs\\OpenOSV-Extras\\osv-viewer.exe").is_file())
}

/// The file types other apps, or the person's own default, gave .osv.
fn others(reg: &dyn Reg) -> Vec<String> {
    let choice = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.osv\\UserChoice";
    let mut out: Vec<String> = Vec::new();
    let found = [
        reg.get(&format!("{CLASSES}\\.osv"), "").map(|v| v.read()),
        machine_type(),
        reg.get(choice, "ProgId").map(|v| v.read()),
    ];
    for t in found.into_iter().flatten() {
        if !t.is_empty() && t != TYPE && !t.eq_ignore_ascii_case(APP) && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

#[cfg(windows)]
pub use win::Hkcu;
#[cfg(windows)]
use win::{machine_type, tell_windows};

#[cfg(not(windows))]
fn tell_windows() {}
#[cfg(not(windows))]
fn machine_type() -> Option<String> {
    None
}

#[cfg(windows)]
mod win {
    use super::{Reg, Value};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn read(root: HKEY, key: &str, name: &str) -> Option<Value> {
        let (key, name) = (wide(key), wide(name));
        let (mut kind, mut len) = (0u32, 0u32);
        // As it's stored: %VAR% isn't filled in.
        let flags = RRF_RT_ANY | RRF_NOEXPAND;
        unsafe {
            let none = std::ptr::null_mut();
            if RegGetValueW(root, key.as_ptr(), name.as_ptr(), flags, &mut kind, none, &mut len) != ERROR_SUCCESS {
                return None;
            }
            let mut data = vec![0u8; len as usize];
            let to = data.as_mut_ptr().cast();
            if RegGetValueW(root, key.as_ptr(), name.as_ptr(), flags, &mut kind, to, &mut len) != ERROR_SUCCESS {
                return None;
            }
            data.truncate(len as usize);
            Some(Value { kind, data })
        }
    }

    /// The type .osv has for everyone on this PC.
    pub fn machine_type() -> Option<String> {
        read(HKEY_LOCAL_MACHINE, "Software\\Classes\\.osv", "").map(|v| v.read())
    }

    /// Has open windows read their icons and thumbnails again.
    pub fn tell_windows() {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
    }

    /// The current user's registry.
    pub struct Hkcu;

    impl Reg for Hkcu {
        fn get(&self, key: &str, name: &str) -> Option<Value> {
            read(HKEY_CURRENT_USER, key, name)
        }

        fn set(&mut self, key: &str, name: &str, v: &Value) -> bool {
            let (key, name) = (wide(key), wide(name));
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    v.kind,
                    v.data.as_ptr().cast(),
                    v.data.len() as u32,
                ) == ERROR_SUCCESS
            }
        }

        fn delete(&mut self, key: &str, name: &str) {
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) };
        }

        fn prune(&mut self, key: &str) -> bool {
            let key = wide(key);
            unsafe {
                let mut h: HKEY = std::ptr::null_mut();
                if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
                    // Gone already: on to the one it was in.
                    return true;
                }
                let (mut keys, mut values) = (0u32, 0u32);
                let none = std::ptr::null_mut();
                let ok = RegQueryInfoKeyW(
                    h,
                    none,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut keys,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut values,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == ERROR_SUCCESS;
                RegCloseKey(h);
                ok && keys == 0 && values == 0 && RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr()) == ERROR_SUCCESS
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A registry of values alone: a key is there while something's under it.
    #[derive(Default, Clone, PartialEq, Debug)]
    struct Fake(BTreeMap<At, Value>);

    impl Reg for Fake {
        fn get(&self, key: &str, name: &str) -> Option<Value> {
            self.0.get(&(key.to_string(), name.to_string())).cloned()
        }
        fn set(&mut self, key: &str, name: &str, v: &Value) -> bool {
            self.0.insert((key.to_string(), name.to_string()), v.clone());
            true
        }
        fn delete(&mut self, key: &str, name: &str) {
            self.0.remove(&(key.to_string(), name.to_string()));
        }
        fn prune(&mut self, key: &str) -> bool {
            !self.0.keys().any(|(k, _)| k.starts_with(key))
        }
    }

    fn at(key: &str, name: &str) -> At {
        (format!("{CLASSES}\\{key}"), name.to_string())
    }

    fn want(icons: bool, others: &[String]) -> BTreeMap<At, Value> {
        wanted(Path::new("C:\\p\\openosv-extras.exe"), Some(Path::new("C:\\d\\thumbs-1.dll")), icons, others)
    }

    #[test]
    fn off_puts_everything_back() {
        let dji = "DJIStudio.osv".to_string();
        let mut reg = Fake::default();
        reg.0.insert(at(".osv", ""), Value::text(&dji));
        reg.0.insert(at(&format!("{dji}\\DefaultIcon"), ""), Value::text("C:\\DJI\\studio.exe,1"));
        let before = reg.clone();
        let mut kept = Kept::default();
        let (mut saves, others) = (0, [dji.clone()]);
        assert!(apply(&mut reg, &mut kept, &want(true, &others), false, &mut |_| saves += 1));
        assert_eq!(saves, 2);
        assert_eq!(reg.get(&at(&format!("{dji}\\DefaultIcon"), "").0, ""), Some(Value::text("%1")));
        assert_eq!(
            reg.get(&at(&format!("CLSID\\{THUMB}\\InprocServer32"), "").0, ""),
            Some(Value::text("C:\\d\\thumbs-1.dll"))
        );
        // The next start finds it all there and changes nothing.
        assert!(!apply(&mut reg, &mut kept, &want(true, &others), false, &mut |_| panic!("saved again")));
        // Without the small pictures the other app has its icon back.
        assert!(apply(&mut reg, &mut kept, &want(false, &others), false, &mut |_| {}));
        assert_eq!(reg.get(&at(&format!("{dji}\\DefaultIcon"), "").0, ""), Some(Value::text("C:\\DJI\\studio.exe,1")));
        assert!(!reg.0.keys().any(|(k, _)| k.contains(ICON)));
        // Its file gone, what's there is known to be the package's.
        let mut lost = Kept::default();
        assert!(!apply(&mut reg, &mut lost, &want(false, &others), false, &mut |_| {}));
        let mut gone = reg.clone();
        assert!(apply(&mut gone, &mut lost, &BTreeMap::new(), false, &mut |_| {}));
        assert!(!gone.0.keys().any(|(k, _)| k.contains(THUMB)));
        // What's kept survives being written to disk.
        let mut kept = Kept::parse(&kept.json());
        assert!(apply(&mut reg, &mut kept, &BTreeMap::new(), false, &mut |_| {}));
        assert_eq!(reg, before);
        assert_eq!(kept, Kept::default());
    }

    #[test]
    fn the_standalone_install_comes_back_only_if_its_there() {
        let mut old = Fake::default();
        old.0.insert(
            at(&format!("CLSID\\{THUMB}\\InprocServer32"), ""),
            Value::text("C:\\l\\OpenOSV-Extras\\osv_thumb.dll"),
        );
        old.0.insert(at(&format!("CLSID\\{THUMB}\\InprocServer32"), "ThreadingModel"), Value::text("Both"));
        old.0.insert(at(&format!("{TYPE}\\shell\\open\\command"), ""), Value::text("\"C:\\l\\osv-viewer.exe\" \"%1\""));
        old.0.insert(at("DJI\\DefaultIcon", ""), Value::text("%1"));
        for there in [true, false] {
            let (mut reg, mut kept) = (old.clone(), Kept::default());
            apply(&mut reg, &mut kept, &want(true, &["DJI".to_string()]), there, &mut |_| {});
            assert!(reg
                .get(&at(&format!("{TYPE}\\shell\\open\\command"), "").0, "")
                .unwrap()
                .read()
                .contains("C:\\p\\"));
            apply(&mut reg, &mut kept, &BTreeMap::new(), there, &mut |_| {});
            assert_eq!(reg, if there { old.clone() } else { Fake::default() });
        }
    }

    #[test]
    fn no_dll_still_opens_files() {
        let w = wanted(Path::new("C:\\p\\x.exe"), None, true, &[]);
        assert!(w.contains_key(&at(".osv\\OpenWithProgids", TYPE)));
        assert!(!w.keys().any(|(k, _)| k.contains("CLSID") || k.contains("ShellEx")));
    }

    /// The real registry, in a corner of its own.
    #[cfg(windows)]
    #[test]
    fn writes_the_registry() {
        let key = format!("{CLASSES}\\CascadeOpenOsvTest{}", std::process::id());
        let (inner, at) = (format!("{key}\\a\\b"), |k: &str, n: &str| (k.to_string(), n.to_string()));
        let mut reg = Hkcu;
        reg.set(&key, "was", &Value::text("old %PATH%"));
        let want: BTreeMap<At, Value> =
            [(at(&inner, ""), Value::text("x")), (at(&key, "was"), Value::text("new"))].into();
        let mut kept = Kept::default();
        assert!(apply(&mut reg, &mut kept, &want, false, &mut |_| {}));
        assert_eq!(reg.get(&inner, "").unwrap().read(), "x");
        assert!(!apply(&mut reg, &mut kept, &want, false, &mut |_| {}));
        assert!(apply(&mut reg, &mut kept, &BTreeMap::new(), false, &mut |_| {}));
        assert_eq!(reg.get(&inner, ""), None);
        assert_eq!(reg.get(&key, "was").unwrap().read(), "old %PATH%");
        reg.delete(&key, "was");
        assert!(reg.prune(&key));
    }
}
