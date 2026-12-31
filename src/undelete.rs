//! Bringing back what was just deleted, in Clips and Photos: each delete goes
//! to the Recycle Bin and is remembered by the bin's own name for it, and
//! Undo (or Ctrl+Z) puts the last one back where it was, then the one before.
//! The files stay in the Recycle Bin all the while, so nothing's lost by
//! closing the window.

use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// (where it was, the Recycle Bin's name for it), for each file of one delete.
type Gone = Vec<(String, String)>;

/// What a window has deleted, the last at the end.
#[derive(Default)]
pub struct Deletes {
    done: Vec<Gone>,
    /// How many are still going, and how many of the last to bring back once they've gone.
    going: usize,
    wanted: usize,
}

/// What became of a delete.
#[derive(Debug, PartialEq)]
pub enum After {
    /// It's in the Recycle Bin (or it couldn't be deleted, and is still there).
    Fine,
    /// The Recycle Bin didn't take it (too big, or a drive with none).
    ForGood,
}

/// What asking for Undo came to.
#[derive(Debug, PartialEq)]
pub enum Undo {
    Nothing,
    /// On its way back.
    Started,
}

/// What came back, and how many files didn't.
pub struct Back {
    pub files: Vec<String>,
    pub lost: usize,
}

impl Deletes {
    /// Sends `files` to the Recycle Bin; the window hears `gone` when it's done (see `gone`).
    pub fn delete(&mut self, hwnd: HWND, files: &[String], gone: u32) {
        self.going += 1;
        crate::deskicons::delete_tracked(hwnd, files, false, false, gone);
    }

    /// Whether any delete's still going.
    pub fn busy(&self) -> bool {
        self.going > 0
    }

    /// Deletes have finished. `back` as in `undo`, for one that was undone before it had.
    pub fn gone(&mut self, hwnd: HWND, back: u32) -> After {
        let after = self.collect();
        // (The one to be undone is the one that can't be, not the one before it.)
        if after == After::ForGood {
            self.wanted = self.wanted.saturating_sub(1);
        }
        while !self.busy() && self.wanted > 0 {
            self.wanted -= 1;
            self.bring_back(hwnd, back);
        }
        after
    }

    fn collect(&mut self) -> After {
        let mut after = After::Fine;
        for r in crate::deskicons::take_delete_reports() {
            if self.finished(r.recycled, r.permanent) == After::ForGood {
                after = After::ForGood;
            }
        }
        after
    }

    fn finished(&mut self, recycled: Gone, permanent: usize) -> After {
        self.going = self.going.saturating_sub(1);
        let lost = recycled.is_empty() && permanent > 0;
        if !recycled.is_empty() {
            self.done.push(recycled);
        }
        if lost {
            After::ForGood
        } else {
            After::Fine
        }
    }

    /// Brings the last delete back; the window hears `back` (lparam: a boxed
    /// `Back`) when it's there again.
    pub fn undo(&mut self, hwnd: HWND, back: u32) -> Undo {
        // (Word of one can go missing, as when a menu's open.)
        self.collect();
        if self.busy() {
            // Once it has gone.
            self.wanted += 1;
            return Undo::Started;
        }
        self.bring_back(hwnd, back)
    }

    fn bring_back(&mut self, hwnd: HWND, back: u32) -> Undo {
        let Some(files) = self.done.pop() else { return Undo::Nothing };
        let hwnd = hwnd.0 as isize;
        crate::named("undo delete", move || {
            let hwnd = HWND(hwnd as *mut _);
            let bins: Vec<String> = files.iter().map(|(_, b)| b.clone()).collect();
            crate::deskicons::bin_restore(hwnd, &bins);
            let (there, lost): (Vec<_>, Vec<_>) =
                files.into_iter().map(|(o, _)| o).partition(|o| std::path::Path::new(o).exists());
            let done = Box::into_raw(Box::new(Back { files: there, lost: lost.len() }));
            unsafe {
                if PostMessageW(Some(hwnd), back, WPARAM(0), LPARAM(done as isize)).is_err() {
                    drop(Box::from_raw(done));
                }
            }
        });
        Undo::Started
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_bin_took_can_come_back() {
        let mut d = Deletes { going: 3, ..Default::default() };
        let one = |n: &str| vec![(n.to_string(), format!("bin {n}"))];
        assert_eq!(d.finished(one("a"), 0), After::Fine);
        // One the bin didn't take, and one that couldn't be deleted at all.
        assert_eq!(d.finished(Vec::new(), 1), After::ForGood);
        assert!(d.busy());
        assert_eq!(d.finished(Vec::new(), 0), After::Fine);
        assert!(!d.busy());
        assert_eq!(d.done, vec![one("a")]);
        assert_eq!(Deletes::default().undo(HWND::default(), 0), Undo::Nothing);
    }
}
