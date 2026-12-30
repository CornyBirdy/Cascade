//! Packages in Settings: what's behind their rows on Settings > Cascade >
//! Features (`features`, which lists them among Cascade's own features), and
//! the page under it, Add your own (`Ctl::Packages`): a box to install one
//! from a GitHub link or a zip on the PC, and "Make your own".
//!
//! The work (downloads, unpacking) runs on a thread, which tells Cascade
//! when it's done (`packages::changed`), so Start, Files and background
//! packages follow; the page picks up what it came back with on its next
//! frame (`pkg_poll`). What's being done, or what came of it, shows on the
//! package's own row; for one from a link or a file, on Add your own.
//!
//! A role package's switch is its old setting (Clips: `clips`), so the
//! switch here sends that setting like any other row's: Apps & gaming's
//! switch for it is the same switch. Off, a package is as good as
//! uninstalled: its page in Apps & gaming goes, Start stops listing it,
//! and only the Features page can turn it back on (see `packages`).
//!
//! "Make your own packages": Copy AI prompt (the SDK's prompt,
//! docs/sdk-prompt.md, for any AI chat), the SDK guide, and the Developer
//! mode switch, which adds Load a folder… (see `packages::dev`). A loaded
//! package's row has Reload and Unload instead of Update and Remove: its
//! folder is the developer's and is never deleted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::HSTRING;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, SetWindowTextW};

use super::{draw_switch, ease, edit_text, tree, Change, Ctl, Hit, Settings, FADE_KNOB};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::packages::{self, install, Package};
use crate::theme;

/// The key of the Packages row (and of its link box among `Settings::edits`).
pub(super) const ROW: &str = "packages";

/// A button for a package: what it does (and on which package, by its place
/// in the list).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum PkgPart {
    Install,
    File,
    Folder,
    Switch(usize),
    Open(usize),
    Settings(usize),
    Update(usize),
    Remove(usize),
    /// Install one of Cascade's own packages (by its place in `catalog::all`).
    Get(usize),
    /// Make your own: the Developer mode switch, Copy AI prompt, the guide,
    /// Load a folder…, and a loaded package's Reload and Unload.
    DevSwitch,
    CopyPrompt,
    Guide,
    LoadFolder,
    Reload(usize),
    Unload(usize),
}

/// The prompt that teaches an AI chat to make a package (cascade-pkg prompt prints the same).
const PROMPT: &str = include_str!("../../docs/sdk-prompt.md");
/// The SDK's guide.
const GUIDE: &str = "https://github.com/CornyBirdy/Cascade/blob/beta/docs/sdk.md";

/// A part of Add your own, top to bottom.
#[derive(Clone, Copy, PartialEq)]
enum Block {
    /// The link box, Install, From a file and the folder.
    Install,
    /// What's being done, or what last happened.
    Status,
    /// "Make your own", its card (AI prompt, guide, Developer mode), and
    /// Load a folder… while Developer mode is on.
    MakeLabel,
    Make,
    Load,
}

impl Block {
    fn h(self) -> f32 {
        match self {
            Block::Install => 112.0,
            Block::Status => 28.0,
            Block::MakeLabel => 36.0,
            Block::Make => 84.0,
            Block::Load => 72.0,
        }
    }
}

const GAP: f32 = 4.0;
/// Where the link box starts in the Install card, and its height.
const LINK_X: f32 = 56.0;
const LINK_Y: f32 = 62.0;
const LINK_H: f32 = 32.0;
/// Install, From a file and the folder button: their widths.
const INSTALL_W: f32 = 96.0;
const FILE_W: f32 = 128.0;
const FOLDER_W: f32 = 40.0;
/// How long a row asked for stays outlined, and Remove waits for its second click.
pub(super) const LIT_S: f32 = 2.5;
const CONFIRM_S: u64 = 4;

/// What a job on the thread came back with.
enum Done {
    Installed(Box<Result<packages::Manifest, String>>),
    /// A folder loaded in Developer mode.
    Loaded(Box<Result<packages::Manifest, String>>),
    Removed(String, Result<(), String>),
    /// Nothing to do (a file box closed without a file).
    Nothing,
}

/// The page's state, kept by the Settings window while it's open.
#[derive(Default)]
pub(super) struct PkgUi {
    /// The packages as last read, and those turned off (`packages::State`).
    list: Option<(Vec<Package>, Vec<String>)>,
    /// Developer mode, read with the list.
    dev_mode: bool,
    /// Updates found (id, tag), and whether they've been looked for.
    updates: Arc<Mutex<Option<Updates>>>,
    looked: bool,
    /// What's being done now ("Installing…"), and how far.
    pub(super) busy: Option<String>,
    /// The package it's being done to (none: one from a link, a file or a folder).
    pub(super) busy_on: Option<String>,
    progress: Arc<Mutex<(u64, u64)>>,
    done: Arc<Mutex<Option<Done>>>,
    /// The last thing that happened, and to which package (as `busy_on`).
    pub(super) status: Option<Status>,
    /// The package whose Remove was clicked once (a second click removes it).
    confirm: Option<(String, Instant)>,
    /// The package asked for (`packages::open_page`), outlined for a moment.
    pub(super) lit: Option<(String, Instant)>,
}

/// What last happened to a package.
#[derive(Clone)]
pub(super) struct Status {
    pub(super) text: String,
    /// It went wrong.
    pub(super) wrong: bool,
    pub(super) on: Option<String>,
}

impl PkgUi {
    /// The packages are read again when next asked for.
    pub(super) fn forget(&mut self) {
        self.list = None;
    }
}

/// Newer versions found: (id, tag).
type Updates = Vec<(String, String)>;

/// A button: what it does, where (x, y, w, h), its label.
pub(super) type Button = (PkgPart, (f32, f32, f32, f32), String);

/// A package's switch's knob, which eases between on and off, by a key that
/// lives as long as the window (a role's switch shares the setting's own).
pub(super) fn knob_key(p: &Package) -> &'static str {
    if let Some(r) = packages::role(&p.m.role) {
        return r.switch;
    }
    row_key(&p.m.id)
}

/// What search's rows for packages start their keys with (see `row_key`).
pub(super) const KEY: &str = "package:";

/// Package `id`'s key: its switch's knob, and its row in what search finds.
pub(super) fn row_key(id: &str) -> &'static str {
    thread_local! {
        static KEYS: std::cell::RefCell<HashMap<String, &'static str>> = Default::default();
    }
    KEYS.with(|k| {
        *k.borrow_mut().entry(id.to_string()).or_insert_with(|| Box::leak(format!("{KEY}{id}").into_boxed_str()))
    })
}

impl Settings {
    /// The packages (read once, again after a change) and which are off.
    pub(super) fn pkg_list(&self) -> (Vec<Package>, Vec<String>) {
        let mut ui = self.pkg.borrow_mut();
        if ui.list.is_none() {
            let state = packages::State::load();
            ui.dev_mode = state.dev_mode;
            ui.list = Some((packages::all(), state.off));
        }
        if !ui.looked {
            ui.looked = true;
            let with_source: Vec<Package> = packages::all()
                .into_iter()
                .filter(|p| p.dev.is_none() && p.m.source.as_ref().is_some_and(|s| !s.github.is_empty()))
                .collect();
            if !with_source.is_empty() {
                let (found, hwnd) = (ui.updates.clone(), self.hwnd.0 as isize);
                std::thread::spawn(move || {
                    let list = with_source
                        .iter()
                        .filter_map(|p| install::check(p).ok().flatten().map(|tag| (p.m.id.clone(), tag)))
                        .collect();
                    *found.lock().unwrap_or_else(|e| e.into_inner()) = Some(list);
                    // Drawn again, with their Update buttons.
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(hwnd as *mut _)), None, false);
                    }
                });
            }
        }
        ui.list.clone().unwrap_or_default()
    }

    /// Whether Developer mode is on (read with the list, not every frame).
    fn pkg_dev(&self) -> bool {
        self.pkg_list();
        self.pkg.borrow().dev_mode
    }

    /// Whether the search for updates has come back.
    pub(super) fn pkg_updates_known(&self) -> bool {
        self.pkg.borrow().updates.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// The newer version of `p` there is, if any.
    pub(super) fn pkg_update(&self, p: &Package) -> Option<String> {
        // A developer's copy is updated by building it.
        if p.dev.is_some() {
            return None;
        }
        // One of Cascade's own, older than the one beside this build.
        if let Some(c) = packages::catalog::get(&p.m.id).filter(|_| !p.bundled()) {
            if packages::newer(&c.version, &p.m.version) {
                return Some(c.version.clone());
            }
        }
        let ui = self.pkg.borrow();
        let found = ui.updates.lock().unwrap_or_else(|e| e.into_inner());
        found.as_ref()?.iter().find(|(i, _)| *i == p.m.id).map(|(_, tag)| tag.clone())
    }

    /// Whether Add your own has something to say: a job running, or what
    /// happened to a package without a row (one with a row says it there).
    fn pkg_says_here(&self) -> bool {
        let ui = self.pkg.borrow();
        ui.busy.is_some() || ui.status.as_ref().is_some_and(|s| s.on.is_none())
    }

    /// What's being done, with how far along it is.
    pub(super) fn pkg_progress(&self) -> Option<String> {
        let ui = self.pkg.borrow();
        let label = ui.busy.as_ref()?;
        let (a, t) = *ui.progress.lock().unwrap_or_else(|e| e.into_inner());
        Some(if let Some(pct) = (a * 100).checked_div(t) {
            format!("{label} {pct}%")
        } else if a > 0 {
            format!("{label} {}", crate::appwin::size_text(a))
        } else {
            label.clone()
        })
    }

    fn pkg_blocks(&self) -> Vec<Block> {
        let mut out = vec![Block::Install];
        if self.pkg_says_here() {
            out.push(Block::Status);
        }
        out.extend([Block::MakeLabel, Block::Make]);
        if self.pkg_dev() {
            out.push(Block::Load);
        }
        out
    }

    /// The Packages row's height.
    pub(super) fn pkg_height(&self) -> f32 {
        self.pkg_blocks().iter().map(|b| b.h() + GAP).sum::<f32>() - GAP
    }

    /// The link box's place (x, y, w, h) on row `i`.
    pub(super) fn pkg_link_rect(&self, i: usize) -> (f32, f32, f32, f32) {
        let (x, y, w, _) = self.ctl_rect(i, &Ctl::Packages);
        let buttons = INSTALL_W + FILE_W + FOLDER_W + 2.0 * 8.0;
        (x + LINK_X, y + LINK_Y, (w - LINK_X - 16.0 - buttons - 8.0).max(80.0), LINK_H)
    }

    /// The buttons of a block at (x, y), `w` wide.
    fn pkg_buttons(b: Block, x: f32, y: f32, w: f32) -> Vec<Button> {
        let h = b.h();
        match b {
            Block::Install => {
                let by = y + LINK_Y;
                let fx = x + w - 16.0 - FOLDER_W;
                let ix = fx - 8.0 - FILE_W - 8.0 - INSTALL_W;
                vec![
                    (PkgPart::Install, (ix, by, INSTALL_W, LINK_H), "Install".into()),
                    (PkgPart::File, (fx - 8.0 - FILE_W, by, FILE_W, LINK_H), "From a file\u{2026}".into()),
                    (PkgPart::Folder, (fx, by, FOLDER_W, LINK_H), String::new()),
                ]
            }
            Block::Make => {
                // Right to left from the Developer mode switch.
                let by = y + (h - 32.0) / 2.0;
                let gx = x + w - 16.0 - 40.0 - 20.0 - 80.0;
                vec![
                    (PkgPart::Guide, (gx, by, 80.0, 32.0), "Guide".into()),
                    (PkgPart::CopyPrompt, (gx - 8.0 - 140.0, by, 140.0, 32.0), "Copy AI prompt".into()),
                ]
            }
            Block::Load => {
                let by = y + (h - 32.0) / 2.0;
                vec![(PkgPart::LoadFolder, (x + w - 16.0 - 136.0, by, 136.0, 32.0), "Load a folder\u{2026}".into())]
            }
            _ => Vec::new(),
        }
    }

    /// What can be done with package `k` (`p`) besides its switch, its
    /// settings and an update, for the panel under its row: (what, label).
    pub(super) fn pkg_actions(&self, p: &Package, k: usize, on: bool) -> Vec<(PkgPart, &'static str)> {
        let mut out = Vec::new();
        if on && !p.m.start.is_empty() && p.usable() {
            out.push((PkgPart::Open(k), "Open"));
        }
        if p.dev.is_some() {
            if on && p.m.host.is_some() {
                out.push((PkgPart::Reload(k), "Reload"));
            }
            out.push((PkgPart::Unload(k), "Unload"));
        } else if !p.bundled() {
            let confirm = &self.pkg.borrow().confirm;
            let armed = confirm.as_ref().is_some_and(|(id, t)| *id == p.m.id && t.elapsed().as_secs() < CONFIRM_S);
            out.push((PkgPart::Remove(k), if armed { "Remove?" } else { "Remove" }));
        }
        out
    }

    /// The Developer mode switch on its card at (x, y), `w` wide.
    fn pkg_dev_switch(x: f32, y: f32, w: f32) -> (f32, f32, f32, f32) {
        (x + w - 16.0 - 40.0, y + (Block::Make.h() - 20.0) / 2.0, 40.0, 20.0)
    }

    /// What keeps package `p` from working, if anything.
    pub(super) fn pkg_problem(p: &Package) -> Option<String> {
        if !p.fits() {
            return Some(format!("Needs Cascade build {} or later", p.m.min_cascade));
        }
        if p.bundled() || p.usable() {
            return None;
        }
        Some(match &p.dev {
            Some(link) => format!("No build of {} in {} yet: build it (cargo build)", p.m.entry, link.dir),
            None => format!("{} is missing: install it again", p.m.entry),
        })
    }

    /// What's installed of package `p`: its version, who it's by, what of
    /// Cascade's it can see.
    pub(super) fn pkg_state(&self, p: &Package) -> String {
        if let Some(link) = &p.dev {
            let again = if p.m.host.is_some() { " \u{b7} restarts when you rebuild it" } else { "" };
            return format!("Developer copy {} from {}{again}", p.m.version, link.dir);
        }
        let mut s = if p.bundled() {
            "Part of Cascade".to_string()
        } else if packages::role(&p.m.role).is_some() {
            format!("Installed {}, in place of Cascade's built-in copy", p.m.version)
        } else {
            format!("Installed {}", p.m.version)
        };
        if let Some(tag) = self.pkg_update(p) {
            s += &format!(" \u{b7} {tag} is out");
        }
        if !p.m.publisher.is_empty() && !p.bundled() {
            s += &format!(" \u{b7} by {}", p.m.publisher);
        }
        // What of Cascade's it can see (see `packages::share`).
        let sees = p.m.host.as_ref().map(|h| crate::packages::share::sees(&h.events)).unwrap_or_default();
        if !sees.is_empty() {
            s += &format!(" \u{b7} sees {sees}");
        }
        s
    }

    /// Draws Add your own in `area` (row `i`).
    pub(super) fn paint_packages(
        &self,
        p: &Painter,
        f: &Fonts,
        i: usize,
        area: (f32, f32, f32, f32),
    ) {
        let (x, w) = (area.0, area.2);
        let mut y = area.1;
        let white = Color::white(0.95);
        let dim = Color::white(0.6);
        let accent = theme::accent();
        let bad = Color(1.0, 0.6, 0.5, 1.0);
        for b in self.pkg_blocks() {
            let h = b.h();
            if matches!(b, Block::Install | Block::Make | Block::Load) {
                self.card(p, x, y, w, h, 6.0, 0.0);
                if !theme::layers() {
                    p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 6.0, Color(0.0, 0.0, 0.0, 0.22), 1.0);
                }
            }
            match b {
                Block::Install => {
                    crate::ui::fluent(p, f, 0xE896, x + 30.0, y + 30.0, 16.0, white, || {});
                    p.text("Install a package", &f.body, x + 56.0, y + 14.0, w - 72.0, 20.0, Align::Left, white);
                    p.text(
                        "Paste a GitHub repo (owner/repo) or a link to a package's zip, or pick a zip on this PC.",
                        &f.small,
                        x + 56.0,
                        y + 35.0,
                        w - 72.0,
                        18.0,
                        Align::Left,
                        dim,
                    );
                    // The box the link is typed in (the text box sits on it).
                    let (bx, by, bw, bh) = self.pkg_link_rect(i);
                    p.rrect(bx, by, bw, bh, 6.0, Color(0.17, 0.17, 0.17, 1.0));
                    p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 6.0, Color::white(0.12), 1.0);
                }
                Block::Status => {
                    let said = self.pkg.borrow().status.clone();
                    let (text, c) = match (self.pkg_progress(), said) {
                        (Some(text), _) => (text, accent),
                        (None, Some(s)) => (s.text, if s.wrong { bad } else { Color::white(0.75) }),
                        _ => (String::new(), dim),
                    };
                    p.text(&text, &f.small, x + 4.0, y, w - 8.0, h, Align::Left, c);
                }
                Block::MakeLabel => {
                    p.text("Make your own", &f.label, x + 2.0, y + 10.0, w, 22.0, Align::Left, Color::white(0.9));
                }
                Block::Make => {
                    let dev = self.pkg_dev();
                    p.circle(x + 30.0, y + h / 2.0, 18.0, Color::white(0.06));
                    crate::ui::fluent(p, f, 0xE943, x + 30.0, y + h / 2.0, 16.0, if dev { accent } else { dim }, || {});
                    let left = Self::pkg_buttons(b, x, y, w)
                        .iter()
                        .map(|(_, (bx, ..), _)| *bx)
                        .fold(x + w - 16.0 - 40.0 - 20.0, f32::min);
                    let tw = (left - 12.0 - (x + 56.0)).max(40.0);
                    p.text("Make your own packages", &f.body, x + 56.0, y + 12.0, tw, 20.0, Align::Left, white);
                    p.text(
                        "Copy the AI prompt into any AI chat and say what you want, or build one with the SDK.",
                        &f.small,
                        x + 56.0,
                        y + 33.0,
                        tw,
                        18.0,
                        Align::Left,
                        dim,
                    );
                    let mode = if dev {
                        "Developer mode is on"
                    } else {
                        "Developer mode: load packages from your own folders"
                    };
                    p.text(mode, &f.small, x + 56.0, y + 53.0, tw, 18.0, Align::Left, Color::white(0.45));
                    let (sx, sy, ..) = Self::pkg_dev_switch(x, y, w);
                    let tt = {
                        let mut knobs = self.knobs.borrow_mut();
                        let e = knobs.entry("packages_dev").or_insert((dev as u8 as f32, dev as u8 as f32));
                        e.1 = dev as u8 as f32;
                        ease(e.0)
                    };
                    let hit = Hit::Pkg(i, PkgPart::DevSwitch);
                    let held = self.fade("packages_dev", FADE_KNOB, self.pressed == Some(hit));
                    draw_switch(p, sx, sy, tt, self.glow(hit), held);
                }
                Block::Load => {
                    crate::ui::fluent(p, f, 0xE8B7, x + 30.0, y + h / 2.0, 16.0, white, || {});
                    let tw = (w - 16.0 - 136.0 - 12.0 - 56.0).max(40.0);
                    p.text("Load a package's folder", &f.body, x + 56.0, y + 14.0, tw, 20.0, Align::Left, white);
                    p.text(
                        "Runs it from where you build it, with no zip, and restarts it each time you rebuild it.",
                        &f.small,
                        x + 56.0,
                        y + 37.0,
                        tw,
                        18.0,
                        Align::Left,
                        dim,
                    );
                }
            }
            let busy = self.pkg.borrow().busy.is_some();
            for (part, (bx, by, bw, bh), label) in Self::pkg_buttons(b, x, y, w) {
                let hit = Hit::Pkg(i, part);
                let held = self.pressed == Some(hit);
                let lit = self.glow(hit);
                let primary = matches!(part, PkgPart::Install | PkgPart::LoadFolder) && !busy;
                let fill = if primary {
                    accent.alpha(if held { 0.8 } else { 0.9 + 0.1 * lit })
                } else {
                    Color::white(if held { 0.035 } else { 0.06 + 0.035 * lit })
                };
                p.rrect(bx, by, bw, bh, 5.0, fill);
                p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 5.0, Color::white(0.08), 1.0);
                if part == PkgPart::Folder {
                    crate::ui::fluent(p, f, 0xE838, bx + bw / 2.0, by + bh / 2.0, 16.0, white, || {});
                } else {
                    p.text(&label, &f.body, bx, by, bw, bh, Align::Center, white);
                }
            }
            y += h + GAP;
        }
    }

    /// What the pointer's on in the Packages row `i`.
    pub(super) fn pkg_hit(&self, i: usize, area: (f32, f32, f32, f32), lx: f32, ly: f32) -> Option<Hit> {
        let inside = |(x, y, w, h): (f32, f32, f32, f32)| lx >= x && lx < x + w && ly >= y && ly < y + h;
        let mut y = area.1;
        for b in self.pkg_blocks() {
            for (part, rect, _) in Self::pkg_buttons(b, area.0, y, area.2) {
                if inside(rect) {
                    return Some(Hit::Pkg(i, part));
                }
            }
            if b == Block::Make {
                let (sx, sy, sw, sh) = Self::pkg_dev_switch(area.0, y, area.2);
                if inside((sx - 6.0, sy - 8.0, sw + 12.0, sh + 16.0)) {
                    return Some(Hit::Pkg(i, PkgPart::DevSwitch));
                }
            }
            y += b.h() + GAP;
        }
        None
    }

    /// The link box (a text box of the window's, see `sync_edits`).
    fn pkg_edit(&self) -> Option<HWND> {
        self.edits.iter().find(|(_, key, _)| *key == ROW).map(|(h, ..)| *h)
    }

    /// Sets up a new link box: its hint.
    pub(super) fn pkg_adopt_edit(e: HWND) {
        let cue = HSTRING::from("owner/repo, or a link to a zip");
        unsafe {
            // EM_SETCUEBANNER: the hint while it's empty.
            SendMessageW(e, 0x1501, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));
        }
    }

    fn pkg_job(&mut self, on: Option<&str>, label: &str, job: impl FnOnce(&dyn Fn(u64, u64)) -> Done + Send + 'static) {
        let mut ui = self.pkg.borrow_mut();
        if ui.busy.is_some() {
            return;
        }
        ui.busy = Some(label.to_string());
        ui.busy_on = on.map(str::to_string);
        ui.status = None;
        *ui.progress.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
        let (progress, done) = (ui.progress.clone(), ui.done.clone());
        // How far, for whoever opens the notch to see (once it's downloading).
        let (seen, title) = (progress.clone(), label.trim_end_matches('\u{2026}').to_string());
        let row = crate::bgtasks::follow(
            packages::BOX,
            Some(self.hwnd),
            move || {
                let (a, b) = *seen.lock().unwrap_or_else(|e| e.into_inner());
                let frac = (b > 0).then_some(a as f32 / b as f32);
                (a > 0).then(|| crate::bgtasks::State { title: title.clone(), note: String::new(), frac })
            },
            None,
        );
        std::thread::spawn(move || {
            let _row = row;
            let report = |a: u64, b: u64| *progress.lock().unwrap_or_else(|e| e.into_inner()) = (a, b);
            let r = job(&report);
            // Cascade hears of it even if Settings was closed meanwhile.
            if !matches!(r, Done::Nothing) {
                packages::changed();
            }
            *done.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        });
    }

    /// Says what happened, on package `on`'s row (or Add your own).
    fn pkg_say(&mut self, on: Option<&str>, text: String, wrong: bool) {
        self.pkg.borrow_mut().status = Some(Status { text, wrong, on: on.map(str::to_string) });
    }

    /// A button for a package was pressed (a role package's switch
    /// is its setting, which comes back as a change to save).
    pub(super) fn pkg_press(&mut self, part: PkgPart, get: &dyn Fn(&str) -> String) -> Option<Change> {
        let (list, off) = self.pkg_list();
        if !matches!(part, PkgPart::Remove(_)) {
            self.pkg.borrow_mut().confirm = None;
        }
        let pick = |k: usize| list.get(k).cloned();
        let mut change = None;
        match part {
            PkgPart::Install => {
                let link = self.pkg_edit().map(edit_text).unwrap_or_default();
                if link.trim().is_empty() {
                    self.pkg_say(None, "Paste a GitHub repo (owner/repo) or a link to a package's zip first.".into(), true);
                } else {
                    self.pkg_job(None, "Installing\u{2026}", move |progress| {
                        Done::Installed(Box::new(install::from_link(&link, progress)))
                    });
                }
            }
            PkgPart::File => self.pkg_job(None, "Installing from a file\u{2026}", |_| {
                let _ = unsafe {
                    windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                    )
                };
                match crate::shell::choose_file("Install a package", &[("Cascade packages (*.zip)", "*.zip")]) {
                    Some(zip) => Done::Installed(Box::new(install::from_zip(&zip))),
                    None => Done::Nothing,
                }
            }),
            PkgPart::Get(k) => {
                let m = packages::catalog::all().get(k)?;
                self.pkg_job(Some(&m.id), &format!("Installing {}\u{2026}", m.name), move |progress| {
                    Done::Installed(Box::new(install::from_catalog(&m.id, progress)))
                });
            }
            PkgPart::Folder => {
                let _ = std::fs::create_dir_all(packages::dir());
                crate::appwin::launch(&["--files", &packages::dir().to_string_lossy()]);
            }
            PkgPart::Switch(k) => {
                let pk = pick(k)?;
                let on = pkg_on(&pk, &off, get);
                let name = pk.m.name.clone();
                match packages::role(&pk.m.role) {
                    // Saved (and acted on: capture stops, Start and Apps & gaming
                    // follow) as the setting it is.
                    Some(r) => change = Some(Change::Set(r.switch, (!on).to_string())),
                    None => {
                        packages::set_on(&pk, !on);
                        packages::changed();
                        self.pkg.borrow_mut().list = None;
                    }
                }
                self.pkg_say(
                    Some(&pk.m.id),
                    if on {
                        format!(
                            "{name} is off: it doesn't run, and Start and Settings don't show it until it's on again."
                        )
                    } else {
                        format!("{name} is on.")
                    },
                    false,
                );
            }
            PkgPart::Open(k) => packages::open_entry(&pick(k)?.m.id, 0),
            PkgPart::Settings(k) => packages::open_settings(&pick(k)?.m.id),
            PkgPart::Update(k) => {
                let pk = pick(k)?;
                self.pkg_job(Some(&pk.m.id.clone()), &format!("Updating {}\u{2026}", pk.m.name), move |progress| {
                    Done::Installed(Box::new(install::update(&pk, progress)))
                });
            }
            PkgPart::DevSwitch => {
                let on = !self.pkg_dev();
                packages::dev::set_on(on);
                packages::changed();
                self.pkg.borrow_mut().list = None;
                self.pkg_say(
                    None,
                    if on {
                        "Developer mode is on: Load a folder\u{2026} runs a package straight from where you build it."
                            .into()
                    } else {
                        "Developer mode is off: packages loaded from folders don't run until it's on again.".into()
                    },
                    false,
                );
            }
            PkgPart::CopyPrompt => {
                crate::shell::copy_text(PROMPT);
                self.pkg_say(
                    None,
                    "Copied the AI prompt. Paste it into any AI chat (Claude, ChatGPT, \u{2026}) and say what the package should do."
                        .into(),
                    false,
                );
            }
            PkgPart::Guide => crate::shell::open(GUIDE),
            PkgPart::LoadFolder => self.pkg_job(None, "Loading a folder\u{2026}", |_| {
                let _ = unsafe {
                    windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                    )
                };
                match crate::shell::choose_folder("Load a package's folder") {
                    Some(dir) => Done::Loaded(Box::new(packages::dev::load(&dir))),
                    None => Done::Nothing,
                }
            }),
            PkgPart::Reload(k) => {
                let pk = pick(k)?;
                packages::dev::reload(Some(&pk));
                self.pkg_say(Some(&pk.m.id), format!("Restarting {} from its newest build.", pk.m.name), false);
            }
            PkgPart::Unload(k) => {
                let pk = pick(k)?;
                packages::dev::unload(&pk);
                packages::changed();
                self.pkg.borrow_mut().list = None;
                self.pkg_say(Some(&pk.m.id), format!("{} is unloaded. Its folder is left as it is.", pk.m.name), false);
            }
            PkgPart::Remove(k) => {
                let pk = pick(k)?;
                let armed = self
                    .pkg
                    .borrow()
                    .confirm
                    .as_ref()
                    .is_some_and(|(id, t)| *id == pk.m.id && t.elapsed().as_secs() < CONFIRM_S);
                if armed {
                    self.pkg.borrow_mut().confirm = None;
                    let name = pk.m.name.clone();
                    self.pkg_job(Some(&pk.m.id.clone()), &format!("Removing {name}\u{2026}"), move |_| {
                        Done::Removed(name, install::remove(&pk))
                    });
                } else {
                    self.pkg.borrow_mut().confirm = Some((pk.m.id.clone(), Instant::now()));
                }
            }
        }
        self.fit.borrow_mut().section = None;
        self.invalidate();
        change
    }

    /// Picks up a finished job (each frame while the page is busy).
    pub(super) fn pkg_poll(&mut self) {
        let done = {
            let ui = self.pkg.borrow();
            let d = ui.done.lock().unwrap_or_else(|e| e.into_inner()).take();
            d
        };
        let Some(done) = done else { return };
        let (status, installed) = match done {
            Done::Loaded(r) => match *r {
                Ok(m) => {
                    self.pkg.borrow_mut().lit = Some((m.id.clone(), Instant::now()));
                    packages::reload();
                    if let Some(p) = packages::get(&m.id).filter(packages::options::needs_setup) {
                        packages::open_settings(&p.m.id);
                    }
                    let again = if m.host.is_some() { " It restarts each time you rebuild it." } else { "" };
                    (Some((format!("{} is loaded from its folder.{again}", m.name), false)), false)
                }
                Err(e) => (Some((e, true)), false),
            },
            Done::Installed(r) => match *r {
                Ok(m) => {
                    self.pkg.borrow_mut().lit = Some((m.id.clone(), Instant::now()));
                    if let Some(found) = self.pkg.borrow().updates.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                        found.retain(|(id, _)| *id != m.id);
                    }
                    // A package that signs in to something opens its settings straight away.
                    packages::reload();
                    if let Some(p) = packages::get(&m.id).filter(packages::options::needs_setup) {
                        packages::open_settings(&p.m.id);
                    }
                    let text = if m.widgets.is_empty() {
                        format!("{} {} is installed.", m.name, m.version)
                    } else {
                        format!("{} {} is installed. Its cards are in the widgets panel's Add widget.", m.name, m.version)
                    };
                    (Some((text, false)), true)
                }
                Err(e) => (Some((e, true)), false),
            },
            Done::Removed(name, r) => match r {
                Ok(()) => (Some((format!("{name} is removed."), false)), false),
                Err(e) => (Some((e, true)), false),
            },
            Done::Nothing => (None, false),
        };
        if installed {
            if let Some(e) = self.pkg_edit() {
                unsafe {
                    let _ = SetWindowTextW(e, &HSTRING::new());
                }
            }
        }
        {
            let mut ui = self.pkg.borrow_mut();
            ui.busy = None;
            let on = ui.busy_on.take();
            ui.status = status.map(|(text, wrong)| Status { text, wrong, on });
            ui.list = None;
        }
        self.fit.borrow_mut().section = None;
        self.invalidate();
    }

    /// The pages need frames: a job running (wherever Settings is, so its
    /// end is picked up), a row outlined, Remove waiting.
    pub(super) fn pkg_moving(&self) -> bool {
        let ui = self.pkg.borrow();
        if ui.busy.is_some() {
            return true;
        }
        self.section == tree::FEATURES
            && (ui.lit.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs_f32() < LIT_S + 0.2)
                || ui.confirm.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs() <= CONFIRM_S))
    }

    /// Packages or their settings changed elsewhere: read them again. A
    /// package's page that was open goes with it once it's off.
    pub fn packages_changed(&mut self, get: &dyn Fn(&str) -> String) {
        self.pkg.borrow_mut().list = None;
        if page_off(self.section, get) {
            self.back(get);
        }
        self.fit.borrow_mut().section = None;
        self.invalidate();
    }
}

/// Whether `p` is on: a role's setting, or not in the list of those off.
pub(super) fn pkg_on(p: &Package, off: &[String], get: &dyn Fn(&str) -> String) -> bool {
    match packages::role(&p.m.role) {
        Some(r) => get(r.switch) == "true",
        None => !off.contains(&p.m.id),
    }
}

/// Whether page `s` belongs to a package that's off (it's hidden, and not
/// found by search, until the package is on again).
pub(super) fn page_off(s: usize, get: &dyn Fn(&str) -> String) -> bool {
    tree::get(s).is_some_and(|g| packages::ROLES.iter().any(|r| r.page == g.key && get(r.switch) != "true"))
}
