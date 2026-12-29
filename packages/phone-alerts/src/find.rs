//! Finding phones on the network: KDE Connect names itself with DNS-SD
//! (service `_kdeconnect._udp`, the instance named after the device's id,
//! with its name, kind and protocol beside it). Windows looks for it
//! (`DnsServiceBrowse`), so nothing here listens on the network and no
//! firewall rule is needed. It looks only while a phone is wanted.

use std::net::SocketAddr;

/// A device that says it's there.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub name: String,
    /// phone, tablet, desktop…
    pub kind: String,
    pub protocol: u64,
    pub addr: SocketAddr,
}

#[cfg(windows)]
pub use win::Browse;

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::mpsc::Sender;
    use std::sync::Mutex;

    use windows_sys::Win32::NetworkManagement::Dns::*;

    use super::Found;
    use crate::proto;

    const SERVICE: &str = "_kdeconnect._udp.local";
    const PENDING: i32 = 9506;

    /// Where what's found goes. Kept for good, so an answer that comes
    /// after a search was called off has somewhere to land.
    static OUT: Mutex<Option<Sender<Found>>> = Mutex::new(None);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// # Safety
    /// `p` is null or a zero-terminated string.
    unsafe fn text(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }

    /// A search under way: dropped, it stops.
    pub struct Browse {
        cancel: Box<DNS_SERVICE_CANCEL>,
        _name: Vec<u16>,
    }

    impl Browse {
        pub fn start(out: Sender<Found>) -> Option<Browse> {
            *OUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(out);
            let name = wide(SERVICE);
            let request = DNS_SERVICE_BROWSE_REQUEST {
                Version: DNS_QUERY_REQUEST_VERSION1,
                InterfaceIndex: 0,
                QueryName: name.as_ptr(),
                Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 { pBrowseCallback: Some(browsed) },
                pQueryContext: std::ptr::null_mut(),
            };
            let mut cancel = Box::new(DNS_SERVICE_CANCEL { reserved: std::ptr::null_mut() });
            // SAFETY: the name and the cancel handle live as long as the search.
            let status = unsafe { DnsServiceBrowse(&request, &mut *cancel) };
            if status != PENDING {
                kit::log(&format!("couldn't look for phones on the network ({status})"));
                return None;
            }
            Some(Browse { cancel, _name: name })
        }
    }

    impl Drop for Browse {
        fn drop(&mut self) {
            // SAFETY: the handle DnsServiceBrowse filled in.
            unsafe {
                DnsServiceBrowseCancel(&*self.cancel);
            }
        }
    }

    /// SAFETY (both callbacks): called by Windows with what the docs say:
    /// records or an instance that are ours to free, or null.
    unsafe extern "system" fn browsed(status: u32, _: *const c_void, record: *const DNS_RECORDW) {
        let mut r = if status == 0 { record } else { std::ptr::null() };
        while !r.is_null() {
            let rec = &*r;
            // (A time to live of 0 is a goodbye.)
            if rec.wType == DNS_TYPE_PTR && rec.dwTtl != 0 {
                resolve(&text(rec.Data.PTR.pNameHost));
            }
            r = rec.pNext;
        }
        if !record.is_null() {
            DnsFree(record as *const c_void, DnsFreeRecordList);
        }
    }

    /// Asks where instance `name` is; `resolved` hears.
    unsafe fn resolve(name: &str) {
        // The name has to last until the answer, which takes it back.
        let name = Box::into_raw(Box::new(wide(name)));
        let request = DNS_SERVICE_RESOLVE_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1,
            InterfaceIndex: 0,
            QueryName: (*name).as_mut_ptr(),
            pResolveCompletionCallback: Some(resolved),
            pQueryContext: name as *mut c_void,
        };
        let mut cancel = DNS_SERVICE_CANCEL { reserved: std::ptr::null_mut() };
        if DnsServiceResolve(&request, &mut cancel) != PENDING {
            drop(Box::from_raw(name));
        }
    }

    unsafe extern "system" fn resolved(status: u32, ctx: *const c_void, inst: *const DNS_SERVICE_INSTANCE) {
        drop(Box::from_raw(ctx as *mut Vec<u16>));
        if inst.is_null() {
            return;
        }
        if status == 0 {
            let i = &*inst;
            let mut f = Found {
                id: text(i.pszInstanceName).split('.').next().unwrap_or("").to_string(),
                name: String::new(),
                kind: String::new(),
                protocol: 0,
                addr: SocketAddr::from(([0, 0, 0, 0], i.wPort)),
            };
            for k in 0..i.dwPropertyCount as usize {
                let value = text(*i.values.add(k));
                match text(*i.keys.add(k)).to_ascii_lowercase().as_str() {
                    "id" => f.id = value,
                    "name" => f.name = proto::clean_name(&value),
                    "type" => f.kind = value,
                    "protocol" => f.protocol = value.trim().parse().unwrap_or(0),
                    _ => {}
                }
            }
            if !i.ip4Address.is_null() && proto::valid_id(&f.id) && i.wPort != 0 {
                f.addr = SocketAddr::from((Ipv4Addr::from(u32::from_be(*i.ip4Address)), i.wPort));
                if let Some(out) = OUT.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    let _ = out.send(f);
                }
            }
        }
        DnsServiceFreeInstance(inst);
    }
}

/// Elsewhere (only for building and testing away from Windows) nothing is
/// found by itself: give the phone's address.
#[cfg(not(windows))]
pub struct Browse;

#[cfg(not(windows))]
impl Browse {
    pub fn start(_: std::sync::mpsc::Sender<Found>) -> Option<Browse> {
        None
    }
}
