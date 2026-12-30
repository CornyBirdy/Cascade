//! The viewer as a program: one process, one window, a swappable current clip.
//! The page is served from a localhost server and shown in an embedded WebView2
//! (its own window and icon, browser shortcuts off). If WebView2 can't start,
//! it falls back to an Edge app window.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

pub enum UserEvent {
    ClipChanged { name: String, reload: bool },
    Focus,
    Quit,
    ExportOver,
    Cmd(String),
}

struct App {
    cur: Mutex<Arc<State>>,
    gen: AtomicU64,
    cli_dir: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    export: Arc<Mutex<Option<ExportJob>>>,
    #[cfg(windows)]
    proxy: Mutex<Option<tao::event_loop::EventLoopProxy<UserEvent>>>,
}
static APP: OnceLock<App> = OnceLock::new();
fn app() -> &'static App {
    APP.get().expect("app not started")
}

pub fn notify(e: UserEvent) {
    #[cfg(windows)]
    if let Some(p) = app().proxy.lock().unwrap().as_ref() {
        let _ = p.send_event(e);
    }
    #[cfg(not(windows))]
    let _ = e;
}

pub(super) fn current() -> Arc<State> {
    app().cur.lock().unwrap().clone()
}

fn clip_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn make_state(clip: PathBuf) -> Arc<State> {
    let a = app();
    let cover = openosv_extras_thumb::cover::find_cover(&FileReader(clip.clone())).filter(|j| j.len() > 24);
    let live = open_live(&clip);
    Arc::new(State {
        cache: cache_dir_for(&clip),
        cli_dir: a.cli_dir.clone(),
        ffmpeg: a.ffmpeg.clone(),
        cover,
        clip,
        status: Mutex::new(Status { phase: "starting".into(), ..Default::default() }),
        last_ping: Mutex::new(None),
        started: Instant::now(),
        child: Mutex::new(None),
        live,
        calib: Mutex::new(CalibState::default()),
        audio_ready: AtomicBool::new(false),
        attitude: Mutex::new(None),
        export: a.export.clone(),
        fallback_started: AtomicBool::new(false),
    })
}

fn start_clip(st: &Arc<State>) {
    if st.live.is_some() {
        {
            let st = st.clone();
            thread::spawn(move || load_calibration(&st));
        }
        {
            let st = st.clone();
            thread::spawn(move || build_audio(&st));
        }
        {
            let st = st.clone();
            thread::spawn(move || build_attitude(&st));
        }
    } else {
        st.fallback_started.store(true, Ordering::SeqCst);
        let st = st.clone();
        thread::spawn(move || render_pipeline(st));
    }
}

fn is_osv(p: &Path) -> bool {
    p.is_file() && p.extension().map(|e| e.eq_ignore_ascii_case("osv")).unwrap_or(false)
}

/// Make `path` the current clip. `reload`: the page didn't ask for it (drag-and-drop, Open, another
/// double-click), so tell it to reload.
pub fn switch_to(path: PathBuf, reload: bool) -> serde_json::Value {
    if !is_osv(&path) {
        return serde_json::json!({"ok": false, "error": "not an .OSV file"});
    }
    let new = make_state(path.clone());
    start_clip(&new);
    let old = std::mem::replace(&mut *app().cur.lock().unwrap(), new);
    if let Some(mut c) = old.child.lock().unwrap().take() {
        let _ = c.kill();
    }
    let g = app().gen.fetch_add(1, Ordering::SeqCst) + 1;
    log(&format!("switch #{g}: {}", path.display()));
    notify(UserEvent::ClipChanged { name: clip_name(&path), reload });
    serde_json::json!({"ok": true, "gen": g, "name": clip_name(&path)})
}

// ------------------------------------------------------------------ single instance

fn port_file() -> PathBuf {
    local_appdata().unwrap_or_else(std::env::temp_dir).join("OpenOSV").join("viewer.port")
}

pub fn pct_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{:02X}", b)
            }
        })
        .collect()
}
pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Hand the clip to an already-running viewer. True if one took it.
fn hand_off(clip: Option<&Path>) -> bool {
    let path = match clip {
        Some(c) => format!("/open-path?focus=1&p={}", pct_encode(&c.to_string_lossy())),
        None => "/focus".to_string(),
    };
    allow_focus();
    ask(&path)
}

/// Closes a running viewer (the package was turned off).
pub fn close_running() {
    ask("/close");
}

/// Asks a running viewer for `path`. True if there is one and it answered.
fn ask(path: &str) -> bool {
    use std::io::Write;
    let Some(port) = fs::read_to_string(port_file()).ok().and_then(|s| s.trim().parse::<u16>().ok()) else {
        return false;
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    if write!(s, "POST {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n").is_err() {
        return false;
    }
    let mut resp = String::new();
    let _ = s.take(4096).read_to_string(&mut resp);
    resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200")
}

// ------------------------------------------------------------------ window state

#[derive(Clone, Copy)]
struct Geo {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    max: bool,
}
fn geo_file() -> PathBuf {
    local_appdata().unwrap_or_else(std::env::temp_dir).join("OpenOSV").join("window.json")
}
fn load_geo() -> Option<Geo> {
    let v: serde_json::Value = serde_json::from_slice(&fs::read(geo_file()).ok()?).ok()?;
    let g = Geo {
        x: v["x"].as_i64()? as i32,
        y: v["y"].as_i64()? as i32,
        w: v["w"].as_u64()? as u32,
        h: v["h"].as_u64()? as u32,
        max: v["max"].as_bool().unwrap_or(false),
    };
    if g.w < 400 || g.h < 300 || g.w > 10000 || g.h > 10000 {
        return None;
    }
    Some(g)
}
fn save_geo(g: Geo) {
    let _ =
        fs::write(geo_file(), serde_json::json!({"x": g.x, "y": g.y, "w": g.w, "h": g.h, "max": g.max}).to_string());
}

// ------------------------------------------------------------------ start-up

fn serve(server: Server) {
    for req in server.incoming_requests() {
        let url = req.url().split('?').next().unwrap_or("/").to_string();
        if url == "/focus" && ours(&req) {
            notify(UserEvent::Focus);
            let _ = req.respond(Response::from_string("ok"));
            continue;
        }
        if !ours(&req) {
            let _ = req.respond(Response::empty(StatusCode(403)));
            continue;
        }
        if url == "/close" {
            notify(UserEvent::Quit);
            let _ = req.respond(Response::from_string("ok"));
            continue;
        }
        let st = current();
        thread::spawn(move || handle(&st, req));
    }
}

fn pick_clip() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new()
            .set_title("Open a DJI 360 clip")
            .add_filter("DJI 360 video (*.osv)", &["osv", "OSV"])
            .pick_file()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn run() {
    // Its full path: a viewer that takes it over runs in another folder.
    let arg = std::env::args_os().nth(1).and_then(|a| std::path::absolute(a).ok()).filter(|p| is_osv(p));
    if hand_off(arg.as_deref()) {
        return;
    } // another window is open: it takes the clip
    let clip = match arg.or_else(pick_clip) {
        Some(c) => c,
        None => return,
    };

    let _ = APP.set(App {
        cur: Mutex::new(Arc::new(State::placeholder())),
        gen: AtomicU64::new(0),
        cli_dir: find_cli_dir(),
        ffmpeg: find_ffmpeg(),
        export: Arc::new(Mutex::new(None)),
        #[cfg(windows)]
        proxy: Mutex::new(None),
    });
    let first = make_state(clip.clone());
    start_clip(&first);
    *app().cur.lock().unwrap() = first;

    let port = std::env::var("OSV_VIEWER_PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(0);
    let server = Server::http(("127.0.0.1", port)).expect("bind");
    let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(port);
    if let Some(d) = port_file().parent() {
        let _ = fs::create_dir_all(d);
    }
    let _ = fs::write(port_file(), port.to_string());
    let url = format!("http://127.0.0.1:{port}/");
    thread::spawn(move || serve(server));

    if std::env::var_os("OSV_VIEWER_NO_BROWSER").is_some() {
        println!("listening on {url}");
        use std::io::Write;
        let _ = std::io::stdout().flush();
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    #[cfg(windows)]
    {
        match window::run(&url, &clip_name(&clip)) {
            Ok(()) => quit(),
            Err(e) => log(&format!("window: WebView2 unavailable ({e}); falling back to an Edge app window")),
        }
    }
    browser_fallback(&url);
}

/// Shows a file in its folder: in Cascade's Files, or File Explorer when
/// that's the one picked in Cascade (or Cascade isn't running).
pub fn reveal(target: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Some(cascade) = cascade_exe() {
            // Not in the package's folder: that has to stay free to update.
            let dir = cascade.parent().unwrap_or(Path::new("C:\\")).to_path_buf();
            if Command::new(cascade).arg("--files").arg(target).current_dir(dir).spawn().is_ok() {
                return;
            }
        }
        let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", target.display())).spawn();
    }
    #[cfg(not(windows))]
    let _ = target;
}

/// The cascade.exe running, unless File Explorer is its file manager.
#[cfg(windows)]
fn cascade_exe() -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let config = PathBuf::from(std::env::var_os("APPDATA")?).join("Cascade").join("config.ini");
    let explorer =
        |l: &str| l.split_once('=').is_some_and(|(k, v)| k.trim() == "file_manager" && v.trim() == "explorer");
    if fs::read_to_string(config).unwrap_or_default().lines().any(explorer) {
        return None;
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let (mut found, mut more) = (None, Process32FirstW(snap, &mut e) != 0);
        while more && found.is_none() {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            if String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case("cascade.exe") {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                if !h.is_null() {
                    let (mut buf, mut n) = ([0u16; 1024], 1024u32);
                    if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0 {
                        found = Some(PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])));
                    }
                    CloseHandle(h);
                }
            }
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// Lets the viewer that's running come to the front for this one, which was
/// just started by a click.
fn allow_focus() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

pub fn quit() -> ! {
    let st = current();
    if let Some(mut c) = st.child.lock().unwrap().take() {
        let _ = c.kill();
    }
    if fs::read_to_string(port_file()).ok().is_some() {
        let _ = fs::remove_file(port_file());
    }
    std::process::exit(0);
}

/// Old behaviour: an Edge/Chrome --app window; exit when it stops pinging.
fn browser_fallback(url: &str) {
    let mut cands: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
        if let Some(b) = std::env::var_os(var) {
            let b = PathBuf::from(b);
            cands.push(b.join("Microsoft").join("Edge").join("Application").join("msedge.exe"));
            cands.push(b.join("Google").join("Chrome").join("Application").join("chrome.exe"));
        }
    }
    for c in cands {
        if c.is_file()
            && Command::new(&c)
                .arg(format!("--app={url}"))
                .arg("--window-size=1280,780")
                .arg("--autoplay-policy=no-user-gesture-required")
                .spawn()
                .is_ok()
        {
            break;
        }
    }
    let started = Instant::now();
    loop {
        thread::sleep(Duration::from_secs(2));
        let st = current();
        let lp = *st.last_ping.lock().unwrap();
        let gone = match lp {
            Some(t) => t.elapsed() > Duration::from_secs(20),
            None => started.elapsed() > Duration::from_secs(90),
        };
        if gone {
            quit();
        }
    }
}

// ------------------------------------------------------------------ the window

#[cfg(windows)]
mod window {
    use super::*;
    use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::{Fullscreen, Icon, WindowBuilder};
    use wry::{DragDropEvent, WebContext, WebViewBuilder, WebViewBuilderExtWindows};

    const ICON_RGBA: &[u8] = include_bytes!("../../res/icon256.rgba");

    pub fn run(url: &str, name: &str) -> Result<(), String> {
        let el = EventLoopBuilder::<UserEvent>::with_user_event().build();
        *app().proxy.lock().unwrap() = Some(el.create_proxy());
        let icon = Icon::from_rgba(ICON_RGBA.to_vec(), 256, 256).ok();
        let geo = load_geo();
        let mut wb = WindowBuilder::new()
            .with_title(format!("{name} – OpenOSV Viewer"))
            .with_window_icon(icon)
            .with_min_inner_size(LogicalSize::new(640.0, 400.0))
            .with_inner_size(LogicalSize::new(1280.0, 780.0));
        if let Some(g) = geo {
            wb = wb
                .with_inner_size(PhysicalSize::new(g.w, g.h))
                .with_position(PhysicalPosition::new(g.x, g.y))
                .with_maximized(g.max);
        }
        let window = wb.build(&el).map_err(|e| e.to_string())?;

        let data_dir = local_appdata().unwrap_or_else(std::env::temp_dir).join("OpenOSV").join("webview");
        let mut ctx = WebContext::new(Some(data_dir));
        let proxy_ipc = el.create_proxy();
        let webview = WebViewBuilder::with_web_context(&mut ctx)
            .with_url(url)
            .with_devtools(false)
            .with_autoplay(true)
            .with_browser_accelerator_keys(false)
            .with_background_color((13, 15, 18, 255))
            .with_focused(true)
            .with_ipc_handler(move |req: wry::http::Request<String>| {
                let msg = req.body().as_str();
                let _ =
                    proxy_ipc.send_event(if msg == "quit" { UserEvent::Quit } else { UserEvent::Cmd(msg.to_string()) });
            })
            .with_drag_drop_handler(|e| {
                if let DragDropEvent::Drop { paths, .. } = e {
                    if let Some(p) = paths.into_iter().find(|p| super::is_osv(p)) {
                        thread::spawn(move || {
                            super::switch_to(p, true);
                        });
                    }
                }
                true // never let the page navigate to a dropped file
            })
            .build(&window)
            .map_err(|e| e.to_string())?;
        log("window: WebView2 window open");

        // Closed while exporting: the window's hidden and its page let go,
        // and the viewer ends with the export.
        let mut hidden = false;
        let url = url.to_string();
        let mut last = geo.unwrap_or(Geo { x: 0, y: 0, w: 1280, h: 780, max: false });
        el.run(move |event, _, cf| {
            *cf = ControlFlow::Wait;
            match event {
                Event::UserEvent(UserEvent::Cmd(cmd)) => {
                    match cmd.as_str() {
                        "fs" => window.set_fullscreen(if window.fullscreen().is_some() {
                            None
                        } else {
                            Some(Fullscreen::Borderless(None))
                        }),
                        "fsoff" => window.set_fullscreen(None),
                        "open" => {
                            if let Some(p) = super::pick_clip() {
                                thread::spawn(move || {
                                    super::switch_to(p, true);
                                });
                            }
                        }
                        _ => {}
                    }
                    let _ = webview.evaluate_script(&format!(
                        "window.__fsState && window.__fsState({})",
                        window.fullscreen().is_some()
                    ));
                }
                Event::UserEvent(UserEvent::ClipChanged { name, reload }) => {
                    window.set_title(&format!("{name} – OpenOSV Viewer"));
                    if reload && !hidden {
                        let _ = webview
                            .evaluate_script("window.__clipChanged ? window.__clipChanged() : location.reload()");
                    }
                }
                Event::UserEvent(UserEvent::Focus) => {
                    if std::mem::take(&mut hidden) {
                        let _ = webview.load_url(&url);
                    }
                    window.set_minimized(false);
                    window.set_visible(true);
                    window.set_focus();
                }
                Event::UserEvent(UserEvent::ExportOver) => {
                    if hidden {
                        *cf = ControlFlow::Exit;
                    }
                }
                Event::UserEvent(UserEvent::Quit) | Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                    save_geo(last);
                    if exporting(&app().export) {
                        hidden = true;
                        window.set_visible(false);
                        let _ = webview.load_url("about:blank");
                    } else {
                        *cf = ControlFlow::Exit;
                    }
                }
                Event::WindowEvent { event, .. } => match event {
                    WindowEvent::Moved(p) if !window.is_maximized() && window.fullscreen().is_none() => {
                        last.x = p.x;
                        last.y = p.y;
                    }
                    WindowEvent::Resized(s) => {
                        last.max = window.is_maximized();
                        if !last.max && window.fullscreen().is_none() && s.width > 0 {
                            last.w = s.width;
                            last.h = s.height;
                        }
                    }
                    _ => {}
                },
                Event::LoopDestroyed => {
                    save_geo(last);
                    super::quit();
                }
                _ => {}
            }
        });
    }
}
