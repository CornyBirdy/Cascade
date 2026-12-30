//! OpenOSV Extras, as a Cascade package: DJI Osmo 360 clips (.osv) on the PC.
//!
//! - `openosv-extras.exe [clip]`: the viewer (viewer.rs), a window of its own.
//! - `openosv-extras.exe --host`: what Cascade runs while the package is on.
//!   It adds the clips' pictures and the viewer to Windows (shell.rs) and
//!   takes them out again when the package is turned off or removed, and
//!   shows exports in the open notch (link.rs). Otherwise it waits: nothing
//!   runs on a timer.
//!
//! The pictures come from a DLL, thumb/, that Windows loads.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod link;
#[cfg_attr(not(windows), allow(dead_code))]
mod shell;
mod viewer;

use kit::Said;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--host") {
        host();
    } else {
        viewer::app::run();
    }
}

fn host() {
    let exports = link::Exports::listen(|id, news| match news {
        link::News::Job(json) => kit::say(&format!("job {id}\t{json}")),
        link::News::Done(text, file) => {
            kit::say(&format!("popup done\t{}\t{}", text.replace('\t', " "), file.replace('\t', " ")))
        }
        link::News::Failed(text) => kit::popup("problem", &text),
        link::News::Over => kit::job_end(id),
    })
    .map_err(|e| kit::log(&format!("exports won't show in the notch ({e})")))
    .unwrap_or_default();
    // Its two options come first, one line each.
    let (mut thumbs, mut icons) = (None, None);
    let mut started = false;
    for s in kit::listen() {
        let apply = match s {
            Said::Option(k, v) => {
                match k.as_str() {
                    "thumbs" => thumbs = Some(v == "true"),
                    "icons" => icons = Some(v == "true"),
                    _ => {}
                }
                !started
            }
            Said::Refresh(_) => true,
            Said::JobStop(id) => {
                exports.tell(&id, "stop");
                false
            }
            Said::JobOpen(id) => {
                exports.tell(&id, "open");
                false
            }
            Said::Off => {
                unregister();
                viewer::app::close_running();
                false
            }
            Said::Quit => break,
            _ => false,
        };
        if let (true, Some(t), Some(i)) = (apply, thumbs, icons) {
            started = true;
            register(t, i);
        }
    }
    link::forget();
}

#[cfg(windows)]
fn register(thumbs: bool, icons: bool) {
    if shell::add(&mut shell::Hkcu, thumbs, icons) {
        kit::log("added to Windows");
    }
}

#[cfg(windows)]
fn unregister() {
    if shell::remove(&mut shell::Hkcu) {
        kit::log("taken out of Windows");
    }
}

#[cfg(not(windows))]
fn register(thumbs: bool, icons: bool) {
    kit::log(&format!("would add: thumbs {thumbs}, icons {icons}"));
}

#[cfg(not(windows))]
fn unregister() {
    kit::log("would remove");
}
