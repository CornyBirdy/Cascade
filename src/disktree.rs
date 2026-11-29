//! Disk usage as a tree, as TreeSize shows it: each folder with its total,
//! files and folders inside, a bar for its share of the folder above, and
//! when it last changed; open a folder to see what's in it, biggest first,
//! with its loose files together as one "[n Files]" row.
//!
//! With the instant-search index on, every folder's total is there at once
//! and a folder's contents are read from it as it's opened. Without it, the
//! folder is walked on a thread of its own, and the tree fills in as it
//! goes: folders appear as they're found and their sizes climb as files are
//! counted, rather than a count and nothing else until it's done.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A folder in the tree.
#[derive(Default, Clone)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    /// Everything in it, all the way down: bytes, files, folders.
    pub size: u64,
    pub files: u64,
    pub folders: u64,
    /// Its own files (not its folders'): bytes and how many.
    pub own_size: u64,
    pub own_files: u64,
    /// When it or anything in it last changed (FILETIME), 0 if not known.
    pub modified: u64,
    pub children: Vec<usize>,
    /// Its contents have been read (the index fills a folder in when it's opened).
    pub read: bool,
    /// Folders in it (itself included) not read yet: 0 once it's all worked out.
    pub pending: u32,
}

/// How the tree's folders are ordered.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Sort {
    #[default]
    Size,
    Name,
    Files,
    Folders,
    Modified,
}

/// The tree being built, shared with the thread walking it.
pub struct Tree {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    /// From the index (sizes all known, counts not), or walked.
    pub indexed: bool,
    /// The walk has finished (always, for the index).
    pub done: bool,
    /// Goes up whenever anything in the tree changes, so the window can
    /// tell a frame that only moves its spinners from one with news in it.
    pub changes: u64,
    stop: Arc<AtomicBool>,
}

pub type Shared = Arc<Mutex<Tree>>;

impl Tree {
    /// Folder `id`'s path.
    pub fn path_of(&self, id: usize) -> PathBuf {
        let mut parts = Vec::new();
        let mut at = Some(id);
        while let Some(i) = at {
            if i == 0 {
                break;
            }
            parts.push(self.nodes[i].name.clone());
            at = self.nodes[i].parent;
        }
        let mut p = self.root.clone();
        for part in parts.iter().rev() {
            p.push(part);
        }
        p
    }

    /// Folder `id`'s folders, biggest first (or by `sort`).
    pub fn sorted(&self, id: usize, sort: Sort) -> Vec<usize> {
        let mut kids = self.nodes[id].children.clone();
        let n = &self.nodes;
        match sort {
            Sort::Size => kids.sort_by_key(|&k| std::cmp::Reverse(n[k].size)),
            Sort::Name => kids.sort_by_key(|&k| n[k].name.to_lowercase()),
            Sort::Files => kids.sort_by_key(|&k| std::cmp::Reverse(n[k].files)),
            Sort::Folders => kids.sort_by_key(|&k| std::cmp::Reverse(n[k].folders)),
            Sort::Modified => kids.sort_by_key(|&k| std::cmp::Reverse(n[k].modified)),
        }
        kids
    }

    /// Stops the walk (Stop): what's been found stays.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Whether the walk was stopped before it finished.
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Adds `size` bytes and `files` files under `id` (and so to each folder above it).
    #[cfg(test)]
    fn add(&mut self, id: usize, size: u64, files: u64, folders: u64, modified: u64) {
        self.climb(id, size, files, folders, modified, 0);
    }

    /// Adds `size` bytes, `files` files and `folders` folders to `id` and
    /// every folder above it, and changes their folders still to read by
    /// `pending`: all in one pass up the tree.
    fn climb(&mut self, id: usize, size: u64, files: u64, folders: u64, modified: u64, pending: i32) {
        self.changes += 1;
        let mut at = Some(id);
        while let Some(i) = at {
            let n = &mut self.nodes[i];
            n.size += size;
            n.files += files;
            n.folders += folders;
            n.modified = n.modified.max(modified);
            n.pending = n.pending.saturating_add_signed(pending);
            at = n.parent;
        }
    }

    /// The folder at `path` in the tree, if it's been found.
    pub fn find(&self, path: &Path) -> Option<usize> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let mut at = 0;
        for part in rel.components() {
            let name = part.as_os_str().to_string_lossy();
            at = *self.nodes[at].children.iter().find(|&&k| self.nodes[k].name.eq_ignore_ascii_case(&name))?;
        }
        Some(at)
    }

    /// Takes folder `id` out of the tree (it's been deleted): its size,
    /// files and folders come off every folder above it, and it's gone
    /// from its folder's list. The rest of the tree (what's open, how far
    /// it's scrolled) stays as it is. A walk still reading inside it adds
    /// to it alone from now on, as it's no longer joined to the tree.
    pub fn remove(&mut self, id: usize) -> bool {
        let Some(parent) = self.nodes.get(id).and_then(|n| n.parent) else { return false };
        self.changes += 1;
        let n = &self.nodes[id];
        let (size, files, folders, pending) = (n.size, n.files, n.folders + 1, n.pending);
        self.nodes[parent].children.retain(|&k| k != id);
        self.nodes[id].parent = None;
        let mut at = Some(parent);
        let mut first = true;
        while let Some(i) = at {
            let indexed = self.indexed;
            let p = &mut self.nodes[i];
            p.size = p.size.saturating_sub(size);
            p.files = p.files.saturating_sub(files);
            // From the index, a folder's count is of the folders right in it.
            if !indexed || first {
                p.folders = p.folders.saturating_sub(if indexed { 1 } else { folders });
            }
            p.pending = p.pending.saturating_sub(pending);
            first = false;
            at = p.parent;
        }
        true
    }

    /// Takes `size` bytes of folder `id`'s own files off it (one of them
    /// has been deleted) and every folder above it.
    pub fn remove_file(&mut self, id: usize, size: u64) {
        self.changes += 1;
        if let Some(n) = self.nodes.get_mut(id) {
            n.own_size = n.own_size.saturating_sub(size);
            n.own_files = n.own_files.saturating_sub(1);
        }
        let mut at = Some(id);
        while let Some(i) = at {
            let p = &mut self.nodes[i];
            p.size = p.size.saturating_sub(size);
            p.files = p.files.saturating_sub(1);
            at = p.parent;
        }
    }

    /// Reads folder `id` from the index (when it's opened).
    pub fn read_from_index(&mut self, id: usize) {
        if !self.indexed || self.nodes[id].read {
            return;
        }
        let path = self.path_of(id);
        let Some((_, items)) = crate::fileindex::children(&path.to_string_lossy()) else {
            self.nodes[id].read = true;
            return;
        };
        self.fill_from_index(id, items);
    }

    /// Fills folder `id` in from the index's list of what's in it.
    fn fill_from_index(&mut self, id: usize, items: Vec<(String, bool, u64)>) {
        self.changes += 1;
        self.nodes[id].read = true;
        for (name, dir, size) in items {
            if dir {
                let child = self.nodes.len();
                self.nodes.push(Node { name, parent: Some(id), size, ..Default::default() });
                self.nodes[id].children.push(child);
                self.nodes[id].folders += 1;
            } else {
                self.nodes[id].own_size += size;
                self.nodes[id].own_files += 1;
            }
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Starts a tree of `root`: from the index if it has it, else walked on a
/// thread of its own (the tree fills in as it goes; `wake` is called now
/// and then, and when it's done, to show it).
pub fn start(root: &Path, wake: impl Fn() + Send + Sync + 'static) -> Shared {
    let stop = Arc::new(AtomicBool::new(false));
    let name = root.to_string_lossy().into_owned();
    // Asked once: each ask of the index is a trip to the indexer and back.
    let top = crate::fileindex::children(&name);
    let indexed = top.is_some();
    let total = top.as_ref().map_or(0, |f| f.0);
    let tree = Arc::new(Mutex::new(Tree {
        root: root.to_path_buf(),
        nodes: vec![Node { name, size: total, pending: if indexed { 0 } else { 1 }, ..Default::default() }],
        indexed,
        done: indexed,
        changes: 0,
        stop: stop.clone(),
    }));
    if let Some((_, items)) = top {
        tree.lock().unwrap_or_else(|e| e.into_inner()).fill_from_index(0, items);
        return tree;
    }
    let shared = tree.clone();
    std::thread::spawn(move || {
        walk(&shared, &stop, &wake);
        let mut t = shared.lock().unwrap_or_else(|e| e.into_inner());
        t.done = true;
        t.changes += 1;
        drop(t);
        wake();
    });
    tree
}

/// Walks the tree from its root on several threads at once, level by level:
/// every folder near the top is read early, so all their sizes climb
/// together (rather than one folder at a time, with the rest at nothing).
/// Each folder appears as it's found and its files count as it's read.
fn walk(tree: &Shared, stop: &AtomicBool, wake: &(dyn Fn() + Sync)) {
    let root = tree.lock().unwrap_or_else(|e| e.into_inner()).root.clone();
    let last_wake = Mutex::new(std::time::Instant::now());
    par_walk(vec![(root.clone(), 0usize)], threads_for(&root), stop, |path, id, more| {
        read_folder(tree, path, id, more);
        // A try_lock: a thread that finds another one waking the window just carries on.
        if let Ok(mut lw) = last_wake.try_lock() {
            if lw.elapsed() > std::time::Duration::from_millis(150) {
                *lw = std::time::Instant::now();
                wake();
            }
        }
    });
}

/// Reads folder `id` (at `path`): its files counted, its folders added and
/// queued in `more`, to be read. The folder is listed before the tree is
/// locked, and the tree is locked once, so threads hardly wait on each other.
fn read_folder(tree: &Shared, path: &Path, id: usize, more: &mut Vec<(PathBuf, usize)>) {
    let (mut size, mut files, mut newest) = (0u64, 0u64, 0u64);
    let mut dirs: Vec<(String, u64)> = Vec::new();
    list_dir(path, |e| {
        // Reparse points (junctions, links, OneDrive placeholders) aren't followed.
        if e.attributes & REPARSE != 0 {
            return;
        }
        if e.attributes & DIRECTORY != 0 {
            dirs.push((e.name(), e.modified));
        } else {
            size += e.size;
            files += 1;
            newest = newest.max(e.modified);
        }
    });
    let mut t = tree.lock().unwrap_or_else(|e| e.into_inner());
    t.nodes[id].read = true;
    t.nodes[id].own_size += size;
    t.nodes[id].own_files += files;
    // Its folders each wait to be read (1 apiece) and it's done (-1): one
    // pass up the tree for all of it.
    let n = dirs.len();
    t.climb(id, size, files, n as u64, newest, n as i32 - 1);
    t.nodes[id].children.reserve(n);
    for (name, modified) in dirs {
        let child = t.nodes.len();
        more.push((path.join(&name), child));
        t.nodes.push(Node { name, parent: Some(id), modified, pending: 1, ..Default::default() });
        t.nodes[id].children.push(child);
    }
}

const DIRECTORY: u32 = 0x10;
const REPARSE: u32 = 0x400;

/// One thing in a folder, as `list_dir` finds it.
pub struct Found<'a> {
    name: &'a [u16],
    pub attributes: u32,
    pub size: u64,
    /// Date modified (FILETIME).
    pub modified: u64,
}

impl Found<'_> {
    pub fn name(&self) -> String {
        String::from_utf16_lossy(self.name)
    }
}

/// Calls `each` for everything in folder `dir` (not "." and ".."). This is
/// FindFirstFileEx asked for the basic details only (no 8.3 names, which
/// NTFS otherwise looks up for every file) and in big batches (64 KB at a
/// time rather than a few KB), so a folder of thousands of files takes a
/// handful of calls into the kernel. Names aren't made into Strings unless
/// asked for (a walk only needs its folders' names).
pub fn list_dir(dir: &Path, mut each: impl FnMut(&Found)) {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, FIND_FIRST_EX_LARGE_FETCH,
        WIN32_FIND_DATAW,
    };
    let mut pattern: Vec<u16> = search_pattern(dir).encode_utf16().collect();
    pattern.push(0);
    let mut fd = WIN32_FIND_DATAW::default();
    let Ok(h) = (unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            &mut fd as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }) else {
        return;
    };
    loop {
        let len = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len());
        let name = &fd.cFileName[..len];
        if name != [b'.' as u16] && name != [b'.' as u16, b'.' as u16] {
            each(&Found {
                name,
                attributes: fd.dwFileAttributes,
                size: (fd.nFileSizeHigh as u64) << 32 | fd.nFileSizeLow as u64,
                modified: (fd.ftLastWriteTime.dwHighDateTime as u64) << 32 | fd.ftLastWriteTime.dwLowDateTime as u64,
            });
        }
        if unsafe { FindNextFileW(h, &mut fd) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindClose(h);
    }
}

/// The pattern that lists folder `dir` ("C:\Users\*"). A long path is
/// given as \\?\C:\... (or \\?\UNC\server\share\...), which takes paths
/// past 260 characters; such a path isn't tidied by Windows, so it's
/// tidied here (backslashes, no trailing one).
fn search_pattern(dir: &Path) -> String {
    let s = dir.to_string_lossy().replace('/', "\\");
    let s = s.trim_end_matches('\\');
    if s.len() < 240 || s.starts_with("\\\\?\\") {
        return format!("{s}\\*");
    }
    match s.strip_prefix("\\\\") {
        Some(unc) => format!("\\\\?\\UNC\\{unc}\\*"),
        None => format!("\\\\?\\{s}\\*"),
    }
}

/// How many folders to read at once on the drive `path` is on. An SSD (or
/// a network share) answers many requests at a time, so it's read with as
/// many threads as the PC has, up to 16; a hard drive keeps to 8 (as
/// before), so its head isn't sent all over the disk.
pub fn threads_for(path: &Path) -> usize {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let p = path.to_string_lossy();
    let b = p.as_bytes();
    let hdd = b.len() >= 2 && b[1] == b':' && seek_penalty(b[0] as char) == Some(true);
    if hdd {
        cores.clamp(2, 8)
    } else {
        cores.clamp(4, 16)
    }
}

/// Whether drive `letter` is a spinning disk (None if Windows won't say).
fn seek_penalty(letter: char) -> Option<bool> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceSeekPenaltyProperty, DEVICE_SEEK_PENALTY_DESCRIPTOR,
        IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    unsafe {
        // No access rights asked for: enough to ask the drive about itself, without admin.
        let h = CreateFileW(
            &HSTRING::from(format!("\\\\.\\{}:", letter.to_ascii_uppercase())),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceSeekPenaltyProperty,
            QueryType: PropertyStandardQuery,
            ..Default::default()
        };
        let mut out = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
        let mut got = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const _),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(&mut out as *mut _ as *mut _),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut got),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        (ok && got as usize >= std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()).then_some(out.IncursSeekPenalty)
    }
}

/// Reads folders on `threads` threads at once, starting from `roots`:
/// `visit` reads one (its path and tag) and puts the folders it finds in
/// it in the Vec it's given, to be read in turn. Returns once every folder
/// is read, or soon after `stop` is set.
///
/// The queue is first in, first out, so it goes level by level. A thread
/// with nothing to do sleeps until there's a folder for it (or the walk is
/// over), and only as many are woken as there are new folders.
pub fn par_walk<T: Send>(
    roots: Vec<(PathBuf, T)>,
    threads: usize,
    stop: &AtomicBool,
    visit: impl Fn(&Path, T, &mut Vec<(PathBuf, T)>) + Sync,
) {
    use std::collections::VecDeque;
    use std::sync::Condvar;
    // The folders waiting, and how many are being read right now.
    let queue: Mutex<(VecDeque<(PathBuf, T)>, usize)> = Mutex::new((roots.into(), 0));
    let more = Condvar::new();
    let threads = threads.max(1);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                // Below the window's own thread, so a scan that keeps every
                // core busy (an SSD answers as fast as it's asked) never
                // takes the time the window needs to draw and answer clicks.
                unsafe {
                    use windows::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                    };
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let mut found = Vec::new();
                loop {
                    // The next folder to read, or the end once none is left and none is being read.
                    let (path, tag) = {
                        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if stop.load(Ordering::Relaxed) {
                                more.notify_all();
                                return;
                            }
                            if let Some(next) = q.0.pop_front() {
                                q.1 += 1;
                                break next;
                            }
                            if q.1 == 0 {
                                more.notify_all();
                                return;
                            }
                            q = more.wait(q).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    visit(&path, tag, &mut found);
                    let n = found.len();
                    let over = {
                        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                        q.0.extend(found.drain(..));
                        q.1 -= 1;
                        q.0.is_empty() && q.1 == 0
                    };
                    if over || n >= threads {
                        more.notify_all();
                    } else {
                        for _ in 0..n {
                            more.notify_one();
                        }
                    }
                }
            });
        }
    });
}

/// A row of the tree as shown.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Row {
    Folder(usize),
    /// Folder `id`'s own files, together.
    Files(usize),
}

/// The rows to show: the root, and inside every open folder its folders,
/// biggest first, then its files together. (row, depth)
pub fn rows(t: &Tree, open: &std::collections::HashSet<usize>, sort: Sort) -> Vec<(Row, usize)> {
    let mut out = Vec::new();
    fn add(
        t: &Tree,
        id: usize,
        depth: usize,
        open: &std::collections::HashSet<usize>,
        sort: Sort,
        out: &mut Vec<(Row, usize)>,
    ) {
        out.push((Row::Folder(id), depth));
        if !open.contains(&id) {
            return;
        }
        // Loose files go in among the folders by size, as TreeSize lists them
        // (last, sorted any other way).
        let files = t.nodes[id].own_size;
        let mut placed = t.nodes[id].own_files == 0;
        for k in t.sorted(id, sort) {
            if !placed && sort == Sort::Size && files >= t.nodes[k].size {
                out.push((Row::Files(id), depth + 1));
                placed = true;
            }
            add(t, k, depth + 1, open, sort, out);
        }
        if !placed {
            out.push((Row::Files(id), depth + 1));
        }
    }
    if !t.nodes.is_empty() {
        add(t, 0, 0, open, sort, &mut out);
    }
    out
}

/// For each row, the row of its last child shown (for the tree's lines),
/// worked out in one pass.
pub fn last_children(rows: &[(Row, usize)]) -> Vec<Option<usize>> {
    let mut last = vec![None; rows.len()];
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (j, &(_, depth)) in rows.iter().enumerate() {
        while open.last().is_some_and(|&(_, d)| d >= depth) {
            open.pop();
        }
        if let Some(&(parent, d)) = open.last() {
            if d + 1 == depth {
                last[parent] = Some(j);
            }
        }
        open.push((j, depth));
    }
    last
}

/// Windows' own folder and document icons (premultiplied BGRA, `size`
/// square), for the tree's rows.
pub fn stock_icons(size: u32) -> Option<(Vec<u8>, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let get = |id: SHSTOCKICONID| -> Option<Vec<u8>> {
            let mut info =
                SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
            SHGetStockIconInfo(id, SHGSI_ICON | SHGSI_LARGEICON, &mut info).ok()?;
            let bmp = wic.CreateBitmapFromHICON(info.hIcon).ok();
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(info.hIcon);
            let px = crate::icons::to_pixels(&wic, &bmp?).ok()?;
            let n = crate::icons::ICON_SIZE as usize;
            if px.len() != n * n * 4 {
                return None;
            }
            // `to_pixels` gives the icons' own size (ICON_SIZE): shrunk to `size` here.
            Some(shrink(&px, crate::icons::ICON_SIZE, size))
        };
        Some((get(SIID_FOLDER)?, get(SIID_DOCNOASSOC)?))
    }
}

/// A square BGRA picture `from` pixels across, made `to` across (box filter).
fn shrink(px: &[u8], from: u32, to: u32) -> Vec<u8> {
    let (from, to) = (from as usize, to.max(1) as usize);
    if px.len() < from * from * 4 || to >= from {
        return px.to_vec();
    }
    let mut out = vec![0u8; to * to * 4];
    for y in 0..to {
        for x in 0..to {
            let (x0, x1) = (x * from / to, ((x + 1) * from / to).max(x * from / to + 1));
            let (y0, y1) = (y * from / to, ((y + 1) * from / to).max(y * from / to + 1));
            let mut acc = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = (sy * from + sx) * 4;
                    for c in 0..4 {
                        acc[c] += px[i + c] as u32;
                    }
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as u32;
            let o = (y * to + x) * 4;
            for c in 0..4 {
                out[o + c] = (acc[c] / n) as u8;
            }
        }
    }
    out
}

/// A FILETIME as a date ("21/11/2026").
pub fn date(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    crate::filesio::date_text(ft).split_whitespace().next().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Tree {
        let mut t = Tree {
            root: PathBuf::from("C:\\"),
            nodes: vec![Node { name: "C:\\".into(), ..Default::default() }],
            indexed: false,
            done: false,
            changes: 0,
            stop: Arc::new(AtomicBool::new(false)),
        };
        for (name, parent) in [("Users", 0), ("Windows", 0), ("you", 1)] {
            let id = t.nodes.len();
            t.nodes.push(Node { name: name.into(), parent: Some(parent), ..Default::default() });
            t.nodes[parent].children.push(id);
        }
        t
    }

    #[test]
    fn sizes_climb_to_the_top() {
        let mut t = tree();
        t.add(3, 500, 2, 0, 7);
        t.add(2, 900, 1, 0, 3);
        assert_eq!((t.nodes[0].size, t.nodes[0].files, t.nodes[0].modified), (1400, 3, 7));
        assert_eq!(t.nodes[1].size, 500);
        assert_eq!(t.path_of(3), PathBuf::from("C:\\Users\\you"));
        assert_eq!(t.sorted(0, Sort::Size), vec![2, 1]);
        assert_eq!(t.sorted(0, Sort::Name), vec![1, 2]);
    }

    #[test]
    fn a_deleted_folder_comes_off_everything_above_it() {
        let mut t = tree();
        t.add(3, 500, 2, 0, 0);
        t.add(2, 900, 1, 0, 0);
        t.add(0, 0, 0, 3, 0);
        assert_eq!(t.find(Path::new("C:\\users\\YOU")), Some(3));
        assert!(t.remove(3));
        assert_eq!((t.nodes[0].size, t.nodes[0].files, t.nodes[0].folders), (900, 1, 2));
        assert_eq!(t.nodes[1].size, 0);
        assert!(t.nodes[1].children.is_empty());
        assert_eq!(t.find(Path::new("C:\\Users\\you")), None);
        assert!(!t.remove(3) && !t.remove(0));
        // A walk still in it adds to it alone.
        t.climb(3, 50, 1, 0, 0, 0);
        assert_eq!(t.nodes[0].size, 900);
        t.nodes[2].own_files = 1;
        t.nodes[2].own_size = 900;
        t.remove_file(2, 900);
        assert_eq!((t.nodes[0].size, t.nodes[2].own_files), (0, 0));
    }

    #[test]
    fn long_paths_are_listed_with_the_long_path_prefix() {
        assert_eq!(search_pattern(Path::new("C:\\")), "C:\\*");
        assert_eq!(search_pattern(Path::new("C:/Users/")), "C:\\Users\\*");
        let long = format!("C:\\{}", "a\\".repeat(130));
        assert!(search_pattern(Path::new(&long)).starts_with("\\\\?\\C:\\a"));
        let unc = format!("\\\\srv\\share\\{}", "a\\".repeat(130));
        assert!(search_pattern(Path::new(&unc)).starts_with("\\\\?\\UNC\\srv\\share\\a"));
    }

    #[test]
    fn lines_go_to_the_last_child() {
        // Root, two children (the first with one of its own), then the second.
        let rows = vec![
            (Row::Folder(0), 0),
            (Row::Folder(1), 1),
            (Row::Folder(3), 2),
            (Row::Folder(2), 1),
            (Row::Files(0), 1),
        ];
        assert_eq!(last_children(&rows), vec![Some(4), Some(2), None, None, None]);
    }

    #[test]
    fn open_folders_show_what_is_in_them() {
        let mut t = tree();
        t.add(3, 500, 2, 0, 0);
        t.add(2, 900, 1, 0, 0);
        t.nodes[0].own_files = 1;
        t.nodes[0].own_size = 600;
        t.add(0, 600, 1, 0, 0);
        let mut open = std::collections::HashSet::new();
        assert_eq!(rows(&t, &open, Sort::Size).len(), 1);
        open.insert(0);
        let r: Vec<Row> = rows(&t, &open, Sort::Size).into_iter().map(|r| r.0).collect();
        // Windows (900), the loose files (600), Users (500).
        assert_eq!(r, vec![Row::Folder(0), Row::Folder(2), Row::Files(0), Row::Folder(1)]);
    }
}
