//! AutoPlay, Cascade's own, for when Explorer isn't the shell.
//!
//! Windows' AutoPlay box ("What do you want to do with this drive?") is shown
//! by Explorer. With Cascade as the shell nothing shows it, so plugging in a
//! USB drive, a memory card or a disc does nothing at all. Windows still
//! tells every window about the new drive (`WM_DEVICECHANGE`, a volume
//! arriving), and this is what answers.
//!
//! A drive that arrives is looked at once, off Cascade's window thread (a disc
//! can take seconds to spin up): what kind it is (a plain drive, a camera's
//! memory card with a `DCIM` folder, an audio CD, a DVD or Blu-ray movie, a
//! data disc), and what to do about it.
//!
//! What to do comes from the same places Windows' AutoPlay settings do:
//!
//! 1. Windows' own switch for it being off (Settings > Bluetooth & devices >
//!    AutoPlay, or the NoDriveTypeAutoRun policy): then nothing is shown.
//! 2. A choice made here with "Always do this" for the kind (`autoplay.txt`
//!    in Cascade's data folder), for the actions Windows has no setting for
//!    (import, play).
//! 3. Windows' default for the kind (`AutoplayHandlers` in the registry):
//!    Open folder and Take no action are done as Windows would; Ask each time
//!    shows the prompt. Open folder and Take no action chosen here with
//!    "Always do this" are written back to Windows' setting, so both agree.
//!
//! The prompt is a themed pop-up at the bottom right of the main screen (see
//! `Prompt`, the same kind of window as `banner`'s). Nothing in a drive's
//! `autorun.inf` is ever run.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{Align, Color, Gfx, Layer};
use crate::spring::Spring;
use crate::{config, theme};

const DBT_DEVICEARRIVAL: usize = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
const DBT_DEVTYP_VOLUME: u32 = 2;
/// DEV_BROADCAST_VOLUME's flags: the drive's media changed / it is a network share.
const DBTF_NET: u16 = 2;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_CDROM: u32 = 5;

/// Windows' AutoPlay settings (per user).
const HANDLERS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\AutoplayHandlers";
const DEFAULTS: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\AutoplayHandlers\\EventHandlersDefaultSelection";
const POLICY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer";

// ------------------------------------------------------------- what it is --

/// What was plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A USB stick or an external drive.
    Drive,
    /// A camera's memory card: it has a `DCIM` folder.
    Card,
    /// A data CD, DVD or Blu-ray.
    Disc,
    AudioCd,
    Dvd,
    BluRay,
}

impl Kind {
    /// The name `autoplay.txt` knows it by.
    fn key(self) -> &'static str {
        match self {
            Kind::Drive => "drive",
            Kind::Card => "card",
            Kind::Disc => "disc",
            Kind::AudioCd => "audio-cd",
            Kind::Dvd => "dvd",
            Kind::BluRay => "blu-ray",
        }
    }

    /// Windows' name for the event, for its AutoPlay setting (none for a data disc).
    fn event(self) -> Option<&'static str> {
        match self {
            Kind::Drive => Some("StorageOnArrival"),
            Kind::Card => Some("CameraArrival"),
            Kind::Disc => None,
            Kind::AudioCd => Some("PlayCDAudioOnArrival"),
            Kind::Dvd => Some("PlayDVDMovieOnArrival"),
            Kind::BluRay => Some("PlayBluRayOnArrival"),
        }
    }

    fn what(self) -> &'static str {
        match self {
            Kind::Drive => "Removable drive",
            Kind::Card => "Camera memory card",
            Kind::Disc => "Disc",
            Kind::AudioCd => "Audio CD",
            Kind::Dvd => "DVD movie",
            Kind::BluRay => "Blu-ray movie",
        }
    }

    /// "Always do this for ...".
    fn plural(self) -> &'static str {
        match self {
            Kind::Drive => "removable drives",
            Kind::Card => "camera memory cards",
            Kind::Disc => "discs",
            Kind::AudioCd => "audio CDs",
            Kind::Dvd => "DVD movies",
            Kind::BluRay => "Blu-ray movies",
        }
    }
}

/// What can be done with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Import,
    Play,
    Eject,
    Nothing,
}

impl Action {
    fn key(self) -> &'static str {
        match self {
            Action::Open => "open",
            Action::Import => "import",
            Action::Play => "play",
            Action::Eject => "eject",
            Action::Nothing => "nothing",
        }
    }

    fn from_key(k: &str) -> Option<Self> {
        Some(match k {
            "open" => Action::Open,
            "import" => Action::Import,
            "play" => Action::Play,
            "nothing" => Action::Nothing,
            _ => return None,
        })
    }

    fn label(self) -> &'static str {
        match self {
            Action::Open => "Open folder to view files",
            Action::Import => "Import photos and videos",
            Action::Play => "Play",
            Action::Eject => "Eject",
            Action::Nothing => "Take no action",
        }
    }
}

/// What the top of a drive says it is. `names` are the entries of its root
/// folder, `disc` whether it is an optical drive.
pub fn kind_of(names: &[String], disc: bool) -> Kind {
    let has = |n: &str| names.iter().any(|x| x.eq_ignore_ascii_case(n));
    if has("DCIM") {
        return Kind::Card;
    }
    if !disc {
        return Kind::Drive;
    }
    if has("VIDEO_TS") {
        Kind::Dvd
    } else if has("BDMV") {
        Kind::BluRay
    } else if names.iter().any(|x| x.to_ascii_lowercase().ends_with(".cda")) {
        Kind::AudioCd
    } else {
        Kind::Disc
    }
}

/// A drive that arrived, as the prompt and the actions need it.
#[derive(Clone, Debug)]
pub struct Info {
    pub letter: char,
    pub label: String,
    pub kind: Kind,
    pub can_eject: bool,
    /// What Play opens: the movie's index or the first track (none: nothing
    /// is set to play it).
    pub play: Option<String>,
}

impl Info {
    pub fn root(&self) -> String {
        format!("{}:\\", self.letter)
    }

    /// "SANDISK (E:)", as Explorer names a drive.
    fn title(&self) -> String {
        if self.label.is_empty() {
            format!("{} ({}:)", self.kind.what(), self.letter)
        } else {
            format!("{} ({}:)", self.label, self.letter)
        }
    }

    /// What the prompt offers, in order.
    pub fn actions(&self) -> Vec<Action> {
        let mut a = Vec::new();
        if self.kind == Kind::Card {
            a.push(Action::Import);
        }
        if self.play.is_some() {
            a.push(Action::Play);
        }
        a.push(Action::Open);
        if self.can_eject {
            a.push(Action::Eject);
        }
        a.push(Action::Nothing);
        a
    }
}

// ----------------------------------------------------------- what to do --

/// What to do about a drive that arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Do(Action),
    Ask,
}

/// What Windows' AutoPlay setting for a kind means here. The built-in ones
/// are `MSOpenFolder`, `MSTakeNoAction` and `MSPromptEachTime`; an app's
/// handler for importing or playing is told by its name. Nothing else is
/// run: an app's own handler asks instead.
pub fn from_windows(selection: &str, kind: Kind) -> Decision {
    let s = selection.trim().to_ascii_lowercase();
    match s.as_str() {
        "" | "msprompteachtime" => Decision::Ask,
        "mstakenoaction" => Decision::Do(Action::Nothing),
        "msopenfolder" => Decision::Do(Action::Open),
        s if s.contains("import") && kind == Kind::Card => Decision::Do(Action::Import),
        s if s.contains("play") && matches!(kind, Kind::AudioCd | Kind::Dvd | Kind::BluRay) => {
            Decision::Do(Action::Play)
        }
        _ => Decision::Ask,
    }
}

/// The choices made here: `kind = action`, a line each.
fn parse_choices(text: &str) -> Vec<(String, Action)> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.starts_with('#') {
                return None;
            }
            let (k, v) = l.split_once('=')?;
            Some((k.trim().to_ascii_lowercase(), Action::from_key(v.trim())?))
        })
        .collect()
}

fn write_choices(list: &[(String, Action)]) -> String {
    let mut out = String::from("# AutoPlay choices made with \"Always do this\" (Settings > Network & devices > AutoPlay forgets them).\n");
    for (k, a) in list {
        out.push_str(&format!("{k} = {}\n", a.key()));
    }
    out
}

/// `list` with `kind`'s choice set to `action` (or taken out).
fn with_choice(mut list: Vec<(String, Action)>, kind: Kind, action: Option<Action>) -> Vec<(String, Action)> {
    list.retain(|(k, _)| k != kind.key());
    if let Some(a) = action {
        list.push((kind.key().to_string(), a));
    }
    list
}

fn choices_path() -> std::path::PathBuf {
    config::dir().join("autoplay.txt")
}

fn load_choices() -> Vec<(String, Action)> {
    std::fs::read_to_string(choices_path()).map(|t| parse_choices(&t)).unwrap_or_default()
}

fn save_choices(list: &[(String, Action)]) {
    let _ = std::fs::create_dir_all(config::dir());
    if list.is_empty() {
        let _ = std::fs::remove_file(choices_path());
    } else {
        let _ = std::fs::write(choices_path(), write_choices(list));
    }
}

/// Takes back every "Always do this" made here (Windows' own settings stay).
pub fn forget() {
    let _ = std::fs::remove_file(choices_path());
}

/// Windows' AutoPlay being off for this kind of drive (its switch, or a policy).
fn windows_off(drive_type: u32) -> bool {
    use crate::winset::reg_dword;
    if reg_dword(HKEY_CURRENT_USER, HANDLERS, "DisableAutoplay") == Some(1) {
        return true;
    }
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(|root| reg_dword(root, POLICY, "NoDriveTypeAutoRun"))
        .any(|mask| mask & (1 << drive_type.min(31)) != 0)
}

/// What to do about `info`: a choice made here, else Windows' setting.
fn decide(info: &Info) -> Decision {
    let offered = info.actions();
    let mine = load_choices()
        .into_iter()
        .find(|(k, a)| k == info.kind.key() && offered.contains(a))
        .map(|(_, a)| a);
    if let Some(a) = mine {
        return Decision::Do(a);
    }
    let from = |sel: String| from_windows(&sel, info.kind);
    let d = info
        .kind
        .event()
        .and_then(|e| crate::winset::reg_text(HKEY_CURRENT_USER, &format!("{DEFAULTS}\\{e}"), ""))
        .map(from)
        .unwrap_or(Decision::Ask);
    match d {
        Decision::Do(a) if !offered.contains(&a) => Decision::Ask,
        d => d,
    }
}

/// Keeps a choice made with "Always do this". Open and Take no action are
/// Windows' own settings, so they go there; the others are kept here.
fn remember(kind: Kind, action: Action) {
    if action == Action::Eject {
        return;
    }
    let windows_value = match action {
        Action::Open => Some("MSOpenFolder"),
        Action::Nothing => Some("MSTakeNoAction"),
        _ => None,
    };
    if let (Some(value), Some(event)) = (windows_value, kind.event()) {
        crate::winset::set_reg_text(HKEY_CURRENT_USER, &format!("{DEFAULTS}\\{event}"), "", value);
        save_choices(&with_choice(load_choices(), kind, None));
    } else {
        save_choices(&with_choice(load_choices(), kind, Some(action)));
    }
}

// ------------------------------------------------------------ the arrival --

/// The drive letters in a volume change's unit mask (bit 0 is A).
pub fn letters(mask: u32) -> Vec<char> {
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i) as char).collect()
}

/// What a volume `WM_DEVICECHANGE` says: the drives, and whether they came.
pub struct Volumes {
    pub letters: Vec<char>,
    pub arrived: bool,
}

/// Reads a `WM_DEVICECHANGE` about drives (None for anything else, and for
/// network shares).
///
/// # Safety
/// `lp` must be the message's own lParam.
pub unsafe fn parse(wp: WPARAM, lp: LPARAM) -> Option<Volumes> {
    let arrived = match wp.0 {
        DBT_DEVICEARRIVAL => true,
        DBT_DEVICEREMOVECOMPLETE => false,
        _ => return None,
    };
    let hdr = lp.0 as *const u8;
    if hdr.is_null() {
        return None;
    }
    // DEV_BROADCAST_VOLUME: size, type, reserved, unit mask, flags (a u16).
    let word = |at: usize| (hdr.add(at) as *const u32).read_unaligned();
    if word(0) < 20 || word(4) != DBT_DEVTYP_VOLUME {
        return None;
    }
    let flags = (hdr.add(16) as *const u16).read_unaligned();
    (flags & DBTF_NET == 0).then(|| Volumes { letters: letters(word(12)), arrived })
}

/// Drives that were looked at lately, so one arriving twice shows one prompt.
static SEEN: Mutex<Vec<(char, Instant)>> = Mutex::new(Vec::new());

/// Drives looked at, with what to do about each, waiting for the window.
static READY: Mutex<Vec<(Info, Decision)>> = Mutex::new(Vec::new());

/// Told to the main window when a drive is ready to be dealt with.
pub fn ready_msg() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("Cascade.AutoPlay")) })
}

/// A drive arrived: look at it, and tell `hwnd` what to do (see `take`).
pub fn arrived(hwnd: HWND, letter: char) {
    {
        let Ok(mut seen) = SEEN.lock() else { return };
        seen.retain(|(_, at)| at.elapsed() < Duration::from_secs(4));
        if seen.iter().any(|(l, _)| *l == letter) {
            return;
        }
        seen.push((letter, Instant::now()));
    }
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        // With Explorer as the shell, Windows' own AutoPlay answers.
        if crate::shellmode::explorer_is_shell() {
            return;
        }
        let Some(info) = look(letter) else { return };
        let decision = decide(&info);
        config::log(&format!("autoplay {}: {:?}, {decision:?}", info.letter, info.kind));
        if let Ok(mut ready) = READY.lock() {
            ready.push((info, decision));
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), ready_msg(), WPARAM(0), LPARAM(0));
        }
    });
}

/// The drives looked at since the last call.
pub fn take() -> Vec<(Info, Decision)> {
    READY.lock().map(|mut r| std::mem::take(&mut *r)).unwrap_or_default()
}

/// Looks at drive `letter`: None when it's not something AutoPlay is for (a
/// fixed disk, a share, an empty card reader) or Windows' AutoPlay is off.
fn look(letter: char) -> Option<Info> {
    let root = format!("{letter}:\\");
    let ty = unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) };
    let on_usb = || crate::eject::on_usb(letter);
    let wanted = match ty {
        DRIVE_REMOVABLE | DRIVE_CDROM => true,
        // An external hard drive looks like a fixed disk, on the USB bus.
        DRIVE_FIXED => on_usb(),
        _ => false,
    };
    if !wanted || windows_off(ty) {
        return None;
    }
    // A card or a disc takes a moment to be readable.
    let mut label = None;
    for _ in 0..10 {
        label = volume_label(&root);
        if label.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let label = label?;
    let names: Vec<String> = std::fs::read_dir(&root)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let kind = kind_of(&names, ty == DRIVE_CDROM);
    let play = play_target(&root, kind, &names);
    Some(Info { letter, label, kind, can_eject: crate::eject::can_eject(letter), play })
}

fn volume_label(root: &str) -> Option<String> {
    let mut name = [0u16; 261];
    unsafe { GetVolumeInformationW(&HSTRING::from(root), Some(&mut name), None, None, None, None).ok()? };
    let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..n]))
}

/// What a movie disc or an audio CD plays from, when something is set to open it.
fn play_target(root: &str, kind: Kind, names: &[String]) -> Option<String> {
    let path = match kind {
        Kind::Dvd => format!("{root}VIDEO_TS\\VIDEO_TS.IFO"),
        Kind::BluRay => format!("{root}BDMV\\index.bdmv"),
        Kind::AudioCd => {
            let mut tracks: Vec<&String> = names.iter().filter(|n| n.to_ascii_lowercase().ends_with(".cda")).collect();
            tracks.sort();
            format!("{root}{}", tracks.first()?)
        }
        _ => return None,
    };
    (std::path::Path::new(&path).is_file() && !crate::openwith::unassociated(&path)).then_some(path)
}

// ------------------------------------------------------------- doing it --

/// Does `action` for the drive. The ones that wait (copying photos) run off
/// the window's thread.
pub fn perform(owner: HWND, info: &Info, action: Action) {
    match action {
        Action::Open => crate::shell::open(&info.root()),
        Action::Play => match &info.play {
            Some(p) => crate::shell::open(p),
            None => crate::shell::open(&info.root()),
        },
        Action::Import => import(info),
        Action::Eject => crate::eject::start(owner, info.letter),
        Action::Nothing => {}
    }
}

/// Copies what's in the card's `DCIM` folder into Pictures, in a folder named
/// for the day and the card, with Windows' own copy progress; then opens it.
fn import(info: &Info) {
    let (root, label) = (info.root(), info.label.clone());
    crate::shell::off_thread(move || {
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
        use windows::Win32::UI::Shell::{FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName};
        let source = std::path::Path::new(&root).join("DCIM");
        let entries: Vec<_> = std::fs::read_dir(&source).map(|d| d.flatten().collect()).unwrap_or_default();
        let Some(pictures) = pictures_folder().filter(|_| !entries.is_empty()) else {
            crate::shell::open(&root);
            return;
        };
        let dest = pictures.join(import_name(&label, today()));
        if std::fs::create_dir_all(&dest).is_err() {
            crate::shell::open(&root);
            return;
        }
        unsafe {
            let Ok(op) = CoCreateInstance::<_, IFileOperation>(&FileOperation, None, CLSCTX_ALL) else { return };
            let Ok(to) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                &HSTRING::from(dest.to_string_lossy().into_owned()),
                None,
            ) else {
                return;
            };
            for e in &entries {
                let from = HSTRING::from(e.path().to_string_lossy().into_owned());
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&from, None) {
                    let _ = op.CopyItem(&item, &to, PCWSTR::null(), None);
                }
            }
            if op.PerformOperations().is_err() {
                return;
            }
        }
        let dest = dest.to_string_lossy().into_owned();
        crate::notifications::add_own("Files", "Photos and videos imported", &dest, &dest);
        crate::shell::open(&dest);
    });
}

fn pictures_folder() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(std::path::PathBuf::from)
    }
}

/// Today, as (year, month, day).
fn today() -> (u16, u16, u16) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wYear, t.wMonth, t.wDay)
}

/// The folder an import goes into: "2026-12-10 EOS_DIGITAL".
pub fn import_name(label: &str, (y, m, d): (u16, u16, u16)) -> String {
    let clean: String =
        label.chars().filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).collect();
    let clean = clean.trim().trim_end_matches('.');
    if clean.is_empty() {
        format!("{y:04}-{m:02}-{d:02} Imported")
    } else {
        format!("{y:04}-{m:02}-{d:02} {clean}")
    }
}

// ------------------------------------------------------------ the prompt --

const W: f32 = 364.0;
const PAD: f32 = 14.0;
const MARGIN: f32 = 12.0;
const CLOSE: f32 = 26.0;
const TOP: f32 = 76.0;
const ROW: f32 = 34.0;
const FOOT: f32 = 40.0;
/// How long the prompt waits to be answered.
const SHOW_MS: u32 = 30_000;
pub const TIMER_HIDE: usize = 1;

/// A part of the prompt the pointer can be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Close,
    Row(usize),
    Always,
}

/// What was picked.
pub struct Picked {
    pub info: Info,
    pub action: Action,
}

/// Cascade's AutoPlay box: what the drive is, and what to do about it.
pub struct Prompt {
    pub hwnd: HWND,
    layer: Layer,
    backdrop: Backdrop,
    reveal: Spring,
    visible: bool,
    shown: bool,
    info: Option<Info>,
    always: bool,
    hot: Option<Hit>,
    tracking: bool,
    work: RECT,
    k: f32,
    acrylic: bool,
    opacity: f32,
    radius: f32,
    pub dirty: bool,
}

impl Prompt {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        Self {
            hwnd,
            layer: Layer::default(),
            backdrop,
            reveal: Spring::new(0.0, 480.0, 40.0),
            visible: false,
            shown: false,
            info: None,
            always: false,
            hot: None,
            tracking: false,
            work: RECT::default(),
            k: 1.0,
            acrylic: true,
            opacity: 0.55,
            radius: 8.0,
            dirty: false,
        }
    }

    pub fn configure(&mut self, acrylic: bool, opacity: f32, radius: f32) {
        self.acrylic = theme::style_backdrop(&self.backdrop, acrylic, opacity, radius);
        self.opacity = opacity.clamp(0.0, 1.0);
        self.radius = radius;
        self.dirty = true;
    }

    fn height(&self) -> f32 {
        let rows = self.info.as_ref().map_or(0, |i| i.actions().len());
        TOP + rows as f32 * ROW + FOOT
    }

    /// Asks what to do about `info`, above the taskbar of the screen whose free area is `work`.
    pub fn show(&mut self, info: Info, work: RECT, k: f32) {
        self.info = Some(info);
        self.always = false;
        self.hot = None;
        self.work = work;
        self.k = k;
        self.shown = true;
        if !self.visible {
            self.visible = true;
            self.reveal.snap(0.0);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ =
                    SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        self.reveal.set(1.0);
        self.arm();
        self.dirty = true;
    }

    fn arm(&self) {
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_HIDE, SHOW_MS, None);
        }
    }

    pub fn hide(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HIDE);
        }
        self.shown = false;
        self.reveal.set(0.0);
        self.dirty = true;
    }

    /// Drive `letter` was taken out: its prompt has nothing left to ask.
    pub fn drive_gone(&mut self, letter: char) {
        if self.shown && self.info.as_ref().is_some_and(|i| i.letter == letter) {
            self.hide();
        }
    }

    pub fn on_timer(&mut self) {
        // Not while the pointer rests on it.
        if self.hot.is_some() {
            self.arm();
        } else {
            self.hide();
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        let rows = self.info.as_ref()?.actions().len();
        if lx >= W - CLOSE - 6.0 && ly <= CLOSE + 6.0 {
            return Some(Hit::Close);
        }
        if (0.0..W).contains(&lx) && ly >= TOP {
            let i = ((ly - TOP) / ROW) as usize;
            if i < rows {
                return Some(Hit::Row(i));
            }
            if ly >= TOP + rows as f32 * ROW {
                return Some(Hit::Always);
            }
        }
        None
    }

    pub fn on_move(&mut self, x: i32, y: i32) {
        unsafe {
            if !self.tracking {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                self.tracking = TrackMouseEvent(&mut t).is_ok();
            }
        }
        let hot = self.hit(x, y);
        if hot != self.hot {
            self.hot = hot;
            self.dirty = true;
        }
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.hot = None;
        self.dirty = true;
        self.arm();
    }

    /// A click: the action picked, if it picked one (and the choice is kept
    /// when "Always do this" was ticked).
    pub fn on_click(&mut self, x: i32, y: i32) -> Option<Picked> {
        match self.hit(x, y)? {
            Hit::Close => self.hide(),
            Hit::Always => {
                self.always = !self.always;
                self.dirty = true;
            }
            Hit::Row(i) => {
                let info = self.info.clone()?;
                let action = *info.actions().get(i)?;
                if self.always {
                    remember(info.kind, action);
                }
                self.hide();
                return Some(Picked { info, action });
            }
        }
        None
    }

    pub fn wants_frame(&self) -> bool {
        self.visible && (self.dirty || !self.reveal.settled())
    }

    pub fn step(&mut self, dt: f32) -> bool {
        self.reveal.step(dt)
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        self.dirty = false;
        if !self.visible {
            return Ok(());
        }
        if !self.shown && self.reveal.value < 0.01 {
            self.visible = false;
            self.backdrop.hide();
            self.layer.release();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        let Some(info) = self.info.clone() else { return Ok(()) };
        let actions = info.actions();
        let h = self.height();
        let k = self.k;
        let (pw, ph) = ((W * k).ceil() as i32, (h * k).ceil() as i32);
        let reveal = self.reveal.value.clamp(0.0, 1.0);
        let margin = (MARGIN * k) as i32;
        let x = self.work.right - pw - margin;
        let y = self.work.bottom - ph - margin + ((1.0 - reveal) * 18.0 * k) as i32;
        let glass = self.acrylic && reveal > theme::GLASS_FROM;
        gfx.begin(&mut self.layer, pw, ph, k)?;
        {
            let p = gfx.painter();
            let f = &gfx.fonts;
            theme::panel(&p, 0.0, 0.0, W, h, self.radius, glass, self.opacity, 0.97, 1.0);
            p.text("AutoPlay", &f.small, PAD, 10.0, W - PAD * 2.0 - CLOSE, 18.0, Align::Left, Color::white(0.6));
            p.text(&info.title(), &f.body, PAD, 30.0, W - PAD * 2.0 - CLOSE, 22.0, Align::Left, Color::white(0.95));
            p.text(info.kind.what(), &f.small, PAD, 52.0, W - PAD * 2.0, 18.0, Align::Left, Color::white(0.65));
            // The ×, which only puts the prompt away.
            let (cx, cy) = (W - CLOSE / 2.0 - 8.0, CLOSE / 2.0 + 6.0);
            if self.hot == Some(Hit::Close) {
                p.rrect(cx - CLOSE / 2.0, cy - CLOSE / 2.0, CLOSE, CLOSE, 6.0, Color::white(0.1));
            }
            let a = if self.hot == Some(Hit::Close) { 0.8 } else { 0.4 };
            p.line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, Color::white(a), 1.3);
            p.line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, Color::white(a), 1.3);
            for (i, a) in actions.iter().enumerate() {
                let ry = TOP + i as f32 * ROW;
                if self.hot == Some(Hit::Row(i)) {
                    p.rrect(6.0, ry + 1.0, W - 12.0, ROW - 2.0, 6.0, Color::white(0.09));
                }
                p.text(a.label(), &f.body, PAD + 6.0, ry + 6.0, W - PAD * 2.0 - 6.0, 22.0, Align::Left, Color::white(0.92));
            }
            // "Always do this for ..."
            let fy = TOP + actions.len() as f32 * ROW;
            p.line(PAD, fy + 1.0, W - PAD, fy + 1.0, Color::white(0.1), 1.0);
            if self.hot == Some(Hit::Always) {
                p.rrect(6.0, fy + 4.0, W - 12.0, FOOT - 8.0, 6.0, Color::white(0.06));
            }
            let (bx, by) = (PAD + 6.0, fy + (FOOT - 16.0) / 2.0 + 1.0);
            if self.always {
                p.rrect(bx, by, 16.0, 16.0, 4.0, theme::accent());
                p.line(bx + 4.0, by + 8.5, bx + 7.0, by + 11.5, Color::white(1.0), 1.6);
                p.line(bx + 7.0, by + 11.5, bx + 12.5, by + 4.5, Color::white(1.0), 1.6);
            } else {
                p.stroke_rrect(bx + 0.5, by + 0.5, 15.0, 15.0, 4.0, Color::white(0.55), 1.0);
            }
            let text = format!("Always do this for {}", info.kind.plural());
            p.text(&text, &f.small, bx + 26.0, by - 1.0, W - bx - 26.0 - PAD, 18.0, Align::Left, Color::white(0.78));
        }
        let alpha = (reveal * 255.0) as u8;
        let shown = gfx.present(&self.layer, self.hwnd, POINT { x, y }, pw, ph, alpha);
        let screen = RECT { left: x, top: y, right: x + pw, bottom: y + ph };
        if !glass {
            self.backdrop.hold(screen);
        } else if self.backdrop.track(screen, None, self.hwnd) {
            self.dirty = true;
        }
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn unit_masks_are_drive_letters() {
        assert_eq!(letters(0), Vec::<char>::new());
        assert_eq!(letters(0b1), vec!['A']);
        assert_eq!(letters((1 << 4) | (1 << 25)), vec!['E', 'Z']);
    }

    #[test]
    fn a_dcim_folder_is_a_camera_card() {
        assert_eq!(kind_of(&names(&["dcim", "MISC"]), false), Kind::Card);
        assert_eq!(kind_of(&names(&["Documents", "photos.zip"]), false), Kind::Drive);
    }

    #[test]
    fn discs_are_told_by_their_folders() {
        assert_eq!(kind_of(&names(&["VIDEO_TS", "AUDIO_TS"]), true), Kind::Dvd);
        assert_eq!(kind_of(&names(&["BDMV", "CERTIFICATE"]), true), Kind::BluRay);
        assert_eq!(kind_of(&names(&["Track01.cda", "Track02.cda"]), true), Kind::AudioCd);
        assert_eq!(kind_of(&names(&["setup.exe"]), true), Kind::Disc);
        // A stick with a movie folder on it is still a stick.
        assert_eq!(kind_of(&names(&["VIDEO_TS"]), false), Kind::Drive);
    }

    #[test]
    fn windows_settings_are_read() {
        assert_eq!(from_windows("MSTakeNoAction", Kind::Drive), Decision::Do(Action::Nothing));
        assert_eq!(from_windows("MSOpenFolder", Kind::Drive), Decision::Do(Action::Open));
        assert_eq!(from_windows("MSPromptEachTime", Kind::Drive), Decision::Ask);
        assert_eq!(from_windows("", Kind::Card), Decision::Ask);
        assert_eq!(from_windows("MSImportPicturesAndVideos", Kind::Card), Decision::Do(Action::Import));
        // An import handler means nothing for a stick; another app's own handler asks.
        assert_eq!(from_windows("MSImportPicturesAndVideos", Kind::Drive), Decision::Ask);
        assert_eq!(from_windows("MSPlayDVDMovieOnArrival", Kind::Dvd), Decision::Do(Action::Play));
        assert_eq!(from_windows("SomeAppHandler", Kind::Drive), Decision::Ask);
    }

    #[test]
    fn choices_round_trip() {
        let list = vec![("card".to_string(), Action::Import), ("dvd".to_string(), Action::Play)];
        assert_eq!(parse_choices(&write_choices(&list)), list);
        // What isn't a choice is skipped, not fatal.
        assert_eq!(parse_choices("# note\nfoo\nbar = fly\ncard = open\n"), vec![("card".to_string(), Action::Open)]);
    }

    #[test]
    fn a_choice_replaces_the_one_before() {
        let list = with_choice(vec![("card".to_string(), Action::Import)], Kind::Card, Some(Action::Open));
        assert_eq!(list, vec![("card".to_string(), Action::Open)]);
        assert!(with_choice(list, Kind::Card, None).is_empty());
    }

    fn info(kind: Kind, can_eject: bool, play: bool) -> Info {
        Info { letter: 'E', label: "SANDISK".into(), kind, can_eject, play: play.then(|| "E:\\x".to_string()) }
    }

    #[test]
    fn what_is_offered_fits_the_drive() {
        assert_eq!(info(Kind::Drive, true, false).actions(), vec![Action::Open, Action::Eject, Action::Nothing]);
        assert_eq!(
            info(Kind::Card, true, false).actions(),
            vec![Action::Import, Action::Open, Action::Eject, Action::Nothing]
        );
        assert_eq!(info(Kind::Dvd, false, true).actions(), vec![Action::Play, Action::Open, Action::Nothing]);
    }

    #[test]
    fn drives_are_named_as_explorer_does() {
        assert_eq!(info(Kind::Drive, false, false).title(), "SANDISK (E:)");
        let mut i = info(Kind::AudioCd, false, false);
        i.label.clear();
        assert_eq!(i.title(), "Audio CD (E:)");
    }

    #[test]
    fn import_folders_are_named_for_the_day_and_the_card() {
        assert_eq!(import_name("EOS_DIGITAL", (2026, 12, 9)), "2026-12-09 EOS_DIGITAL");
        assert_eq!(import_name("", (2026, 1, 2)), "2026-01-02 Imported");
        assert_eq!(import_name("a/b:c.", (2026, 1, 2)), "2026-01-02 abc");
    }
}
