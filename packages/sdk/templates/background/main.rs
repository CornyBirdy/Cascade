//! __NAME__: runs in the background while the package is on.
//!
//! Cascade starts it and talks to it in lines over stdin and stdout. This
//! one asks for "foreground" events (package.json's `host.events`) and puts
//! a pop-up in the notch when the program you picked comes to the front.
//! Try it with `cascade-pkg dev`, then type: fg C:\Windows\notepad.exe

#![windows_subsystem = "windows"]

use std::collections::HashMap;

use kit::Said;

fn main() {
    let mut opts: HashMap<String, String> = HashMap::new();
    // `listen` reads Cascade's lines on a thread; a closed stdin reads as Quit.
    for said in kit::listen() {
        match said {
            Said::Option(k, v) => {
                opts.insert(k, v);
            }
            Said::Foreground(_pid, path) => {
                let watch = opts.get("watch").map(|w| w.trim().to_lowercase()).unwrap_or_default();
                if !watch.is_empty() && path.to_lowercase().ends_with(&watch) {
                    kit::popup("info", &format!("{watch} is in front"));
                }
            }
            Said::Quit => break,
            _ => {}
        }
    }
}
