//! Windows notifications for the widgets panel's Notifications card, read
//! through Windows' notification listener. Runs on its own thread and only
//! does anything when the panel asks (while it's open).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;

use windows::core::Result;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};

use crate::msg;
use crate::packages::notes::Note;

pub enum NotifCmd {
    Refresh,
    Remove(u32),
    Clear,
}

#[derive(Clone)]
pub struct Notif {
    pub id: u32,
    /// The sending app's AppUserModelID, to open it when the notification is
    /// clicked (empty if Windows didn't say).
    pub aumid: String,
    pub app: String,
    pub title: String,
    pub body: String,
    /// For Cascade's own notifications (see `add_own`): the file that opens
    /// when it's clicked. Empty for Windows'.
    pub file: String,
    /// For a package's (see `add_note`): whose it is, and all it said.
    pub from: Option<Box<Source>>,
}

/// The package a notification came from.
#[derive(Clone)]
pub struct Source {
    pub pkg: String,
    pub note: Note,
}

impl Notif {
    fn is_note(&self, pkg: &str, key: &str) -> bool {
        self.from.as_ref().is_some_and(|f| f.pkg == pkg && f.note.id == key)
    }

    /// The package's own notification, if it's from one.
    pub fn note(&self) -> Option<&Note> {
        self.from.as_ref().map(|f| &f.note)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    /// Not read yet.
    Unknown,
    Allowed,
    /// Turned off in Windows' privacy settings, or not available here.
    Denied,
}

pub struct Snapshot {
    pub access: Access,
    /// Newest first.
    pub items: Vec<Notif>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self { access: Access::Unknown, items: Vec::new() }
    }
}

/// Cascade's own notifications (a screenshot or recording saved...), newest
/// first. They're not Windows toasts, so Windows' list never has them: the
/// panel's Notifications card adds them to what it reads (`merge_own`).
static OWN: Mutex<Vec<Notif>> = Mutex::new(Vec::new());
/// Their ids start here, clear of Windows' own.
const OWN_FIRST: u32 = 0x8000_0000;
static OWN_ID: AtomicU32 = AtomicU32::new(OWN_FIRST);
/// The most kept, of Cascade's and of packages'.
const OWN_MAX: usize = 30;
const NOTES_MAX: usize = 60;

/// Whether `id` is one of Cascade's own notifications (or a package's).
pub fn is_own(id: u32) -> bool {
    id >= OWN_FIRST
}

/// Adds a notification of Cascade's own to the panel's list: `app` says who
/// it's from, and clicking it opens `file` (if there is one).
pub fn add_own(app: &str, title: &str, body: &str, file: &str) {
    let id = OWN_ID.fetch_add(1, Ordering::Relaxed).max(OWN_FIRST);
    if let Ok(mut own) = OWN.lock() {
        own.insert(
            0,
            Notif {
                id,
                aumid: String::new(),
                app: app.to_string(),
                title: title.to_string(),
                body: body.to_string(),
                file: file.to_string(),
                from: None,
            },
        );
        trim(&mut own);
    }
}

/// Lets the oldest go, of Cascade's and packages' apart.
fn trim(own: &mut Vec<Notif>) {
    let (mut ours, mut theirs) = (0, 0);
    own.retain(|n| {
        let (n, max) = if n.from.is_some() { (&mut theirs, NOTES_MAX) } else { (&mut ours, OWN_MAX) };
        *n += 1;
        *n <= max
    });
}

/// Adds package `pkg`'s notification to the panel's list, in place of its
/// earlier one of the same id. That one's place is kept if this is silent (it
/// changed, but nothing new was said). Returns it as listed.
pub fn add_note(pkg: &str, note: Note) -> Notif {
    let mut n = Notif {
        id: 0,
        aumid: String::new(),
        app: note.app.clone(),
        title: note.title.clone(),
        body: note.text.replace('\n', " "),
        file: String::new(),
        from: Some(Box::new(Source { pkg: pkg.to_string(), note })),
    };
    if n.title.is_empty() {
        // The list's rows and the banner both lead with a title.
        n.title = std::mem::take(&mut n.body);
    }
    let Ok(mut own) = OWN.lock() else { return n };
    let note = n.from.as_ref().map(|f| &f.note);
    let (key, silent) = note.map(|n| (n.id.as_str(), n.silent)).unwrap_or_default();
    let old = own.iter().position(|o| o.is_note(pkg, key));
    n.id = old.map_or_else(|| OWN_ID.fetch_add(1, Ordering::Relaxed).max(OWN_FIRST), |i| own[i].id);
    let at = match old {
        Some(i) => {
            own.remove(i);
            if silent {
                i
            } else {
                0
            }
        }
        None => 0,
    };
    own.insert(at, n.clone());
    trim(&mut own);
    n
}

/// Takes package `pkg`'s notification `key` off the list; its id, if it was there.
pub fn remove_note(pkg: &str, key: &str) -> Option<u32> {
    let mut own = OWN.lock().ok()?;
    let i = own.iter().position(|n| n.is_note(pkg, key))?;
    Some(own.remove(i).id)
}

/// Takes the notifications of every package `gone` says has stopped off the
/// list: nobody's there to answer them. Their ids.
pub fn drop_notes(gone: impl Fn(&str) -> bool) -> Vec<u32> {
    let mut ids = Vec::new();
    if let Ok(mut own) = OWN.lock() {
        own.retain(|n| {
            let go = n.from.as_ref().is_some_and(|f| gone(&f.pkg));
            if go {
                ids.push(n.id);
            }
            !go
        });
    }
    ids
}

pub fn remove_own(id: u32) {
    if let Ok(mut own) = OWN.lock() {
        own.retain(|n| n.id != id);
    }
}

/// Clears them all, and says which they were (their packages want to know).
pub fn clear_own() -> Vec<Notif> {
    OWN.lock().map(|mut own| std::mem::take(&mut *own)).unwrap_or_default()
}

/// `snapshot` with Cascade's own notifications first, newest first.
pub fn merge_own(snapshot: &mut Snapshot) {
    if let Ok(own) = OWN.lock() {
        if !own.is_empty() {
            snapshot.items.splice(0..0, own.iter().cloned());
        }
    }
}

pub fn spawn() -> Sender<NotifCmd> {
    let (tx, rx) = channel();
    crate::named("notifications", move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        run(rx);
    });
    tx
}

fn send(s: Snapshot) {
    let ptr = Box::into_raw(Box::new(s));
    if !msg::post(msg::NOTIFS, 0, ptr as isize) {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

fn run(rx: Receiver<NotifCmd>) {
    let listener = UserNotificationListener::Current().ok();
    let mut asked = false;
    while let Ok(mut cmd) = rx.recv() {
        // Only the latest refresh matters; removals all count.
        loop {
            if let Some(l) = &listener {
                match &cmd {
                    NotifCmd::Remove(id) => {
                        let _ = l.RemoveNotification(*id);
                    }
                    NotifCmd::Clear => {
                        let _ = l.ClearNotifications();
                    }
                    NotifCmd::Refresh => {}
                }
            }
            match rx.try_recv() {
                Ok(next) => cmd = next,
                Err(_) => break,
            }
        }
        let snapshot = match &listener {
            Some(l) => read(l, &mut asked).unwrap_or(Snapshot { access: Access::Denied, items: Vec::new() }),
            None => Snapshot { access: Access::Denied, items: Vec::new() },
        };
        send(snapshot);
    }
}

fn read(l: &UserNotificationListener, asked: &mut bool) -> Result<Snapshot> {
    let mut status = l.GetAccessStatus()?;
    if status == UserNotificationListenerAccessStatus::Unspecified && !*asked {
        *asked = true;
        status = l.RequestAccessAsync()?.get()?;
    }
    if status != UserNotificationListenerAccessStatus::Allowed {
        return Ok(Snapshot { access: Access::Denied, items: Vec::new() });
    }
    let list = l.GetNotificationsAsync(NotificationKinds::Toast)?.get()?;
    let mut items = Vec::new();
    for i in 0..list.Size()? {
        if let Ok(n) = list.GetAt(i) {
            if let Some(item) = describe(&n) {
                items.push(item);
            }
        }
    }
    items.reverse();
    Ok(Snapshot { access: Access::Allowed, items })
}

fn describe(n: &UserNotification) -> Option<Notif> {
    let id = n.Id().ok()?;
    let info = n.AppInfo().ok();
    let aumid = info.as_ref().and_then(|a| a.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default();
    let app = info
        .as_ref()
        .and_then(|a| a.DisplayInfo().ok())
        .and_then(|d| d.DisplayName().ok())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let binding =
        n.Notification().ok()?.Visual().ok()?.GetBinding(&KnownNotificationBindings::ToastGeneric().ok()?).ok()?;
    let texts = binding.GetTextElements().ok()?;
    let mut lines = Vec::new();
    for i in 0..texts.Size().unwrap_or(0) {
        if let Ok(t) = texts.GetAt(i).and_then(|t| t.Text()) {
            let t = t.to_string();
            if !t.trim().is_empty() {
                lines.push(t.replace(['\r', '\n'], " "));
            }
        }
    }
    let title = lines.first().cloned().unwrap_or_else(|| app.clone());
    let body = lines.get(1..).map(|l| l.join(" ")).unwrap_or_default();
    Some(Notif { id, aumid, app, title, body, file: String::new(), from: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, title: &str, text: &str, silent: bool) -> Note {
        Note { id: id.into(), title: title.into(), text: text.into(), silent, ..Default::default() }
    }

    #[test]
    fn packages_notes() {
        let mine = || {
            let mut s = Snapshot::default();
            merge_own(&mut s);
            let of = |n: &Notif| n.from.as_ref().is_some_and(|f| f.pkg == "test-notes");
            s.items.into_iter().filter(of).map(|n| (n.id, n.title)).collect::<Vec<_>>()
        };
        let a = add_note("test-notes", note("a", "Sam", "Hi\nthere", false));
        let b = add_note("test-notes", note("b", "", "Only text", false));
        assert_eq!((a.body.as_str(), b.title.as_str(), b.body.as_str()), ("Hi there", "Only text", ""));
        // Changed quietly it stays where it is, with news it comes first.
        assert_eq!(add_note("test-notes", note("a", "Sam 2", "", true)).id, a.id);
        assert_eq!(mine(), [(b.id, "Only text".to_string()), (a.id, "Sam 2".to_string())]);
        add_note("test-notes", note("a", "Sam 3", "", false));
        assert_eq!(mine(), [(a.id, "Sam 3".to_string()), (b.id, "Only text".to_string())]);
        assert_eq!(remove_note("another", "a"), None);
        assert_eq!(remove_note("test-notes", "a"), Some(a.id));
        assert_eq!(drop_notes(|p| p == "test-notes"), [b.id]);
        assert!(mine().is_empty());
    }
}
