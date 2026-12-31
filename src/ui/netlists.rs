//! Controls' Wi-Fi and Bluetooth lists, and their pages: everything you'd
//! otherwise go to Windows for. Wi-Fi: the networks in range, a password
//! typed into the notch, hidden networks, a network's details, disconnecting
//! and forgetting. Bluetooth: your devices (battery, connect, disconnect,
//! remove) and Add device, which looks nearby and pairs with Cascade's own
//! questions (see `bt`).
//!
//! The notch takes no focus, so a page with a text box asks for the keys
//! (`take_keys`) while it's open and gives them back when it closes.

use super::*;

/// Which page of the Wi-Fi list shows.
#[derive(Clone, PartialEq)]
pub(super) enum WifiPage {
    List,
    /// A password for a network Windows doesn't know yet.
    Password(wifi::Net),
    /// A hidden network's name and password.
    Hidden,
    /// A network's details (its name).
    Details(String),
}

/// Which page of the Bluetooth list shows.
#[derive(Clone, PartialEq)]
pub(super) enum BtPage {
    List,
    /// Looking for devices nearby to pair.
    Add,
    /// A paired device (its id).
    Device(String),
}

/// The text boxes on a page: what's typed in each, the one with the keys,
/// and whether a password shows as typed.
#[derive(Default)]
pub(super) struct Field {
    texts: [String; 2],
    focus: usize,
    reveal: bool,
}

/// What a page that isn't a list shows, top to bottom.
struct Form {
    title: String,
    /// A line or two about what to do.
    text: Option<String>,
    /// A code shown large (a Bluetooth PIN to compare or type).
    code: Option<String>,
    /// (label, value) rows: a network's or device's details.
    lines: Vec<(&'static str, String)>,
    /// Text boxes: (hint, it's secret).
    boxes: Vec<(&'static str, bool)>,
    /// The buttons: the main one, and the other (Cancel, Forget, Remove).
    go: Option<String>,
    alt: Option<String>,
}

/// Where a form's parts are (content-relative y).
struct FormLayout {
    text: f32,
    code: f32,
    lines: f32,
    boxes: Vec<f32>,
    note: f32,
    foot: f32,
    total: f32,
}

/// Where a list's parts are (content-relative y).
struct ListLayout {
    top: f32,
    rows: usize,
    note: f32,
    foot: f32,
    total: f32,
}

const HEAD_Y: f32 = 14.0;
const BODY: f32 = 60.0;
const BOX_H: f32 = 36.0;
const LINE: f32 = 24.0;

impl App {
    // ------------------------------------------------------------ keys --

    /// Gives the notch the keys (a text box is showing) or takes them back.
    pub(super) fn take_keys(&mut self, on: bool) {
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            let want = if on { ex & !WS_EX_NOACTIVATE.0 } else { ex | WS_EX_NOACTIVATE.0 };
            if want != ex {
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, want as i32);
            }
            if on {
                launcher::force_foreground(self.hwnd);
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(self.hwnd));
                // Clicking away closes it, as with Controls opened by Win+A.
                self.pinned = true;
                let _ = KillTimer(Some(self.hwnd), TIMER_COLLAPSE);
            }
        }
    }

    /// Opens a page with `n` text boxes (none: the keys go back).
    fn boxes(&mut self, n: usize) {
        if n == 0 {
            if self.field.take().is_some() {
                self.take_keys(false);
            }
        } else {
            self.field = Some(Field::default());
            self.take_keys(true);
        }
    }

    /// The lists closed (with the notch, or Back): every page goes with them.
    pub(super) fn close_pages(&mut self) {
        if self.bt_page == BtPage::Add {
            bt::send(bt::Cmd::Search(false));
        }
        self.wifi_page = WifiPage::List;
        self.bt_page = BtPage::List;
        self.armed = false;
        self.boxes(0);
    }

    /// The notch lost the keys to another window: the page stays, but it
    /// closes with the notch as usual.
    pub(super) fn on_keys_lost(&mut self) {
        if self.field.is_some() {
            self.on_timer(TIMER_COLLAPSE);
        }
    }

    /// A character typed while a text box has the keys. True if taken.
    pub(super) fn net_char(&mut self, c: char) -> bool {
        let Some(f) = &mut self.field else { return false };
        let limit = match (&self.wifi_page, f.focus) {
            (WifiPage::Hidden, 0) => 32,
            _ if self.bt_open => 16,
            _ => 63,
        };
        let t = &mut f.texts[f.focus];
        match c {
            // Ctrl+V: the clipboard's text, on one line.
            '\u{16}' => {
                let clip = crate::tools::win::clipboard_text().unwrap_or_default();
                for ch in clip.chars().filter(|c| !c.is_control()) {
                    if t.len() + ch.len_utf8() <= limit {
                        t.push(ch);
                    }
                }
            }
            // Ctrl+Backspace (and Ctrl+A then typing, near enough): all of it.
            '\u{7f}' => t.clear(),
            c if !c.is_control() && t.len() + c.len_utf8() <= limit => t.push(c),
            _ => return true,
        }
        self.dirty = true;
        true
    }

    /// A key pressed while a text box has the keys. True if taken.
    pub(super) fn net_key(&mut self, vk: u16) -> bool {
        let boxes = self.form().map_or(1, |form| form.boxes.len().max(1));
        let Some(f) = &mut self.field else { return false };
        match vk {
            0x08 => {
                f.texts[f.focus].pop();
            }
            0x09 => {
                f.focus = (f.focus + 1) % boxes;
            }
            0x0D => {
                self.net_click(Hot::Go);
            }
            0x1B => {
                self.net_click(Hot::Alt);
            }
            _ => return false,
        }
        self.dirty = true;
        self.retarget();
        true
    }

    // ---------------------------------------------------------- reports --

    /// The Wi-Fi report changed: a page waiting on it moves on.
    pub(super) fn on_wifi_report(&mut self) {
        if self.wifi.joining.is_some() {
            return;
        }
        let Some(joined) = self.wifi.joined.as_deref() else { return };
        let done = match &self.wifi_page {
            WifiPage::Password(net) => net.ssid == joined,
            WifiPage::Hidden => self.field.as_ref().is_some_and(|f| f.texts[0].trim() == joined),
            _ => false,
        };
        if done {
            self.wifi_page = WifiPage::List;
            self.boxes(0);
        }
    }

    /// The Bluetooth report changed: a PIN to type gets a box (and the keys).
    pub(super) fn on_bt_report(&mut self) {
        let typing = matches!(self.bt.prompt.as_ref().map(|p| &p.ask), Some(bt::Ask::TypeHere));
        if self.bt_open && typing && self.field.is_none() {
            self.boxes(1);
        } else if !typing && self.bt_open && self.field.is_some() {
            self.boxes(0);
        }
        // A device that's gone (removed) takes its page with it.
        if let BtPage::Device(id) = &self.bt_page {
            if !self.bt.devices.iter().any(|d| &d.id == id) {
                self.bt_page = BtPage::List;
            }
        }
    }

    /// The name of the first connected Bluetooth device, for its tile.
    pub(super) fn bt_connected(&self) -> Option<&str> {
        self.bt.devices.iter().find(|d| d.connected).map(|d| d.name.as_str())
    }

    // ------------------------------------------------------------- forms --

    /// The page showing, when it's a form rather than a list.
    fn form(&self) -> Option<Form> {
        if self.bt_open {
            if let Some(pr) = &self.bt.prompt {
                let (text, code, boxes, go) = match &pr.ask {
                    bt::Ask::Compare(pin) => (
                        format!("Check that {} shows this code too. Pair only if it does.", pr.name),
                        Some(pin.clone()),
                        vec![],
                        Some("They match".to_string()),
                    ),
                    bt::Ask::TypeThere(pin) => (
                        format!("Type this code on {}, then press Enter on it.", pr.name),
                        Some(pin.clone()),
                        vec![],
                        None,
                    ),
                    bt::Ask::TypeHere => (
                        format!("Type the PIN for {}. It's often 0000 or 1234, or shown on the device.", pr.name),
                        None,
                        vec![("PIN", false)],
                        Some("Pair".to_string()),
                    ),
                };
                return Some(Form {
                    title: format!("Pair {}", pr.name),
                    text: Some(text),
                    code,
                    lines: vec![],
                    boxes,
                    go,
                    alt: Some("Cancel".into()),
                });
            }
            let BtPage::Device(id) = &self.bt_page else { return None };
            let d = self.bt.devices.iter().find(|d| &d.id == id)?;
            let mut lines =
                vec![("Status", if d.connected { "Connected".to_string() } else { "Not connected".into() })];
            if let Some(b) = d.battery {
                lines.push(("Battery", format!("{b}%")));
            }
            lines.push(("Type", d.kind.label().to_string()));
            let text = (!d.audio).then(|| "It connects by itself when it's on and nearby.".to_string());
            return Some(Form {
                title: d.name.clone(),
                text,
                code: None,
                lines,
                boxes: vec![],
                go: d.audio.then(|| if d.connected { "Disconnect" } else { "Connect" }.to_string()),
                alt: Some(if self.armed { "Remove? Click again" } else { "Remove device" }.into()),
            });
        }
        if !self.wifi_open {
            return None;
        }
        match &self.wifi_page {
            WifiPage::List => None,
            WifiPage::Password(net) => {
                let text = if self.wifi.refused.as_deref() == Some(net.ssid.as_str()) {
                    "That didn't work. Check the password and try again.".to_string()
                } else {
                    format!("Enter the password for {} ({}).", net.ssid, wifi::security(net.auth))
                };
                Some(Form {
                    title: net.ssid.clone(),
                    text: Some(text),
                    code: None,
                    lines: vec![],
                    boxes: vec![("Password", true)],
                    go: Some("Connect".into()),
                    alt: Some("Cancel".into()),
                })
            }
            WifiPage::Hidden => Some(Form {
                title: "Hidden network".into(),
                text: Some("For a network that doesn't show its name. Leave the password empty if it's open.".into()),
                code: None,
                lines: vec![],
                boxes: vec![("Network name", false), ("Password", true)],
                go: Some("Connect".into()),
                alt: Some("Cancel".into()),
            }),
            WifiPage::Details(ssid) => {
                let net = self.wifi.nets.iter().find(|n| &n.ssid == ssid);
                let mut lines = Vec::new();
                let status = match net {
                    Some(n) if n.connected => "Connected",
                    Some(n) if n.profile.is_some() => "Saved",
                    Some(_) => "Not saved",
                    None => "Out of range",
                };
                lines.push(("Status", status.to_string()));
                if let Some(n) = net {
                    lines.push(("Signal", format!("{}%", n.signal)));
                    lines.push(("Security", wifi::security(n.auth).to_string()));
                }
                let details = self.wifi.details.as_ref().filter(|d| &d.ssid == ssid);
                match details {
                    Some(d) if d.channel > 0 => lines.push(("Band", format!("{}, channel {}", d.band, d.channel))),
                    Some(_) => {}
                    None => lines.push(("Band", "Reading\u{2026}".into())),
                }
                let go = match net {
                    Some(n) if n.connected => Some("Disconnect"),
                    Some(_) => Some("Connect"),
                    None => None,
                };
                let saved = net.is_some_and(|n| n.profile.is_some());
                Some(Form {
                    title: ssid.clone(),
                    text: details.and_then(|d| d.link.clone()),
                    code: None,
                    lines,
                    boxes: vec![],
                    go: go.map(String::from),
                    alt: saved.then(|| if self.armed { "Forget? Click again" } else { "Forget" }.to_string()),
                })
            }
        }
    }

    fn form_layout(&self, f: &Form) -> FormLayout {
        let mut y = BODY;
        let text = y;
        if f.text.is_some() {
            y += 40.0;
        }
        let code = y;
        if f.code.is_some() {
            y += 48.0;
        }
        let lines = y;
        y += f.lines.len() as f32 * LINE;
        if !f.lines.is_empty() {
            y += 6.0;
        }
        let mut boxes = Vec::new();
        for _ in &f.boxes {
            boxes.push(y);
            y += BOX_H + 8.0;
        }
        let note = y;
        if self.net_note().is_some() {
            y += 24.0;
        }
        let foot = y + 4.0;
        FormLayout { text, code, lines, boxes, note, foot, total: foot + WIFI_BTN_H + 14.0 }
    }

    fn list_layout(&self) -> ListLayout {
        let top = BODY;
        let rows = self.list_len().min(WIFI_ROWS);
        let note = top + rows as f32 * WIFI_ROW + 4.0;
        let note_h = if self.net_note().is_some() { 24.0 } else { 0.0 };
        let foot = note + note_h + 6.0;
        ListLayout { top, rows, note, foot, total: foot + WIFI_BTN_H + 14.0 }
    }

    /// How many rows the list showing has.
    fn list_len(&self) -> usize {
        match (self.bt_open, &self.bt_page) {
            (true, BtPage::Add) => self.bt.found.len(),
            (true, _) => self.bt.devices.len(),
            _ => self.wifi.nets.len(),
        }
    }

    /// The open list's height (for the notch's size).
    pub(super) fn list_h(&self) -> f32 {
        match self.form() {
            Some(f) => self.form_layout(&f).total,
            None => self.list_layout().total,
        }
    }

    /// The line under the list or form, if there's something to say.
    fn net_note(&self) -> Option<String> {
        if self.bt_open {
            if self.radios.bt_stopped {
                return Some("The adapter has stopped working. Try restarting the PC.".into());
            }
            if self.radios.bluetooth == Some(false) {
                return Some("Bluetooth is off.".into());
            }
            if let Some(n) = &self.bt.note {
                return Some(n.clone());
            }
            return match self.bt_page {
                BtPage::Add if self.bt.searching && self.bt.found.is_empty() => {
                    Some("Looking nearby\u{2026} Put your device in pairing mode.".into())
                }
                BtPage::Add if self.bt.searching => Some("Pick yours to pair it. Still looking\u{2026}".into()),
                BtPage::Add if self.bt.found.is_empty() => Some("Nothing found. Is it in pairing mode?".into()),
                BtPage::List if self.bt.loading && self.bt.devices.is_empty() => {
                    Some("Looking for your devices\u{2026}".into())
                }
                BtPage::List if self.bt.devices.is_empty() => Some("Nothing paired yet: Add device finds it.".into()),
                _ => None,
            };
        }
        if self.radios.wifi == Some(false) {
            return Some("Wi-Fi is off.".into());
        }
        if self.wifi.missing {
            return Some("No Wi-Fi adapter found.".into());
        }
        if let Some(s) = &self.wifi.joining {
            return Some(format!("Joining {s}\u{2026}"));
        }
        if let Some(n) = &self.wifi.note {
            return Some(n.clone());
        }
        if self.wifi_page != WifiPage::List {
            return None;
        }
        if self.wifi.scanning {
            return Some("Looking for networks\u{2026}".into());
        }
        self.wifi.nets.is_empty().then(|| "No networks in range.".into())
    }

    /// The footer buttons of a list page.
    fn list_buttons(&self) -> Vec<(Hot, &'static str)> {
        if self.bt_open && self.radios.bt_stopped {
            return vec![(Hot::BtSettings, "Bluetooth settings")];
        }
        if self.bt_open {
            let search = match (self.bt_page == BtPage::Add, self.bt.searching) {
                (true, true) => "Stop looking",
                (true, false) => "Look again",
                _ => "Add device",
            };
            return vec![(Hot::BtAdd, search), (Hot::BtSettings, "Bluetooth settings")];
        }
        vec![
            (Hot::WifiHidden, "Hidden network"),
            (Hot::WifiSettings, "Wi-Fi settings"),
            (Hot::WifiHotspot, "Phone hotspot"),
        ]
    }

    // --------------------------------------------------------- hit-test --

    /// The open list's clickable parts (see `hotspots`).
    pub(super) fn net_hotspots(&self, tw: f32, out: &mut Vec<(Hot, f32, f32, f32, f32)>) {
        let back = if self.bt_open { Hot::BtBack } else { Hot::WifiBack };
        out.push((back, 14.0, 14.0, 36.0, 34.0));
        if let Some(f) = self.form() {
            let l = self.form_layout(&f);
            for (i, y) in l.boxes.iter().enumerate() {
                if f.boxes[i].1 {
                    out.push((Hot::Reveal, tw - 18.0 - 36.0, *y, 36.0, BOX_H));
                }
                out.push((Hot::Field(i), 18.0, *y, tw - 36.0, BOX_H));
            }
            for (hot, x, w) in form_buttons(&f, tw) {
                out.push((hot, x, l.foot, w, WIFI_BTN_H));
            }
            return;
        }
        let l = self.list_layout();
        let on_list = !(self.bt_open && self.bt_page == BtPage::Add);
        let switch = if self.bt_open { Hot::Bluetooth } else { Hot::Wifi };
        if on_list {
            out.push((switch, tw - 18.0 - WIFI_SWITCH_W, 17.0, WIFI_SWITCH_W, 28.0));
        }
        for i in 0..l.rows {
            let y = l.top + i as f32 * WIFI_ROW;
            if on_list {
                // The chevron opens the details, before the row itself.
                let info = if self.bt_open { Hot::BtInfo(i) } else { Hot::WifiInfo(i) };
                out.push((info, tw - 14.0 - 34.0, y, 34.0, WIFI_ROW));
            }
            let row = match (self.bt_open, on_list) {
                (true, true) => Hot::BtDev(i),
                (true, false) => Hot::BtFound(i),
                _ => Hot::WifiNet(i),
            };
            out.push((row, 14.0, y, tw - 28.0, WIFI_ROW));
        }
        let buttons = self.list_buttons();
        let n = buttons.len() as f32;
        let bw = (tw - 36.0 - (n - 1.0) * 8.0) / n;
        for (i, (hot, _)) in buttons.into_iter().enumerate() {
            out.push((hot, 18.0 + i as f32 * (bw + 8.0), l.foot, bw, WIFI_BTN_H));
        }
    }

    // ----------------------------------------------------------- clicks --

    /// A click on the Wi-Fi or Bluetooth list (or the tiles' chevrons that
    /// open them). False if `hot` isn't theirs.
    pub(super) fn net_click(&mut self, hot: Hot) -> bool {
        // Remove and Forget need a second click straight after the first.
        if !matches!(hot, Hot::Alt | Hot::Reveal | Hot::Field(_)) {
            self.armed = false;
        }
        match hot {
            Hot::WifiMore => {
                self.wifi_open = true;
                self.wifi_page = WifiPage::List;
                self.wifi.note = None;
                let _ = self.wifi_tx.send(wifi::Cmd::Scan);
            }
            Hot::WifiBack => {
                if self.wifi_page == WifiPage::List {
                    self.wifi_open = false;
                } else {
                    self.wifi_page = WifiPage::List;
                    self.boxes(0);
                }
            }
            Hot::BtMore => {
                self.bt_open = true;
                self.bt_page = BtPage::List;
                self.bt.note = None;
                bt::send(bt::Cmd::List);
            }
            Hot::BtBack => {
                if self.bt.prompt.is_some() {
                    bt::send(bt::Cmd::Answer(None));
                } else if self.bt_page == BtPage::List {
                    self.bt_open = false;
                } else {
                    if self.bt_page == BtPage::Add {
                        bt::send(bt::Cmd::Search(false));
                    }
                    self.bt_page = BtPage::List;
                }
                self.boxes(0);
            }
            Hot::WifiNet(i) => {
                let Some(n) = self.wifi.nets.get(i).cloned() else { return true };
                if n.connected {
                    self.open_details(n.ssid);
                } else if n.needs_password() {
                    self.wifi.refused = None;
                    self.wifi_page = WifiPage::Password(n);
                    self.boxes(1);
                } else {
                    self.wifi.note = None;
                    self.wifi.joining = Some(n.ssid.clone());
                    let _ = self.wifi_tx.send(wifi::Cmd::Connect(n));
                }
            }
            Hot::WifiInfo(i) => {
                if let Some(n) = self.wifi.nets.get(i) {
                    let ssid = n.ssid.clone();
                    self.open_details(ssid);
                }
            }
            Hot::WifiHidden => {
                self.wifi.note = None;
                self.wifi_page = WifiPage::Hidden;
                self.boxes(1);
            }
            Hot::WifiSettings => self.open_settings_at(crate::settings::tree::NETWORK),
            Hot::WifiHotspot => {
                // Phone Link's Instant Hotspot only starts from Windows' own list.
                shell::open("ms-availablenetworks:");
                self.expanded = false;
            }
            Hot::BtDev(i) => match self.bt.devices.get(i).cloned() {
                Some(d) if d.audio && self.radios.bluetooth != Some(false) => {
                    bt::send(bt::Cmd::Set(d.name.clone(), !d.connected));
                }
                Some(d) => self.bt_page = BtPage::Device(d.id),
                None => {}
            },
            Hot::BtInfo(i) => {
                if let Some(d) = self.bt.devices.get(i) {
                    self.bt_page = BtPage::Device(d.id.clone());
                    self.bt.note = None;
                }
            }
            Hot::BtAdd => {
                if self.bt_page != BtPage::Add {
                    self.bt_page = BtPage::Add;
                    bt::send(bt::Cmd::Search(true));
                } else {
                    bt::send(bt::Cmd::Search(!self.bt.searching));
                }
                self.bt.note = None;
            }
            Hot::BtFound(i) => {
                if let (Some(f), None) = (self.bt.found.get(i), &self.bt.pairing) {
                    bt::send(bt::Cmd::Pair(f.id.clone()));
                }
            }
            Hot::BtSettings => self.open_settings_at(crate::settings::tree::BLUETOOTH),
            Hot::Field(i) => {
                if let Some(f) = &mut self.field {
                    f.focus = i;
                }
                self.take_keys(true);
            }
            Hot::Reveal => {
                if let Some(f) = &mut self.field {
                    f.reveal = !f.reveal;
                }
            }
            Hot::Go => self.form_go(),
            Hot::Alt => self.form_alt(),
            _ => return false,
        }
        self.dirty = true;
        true
    }

    fn open_details(&mut self, ssid: String) {
        self.wifi.note = None;
        self.wifi_page = WifiPage::Details(ssid.clone());
        let _ = self.wifi_tx.send(wifi::Cmd::Details(ssid));
    }

    fn open_settings_at(&mut self, page: usize) {
        self.open_setting(page, "");
    }

    /// Settings at `key`'s page with its row lit, or at `page`.
    pub(super) fn open_setting(&mut self, page: usize, key: &str) {
        self.expanded = false;
        if crate::settings::in_clips(key) {
            crate::settings::open_in_clips(Some(key));
            return;
        }
        self.open_settings();
        let cfg = &self.cfg;
        if let Some(s) = &mut self.settings {
            s.show_setting(page, key, &|k: &str| setting_value(cfg, k));
        }
    }

    /// The form's main button: Connect, Pair, Disconnect...
    fn form_go(&mut self) {
        let texts = self.field.as_ref().map(|f| f.texts.clone()).unwrap_or_default();
        if self.bt_open {
            if let Some(pr) = &self.bt.prompt {
                let pin = match pr.ask {
                    bt::Ask::TypeThere(_) => return,
                    bt::Ask::TypeHere if texts[0].is_empty() => return,
                    bt::Ask::TypeHere => texts[0].clone(),
                    bt::Ask::Compare(_) => String::new(),
                };
                bt::send(bt::Cmd::Answer(Some(pin)));
                return;
            }
            if let BtPage::Device(id) = &self.bt_page {
                if let Some(d) = self.bt.devices.iter().find(|d| &d.id == id).filter(|d| d.audio) {
                    bt::send(bt::Cmd::Set(d.name.clone(), !d.connected));
                }
            }
            return;
        }
        match self.wifi_page.clone() {
            WifiPage::Password(net) => {
                let pw = texts[0].clone();
                // WPA wants 8 to 63 characters; WEP keys are shorter.
                if pw.is_empty() || (net.auth != 2 && pw.len() < 8) {
                    self.wifi.note = Some("A Wi-Fi password is at least 8 characters.".into());
                    return;
                }
                self.wifi.note = None;
                self.wifi.refused = None;
                self.wifi.joining = Some(net.ssid.clone());
                let _ = self.wifi_tx.send(wifi::Cmd::Join(net, pw));
            }
            WifiPage::Hidden => {
                let (ssid, pw) = (texts[0].trim().to_string(), texts[1].clone());
                if ssid.is_empty() {
                    self.wifi.note = Some("Type the network's name.".into());
                    return;
                }
                if !pw.is_empty() && pw.len() < 8 {
                    self.wifi.note = Some("A Wi-Fi password is at least 8 characters.".into());
                    return;
                }
                self.wifi.note = None;
                self.wifi.joining = Some(ssid.clone());
                let _ = self.wifi_tx.send(wifi::Cmd::Hidden(ssid, pw));
            }
            WifiPage::Details(ssid) => match self.wifi.nets.iter().find(|n| n.ssid == ssid).cloned() {
                Some(n) if n.connected => {
                    let _ = self.wifi_tx.send(wifi::Cmd::Disconnect);
                }
                Some(n) if n.needs_password() => {
                    self.wifi_page = WifiPage::Password(n);
                    self.boxes(1);
                }
                Some(n) => {
                    self.wifi.joining = Some(n.ssid.clone());
                    let _ = self.wifi_tx.send(wifi::Cmd::Connect(n));
                }
                None => {}
            },
            WifiPage::List => {}
        }
    }

    /// The form's other button: Cancel, Remove, Forget.
    fn form_alt(&mut self) {
        if self.bt_open {
            if self.bt.prompt.is_some() {
                bt::send(bt::Cmd::Answer(None));
                return;
            }
            if let BtPage::Device(id) = self.bt_page.clone() {
                if self.armed {
                    self.armed = false;
                    bt::send(bt::Cmd::Remove(id));
                } else {
                    self.armed = true;
                }
            }
            return;
        }
        match self.wifi_page.clone() {
            WifiPage::Details(ssid) => {
                let profile = self.wifi.nets.iter().find(|n| n.ssid == ssid).and_then(|n| n.profile.clone());
                if let Some(p) = profile {
                    if self.armed {
                        self.armed = false;
                        let _ = self.wifi_tx.send(wifi::Cmd::Forget(p));
                    } else {
                        self.armed = true;
                    }
                }
            }
            _ => {
                self.wifi_page = WifiPage::List;
                self.wifi.note = None;
                self.boxes(0);
            }
        }
    }

    // ----------------------------------------------------------- drawing --

    /// Controls' Wi-Fi or Bluetooth list, or one of their pages.
    pub(super) fn draw_net(&self, p: &Painter, alpha: f32) {
        let ox = self.origin;
        let tw = self.content_w;
        let fonts = &self.gfx.fonts;
        let white = Color::white(0.95 * alpha);
        let dim = Color::white(0.55 * alpha);
        let accent = theme::accent().alpha(alpha);
        let back = if self.bt_open { Hot::BtBack } else { Hot::WifiBack };
        // Header: a back chevron, the title, and on the lists the switch.
        if self.hovered == Some(back) {
            p.rrect(ox + 14.0, 14.0, 36.0, 34.0, 10.0, Color::white(0.08 * alpha));
        }
        fluent(p, fonts, 0xE72B, ox + 32.0, 31.0, 14.0, white, || {
            p.line(ox + 35.0, 24.0, ox + 28.0, 31.0, white, 1.8);
            p.line(ox + 28.0, 31.0, ox + 35.0, 38.0, white, 1.8);
        });
        let form = self.form();
        let title = match (&form, self.bt_open, &self.bt_page) {
            (Some(f), ..) => f.title.clone(),
            (None, true, BtPage::Add) => "Add a device".into(),
            (None, true, _) => "Bluetooth".into(),
            (None, false, _) => "Wi-Fi".into(),
        };
        p.text(&title, &fonts.title, ox + 58.0, HEAD_Y, tw - 130.0, 34.0, Align::Left, white);
        if let Some(f) = form {
            return self.draw_form(p, &f, alpha);
        }
        let l = self.list_layout();
        let add = self.bt_open && self.bt_page == BtPage::Add;
        if !add {
            let on = if self.bt_open { self.radios.bluetooth } else { self.radios.wifi } == Some(true);
            let (sx, sy) = (ox + tw - 18.0 - WIFI_SWITCH_W, 21.0);
            p.rrect(sx, sy, WIFI_SWITCH_W, 20.0, 10.0, if on { accent } else { Color::white(0.18 * alpha) });
            let knob = if on { sx + WIFI_SWITCH_W - 10.0 } else { sx + 10.0 };
            p.circle(knob, sy + 10.0, 7.0, white);
        }
        for i in 0..l.rows {
            let y = l.top + i as f32 * WIFI_ROW;
            let cy = y + WIFI_ROW / 2.0;
            let row_hot = match (self.bt_open, add) {
                (true, true) => Hot::BtFound(i),
                (true, false) => Hot::BtDev(i),
                _ => Hot::WifiNet(i),
            };
            let info_hot = if self.bt_open { Hot::BtInfo(i) } else { Hot::WifiInfo(i) };
            if self.hovered == Some(row_hot) || self.hovered == Some(info_hot) {
                p.rrect(ox + 14.0, y + 1.0, tw - 28.0, WIFI_ROW - 2.0, 9.0, Color::white(0.07 * alpha));
            }
            if !add {
                // The chevron to the details, lit on its own under the pointer.
                if self.hovered == Some(info_hot) {
                    p.rrect(ox + tw - 46.0, y + 4.0, 30.0, WIFI_ROW - 8.0, 8.0, Color::white(0.10 * alpha));
                }
                let (cx, c) = (ox + tw - 31.0, Color::white(0.6 * alpha));
                fluent(p, fonts, 0xE76C, cx, cy, 12.0, c, || {
                    p.line(cx - 2.0, cy - 4.0, cx + 2.0, cy, c, 1.4);
                    p.line(cx + 2.0, cy, cx - 2.0, cy + 4.0, c, 1.4);
                });
            }
            let right = ox + tw - 50.0;
            let name_w = tw - 200.0;
            if self.bt_open && add {
                let Some(d) = self.bt.found.get(i) else { continue };
                device_glyph(p, fonts, ox + 32.0, cy, d.kind, white);
                p.text(&d.name, &fonts.label, ox + 52.0, y, name_w + 30.0, WIFI_ROW, Align::Left, white);
                let pairing = self.bt.pairing.as_deref() == Some(d.id.as_str());
                let status = if pairing {
                    "Pairing\u{2026}"
                } else if self.hovered == Some(row_hot) {
                    "Pair"
                } else {
                    ""
                };
                let c = if pairing { accent } else { dim };
                p.text(status, &fonts.small, ox + tw - 26.0 - 96.0, y, 96.0, WIFI_ROW, Align::Right, c);
            } else if self.bt_open {
                let Some(d) = self.bt.devices.get(i) else { continue };
                let c = if d.connected { accent } else { white };
                device_glyph(p, fonts, ox + 32.0, cy, d.kind, c);
                p.text(&d.name, &fonts.label, ox + 52.0, y, name_w, WIFI_ROW, Align::Left, white);
                let hovered = self.hovered == Some(row_hot);
                let on = self.radios.bluetooth == Some(true);
                let mut status = match (d.connected, d.audio && hovered && on) {
                    (true, true) => "Disconnect".to_string(),
                    (false, true) => "Connect".into(),
                    (true, false) => "Connected".into(),
                    (false, false) => String::new(),
                };
                if let Some(b) = d.battery.filter(|_| !hovered) {
                    status = if status.is_empty() { format!("{b}%") } else { format!("{b}%  \u{b7}  {status}") };
                }
                let c = if d.connected && !hovered { accent } else { dim };
                p.text(&status, &fonts.small, right - 130.0, y, 126.0, WIFI_ROW, Align::Right, c);
            } else {
                let Some(n) = self.wifi.nets.get(i) else { continue };
                let joining = self.wifi.joining.as_deref() == Some(n.ssid.as_str());
                let c = if n.connected { accent } else { white };
                signal_bars(p, ox + 30.0, cy, wifi::bars(n.signal), c, alpha);
                p.text(&n.ssid, &fonts.label, ox + 52.0, y, name_w, WIFI_ROW, Align::Left, white);
                let mut x = right;
                if n.secure {
                    padlock(p, x - 5.0, cy, dim);
                    x -= 20.0;
                }
                let status = if joining {
                    "Joining\u{2026}"
                } else if n.connected {
                    "Connected"
                } else if n.profile.is_some() {
                    "Saved"
                } else {
                    ""
                };
                let c = if n.connected || joining { accent } else { dim };
                p.text(status, &fonts.small, x - 90.0, y, 86.0, WIFI_ROW, Align::Right, c);
            }
        }
        if let Some(note) = self.net_note() {
            p.text(&note, &fonts.small, ox + 20.0, l.note, tw - 40.0, 22.0, Align::Left, dim);
        }
        let buttons = self.list_buttons();
        let n = buttons.len() as f32;
        let bw = (tw - 36.0 - (n - 1.0) * 8.0) / n;
        for (i, (hot, label)) in buttons.into_iter().enumerate() {
            let x = ox + 18.0 + i as f32 * (bw + 8.0);
            let primary = hot == Hot::BtAdd && self.bt_page != BtPage::Add;
            button(p, fonts, x, l.foot, bw, label, primary, self.hovered == Some(hot), alpha);
        }
    }

    fn draw_form(&self, p: &Painter, f: &Form, alpha: f32) {
        let ox = self.origin;
        let tw = self.content_w;
        let fonts = &self.gfx.fonts;
        let white = Color::white(0.95 * alpha);
        let dim = Color::white(0.6 * alpha);
        let accent = theme::accent().alpha(alpha);
        let l = self.form_layout(f);
        if let Some(t) = &f.text {
            p.text_wrap(t, &fonts.small, ox + 20.0, l.text, tw - 40.0, 36.0, dim);
        }
        if let Some(code) = &f.code {
            // Spaced out, as a phone shows it.
            let spaced: String = code.chars().flat_map(|c| [c, ' ']).collect();
            p.text(spaced.trim_end(), &fonts.big, ox + 20.0, l.code, tw - 40.0, 44.0, Align::Center, white);
        }
        for (k, (label, value)) in f.lines.iter().enumerate() {
            let y = l.lines + k as f32 * LINE;
            p.text(label, &fonts.small, ox + 20.0, y, 110.0, LINE, Align::Left, dim);
            p.text(value, &fonts.label, ox + 130.0, y, tw - 150.0, LINE, Align::Left, white);
        }
        for (k, (hint, secret)) in f.boxes.iter().enumerate() {
            let y = l.boxes[k];
            let (x, w) = (ox + 18.0, tw - 36.0);
            let focus = self.field.as_ref().is_some_and(|fl| fl.focus == k);
            let hovered = self.hovered == Some(Hot::Field(k));
            p.rrect(
                x,
                y,
                w,
                BOX_H,
                9.0,
                Color::white(
                    if focus {
                        0.11
                    } else if hovered {
                        0.09
                    } else {
                        0.07
                    } * alpha,
                ),
            );
            if focus {
                p.rrect(x + 6.0, y + BOX_H - 2.0, w - 12.0, 2.0, 1.0, accent);
            }
            let text = self.field.as_ref().map(|fl| fl.texts[k].as_str()).unwrap_or("");
            let reveal = self.field.as_ref().is_some_and(|fl| fl.reveal);
            let shown = if *secret && !reveal { "\u{2022}".repeat(text.chars().count()) } else { text.to_string() };
            let tx = x + 12.0;
            let room = w - 24.0 - if *secret { 36.0 } else { 0.0 };
            if text.is_empty() {
                p.text(hint, &fonts.label, tx, y, room, BOX_H, Align::Left, Color::white(0.4 * alpha));
            } else {
                p.text(&shown, &fonts.label, tx, y, room, BOX_H, Align::Left, white);
            }
            if focus {
                let cx = tx + p.measure(&shown, &fonts.label).min(room) + 1.0;
                p.line(cx, y + 9.0, cx, y + BOX_H - 9.0, white, 1.2);
            }
            if *secret {
                // Show or hide what's typed.
                let (ex, ey) = (ox + tw - 18.0 - 18.0, y + BOX_H / 2.0);
                if self.hovered == Some(Hot::Reveal) {
                    p.circle(ex, ey, 14.0, Color::white(0.08 * alpha));
                }
                let c = if reveal { white } else { dim };
                fluent(p, fonts, if reveal { 0xED1A } else { 0xE7B3 }, ex, ey, 14.0, c, || {
                    p.arc(ex, ey + 4.0, 7.0, 3.6, 5.8, c, 1.3);
                    p.circle(ex, ey, 2.2, c);
                });
            }
        }
        if let Some(note) = self.net_note() {
            p.text(&note, &fonts.small, ox + 20.0, l.note, tw - 40.0, 22.0, Align::Left, dim);
        }
        for (hot, x, w) in form_buttons(f, tw) {
            let (label, primary) = match hot {
                Hot::Go => (f.go.as_deref().unwrap_or(""), true),
                _ => (f.alt.as_deref().unwrap_or(""), self.armed),
            };
            button(p, fonts, ox + x, l.foot, w, label, primary, self.hovered == Some(hot), alpha);
        }
    }
}

/// Where a form's buttons go: (which, x, width), the main one on the right.
fn form_buttons(f: &Form, tw: f32) -> Vec<(Hot, f32, f32)> {
    match (&f.go, &f.alt) {
        (Some(_), Some(_)) => {
            let bw = (tw - 36.0 - 8.0) / 2.0;
            vec![(Hot::Alt, 18.0, bw), (Hot::Go, 18.0 + bw + 8.0, bw)]
        }
        (Some(_), None) => vec![(Hot::Go, 18.0, tw - 36.0)],
        (None, Some(_)) => vec![(Hot::Alt, 18.0, tw - 36.0)],
        (None, None) => Vec::new(),
    }
}

/// A button along the bottom of a list or page: the main one in the accent colour.
#[allow(clippy::too_many_arguments)]
fn button(p: &Painter, fonts: &Fonts, x: f32, y: f32, w: f32, label: &str, primary: bool, hovered: bool, alpha: f32) {
    let fill = if primary {
        theme::accent().alpha(alpha * if hovered { 1.0 } else { 0.88 })
    } else {
        Color::white(if hovered { 0.13 } else { 0.08 } * alpha)
    };
    p.rrect(x, y, w, WIFI_BTN_H, 10.0, fill);
    p.text(label, &fonts.small, x, y, w, WIFI_BTN_H, Align::Center, Color::white(0.95 * alpha));
}
