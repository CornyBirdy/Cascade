//! cascade-pkg: the Cascade package SDK's tool (see docs/sdk.md).
//!
//! - `new`    starts a package from a template (widget, background, window)
//! - `check`  checks package.json the way Cascade's Install does, plus warnings
//! - `dev`    runs the package against a pretend Cascade in this terminal
//! - `pack`   builds it and zips it, ready for a GitHub release
//! - `link`   loads the folder into the real Cascade (Developer mode), `unlink`, `reload`
//! - `prompt` prints the prompt that teaches an AI to make a package

mod check;
mod dev;
mod link;
mod new;
mod pack;
mod project;

use std::path::PathBuf;
use std::process::ExitCode;

/// The prompt that teaches an AI chat to make a Cascade package; Settings'
/// "Copy AI prompt" copies the same text.
pub const PROMPT: &str = include_str!("../../../docs/sdk-prompt.md");

const HELP: &str = "\
cascade-pkg: make, test and zip Cascade packages

  cascade-pkg new <id> [--kind widget|background|window] [--name \"Name\"] [--kit <path>]
      A new package in folder <id>, from a template. widget (the default) puts a
      card in the widgets panel, background runs while Cascade does, window is
      a Start entry that opens a window.
  cascade-pkg check [folder]
      Checks package.json as Cascade's Install does, and warns about what
      won't work as meant.
  cascade-pkg dev [folder] [--release] [--no-build]
      Builds it and runs it against a pretend Cascade here: its cards are
      drawn as text, and you can open the panel, click rows and set options.
  cascade-pkg pack [folder] [--no-build]
      Builds a release and zips it into dist\\, ready to attach to a GitHub release.
  cascade-pkg link [folder] [--release]
      Builds it and loads the folder into Cascade (turns on Developer mode).
      Cascade runs it from there and restarts it each time you rebuild.
  cascade-pkg unlink <id>      Takes a linked package out of Cascade again.
  cascade-pkg reload           Restarts Cascade's linked packages now.
  cascade-pkg prompt [--out <file>]
      Prints the prompt that teaches an AI to make a Cascade package.

Guide: https://github.com/CornyBirdy/Cascade/blob/beta/docs/sdk.md
";

/// The command line: words, and `--flag [value]`s.
pub struct Args {
    pub words: Vec<String>,
    pub flags: Vec<(String, Option<String>)>,
}

/// Flags that take a value.
const VALUED: &[&str] = &["kind", "name", "kit", "out", "repo"];

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut words = Vec::new();
        let mut flags = Vec::new();
        let mut raw = raw.peekable();
        while let Some(a) = raw.next() {
            if let Some(f) = a.strip_prefix("--") {
                let (name, inline) = match f.split_once('=') {
                    Some((n, v)) => (n.to_string(), Some(v.to_string())),
                    None => (f.to_string(), None),
                };
                let value = if VALUED.contains(&name.as_str()) {
                    Some(match inline {
                        Some(v) => v,
                        None => raw.next().ok_or(format!("--{name} needs a value"))?,
                    })
                } else {
                    inline
                };
                flags.push((name, value));
            } else {
                words.push(a);
            }
        }
        Ok(Args { words, flags })
    }

    pub fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }

    pub fn value(&self, name: &str) -> Option<&str> {
        self.flags.iter().find(|(n, _)| n == name).and_then(|(_, v)| v.as_deref())
    }

    /// The word after the command, as a folder (else the current one).
    pub fn folder(&self) -> PathBuf {
        self.words.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
    }
}

/// Lets the console show colours (Windows Terminal does already; the old console needs asking).
#[cfg(windows)]
fn colours() {
    use windows_sys::Win32::System::Console::*;
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(out, &mut mode) != 0 {
            SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

#[cfg(not(windows))]
fn colours() {}

fn main() -> ExitCode {
    colours();
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let r = match args.words.first().map(String::as_str) {
        _ if args.has("version") => {
            println!("cascade-pkg {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("new") => new::run(&args),
        Some("check") => check::run(&args.folder()),
        Some("dev") => dev::run(&args.folder(), args.has("release"), !args.has("no-build")),
        Some("pack") => pack::run(&args.folder(), !args.has("no-build")),
        Some("link") => link::link(&args.folder(), args.has("release")),
        Some("unlink") => match args.words.get(1) {
            Some(id) => link::unlink(id),
            None => Err("unlink needs the package's id".into()),
        },
        Some("reload") => link::reload(),
        Some("prompt") => match args.value("out") {
            Some(out) => std::fs::write(out, PROMPT).map_err(|e| format!("{out}: {e}")).map(|_| {
                println!("Wrote the AI prompt to {out}");
            }),
            None => {
                print!("{PROMPT}");
                Ok(())
            }
        },
        Some("help") | None => {
            print!("{HELP}");
            Ok(())
        }
        Some(other) => Err(format!("\"{other}\" isn't a command. Try cascade-pkg help")),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_command_line() {
        let a = Args::parse(
            ["new", "hello", "--kind", "window", "--name=Hi there", "--release"].into_iter().map(String::from),
        )
        .unwrap();
        assert_eq!(a.words, vec!["new", "hello"]);
        assert_eq!(a.value("kind"), Some("window"));
        assert_eq!(a.value("name"), Some("Hi there"));
        assert!(a.has("release"));
        assert!(Args::parse(["new", "--kind"].into_iter().map(String::from)).is_err());
    }

    #[test]
    fn the_prompt_is_there() {
        assert!(PROMPT.contains("package.json"));
        assert!(PROMPT.contains("card <widget>"));
    }
}
