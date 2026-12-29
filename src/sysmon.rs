//! System numbers for the stats widgets: CPU, memory, network, and (through
//! the performance counters) GPU and disk. Every graphics card Windows lists
//! gets readings of its own (load and memory, the way Task Manager reads
//! them), so built-in Intel/AMD graphics and a laptop's sleeping NVIDIA chip
//! show too; NVIDIA cards add temperature, power and more through `nvml`.
//!
//! The readings are taken on a thread of their own (some counters take tens
//! of milliseconds to collect), which the app starts only while a stats
//! widget is on screen and stops the moment none is: it then lets go of the
//! counters and sleeps until it's started again.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::msg;
use crate::nvml::{short_name, Gpu, Nvml};

/// Samples kept for the graphs.
pub const HISTORY: usize = 60;

#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub cpu: f32,
    pub ram: f32,
    /// Gigabytes.
    pub ram_used: f32,
    pub ram_total: f32,
    pub gpu: Option<f32>,
    pub disk: Option<f32>,
    /// Bytes per second.
    pub down: f64,
    pub up: f64,
}

/// "12 KB/s", "1.2 MB/s".
pub fn speed(bytes_per_s: f64) -> String {
    let kb = bytes_per_s / 1024.0;
    if kb < 1000.0 {
        format!("{kb:.0} KB/s")
    } else {
        format!("{:.1} MB/s", kb / 1024.0)
    }
}

impl Stats {
    /// What the taskbar chips show, so they are only redrawn when it changes.
    pub fn signature(&self) -> String {
        format!(
            "{:.0}|{:.0}|{:?}|{}|{}",
            self.cpu,
            self.ram,
            self.gpu.map(|g| g.round() as i32),
            speed(self.down),
            speed(self.up)
        )
    }
}

/// The graphics cards in the readings last shown, by name.
static GPU_NAMES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Keeps the names of the cards being shown, for Settings to list.
pub fn remember_gpus(gpus: &[Gpu]) {
    let mut names = GPU_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if !gpus.is_empty() && !names.iter().eq(gpus.iter().map(|g| &g.name)) {
        *names = gpus.iter().map(|g| g.name.clone()).collect();
    }
}

/// The graphics cards last shown, in the order the readings have them (none
/// before the first reading).
pub fn gpu_names() -> Vec<String> {
    GPU_NAMES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[derive(Clone, Default)]
pub struct History {
    pub cpu: VecDeque<f32>,
    pub ram: VecDeque<f32>,
    pub gpu: VecDeque<f32>,
    pub disk: VecDeque<f32>,
    pub down: VecDeque<f32>,
    /// Each card's load, in `Sampler::gpus` order.
    pub gpus: Vec<VecDeque<f32>>,
}

fn push(q: &mut VecDeque<f32>, v: f32) {
    if q.len() >= HISTORY {
        q.pop_front();
    }
    q.push_back(v);
}

/// PDH calls return a status that is 0 on success (its Rust type varies).
fn ok<T: Into<i64>>(status: T) -> bool {
    status.into() == 0
}

/// A graphics card as Windows lists it (DXGI). Listing them doesn't wake a
/// laptop's sleeping graphics chip.
#[derive(Clone, Debug, PartialEq)]
struct Adapter {
    /// The adapter's LUID, as the GPU counters' instance names give it.
    luid: u64,
    name: String,
    nvidia: bool,
    /// Bytes.
    dedicated: u64,
    shared: u64,
}

const GB: f64 = 1024.0 * 1024.0 * 1024.0;

impl Adapter {
    /// Built-in graphics: their memory is borrowed from the system's (the
    /// little "dedicated" they report is only a reserved slice of it).
    fn integrated(&self) -> bool {
        self.dedicated < 512 << 20
    }

    /// Its readings from the counters alone.
    fn reading(&self, r: &GpuCounters) -> Gpu {
        let (used, total) = if self.integrated() {
            (r.shared.get(&self.luid), self.shared)
        } else {
            (r.dedicated.get(&self.luid), self.dedicated)
        };
        Gpu {
            name: self.name.clone(),
            load: r.load(self.luid),
            vram_used: used.map(|&b| (b / GB) as f32),
            vram_total: (total > 0).then_some((total as f64 / GB) as f32),
            ..Default::default()
        }
    }
}

/// Real graphics chips' makers: NVIDIA, AMD (both IDs), Intel, Qualcomm.
const GPU_VENDORS: [u32; 5] = [0x10DE, 0x1002, 0x1022, 0x8086, 0x5143];

/// Every graphics card in the machine, in Windows' order, leaving out the
/// software renderer and remote-desktop or virtual-display adapters.
fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        for i in 0.. {
            let Ok(a) = factory.EnumAdapters1(i) else { break };
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            if !GPU_VENDORS.contains(&d.VendorId) && d.DedicatedVideoMemory < 256 << 20 {
                continue;
            }
            let luid = ((d.AdapterLuid.HighPart as u32 as u64) << 32) | d.AdapterLuid.LowPart as u64;
            let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            out.push(Adapter {
                luid,
                name: short_name(&String::from_utf16_lossy(&d.Description[..end])),
                nvidia: d.VendorId == 0x10DE,
                dedicated: d.DedicatedVideoMemory as u64,
                shared: d.SharedSystemMemory as u64,
            });
        }
    }
    out
}

/// The LUID in a GPU counter's instance name, e.g.
/// "pid_1234_luid_0x00000000_0x0000D1C5_phys_0_eng_3_engtype_3D".
fn luid_of(name: &str) -> Option<u64> {
    let mut parts = name.split("luid_").nth(1)?.split('_');
    let mut hex = || {
        let p = parts.next()?;
        u32::from_str_radix(p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")).unwrap_or(p), 16).ok()
    };
    let (hi, lo) = (hex()?, hex()?);
    Some(((hi as u64) << 32) | lo as u64)
}

/// Each card's load, Task Manager's way: an engine's use is summed over the
/// programs using it, and a card is as busy as its busiest engine.
fn engine_loads(items: &[(String, f64)]) -> HashMap<u64, f64> {
    let mut engines: HashMap<(u64, &str), f64> = HashMap::new();
    for (name, v) in items {
        let Some(luid) = luid_of(name) else { continue };
        // "..._phys_0_eng_3_engtype_3D": the engine is "0_eng_3".
        let engine = name.split("_phys_").nth(1).and_then(|s| s.split("_engtype").next()).unwrap_or("");
        *engines.entry((luid, engine)).or_default() += v;
    }
    let mut out: HashMap<u64, f64> = HashMap::new();
    for ((luid, _), v) in engines {
        let e = out.entry(luid).or_default();
        *e = e.max(v);
    }
    out
}

/// Each card's total of a per-adapter counter (bytes of memory).
fn per_card(items: &[(String, f64)]) -> HashMap<u64, f64> {
    let mut out: HashMap<u64, f64> = HashMap::new();
    for (name, v) in items {
        if let Some(luid) = luid_of(name) {
            *out.entry(luid).or_default() += v;
        }
    }
    out
}

/// One reading of the per-card counters.
#[derive(Default)]
struct GpuCounters {
    /// Load by LUID; None if the engines couldn't be read at all.
    loads: Option<HashMap<u64, f64>>,
    /// Memory in use by LUID, bytes.
    dedicated: HashMap<u64, f64>,
    shared: HashMap<u64, f64>,
}

impl GpuCounters {
    /// A card with nothing running on it (a sleeping laptop chip has no
    /// engines listed at all) is at 0%.
    fn load(&self, luid: u64) -> Option<f32> {
        self.loads.as_ref().map(|l| l.get(&luid).copied().unwrap_or(0.0).clamp(0.0, 100.0) as f32)
    }
}

/// The cards to show: NVML's (in its order), each filling in what NVML left
/// out from its Windows adapter, then every other card Windows lists. While
/// NVML is still starting (`nvml_pending`), the NVIDIA cards wait for it, so
/// they don't show up first without their temperatures and then move.
fn merge(nv: Vec<Gpu>, adapters: &[Adapter], r: &GpuCounters, nvml_pending: bool) -> Vec<Gpu> {
    let mut taken = vec![false; adapters.len()];
    let mut out = Vec::with_capacity(adapters.len().max(nv.len()));
    for mut g in nv {
        let found = (0..adapters.len()).find(|&i| !taken[i] && adapters[i].nvidia && adapters[i].name == g.name);
        if let Some(i) = found {
            taken[i] = true;
            let from = adapters[i].reading(r);
            g.load = g.load.or(from.load);
            if g.vram_used.is_none() {
                (g.vram_used, g.vram_total) = (from.vram_used, from.vram_total);
            }
        }
        out.push(g);
    }
    for (i, a) in adapters.iter().enumerate() {
        if !taken[i] && !(a.nvidia && nvml_pending) {
            out.push(a.reading(r));
        }
    }
    out
}

struct Pdh {
    query: PDH_HQUERY,
    gpu: Option<PDH_HCOUNTER>,
    disk: Option<PDH_HCOUNTER>,
    dedicated: Option<PDH_HCOUNTER>,
    shared: Option<PDH_HCOUNTER>,
    /// The cards, listed when this query opened (it's renewed often enough
    /// to catch a card coming or going).
    adapters: Vec<Adapter>,
    opened: Instant,
}

impl Pdh {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if !ok(PdhOpenQueryW(PCWSTR::null(), 0, &mut query)) {
                return None;
            }
            let add = |path: PCWSTR| {
                let mut h = PDH_HCOUNTER::default();
                ok(PdhAddEnglishCounterW(query, path, 0, &mut h)).then_some(h)
            };
            let gpu = add(w!("\\GPU Engine(*)\\Utilization Percentage"));
            let disk = add(w!("\\PhysicalDisk(_Total)\\% Disk Time"));
            let dedicated = add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage"));
            let shared = add(w!("\\GPU Adapter Memory(*)\\Shared Usage"));
            // The first reading only sets the baseline for rate counters.
            let _ = PdhCollectQueryData(query);
            Some(Self { query, gpu, disk, dedicated, shared, adapters: adapters(), opened: Instant::now() })
        }
    }

    fn value(&self, counter: PDH_HCOUNTER) -> Option<f64> {
        unsafe {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            if !ok(PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut v)) || v.CStatus > 1 {
                return None;
            }
            Some(v.Anonymous.doubleValue)
        }
    }

    /// Every instance of a wildcard counter, by name.
    fn array(&self, counter: PDH_HCOUNTER) -> Option<Vec<(String, f64)>> {
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            let _ = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if !ok(PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items))) {
                return None;
            }
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let item = &*items.add(i);
                if item.FmtValue.CStatus > 1 {
                    continue;
                }
                out.push((item.szName.to_string().unwrap_or_default(), item.FmtValue.Anonymous.doubleValue));
            }
            Some(out)
        }
    }

    /// The per-card counters, after a collect.
    fn cards(&self) -> GpuCounters {
        let memory = |c: Option<PDH_HCOUNTER>| c.and_then(|h| self.array(h)).map(|a| per_card(&a)).unwrap_or_default();
        GpuCounters {
            // No engine in use anywhere (every card asleep) reads as an empty list.
            loads: self.gpu.map(|h| self.array(h).map(|a| engine_loads(&a)).unwrap_or_default()),
            dedicated: memory(self.dedicated),
            shared: memory(self.shared),
        }
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

/// The latest readings, as the widgets show them.
#[derive(Clone, Default)]
pub struct Readings {
    pub stats: Stats,
    pub hist: History,
    /// Each graphics card, with its own readings.
    pub gpus: Vec<Gpu>,
}

impl Readings {
    /// Keeps only card `index` (counting from 0). False, and nothing
    /// changed, if there is no such card.
    pub fn keep_gpu(&mut self, index: usize) -> bool {
        if index >= self.gpus.len() || self.gpus.len() < 2 {
            return false;
        }
        self.gpus = vec![self.gpus[index].clone()];
        self.hist.gpus = self.hist.gpus.get(index).cloned().into_iter().collect();
        true
    }

    /// What the taskbar chips show (see `Stats::signature`), with each card's
    /// load and temperature, so they are only redrawn when it changes.
    pub fn signature(&self) -> String {
        let mut s = self.stats.signature();
        for g in &self.gpus {
            s += &format!("|{:?}/{:?}", g.load.map(|v| v.round() as i32), g.temp.map(|v| v.round() as i32));
        }
        s
    }
}

pub enum StatsCmd {
    /// Read every `every`, with the GPU and disk counters if `counters`.
    Start { every: Duration, counters: bool },
    /// Stop reading and let go of the counters.
    Stop,
}

/// Starts the (sleeping) reader. Each reading arrives as a boxed `Readings`
/// in `msg::STATS`.
pub fn spawn() -> Sender<StatsCmd> {
    let (tx, rx) = channel();
    crate::named("stats", move || run(rx));
    tx
}

fn run(rx: Receiver<StatsCmd>) {
    let mut sampler = Sampler::new();
    let mut on: Option<(Duration, bool)> = None;
    loop {
        let cmd = match on {
            None => match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            },
            Some((every, _)) => match rx.recv_timeout(every) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };
        match cmd {
            Some(StatsCmd::Start { every, counters }) => {
                let was = on.replace((every, counters));
                // Already reading: only the pace (or the counters) changed.
                if was.is_some() {
                    continue;
                }
            }
            Some(StatsCmd::Stop) => {
                on = None;
                sampler.reset();
                continue;
            }
            None => {}
        }
        if let Some((_, counters)) = on {
            sampler.sample(counters);
            let ptr = Box::into_raw(Box::new(sampler.readings()));
            if !msg::post(msg::STATS, 0, ptr as isize) {
                drop(unsafe { Box::from_raw(ptr) });
            }
        }
    }
}

struct Sampler {
    stats: Stats,
    hist: History,
    gpus: Vec<Gpu>,
    cpu_prev: Option<(u64, u64, u64)>,
    net_prev: Option<(u64, u64, Instant)>,
    pdh: Option<Pdh>,
    /// A fresh query taking its baseline, to take over from `pdh` at the
    /// next reading (see `counters`).
    next_pdh: Option<Pdh>,
    nvml: Nvml,
}

fn filetime(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

impl Sampler {
    fn new() -> Self {
        Self {
            stats: Stats::default(),
            hist: History::default(),
            gpus: Vec::new(),
            cpu_prev: None,
            net_prev: None,
            pdh: None,
            next_pdh: None,
            nvml: Nvml::default(),
        }
    }

    fn readings(&self) -> Readings {
        Readings { stats: self.stats, hist: self.hist.clone(), gpus: self.gpus.clone() }
    }

    fn drop_gpus(&mut self) {
        self.nvml.close();
        self.gpus.clear();
        self.hist.gpus.clear();
    }

    /// Forgets the baselines (the next samples start fresh) and frees the counters.
    fn reset(&mut self) {
        self.cpu_prev = None;
        self.net_prev = None;
        self.pdh = None;
        self.next_pdh = None;
        self.stats.gpu = None;
        self.stats.disk = None;
        self.drop_gpus();
    }

    /// Takes one sample. `counters` also reads GPU and disk load, which costs
    /// a little more, so ask for it only when it will be shown.
    fn sample(&mut self, counters: bool) {
        self.cpu();
        self.memory();
        self.network();
        if counters {
            self.counters();
        } else if self.pdh.is_some() || !self.gpus.is_empty() {
            self.pdh = None;
            self.next_pdh = None;
            self.stats.gpu = None;
            self.stats.disk = None;
            self.drop_gpus();
        }
        let s = self.stats;
        push(&mut self.hist.cpu, s.cpu);
        push(&mut self.hist.ram, s.ram);
        push(&mut self.hist.gpu, s.gpu.unwrap_or(0.0));
        push(&mut self.hist.disk, s.disk.unwrap_or(0.0));
        push(&mut self.hist.down, s.down as f32);
        self.hist.gpus.resize_with(self.gpus.len(), VecDeque::new);
        for (q, g) in self.hist.gpus.iter_mut().zip(&self.gpus) {
            push(q, g.load.unwrap_or(0.0));
        }
    }

    fn cpu(&mut self) {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return;
        }
        let now = (filetime(idle), filetime(kernel), filetime(user));
        if let Some((pi, pk, pu)) = self.cpu_prev {
            // Kernel time includes idle time.
            let total = now.1.wrapping_sub(pk) + now.2.wrapping_sub(pu);
            if total > 0 {
                let idle = now.0.wrapping_sub(pi) as f32;
                self.stats.cpu = (100.0 * (1.0 - idle / total as f32)).clamp(0.0, 100.0);
            }
        }
        self.cpu_prev = Some(now);
    }

    fn memory(&mut self) {
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
            const GB: f64 = 1024.0 * 1024.0 * 1024.0;
            let total = m.ullTotalPhys as f64 / GB;
            self.stats.ram = m.dwMemoryLoad as f32;
            self.stats.ram_total = total as f32;
            self.stats.ram_used = (total - m.ullAvailPhys as f64 / GB) as f32;
        }
    }

    fn network(&mut self) {
        let (mut rx, mut tx) = (0u64, 0u64);
        unsafe {
            let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
            if GetIfTable2(&mut table) != ERROR_SUCCESS || table.is_null() {
                return;
            }
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
            for r in rows {
                // Real network cards that are up (virtual adapters would count the same traffic twice).
                let hardware = r.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
                if hardware && r.OperStatus == IfOperStatusUp {
                    rx += r.InOctets;
                    tx += r.OutOctets;
                }
            }
            FreeMibTable(table as *const _);
        }
        let now = Instant::now();
        if let Some((prx, ptx, at)) = self.net_prev {
            let dt = now.duration_since(at).as_secs_f64().max(0.05);
            self.stats.down = rx.saturating_sub(prx) as f64 / dt;
            self.stats.up = tx.saturating_sub(ptx) as f64 / dt;
        }
        self.net_prev = Some((rx, tx, now));
    }

    fn counters(&mut self) {
        let nv = self.nvml.read();
        // The set of GPU engines changes as programs come and go, so now and
        // then a fresh query is started. It takes its baseline alongside the
        // old one and takes over at the next reading, so none is lost.
        if let Some(next) = self.next_pdh.take() {
            self.pdh = Some(next);
        } else if self.pdh.as_ref().is_some_and(|p| p.opened.elapsed() > Duration::from_secs(30)) {
            self.next_pdh = Pdh::open();
        }
        // A new query's first reading is only a baseline.
        let fresh = self.pdh.is_none();
        if fresh {
            self.pdh = Pdh::open();
        }
        let mut read = GpuCounters::default();
        if let Some(p) = self.pdh.as_ref().filter(|_| !fresh) {
            if ok(unsafe { PdhCollectQueryData(p.query) }) {
                self.stats.disk = p.disk.and_then(|h| p.value(h)).map(|v| v.clamp(0.0, 100.0) as f32);
                read = p.cards();
                // The busiest card, like Task Manager's GPU figure.
                self.stats.gpu =
                    read.loads.as_ref().map(|l| l.values().copied().fold(0.0, f64::max).clamp(0.0, 100.0) as f32);
            }
        }
        let adapters = self.pdh.as_ref().map_or(&[][..], |p| &p.adapters[..]);
        let gpus = merge(nv, adapters, &read, self.nvml.pending());
        if gpus.len() != self.gpus.len() || gpus.iter().zip(&self.gpus).any(|(a, b)| a.name != b.name) {
            self.hist.gpus.clear();
        }
        self.gpus = gpus;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luids_from_instance_names() {
        assert_eq!(luid_of("pid_1234_luid_0x00000000_0x0000D1C5_phys_0_eng_3_engtype_3D"), Some(0xD1C5));
        assert_eq!(luid_of("luid_0x00000001_0x0000a2f3_phys_0"), Some(0x1_0000_A2F3));
        assert_eq!(luid_of("_Total"), None);
    }

    #[test]
    fn busiest_engine_counts() {
        let items = [
            ("pid_1_luid_0x00000000_0x00000010_phys_0_eng_0_engtype_3D".to_string(), 30.0),
            ("pid_2_luid_0x00000000_0x00000010_phys_0_eng_0_engtype_3D".to_string(), 25.0),
            ("pid_2_luid_0x00000000_0x00000010_phys_0_eng_5_engtype_VideoDecode".to_string(), 40.0),
            ("pid_3_luid_0x00000000_0x00000020_phys_0_eng_0_engtype_3D".to_string(), 7.0),
        ];
        let l = engine_loads(&items);
        assert_eq!(l[&0x10], 55.0);
        assert_eq!(l[&0x20], 7.0);
    }

    fn adapter(luid: u64, name: &str, nvidia: bool, dedicated: u64) -> Adapter {
        Adapter { luid, name: name.into(), nvidia, dedicated, shared: 8 << 30 }
    }

    #[test]
    fn laptop_shows_both_chips() {
        let adapters = [adapter(1, "UHD Graphics", false, 128 << 20), adapter(2, "RTX 4060 Laptop GPU", true, 8 << 30)];
        let r = GpuCounters { loads: Some(HashMap::from([(1, 12.0)])), ..Default::default() };
        // NVML has the card but no load for it (asleep): the counters' 0% stands in.
        let nv = vec![Gpu { name: "RTX 4060 Laptop GPU".into(), temp: Some(40.0), ..Default::default() }];
        let g = merge(nv, &adapters, &r, false);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].name.as_str(), g[0].load, g[0].temp), ("RTX 4060 Laptop GPU", Some(0.0), Some(40.0)));
        assert_eq!((g[1].name.as_str(), g[1].load), ("UHD Graphics", Some(12.0)));
        // Without NVML, both still show; while it's starting, the NVIDIA one waits.
        assert_eq!(merge(Vec::new(), &adapters, &r, false).len(), 2);
        assert_eq!(merge(Vec::new(), &adapters, &r, true).len(), 1);
    }
}
