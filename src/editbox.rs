//! What every native text box (Windows' EDIT control) in Cascade shares.
//!
//! Cascade's exe has no Common Controls 6 manifest, so its text boxes are
//! the classic ones: they know Ctrl+C, Ctrl+V, Ctrl+X and Ctrl+Z, but Ctrl+A
//! only beeps and Ctrl+Backspace types a little box. `adopt` gives each box
//! both, through one message hook per thread that hosts text boxes.
//!
//! It also stops the boxes flickering: a window that paints itself (all of
//! Cascade's, with Direct2D) and doesn't clip its children draws over its
//! text boxes on every repaint, and Windows then repaints the boxes on top,
//! so they blink with every animation frame, hover and keystroke. `adopt`
//! has the box's window leave its children out of its painting.

use std::cell::Cell;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;

/// What a text box tells its window (as a WM_COMMAND notification) when Enter
/// or Esc is pressed in it, once `tell_keys` has asked for that.
pub const ENTERED: u16 = 0x7E01;
pub const ESCAPED: u16 = 0x7E02;
const TELLS: PCWSTR = windows::core::w!("CascadeTellsKeys");

/// Enter and Esc in this box go to its window (see `ENTERED`) instead of beeping.
pub fn tell_keys(edit: HWND) {
    unsafe {
        let _ = SetPropW(edit, TELLS, Some(windows::Win32::Foundation::HANDLE(std::ptr::dangling_mut())));
    }
}

thread_local! {
    static HOOKED: Cell<bool> = const { Cell::new(false) };
}

/// Call once a text box is made: Ctrl+A and Ctrl+Backspace work in it, and
/// the window it's in stops painting over it.
pub fn adopt(edit: HWND) {
    if edit.is_invalid() {
        return;
    }
    unsafe {
        let style = GetWindowLongW(edit, GWL_STYLE) as u32;
        if style & WS_CHILD.0 != 0 {
            if let Ok(parent) = GetParent(edit) {
                clip_children(parent);
            }
        }
    }
    hook_thread();
}

/// The window paints around its child windows, not over them.
pub fn clip_children(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if style & WS_CLIPCHILDREN.0 == 0 {
            SetWindowLongW(hwnd, GWL_STYLE, (style | WS_CLIPCHILDREN.0) as i32);
        }
    }
}

/// The keys hook for this thread's text boxes (once per thread).
fn hook_thread() {
    if HOOKED.with(|h| h.replace(true)) {
        return;
    }
    unsafe {
        let tid = windows::Win32::System::Threading::GetCurrentThreadId();
        if SetWindowsHookExW(WH_GETMESSAGE, Some(keys), None, tid).is_err() {
            HOOKED.with(|h| h.set(false));
        }
    }
}

fn is_edit(hwnd: HWND) -> bool {
    let mut class = [0u16; 8];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    String::from_utf16_lossy(&class[..n]).eq_ignore_ascii_case("edit")
}

/// Ctrl+A and Ctrl+Backspace, for the text box they were typed in, before
/// `TranslateMessage` turns them into characters the box would beep at.
unsafe extern "system" fn keys(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // wParam 1: the message is being taken off the queue (PM_REMOVE).
    if code >= 0 && wp.0 == 1 {
        let m = &mut *(lp.0 as *mut MSG);
        let ctrl_only = || GetKeyState(VK_CONTROL.0 as i32) < 0 && GetKeyState(VK_MENU.0 as i32) >= 0;
        match m.message {
            WM_KEYDOWN if (m.wParam.0 == b'A' as usize || m.wParam.0 == VK_BACK.0 as usize) && is_edit(m.hwnd) => {
                if ctrl_only() {
                    if m.wParam.0 == b'A' as usize {
                        SendMessageW(m.hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                    } else {
                        delete_word(m.hwnd);
                    }
                    m.message = WM_NULL;
                }
            }
            WM_KEYDOWN
                if (m.wParam.0 == VK_RETURN.0 as usize || m.wParam.0 == VK_ESCAPE.0 as usize)
                    && !GetPropW(m.hwnd, TELLS).is_invalid() =>
            {
                let code = if m.wParam.0 == VK_RETURN.0 as usize { ENTERED } else { ESCAPED };
                if let Ok(parent) = GetParent(m.hwnd) {
                    let id = GetDlgCtrlID(m.hwnd) as usize & 0xFFFF;
                    let _ = PostMessageW(
                        Some(parent),
                        WM_COMMAND,
                        WPARAM(id | (code as usize) << 16),
                        LPARAM(m.hwnd.0 as isize),
                    );
                }
                m.message = WM_NULL;
            }
            // The characters those keys make (should one arrive another
            // way, such as a key sent to the box): nothing to type, no beep.
            WM_CHAR if (m.wParam.0 == 0x01 || m.wParam.0 == 0x7F) && is_edit(m.hwnd) => m.message = WM_NULL,
            _ => {}
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Ctrl+Backspace: the word before the caret goes (or what's selected), as
/// one step Ctrl+Z can put back.
unsafe fn delete_word(edit: HWND) {
    let (mut from, mut to) = (0u32, 0u32);
    SendMessageW(
        edit,
        EM_GETSEL,
        Some(WPARAM(&mut from as *mut u32 as usize)),
        Some(LPARAM(&mut to as *mut u32 as isize)),
    );
    // Read-only boxes keep their text.
    if GetWindowLongW(edit, GWL_STYLE) as u32 & 0x0800 != 0 {
        return;
    }
    if from == to {
        let n = GetWindowTextLengthW(edit).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(edit, &mut buf).max(0) as usize;
        let text = &buf[..got.min(n)];
        from = word_start(text, (to as usize).min(text.len())) as u32;
        if from == to {
            return;
        }
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(from as usize)), Some(LPARAM(to as isize)));
    }
    // EM_REPLACESEL with wParam 1: undoable.
    let empty = [0u16];
    SendMessageW(edit, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(PCWSTR(empty.as_ptr()).0 as isize)));
}

/// Where Ctrl+Backspace deletes back to from `caret` (in UTF-16 units):
/// the spaces before it, then the word before those (letters and digits,
/// or else a run of other marks), as Windows' newer text boxes do. A line
/// break counts as a word of its own.
pub fn word_start(text: &[u16], caret: usize) -> usize {
    #[derive(PartialEq)]
    enum Kind {
        Space,
        Break,
        Word,
        Mark,
    }
    let kind = |u: u16| match char::from_u32(u as u32) {
        Some('\r' | '\n') => Kind::Break,
        Some(c) if c.is_whitespace() => Kind::Space,
        Some(c) if c.is_alphanumeric() || c == '_' => Kind::Word,
        // Surrogate halves are parts of letters (emoji, rarer scripts).
        None => Kind::Word,
        Some(_) => Kind::Mark,
    };
    let mut at = caret.min(text.len());
    while at > 0 && kind(text[at - 1]) == Kind::Space {
        at -= 1;
    }
    let Some(&last) = at.checked_sub(1).and_then(|i| text.get(i)) else { return at };
    match kind(last) {
        Kind::Break => {
            // "\r\n" goes as one.
            at -= 1;
            if last == b'\n' as u16 && at > 0 && text[at - 1] == b'\r' as u16 {
                at -= 1;
            }
        }
        k => {
            while at > 0 && kind(text[at - 1]) == k {
                at -= 1;
            }
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::word_start;

    fn ws(s: &str, caret: usize) -> usize {
        let t: Vec<u16> = s.encode_utf16().collect();
        word_start(&t, caret)
    }

    #[test]
    fn deletes_back_to_the_word_start() {
        assert_eq!(ws("hello world", 11), 6);
        assert_eq!(ws("hello world  ", 13), 6);
        assert_eq!(ws("hello", 5), 0);
        assert_eq!(ws("hello", 0), 0);
        assert_eq!(ws("hello world", 8), 6);
    }

    #[test]
    fn marks_are_words_of_their_own() {
        // A path: one folder at a time.
        assert_eq!(ws("C:\\Users\\me", 11), 9);
        assert_eq!(ws("C:\\Users\\", 9), 8);
        assert_eq!(ws("file_name.txt", 13), 10);
    }

    #[test]
    fn a_line_break_goes_as_one() {
        assert_eq!(ws("one\r\ntwo", 5), 3);
        assert_eq!(ws("one\r\n  ", 7), 3);
        assert_eq!(ws("one\ntwo", 4), 3);
    }
}
