//! The graphics card's own video encoder (NVENC, AMD's AMF, Intel's Quick
//! Sync), through Media Foundation: the drivers install it as a hardware
//! encoder there, so one path covers all three. It's fed NV12 textures that
//! never leave the card, and hands back the encoded packets.

use std::mem::ManuallyDrop;

use windows::core::{Interface, Result, GUID};
use windows::Win32::Foundation::{E_FAIL, VARIANT_BOOL};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};

use super::{Format, Packet};

/// The encoders to try for a codec, best first.
pub fn chain(codec: &str) -> &'static [&'static str] {
    match codec {
        "av1" => &["av1", "hevc", "h264"],
        "hevc" => &["hevc", "h264"],
        _ => &["h264"],
    }
}

fn subtype(codec: &str) -> GUID {
    match codec {
        "av1" => MFVideoFormat_AV1,
        "hevc" => MFVideoFormat_HEVC,
        _ => MFVideoFormat_H264,
    }
}

pub struct Encoder {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    /// The device manager has to live as long as the encoder.
    _manager: IMFDXGIDeviceManager,
    in_id: u32,
    out_id: u32,
    /// Input the encoder has asked for and not been given yet.
    need: u32,
    /// The encoder makes its own output samples (hardware ones do).
    provides: bool,
    out_size: u32,
    pub format: Format,
    /// Its name, for the log ("NVIDIA HEVC Encoder MFT").
    pub name: String,
}

unsafe fn variant_u32(v: u32) -> VARIANT {
    let mut var = VARIANT::default();
    (*var.Anonymous.Anonymous).vt = VT_UI4;
    (*var.Anonymous.Anonymous).Anonymous.ulVal = v;
    var
}

unsafe fn variant_bool(v: bool) -> VARIANT {
    let mut var = VARIANT::default();
    (*var.Anonymous.Anonymous).vt = VT_BOOL;
    (*var.Anonymous.Anonymous).Anonymous.boolVal = VARIANT_BOOL::from(v);
    var
}

/// The hardware encoders from NV12 to `codec`, the ones on `luid`'s card first.
unsafe fn find(codec: &str, luid: u64) -> Vec<IMFActivate> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(codec) };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    if MFTEnumEx(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        Some(&output),
        &mut list,
        &mut n,
    )
    .is_err()
        || list.is_null()
    {
        return Vec::new();
    }
    let mut out: Vec<IMFActivate> = (0..n as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
    CoTaskMemFree(Some(list as *const _));
    // An encoder that says which card it's on: the game's card first.
    out.sort_by_key(|a| a.GetUINT64(&MFT_ENUM_ADAPTER_LUID).map_or(1, |l| if l == luid { 0 } else { 2 }));
    out
}

impl Encoder {
    /// An encoder for `w`×`h` at `fps`, trying `codec` then the ones after it.
    pub unsafe fn new(device: &ID3D11Device, luid: u64, codec: &str, w: u32, h: u32, fps: u32, bitrate: impl Fn(&str) -> u32) -> Result<Self> {
        let mut last = windows::core::Error::from(E_FAIL);
        for c in chain(codec) {
            for act in find(c, luid) {
                match Self::open(device, &act, c, w, h, fps, bitrate(c)) {
                    Ok(e) => return Ok(e),
                    Err(e) => {
                        crate::config::log(&format!("capture: a {c} encoder refused ({e})"));
                        let _ = act.ShutdownObject();
                        last = e;
                    }
                }
            }
        }
        Err(last)
    }

    unsafe fn open(device: &ID3D11Device, act: &IMFActivate, codec: &str, w: u32, h: u32, fps: u32, bitrate: u32) -> Result<Self> {
        let mut name = [0u16; 128];
        let mut len = 0u32;
        let name = if act.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut name, Some(&mut len)).is_ok() {
            String::from_utf16_lossy(&name[..len as usize])
        } else {
            codec.to_string()
        };
        let mft: IMFTransform = act.ActivateObject()?;
        let attrs = mft.GetAttributes()?;
        // Hardware encoders work asynchronously, and only once told it's understood.
        attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
            return Err(E_FAIL.into());
        }
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        manager.ResetDevice(device, token)?;
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

        let (mut ins, mut outs) = ([0u32], [0u32]);
        let (in_id, out_id) = match mft.GetStreamIDs(&mut ins, &mut outs) {
            Ok(()) => (ins[0], outs[0]),
            Err(_) => (0, 0),
        };
        let size = ((w as u64) << 32) | h as u64;
        let rate = ((fps as u64) << 32) | 1;
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        match codec {
            "h264" => out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?,
            "hevc" => out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8.0 as u32)?,
            _ => {}
        }
        mft.SetOutputType(out_id, &out, 0)?;
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mft.SetInputType(in_id, &input, 0)?;

        // Fine tuning: each is a wish (a driver may not take it).
        if let Ok(api) = mft.cast::<ICodecAPI>() {
            let set = |g: &GUID, v: VARIANT| {
                let _ = api.SetValue(g, &v);
            };
            set(&CODECAPI_AVEncCommonRateControlMode, variant_u32(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32));
            set(&CODECAPI_AVEncCommonMeanBitRate, variant_u32(bitrate));
            set(&CODECAPI_AVEncCommonMaxBitRate, variant_u32(bitrate / 2 * 3));
            // A keyframe every second, so a clip can start within a second of where it's asked to.
            set(&CODECAPI_AVEncMPVGOPSize, variant_u32(fps));
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, variant_u32(0));
            set(&CODECAPI_AVLowLatencyMode, variant_bool(true));
        }

        let info = mft.GetOutputStreamInfo(out_id)?;
        let provides = info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32
            != 0;
        mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        let events: IMFMediaEventGenerator = mft.cast()?;
        let header = header_of(&mft.GetOutputCurrentType(out_id).ok());
        Ok(Self {
            mft,
            events,
            _manager: manager,
            in_id,
            out_id,
            need: 0,
            provides,
            out_size: info.cbSize.max(1 << 20),
            format: Format { codec: codec.to_string(), w, h, fps, bitrate, header },
            name,
        })
    }

    /// Answers what the encoder asked for since last time: counts its
    /// requests for input, and hands each finished packet to `out`.
    pub unsafe fn pump(&mut self, out: &mut dyn FnMut(Packet, &Format)) -> Result<()> {
        loop {
            let ev = match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e),
            };
            let kind = ev.GetType()?;
            if kind == METransformNeedInput.0 as u32 {
                self.need += 1;
            } else if kind == METransformHaveOutput.0 as u32 {
                if let Some(p) = self.take()? {
                    out(p, &self.format);
                }
            }
        }
    }

    unsafe fn take(&mut self) -> Result<Option<Packet>> {
        let own = if self.provides {
            None
        } else {
            let s = MFCreateSample()?;
            s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
            Some(s)
        };
        let mut buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: self.out_id,
            pSample: ManuallyDrop::new(own),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let r = self.mft.ProcessOutput(0, &mut buf, &mut status);
        let sample = ManuallyDrop::take(&mut buf[0].pSample);
        drop(ManuallyDrop::take(&mut buf[0].pEvents));
        match r {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // The encoder settled on a slightly different output: take it.
                let t = self.mft.GetOutputAvailableType(self.out_id, 0)?;
                self.mft.SetOutputType(self.out_id, &t, 0)?;
                let h = header_of(&Some(t));
                if !h.is_empty() {
                    self.format.header = h;
                }
                return Ok(None);
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(e) => return Err(e),
        }
        let Some(s) = sample else { return Ok(None) };
        let time = s.GetSampleTime().unwrap_or(0);
        let dur = s.GetSampleDuration().unwrap_or(super::SECOND / self.format.fps.max(1) as i64);
        let key = s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        let mb = s.ConvertToContiguousBuffer()?;
        let mut at: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        mb.Lock(&mut at, None, Some(&mut len))?;
        let data: std::sync::Arc<[u8]> = std::slice::from_raw_parts(at, len as usize).into();
        let _ = mb.Unlock();
        if self.format.header.is_empty() {
            self.format.header = header_of(&self.mft.GetOutputCurrentType(self.out_id).ok());
            if self.format.header.is_empty() && key {
                self.format.header = parameter_sets(&data, &self.format.codec);
            }
        }
        Ok(Some(Packet { time, dur, key, data }))
    }

    /// Whether the encoder is ready for another picture.
    pub fn need_input(&self) -> bool {
        self.need > 0
    }

    /// Hands the encoder `tex` (NV12, on the encoder's card) if it's ready for more.
    pub unsafe fn submit(&mut self, tex: &ID3D11Texture2D, time: i64, dur: i64) -> Result<bool> {
        if self.need == 0 {
            return Ok(false);
        }
        let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
        if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
            if let Ok(len) = b2.GetContiguousLength() {
                let _ = buf.SetCurrentLength(len);
            }
        }
        let s = MFCreateSample()?;
        s.AddBuffer(&buf)?;
        s.SetSampleTime(time)?;
        s.SetSampleDuration(dur)?;
        self.mft.ProcessInput(self.in_id, &s, 0)?;
        self.need -= 1;
        Ok(true)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

/// A media type's sequence header, if it has one.
unsafe fn header_of(t: &Option<IMFMediaType>) -> Vec<u8> {
    let Some(t) = t else { return Vec::new() };
    let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else { return Vec::new() };
    let mut v = vec![0u8; n as usize];
    if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut v, None).is_err() {
        return Vec::new();
    }
    v
}

/// The parameter sets at the start of a keyframe (Annex B), with their start
/// codes: SPS and PPS for H.264, VPS, SPS and PPS for HEVC. AV1 needs none.
pub fn parameter_sets(data: &[u8], codec: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for (start, end) in nal_units(data) {
        let nal = &data[start..end];
        let Some(&first) = nal.first() else { continue };
        let wanted = match codec {
            "h264" => matches!(first & 0x1F, 7 | 8),
            "hevc" => matches!((first >> 1) & 0x3F, 32..=34),
            _ => false,
        };
        if wanted {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
    }
    out
}

/// Where each NAL unit's bytes are (after its start code).
fn nal_units(d: &[u8]) -> Vec<(usize, usize)> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            let mut e = starts.get(n + 1).map_or(d.len(), |&next| next - 3);
            // A four-byte start code leaves a zero behind the unit before it.
            while e > s && d[e - 1] == 0 {
                e -= 1;
            }
            (s, e)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_parameter_sets() {
        // SPS (7), PPS (8), then a slice (5).
        let frame = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9];
        assert_eq!(parameter_sets(&frame, "h264"), vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
        // HEVC VPS (32) only.
        let frame = [0, 0, 1, 0x40, 1, 7, 0, 0, 1, 0x26, 1];
        assert_eq!(parameter_sets(&frame, "hevc"), vec![0, 0, 0, 1, 0x40, 1, 7]);
        assert!(parameter_sets(&frame, "av1").is_empty());
    }

    #[test]
    fn falls_back() {
        assert_eq!(chain("av1"), &["av1", "hevc", "h264"]);
        assert_eq!(chain("h264"), &["h264"]);
    }
}
