//! The volume mixer on the notch's Controls: each app playing sound with
//! its own volume, and the output device to pick.
//!
//! It's read when Controls opens (and again after a change), straight from
//! Windows' audio sessions. While it's on screen only the level meters are
//! watched. Picking an output
//! uses the same interface Windows' own sound settings use to make a device
//! the default (it has no public name, but has been the same since Windows 7).

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{Interface, Result, GUID, HSTRING, PWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;

/// PKEY_Device_FriendlyName: "Speakers (Realtek(R) Audio)".
const FRIENDLY_NAME: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };

/// The policy object behind Windows' sound settings, and its interface.
const POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
/// SetDefaultEndpoint's slot in that interface's table (after IUnknown's
/// three methods and ten others).
const SET_DEFAULT_ENDPOINT: usize = 13;

pub struct App {
    /// The app's name ("Spotify"), or "System sounds".
    pub name: String,
    pub level: f32,
    pub muted: bool,
    /// Its sessions' volumes (all set together), and whether the one shown
    /// was playing when read.
    controls: Vec<ISimpleAudioVolume>,
    active: bool,
    /// Its sessions' level meters.
    meters: Vec<IAudioMeterInformation>,
    /// How loud it is now, as a place along its slider (0 to 1).
    pub heard: f32,
}

pub struct Output {
    id: String,
    pub name: String,
}

#[derive(Default)]
pub struct Mixer {
    pub apps: Vec<App>,
    pub outputs: Vec<Output>,
    /// The default output's place in `outputs`.
    pub current: usize,
}

/// Where a level (0 to 1, linear) sits on a meter running from -60 dB to 0.
fn place(peak: f32) -> f32 {
    if peak > 0.0 {
        (1.0 + 20.0 * peak.log10() / 60.0).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// What to call the app with process `pid`.
fn app_name(pid: u32) -> String {
    let Some(path) = crate::dock::process_path(pid) else { return "App".into() };
    crate::icons::exe_description(&path).unwrap_or_else(|| {
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        file.trim_end_matches(".exe").trim_end_matches(".EXE").to_string()
    })
}

/// Adds `device`'s apps to `apps`, one row per app (a browser plays through
/// several sessions, and Discord may have them on two outputs).
unsafe fn add_sessions(device: &IMMDevice, apps: &mut Vec<App>, names: &mut HashMap<u32, String>) -> Result<()> {
    let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
    let sessions = manager.GetSessionEnumerator()?;
    for i in 0..sessions.GetCount()? {
        let Ok(session) = sessions.GetSession(i) else { continue };
        let Ok(session2) = session.cast::<IAudioSessionControl2>() else { continue };
        let state = session.GetState().unwrap_or(AudioSessionStateInactive);
        if state == AudioSessionStateExpired {
            continue;
        }
        let Ok(control) = session.cast::<ISimpleAudioVolume>() else { continue };
        let pid = session2.GetProcessId().unwrap_or(0);
        let name = names
            .entry(pid)
            .or_insert_with(|| if pid == 0 { "System sounds".to_string() } else { app_name(pid) })
            .clone();
        let meter = session.cast::<IAudioMeterInformation>().ok();
        let active = state == AudioSessionStateActive;
        let level = control.GetMasterVolume().unwrap_or(1.0);
        let muted = control.GetMute().map(|m| m.as_bool()).unwrap_or(false);
        if let Some(a) = apps.iter_mut().find(|a| a.name == name) {
            // The row shows a session that is playing, if any is.
            if active && !a.active {
                (a.level, a.muted, a.active) = (level, muted, true);
            }
            a.controls.push(control);
            a.meters.extend(meter);
            continue;
        }
        let meters = meter.into_iter().collect();
        apps.push(App { name, level, muted, controls: vec![control], active, meters, heard: 0.0 });
    }
    Ok(())
}

impl Mixer {
    /// The apps with sound on any output, playing or not, and the outputs
    /// there are.
    pub fn read() -> Self {
        Self::try_read().unwrap_or_default()
    }

    fn try_read() -> Result<Self> {
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let default = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let default_id = take(default.GetId()?);

            let mut outputs = Vec::new();
            let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for i in 0..devices.GetCount()? {
                let Ok(d) = devices.Item(i) else { continue };
                let Ok(id) = d.GetId().map(|p| take(p)) else { continue };
                let name = d
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|s| s.GetValue(&FRIENDLY_NAME))
                    .and_then(|v| PropVariantToStringAlloc(&v))
                    .map(|p| take(p))
                    .unwrap_or_else(|_| "Output".into());
                outputs.push(Output { id, name });
            }
            let current = outputs.iter().position(|o| o.id == default_id).unwrap_or(0);

            // Every output, the default first: an app can be set to play to
            // another one (Discord's own Output Device).
            let mut apps = Vec::new();
            let mut names = HashMap::new();
            add_sessions(&default, &mut apps, &mut names)?;
            for i in 0..devices.GetCount()? {
                let Ok(d) = devices.Item(i) else { continue };
                if d.GetId().map(|p| take(p)).is_ok_and(|id| id != default_id) {
                    // One that can't be read is left out, not the whole mixer.
                    let _ = add_sessions(&d, &mut apps, &mut names);
                }
            }
            // The system's own sounds last.
            apps.sort_by_key(|a| a.name == "System sounds");
            Ok(Self { apps, outputs, current })
        }
    }

    /// Reads how loud each app is, `dt` seconds after the last reading: up
    /// at once, down over about a second. True if a meter moved.
    pub fn listen(&mut self, dt: f32) -> bool {
        let mut moved = false;
        for a in &mut self.apps {
            let peak = a.meters.iter().fold(0.0f32, |p, m| p.max(unsafe { m.GetPeakValue() }.unwrap_or(0.0)));
            let now = if a.muted { 0.0 } else { place(peak * a.level) };
            let next = now.max(a.heard - dt);
            moved |= (next - a.heard).abs() > 0.004;
            a.heard = next;
        }
        moved
    }

    /// Sets app `i`'s volume (0 to 1), unmuting it.
    pub fn set_level(&mut self, i: usize, level: f32) {
        let Some(a) = self.apps.get_mut(i) else { return };
        a.level = level.clamp(0.0, 1.0);
        let unmute = a.muted && level > 0.0;
        if unmute {
            a.muted = false;
        }
        for c in &a.controls {
            unsafe {
                if unmute {
                    let _ = c.SetMute(false, std::ptr::null());
                }
                let _ = c.SetMasterVolume(a.level, std::ptr::null());
            }
        }
    }

    /// Mutes or unmutes app `i`.
    pub fn toggle_mute(&mut self, i: usize) {
        let Some(a) = self.apps.get_mut(i) else { return };
        a.muted = !a.muted;
        for c in &a.controls {
            unsafe {
                let _ = c.SetMute(a.muted, std::ptr::null());
            }
        }
    }

    /// Makes output `i` the default, for everything (as Windows' own picker
    /// does). True if Windows took it.
    pub fn set_output(&mut self, i: usize) -> bool {
        let Some(o) = self.outputs.get(i) else { return false };
        let id = HSTRING::from(o.id.as_str());
        let ok = unsafe {
            let Ok(policy) = CoCreateInstance::<_, windows::core::IUnknown>(&POLICY_CONFIG, None, CLSCTX_ALL) else {
                return false;
            };
            let mut raw: *mut c_void = std::ptr::null_mut();
            if policy.query(&IID_POLICY_CONFIG, &mut raw).is_err() || raw.is_null() {
                return false;
            }
            // SetDefaultEndpoint(this, device id, role), for each role.
            type SetDefault =
                unsafe extern "system" fn(*mut c_void, windows::core::PCWSTR, ERole) -> windows::core::HRESULT;
            let table = *(raw as *const *const usize);
            let set: SetDefault = std::mem::transmute::<usize, SetDefault>(*table.add(SET_DEFAULT_ENDPOINT));
            let mut ok = true;
            for role in [eConsole, eMultimedia, eCommunications] {
                ok &= set(raw, windows::core::PCWSTR(id.as_ptr()), role).is_ok();
            }
            // Let go of the reference `query` took.
            drop(windows::core::IUnknown::from_raw(raw));
            ok
        };
        if ok {
            self.current = i;
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn meter_scale() {
        assert_eq!(place(0.0), 0.0);
        assert_eq!(place(1.0), 1.0);
        assert_eq!(place(0.0001), 0.0);
        assert!((place(0.0316) - 0.5).abs() < 0.001);
    }
}
