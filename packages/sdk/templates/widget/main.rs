//! __NAME__: a card in Cascade's widgets panel.
//!
//! Cascade starts this while the package is on and tells it, over stdin,
//! its options, which of its widgets are on the panel and when the panel
//! opens. `kit::run` turns that into calls to `read` (only while the panel
//! is open, every `every` seconds) and `click`. Try it with `cascade-pkg dev`.

// No console window when Cascade starts it.
#![windows_subsystem = "windows"]

use kit::{Card, Ctx, Row, Service};

#[derive(Default)]
struct App {
    clicks: u32,
}

impl Service for App {
    /// Seconds between reads while the panel is open (15 at least).
    fn every(&self) -> u64 {
        60
    }

    /// What card `widget` shows now. Go online here if you need to: it's
    /// only called while the panel is open. Use `kit::http` for HTTPS.
    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        match widget {
            "main" => {
                let name = match ctx.opt("name") {
                    "" => "there",
                    n => n,
                };
                Card {
                    title: format!("Hello, {name}"),
                    value: self.clicks.to_string(),
                    sub: "clicks so far".into(),
                    rows: vec![
                        Row::new("Click me").under("Counts up").icon("E8B0").action("count"),
                        Row::new("Say hi in the notch").icon("E8BD").action("hi"),
                        Row::new("Cascade on GitHub").icon("E774").url("https://github.com/CornyBirdy/Cascade"),
                    ],
                    ..Default::default()
                }
            }
            _ => Card::problem(format!("No widget called {widget}"), false),
        }
    }

    /// A row with an `action` was clicked: true reads its card again.
    fn click(&mut self, _widget: &str, action: &str, _ctx: &Ctx) -> bool {
        match action {
            "count" => {
                self.clicks += 1;
                true
            }
            "hi" => {
                kit::popup("info", "Hi from __NAME__");
                false
            }
            _ => false,
        }
    }
}

fn main() {
    kit::log("__ID__ started");
    kit::run(App::default());
}
