//! Which drafts belong to a window that's still open: each has a named
//! mutex for as long as its window lives. Windows lets go of it however the
//! window ended (closed, crashed, or the PC losing power), so a draft with
//! no mutex was left behind.

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS};

pub struct Lock(isize);

fn name(id: &str) -> HSTRING {
    HSTRING::from(format!("Local\\Cascade.Draft.{id}"))
}

impl Lock {
    /// The draft `id`, for this window; None if another window has it.
    pub fn take(id: &str) -> Option<Lock> {
        unsafe {
            let h = CreateMutexW(None, false, &name(id)).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                return None;
            }
            Some(Lock(h.0 as isize))
        }
    }

    /// Whether a window has the draft `id` now.
    pub fn held(id: &str) -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        unsafe {
            match OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE), false, &name(id)) {
                Ok(h) => {
                    let _ = CloseHandle(h);
                    true
                }
                Err(_) => false,
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.0 as *mut _));
        }
    }
}
