//! Draw on screen (`annotate`, off unless turned on): hold its key (Alt+Q,
//! `annotate_key`) and the mouse draws over whatever's on the screen. Let
//! go and the drawing's gone, and the mouse is back with the apps.
//!
//! While the key's held, a see-through window over each screen takes the
//! mouse, without taking the keyboard from the app in front. A strip comes
//! out of the notch (see `notchpop`) with what to draw with: every hold
//! begins with the pen, and there's an arrow, a square and a circle, in six
//! colours (the last one picked stays). Shift keeps a shape even, and a
//! right-click takes back the last thing drawn.
//!
//! The key itself is the keyboard hook's (see `keyhook::draw_key`), which
//! tells the main window when it goes down and when it's let go of. A
//! release nobody sees (the lock screen, a permission prompt) must not
//! leave the screens covered: `check` looks for those, and Esc ends it too.

use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_READOBJECTS};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{Color, Gfx, Layer};
use crate::marks::{boxed, even, Mark, Point, What, COLOURS};
use crate::notchpop::{Anchor, Pop};

/// On the strip's window while it's held: looks that the key still can be.
const TIMER_CHECK: usize = 1;
const CHECK_MS: u32 = 300;
/// How long the drawing takes to fade once the key's let go of (seconds).
const FADE: f32 = 0.14;
/// A line's thickness (at 100% scaling).
const THICK: f32 = 5.0;
/// In a mouse message's wParam: Shift is held.
const MK_SHIFT: usize = 0x0004;
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Pen,
    Arrow,
    Square,
    Circle,
}

/// The tools on the strip, in order, with their icons.
const TOOLS: [(Tool, u32); 4] =
    [(Tool::Pen, 0xE70F), (Tool::Arrow, 0xE72A), (Tool::Square, 0xE739), (Tool::Circle, 0xEA3A)];

/// The colours' names in the config (`annotate_colour`), as in `COLOURS`.
pub const COLOUR_NAMES: [&str; COLOURS.len()] = ["red", "yellow", "green", "blue", "white", "black"];

// The strip (layout units): the tools, a thin line, the colours.
const PAD: f32 = 10.0;
const KEY: f32 = 36.0;
const GAP: f32 = 4.0;
const SPLIT: f32 = 17.0;
const DOT: f32 = 28.0;
const STRIP_H: f32 = PAD * 2.0 + KEY;
const DOTS_X: f32 = PAD + TOOLS.len() as f32 * (KEY + GAP) - GAP + SPLIT;
const STRIP_W: f32 = DOTS_X + COLOURS.len() as f32 * DOT + PAD;

/// Something on the strip.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Tool(usize),
    Colour(usize),
}

/// What's on the strip at (x, y).
fn strip_hit(x: f32, y: f32) -> Option<Hit> {
    if !(PAD..PAD + KEY).contains(&y) {
        return None;
    }
    let nth = |from: f32, each: f32, n: usize| {
        let i = ((x - from) / each).floor();
        (i >= 0.0 && i < n as f32).then_some(i as usize)
    };
    // (A tool's gap counts as the tool before it.)
    nth(PAD, KEY + GAP, TOOLS.len()).map(Hit::Tool).or_else(|| nth(DOTS_X, DOT, COLOURS.len()).map(Hit::Colour))
}

/// The box a mark is in, its line's thickness included (pixels).
fn bounds(m: &Mark) -> RECT {
    let (x, y, w, h, room) = match &m.what {
        What::Line(pts) | What::Tint(pts) => {
            let (a, b) = pts.iter().fold(((f32::MAX, f32::MAX), (f32::MIN, f32::MIN)), |(a, b), p| {
                ((a.0.min(p.0), a.1.min(p.1)), (b.0.max(p.0), b.1.max(p.1)))
            });
            (a.0, a.1, b.0 - a.0, b.1 - a.1, m.width)
        }
        // The head's wider than the line.
        What::Arrow(a, b) => {
            let (x, y, w, h) = boxed(*a, *b);
            (x, y, w, h, m.width * 4.0)
        }
        What::Box(a, b) | What::Circle(a, b) => {
            let (x, y, w, h) = boxed(*a, *b);
            (x, y, w, h, m.width)
        }
        What::Text { at, .. } => (at.0, at.1, 0.0, 0.0, 0.0),
    };
    outward((x - room, y - room, w + 2.0 * room, h + 2.0 * room))
}

/// Whole pixels round a box, with one to spare for its soft edge.
fn outward((x, y, w, h): (f32, f32, f32, f32)) -> RECT {
    RECT {
        left: x.floor() as i32 - 1,
        top: y.floor() as i32 - 1,
        right: (x + w).ceil() as i32 + 1,
        bottom: (y + h).ceil() as i32 + 1,
    }
}

fn join(a: Option<RECT>, b: RECT) -> RECT {
    a.map_or(b, |a| RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    })
}

fn meet(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// The window over one screen, and what's drawn on it (in its pixels).
struct Pane {
    hwnd: HWND,
    layer: Layer,
    /// The screen it's over, and that screen's scale.
    rect: RECT,
    k: f32,
    marks: Vec<(Mark, RECT)>,
    /// Being drawn, until the button's let go.
    now: Option<Mark>,
    /// What has to be drawn again: everything, or only part of it.
    whole: bool,
    part: Option<RECT>,
    shown: bool,
}

impl Pane {
    fn spoil(&mut self, r: RECT) {
        self.part = Some(join(self.part, r));
    }

    fn size(&self) -> (i32, i32) {
        (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top)
    }

    fn begin(&mut self, tool: Tool, colour: usize, at: Point) {
        let what = match tool {
            Tool::Pen => What::Line(vec![at]),
            Tool::Arrow => What::Arrow(at, at),
            Tool::Square => What::Box(at, at),
            Tool::Circle => What::Circle(at, at),
        };
        let m = Mark { what, colour, width: (THICK * self.k).max(2.0) };
        self.spoil(bounds(&m));
        self.now = Some(m);
    }

    fn draw_to(&mut self, at: Point, shift: bool) {
        let Some(m) = &mut self.now else { return };
        let was = m.fresh().map(outward);
        match &mut m.what {
            What::Line(pts) => {
                // A point for every pixel would only cost time.
                if pts.last().is_some_and(|l| (l.0 - at.0).hypot(l.1 - at.1) < 2.0) {
                    return;
                }
                pts.push(at);
            }
            What::Arrow(a, b) => *b = if shift { even(*a, at, true) } else { at },
            What::Box(a, b) | What::Circle(a, b) => *b = if shift { even(*a, at, false) } else { at },
            _ => {}
        }
        let is = m.fresh().map(outward);
        for r in [was, is].into_iter().flatten() {
            self.spoil(r);
        }
    }

    /// The button's let go of: what was drawn stays (true), unless it was
    /// only a click with a shape.
    fn settle(&mut self) -> bool {
        let Some(m) = self.now.take() else { return false };
        let r = bounds(&m);
        let keep = !m.nothing(1.0);
        if keep {
            self.marks.push((m, r));
        } else {
            self.spoil(r);
        }
        keep
    }

    fn undo(&mut self) {
        if let Some((_, r)) = self.marks.pop() {
            self.spoil(r);
        }
    }

    fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        let (w, h) = self.size();
        let pos = POINT { x: self.rect.left, y: self.rect.top };
        let all = RECT { left: 0, top: 0, right: w, bottom: h };
        let part = if self.whole { all } else { self.part.and_then(|p| meet(p, all)).unwrap_or_default() };
        let whole = std::mem::take(&mut self.whole);
        self.part = None;
        if part.right <= part.left {
            return Ok(());
        }
        if whole {
            gfx.begin(&mut self.layer, w, h, 1.0)?;
        } else {
            gfx.begin_part(&mut self.layer, w, h, part, 1.0)?;
        }
        {
            let p = gfx.painter();
            // Nothing to see, but the mouse lands on it.
            p.hole(0.0, 0.0, w as f32, h as f32);
            for (m, _) in self.marks.iter().filter(|(_, r)| meet(*r, part).is_some()) {
                m.draw(&p, &gfx.fonts, 0.0, 0.0, 1.0);
            }
            if let Some(m) = &self.now {
                m.draw(&p, &gfx.fonts, 0.0, 0.0, 1.0);
            }
        }
        if whole {
            gfx.present(&self.layer, self.hwnd, pos, w, h, 255)
        } else {
            gfx.present_part(&self.layer, self.hwnd, pos, w, h, 255, part)
        }
    }

    /// Lets the mouse through to what's under it, or takes it.
    fn let_through(&self, through: bool) {
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            let to = if through { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
            SetWindowLongW(self.hwnd, GWL_EXSTYLE, to as i32);
        }
    }

    /// How much of it shows (its picture stays as it was).
    fn fade(&self, alpha: f32) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ =
                UpdateLayeredWindow(self.hwnd, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    /// Off the screen, with nothing drawn and no memory held.
    fn hide(&mut self) {
        self.marks.clear();
        self.now = None;
        self.part = None;
        self.whole = false;
        self.shown = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.layer.release();
    }
}

pub struct Annotate {
    panes: Vec<Pane>,
    pop: Pop,
    /// The key's held: the mouse draws.
    held: bool,
    /// How much of the drawing shows (1, then down to 0 once let go).
    shows: f32,
    tool: Tool,
    colour: usize,
    /// Shift isn't part of the key, so it's free to keep shapes even.
    shift: bool,
    /// Which screen each thing was drawn on, in order, to take back.
    order: Vec<usize>,
    hot: Option<Hit>,
}

impl Annotate {
    /// `strip` is the strip's window (drawn over `backdrop`).
    pub fn new(strip: HWND, backdrop: Backdrop) -> Self {
        Self {
            panes: Vec::new(),
            pop: Pop::new(strip, backdrop),
            held: false,
            shows: 0.0,
            tool: Tool::Pen,
            colour: 0,
            shift: true,
            order: Vec::new(),
            hot: None,
        }
    }

    /// Takes up the notch's look (see `notchpop::set_style`).
    pub fn configure(&mut self) {
        self.pop.configure();
    }

    /// Whether it's over the screens, held or still fading.
    pub fn up(&self) -> bool {
        self.shows > 0.0
    }

    /// Whether `hwnd` is one of its windows.
    pub fn owns(&self, hwnd: HWND) -> bool {
        self.pop.hwnd == hwnd || self.panes.iter().any(|p| p.hwnd == hwnd)
    }

    /// The key went down: `screens` (and their scales) can be drawn on, with
    /// the pen, in the colour called `colour`. The strip comes out of
    /// `anchor` at scaling `k`, from `from_w` wide. `window` makes a window
    /// for a screen there wasn't one for yet.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        screens: &[(RECT, f32)],
        colour: &str,
        shift: bool,
        anchor: Anchor,
        k: f32,
        from_w: f32,
        window: impl Fn() -> Option<HWND>,
    ) {
        while self.panes.len() < screens.len() {
            let Some(hwnd) = window() else { break };
            // It fills a screen, but it's no fullscreen app: Explorer isn't
            // to tell the taskbars to make way for one.
            unsafe {
                let _ = SetPropW(hwnd, w!("NonRudeHWND"), Some(HANDLE(std::ptr::without_provenance_mut(1))));
            }
            self.panes.push(Pane {
                hwnd,
                layer: Layer::default(),
                rect: RECT::default(),
                k: 1.0,
                marks: Vec::new(),
                now: None,
                whole: false,
                part: None,
                shown: false,
            });
        }
        for (i, pane) in self.panes.iter_mut().enumerate() {
            // (A last drawing still fading goes.)
            pane.hide();
            if let Some(&(rect, k)) = screens.get(i) {
                (pane.rect, pane.k, pane.whole) = (rect, k, true);
                pane.let_through(false);
            }
        }
        self.held = true;
        self.shows = 1.0;
        self.tool = Tool::Pen;
        self.colour = COLOUR_NAMES.iter().position(|n| *n == colour).unwrap_or(0);
        self.shift = shift;
        self.order.clear();
        self.hot = None;
        self.pop.open(anchor, k, (STRIP_W, STRIP_H), from_w);
        unsafe {
            SetTimer(Some(self.pop.hwnd), TIMER_CHECK, CHECK_MS, None);
        }
    }

    /// The key was let go of: the mouse is the apps' again at once, and
    /// what's drawn goes.
    pub fn stop(&mut self) {
        if !self.held {
            return;
        }
        self.held = false;
        self.pop.close();
        unsafe {
            let _ = KillTimer(Some(self.pop.hwnd), TIMER_CHECK);
        }
        for p in &self.panes {
            p.let_through(true);
            if unsafe { GetCapture() } == p.hwnd {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
        }
        if !crate::notchpop::animates() {
            self.gone();
        }
    }

    fn gone(&mut self) {
        self.shows = 0.0;
        self.order.clear();
        for p in &mut self.panes {
            p.hide();
        }
    }

    /// Whether the key may have been let go of where nobody saw: Windows has
    /// another desktop up (a permission prompt, the lock screen, Ctrl+Alt+Del).
    fn elsewhere() -> bool {
        unsafe {
            match OpenInputDesktop(Default::default(), false, DESKTOP_READOBJECTS) {
                Ok(d) => {
                    let _ = CloseDesktop(d);
                    false
                }
                Err(_) => true,
            }
        }
    }

    /// A message for one of its windows (see `owns`): whether it was handled,
    /// and the colour just picked, to keep.
    pub fn handle(&mut self, hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, Option<&'static str>) {
        let done = Some(LRESULT(0));
        let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
        if hwnd == self.pop.hwnd {
            let hit = || self.pop.client_to_content(x, y).and_then(|(x, y)| strip_hit(x, y));
            match m {
                WM_TIMER if wp.0 == TIMER_CHECK => {
                    if Self::elsewhere() {
                        self.stop();
                    }
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    let hit = hit();
                    self.pop.dirty = true;
                    match hit {
                        Some(Hit::Tool(i)) => self.tool = TOOLS[i].0,
                        Some(Hit::Colour(i)) => {
                            self.colour = i;
                            return (done, Some(COLOUR_NAMES[i]));
                        }
                        None => {}
                    }
                }
                WM_MOUSEMOVE => {
                    let hit = hit();
                    if hit != self.hot {
                        self.hot = hit;
                        self.pop.dirty = true;
                    }
                    crate::recui::track_leave(hwnd);
                }
                WM_MOUSELEAVE => {
                    self.hot = None;
                    self.pop.dirty = true;
                }
                _ => return (None, None),
            }
            return (done, None);
        }
        let Some(i) = self.panes.iter().position(|p| p.hwnd == hwnd) else { return (None, None) };
        let at = (x as f32, y as f32);
        let shift = self.shift && wp.0 & MK_SHIFT != 0;
        let (tool, colour) = (self.tool, self.colour);
        let pane = &mut self.panes[i];
        match m {
            WM_SETCURSOR => {
                unsafe {
                    SetCursor(LoadCursorW(None, IDC_CROSS).ok());
                }
                return (Some(LRESULT(1)), None);
            }
            WM_LBUTTONDOWN if self.held => {
                if pane.settle() {
                    self.order.push(i);
                }
                pane.begin(tool, colour, at);
                unsafe {
                    SetCapture(hwnd);
                }
            }
            WM_MOUSEMOVE if self.held => pane.draw_to(at, shift),
            WM_LBUTTONUP if self.held => {
                pane.draw_to(at, shift);
                if pane.settle() {
                    self.order.push(i);
                }
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            // Something else took the mouse: as if the button was let go.
            WM_CAPTURECHANGED if self.held => {
                if pane.settle() {
                    self.order.push(i);
                }
            }
            WM_RBUTTONDOWN if self.held && pane.now.is_none() => {
                if let Some(last) = self.order.pop() {
                    self.panes[last].undo();
                }
            }
            _ => return (None, None),
        }
        (done, None)
    }

    pub fn wants_frame(&self) -> bool {
        self.pop.wants_frame()
            || (self.held && self.panes.iter().any(|p| p.whole || p.part.is_some()))
            || (!self.held && self.shows > 0.0)
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let moving = self.pop.step(dt);
        if !self.held && self.shows > 0.0 {
            self.shows -= dt / FADE;
            if self.shows <= 0.0 {
                self.gone();
            } else {
                for p in self.panes.iter().filter(|p| p.shown) {
                    p.fade(self.shows);
                }
            }
            return true;
        }
        moving || self.panes.iter().any(|p| p.now.is_some())
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        let mut out = Ok(());
        if self.held {
            let over = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            let mut came = false;
            for p in self.panes.iter_mut().filter(|p| p.whole || p.part.is_some()) {
                let drew = p.render(gfx);
                if drew.is_ok() && !p.shown {
                    p.shown = true;
                    came = true;
                    unsafe {
                        let _ = SetWindowPos(p.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, over | SWP_SHOWWINDOW);
                    }
                }
                out = out.and(drew);
            }
            if came {
                // The strip stays over them.
                unsafe {
                    let _ = SetWindowPos(self.pop.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, over);
                }
                self.pop.dirty = true;
            }
        }
        let (tool, colour, hot) = (self.tool, self.colour, self.hot);
        let strip = self.pop.render(gfx, |p, _, a| {
            for (i, (t, icon)) in TOOLS.into_iter().enumerate() {
                let x = PAD + i as f32 * (KEY + GAP);
                let (on, lit) = (t == tool, hot == Some(Hit::Tool(i)));
                if on || lit {
                    p.rrect(x, PAD, KEY, KEY, 8.0, Color::white(if on { 0.18 } else { 0.08 } * a));
                }
                let c = Color::white(if on { 1.0 } else { 0.72 } * a);
                p.glyph_at(icon, x + KEY / 2.0, PAD + KEY / 2.0, 16.0, c);
            }
            let x = DOTS_X - SPLIT / 2.0;
            p.line(x, PAD + 7.0, x, PAD + KEY - 7.0, Color::white(0.16 * a), 1.0);
            for (i, c) in COLOURS.into_iter().enumerate() {
                let (cx, cy) = (DOTS_X + (i as f32 + 0.5) * DOT, PAD + KEY / 2.0);
                let r = if hot == Some(Hit::Colour(i)) { 8.5 } else { 7.5 };
                p.circle(cx, cy, r, c.alpha(a));
                // (So black shows on the black notch.)
                p.stroke_circle(cx, cy, r, Color::white(0.28 * a), 1.0);
                if i == colour {
                    p.stroke_circle(cx, cy, 11.5, Color::white(0.95 * a), 1.75);
                }
            }
        });
        out.and(strip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};

    #[test]
    fn the_strip_has_four_tools_then_six_colours() {
        let y = PAD + KEY / 2.0;
        for i in 0..TOOLS.len() {
            assert_eq!(strip_hit(PAD + i as f32 * (KEY + GAP) + KEY / 2.0, y), Some(Hit::Tool(i)));
        }
        for i in 0..COLOURS.len() {
            assert_eq!(strip_hit(DOTS_X + (i as f32 + 0.5) * DOT, y), Some(Hit::Colour(i)));
        }
        assert_eq!(strip_hit(DOTS_X - 4.0, y), None);
        assert_eq!(strip_hit(PAD + 4.0, 2.0), None);
        assert_eq!(strip_hit(STRIP_W - 2.0, y), None);
        assert_eq!(strip_hit(2.0, y), None);
    }

    #[test]
    fn a_mark_is_inside_its_bounds() {
        let b = |what| bounds(&Mark { what, colour: 0, width: 4.0 });
        let r = b(What::Line(vec![(50.0, 10.0), (20.0, 90.0), (70.0, 40.0)]));
        assert!(r.left <= 18 && r.top <= 8 && r.right >= 72 && r.bottom >= 92);
        // Drawn up and to the left just as well.
        let r = b(What::Box((100.0, 80.0), (30.0, 20.0)));
        assert!(r.left <= 28 && r.top <= 18 && r.right >= 102 && r.bottom >= 82);
        // An arrow's head is wider than its line.
        let r = b(What::Arrow((10.0, 50.0), (200.0, 50.0)));
        assert!(r.top <= 40 && r.bottom >= 60);
        assert!(meet(r, RECT { left: 300, top: 0, right: 400, bottom: 100 }).is_none());
    }

    fn screen(x: i32, y: i32) -> (u8, u8, u8) {
        unsafe {
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            let dc = GetDC(None);
            let c = GetPixel(dc, x, y).0;
            ReleaseDC(None, dc);
            (c as u8, (c >> 8) as u8, (c >> 16) as u8)
        }
    }

    /// On the real screen: the pen draws, a tool from the strip draws its
    /// shape, a right-click takes it back, the next hold begins with the pen
    /// again, and letting go leaves nothing and gives the mouse back.
    #[test]
    fn holding_draws_and_letting_go_clears() {
        // (Nobody else's window on top, nor ours on theirs.)
        let _alone = crate::apps::playback::tests::alone();
        unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            DefWindowProcW(h, m, wp, lp)
        }
        crate::apps::tests_window::com();
        crate::recui::register(w!("CascadeAnnotateTest"), Some(proc));
        let instance = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.unwrap().into();
        crate::backdrop::register(instance);
        let window = || crate::recui::layered(w!("CascadeAnnotateTest"), WS_EX_NOACTIVATE, 0, 0);
        let mut a = Annotate::new(window().unwrap(), Backdrop::create(instance).unwrap());
        let mut gfx = Gfx::new().unwrap();
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let all = RECT { left: 0, top: 0, right: w, bottom: h };
        let anchor = Anchor { edge: crate::gfx::Edge::Top, centre: w / 2, line: 0, span: (0, w), flush: true };
        let run = |a: &mut Annotate, gfx: &mut Gfx| {
            for _ in 0..200 {
                if !a.wants_frame() {
                    return;
                }
                a.step(1.0 / 60.0);
                a.render(gfx).unwrap();
            }
            panic!("it never comes to rest");
        };
        let at = |x: i32, y: i32| LPARAM(((y as isize) << 16) | x as isize);
        let drag = |a: &mut Annotate, gfx: &mut Gfx, pts: &[(i32, i32)]| {
            let pane = a.panes[0].hwnd;
            a.handle(pane, WM_LBUTTONDOWN, WPARAM(1), at(pts[0].0, pts[0].1));
            for p in &pts[1..] {
                a.handle(pane, WM_MOUSEMOVE, WPARAM(1), at(p.0, p.1));
                a.render(gfx).unwrap();
            }
            let last = pts[pts.len() - 1];
            a.handle(pane, WM_LBUTTONUP, WPARAM(0), at(last.0, last.1));
        };
        let red = |(r, g, b): (u8, u8, u8)| r > 200 && g < 90 && b < 90;
        let blue = |(r, g, b): (u8, u8, u8)| r < 90 && g > 90 && b > 200;

        a.start(&[(all, 1.0)], "red", true, anchor, 1.0, 0.0, window);
        run(&mut a, &mut gfx);
        assert!(!red(screen(200, 300)));
        drag(&mut a, &mut gfx, &[(100, 300), (150, 300), (200, 300), (300, 300)]);
        run(&mut a, &mut gfx);
        assert!(red(screen(200, 300)), "the pen didn't draw: {:?}", screen(200, 300));
        let under = |x, y| unsafe { WindowFromPoint(POINT { x, y }) };
        assert_eq!(under(500, 500), a.panes[0].hwnd, "the mouse isn't the drawing's");

        // The square, in blue, from the strip.
        let strip = a.pop.content_rect();
        assert_eq!(under(strip.left + 20, strip.top + 20), a.pop.hwnd, "the strip isn't on top");
        let press = |a: &mut Annotate, x: f32| {
            let f = a.pop.frame();
            let lp = at((f.ox + x) as i32, (f.oy + PAD + KEY / 2.0) as i32);
            a.handle(a.pop.hwnd, WM_LBUTTONDOWN, WPARAM(1), lp).1
        };
        assert_eq!(press(&mut a, PAD + 2.0 * (KEY + GAP) + 10.0), None);
        assert_eq!(press(&mut a, DOTS_X + 3.5 * DOT), Some("blue"));
        drag(&mut a, &mut gfx, &[(400, 350), (700, 600), (600, 500)]);
        run(&mut a, &mut gfx);
        assert!(blue(screen(600, 420)) && blue(screen(500, 350)), "no square: {:?}", screen(600, 420));
        assert!(!blue(screen(700, 450)) && !blue(screen(500, 420)), "the square left a trail");
        let pane = a.panes[0].hwnd;
        a.handle(pane, WM_RBUTTONDOWN, WPARAM(2), at(10, 10));
        run(&mut a, &mut gfx);
        assert!(!blue(screen(600, 420)) && red(screen(200, 300)), "a right-click takes back the last one only");

        a.stop();
        assert_ne!(under(500, 500), pane, "the mouse isn't given back at once");
        run(&mut a, &mut gfx);
        assert!(!red(screen(200, 300)), "the drawing stayed");
        assert!(unsafe { !IsWindowVisible(pane).as_bool() && !IsWindowVisible(a.pop.hwnd).as_bool() });

        // The pen again, with nothing of the last time, and a hold that ends mid-line.
        a.start(&[(all, 1.0)], "blue", true, anchor, 1.0, 0.0, window);
        assert_eq!((a.tool, a.panes.len()), (Tool::Pen, 1));
        run(&mut a, &mut gfx);
        assert!(!red(screen(200, 300)));
        a.handle(pane, WM_LBUTTONDOWN, WPARAM(1), at(100, 300));
        a.handle(pane, WM_MOUSEMOVE, WPARAM(1), at(300, 300));
        a.render(&mut gfx).unwrap();
        assert!(blue(screen(200, 300)));
        a.stop();
        run(&mut a, &mut gfx);
        assert!(!blue(screen(200, 300)));
        for h in [pane, a.pop.hwnd] {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}
