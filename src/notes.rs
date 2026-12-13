//! The widgets panel's To-dos and quick note, kept as two small text files
//! in Cascade's data folder (todos.txt, one "[ ] thing" or "[x] thing" a
//! line, and note.txt). Read when the panel opens with the card in it, and
//! written as they change. Nothing leaves the PC.

use std::path::PathBuf;

/// The longest a to-do or the note may be (characters).
pub const TODO_MAX: usize = 200;
pub const NOTE_MAX: usize = 4000;

#[derive(Clone, Debug, PartialEq)]
pub struct Todo {
    pub text: String,
    pub done: bool,
}

fn todos_path() -> PathBuf {
    crate::config::dir().join("todos.txt")
}

fn note_path() -> PathBuf {
    crate::config::dir().join("note.txt")
}

/// To-dos from their file's text.
pub fn parse_todos(text: &str) -> Vec<Todo> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_end();
            let (done, rest) = if let Some(r) = line.strip_prefix("[x] ").or_else(|| line.strip_prefix("[X] ")) {
                (true, r)
            } else if let Some(r) = line.strip_prefix("[ ] ") {
                (false, r)
            } else {
                (false, line)
            };
            let rest = rest.trim();
            (!rest.is_empty()).then(|| Todo { text: rest.to_string(), done })
        })
        .collect()
}

/// The file's text for `todos`.
pub fn todos_text(todos: &[Todo]) -> String {
    todos.iter().map(|t| format!("[{}] {}\r\n", if t.done { 'x' } else { ' ' }, t.text)).collect()
}

pub fn load_todos() -> Vec<Todo> {
    std::fs::read_to_string(todos_path()).map(|t| parse_todos(&t)).unwrap_or_default()
}

pub fn save_todos(todos: &[Todo]) {
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(todos_path(), todos_text(todos));
}

pub fn load_note() -> String {
    std::fs::read_to_string(note_path()).map(|t| t.replace("\r\n", "\n")).unwrap_or_default()
}

pub fn save_note(note: &str) {
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(note_path(), note.replace('\n', "\r\n"));
}

/// `text` with its last character taken off (the whole last word with Ctrl).
pub fn backspace(text: &mut String, word: bool) {
    if !word {
        text.pop();
        return;
    }
    while text.ends_with(char::is_whitespace) {
        text.pop();
    }
    while text.chars().last().is_some_and(|c| !c.is_whitespace()) {
        text.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todos_round_trip() {
        let todos = parse_todos("[ ] milk\r\n[x] call Sam\nplain line\n\n[ ]   \n");
        assert_eq!(
            todos,
            vec![
                Todo { text: "milk".into(), done: false },
                Todo { text: "call Sam".into(), done: true },
                Todo { text: "plain line".into(), done: false },
            ]
        );
        assert_eq!(parse_todos(&todos_text(&todos)), todos);
    }

    #[test]
    fn backspace_by_word() {
        let mut s = "buy some milk ".to_string();
        backspace(&mut s, true);
        assert_eq!(s, "buy some ");
        backspace(&mut s, false);
        assert_eq!(s, "buy some");
    }
}
