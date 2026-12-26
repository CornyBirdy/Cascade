//! Bars along the edges of the screen: which edge, the space kept free for
//! them (so maximised and snapped windows stop short of them), and where
//! pop-ups that open from them go.
//!
//! Everything that depends on which edge a bar is on lives here, so a bar
//! can be moved to any edge (the taskbar today, a top bar later) without
//! the rest of Cascade caring which:
//!
//! - **Reserving space** (`reserve`, `release`): with Explorer as the shell
//!   this is an app bar, which Windows stacks with any others on the same
//!   edge; as the shell, `shellmode` keeps the work areas itself and stacks
//!   bars on the same edge in the order they were first reserved.
//! - **Where a bar sits** (`bar_line`): against its edge of the screen, or
//!   against whatever else already holds that edge (Windows' own taskbar,
//!   another bar).
//! - **Pop-ups** (`Anchor`): a menu or panel opened from a bar goes on the
//!   bar's inner side, lined up with what was clicked, and slides in from it.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_GETTASKBARPOS, ABM_NEW, ABM_QUERYPOS,
    ABM_SETPOS, ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

pub use crate::gfx::Edge;
use crate::msg;
use crate::shell;

impl Edge {
    /// The taskbar's edge from the config (`taskbar_edge`); the bottom by default.
    pub fn parse_or_bottom(v: &str) -> Self {
        match v {
            "top" => Edge::Top,
            "left" => Edge::Left,
            "right" => Edge::Right,
            _ => Edge::Bottom,
        }
    }

    /// Which way is into the screen, away from this edge, across a bar on
    /// it: -1 for the bottom and right edges (up, left), 1 for the top and left.
    pub fn inward(self) -> f32 {
        match self {
            Edge::Bottom | Edge::Right => -1.0,
            Edge::Top | Edge::Left => 1.0,
        }
    }

    /// This edge's side of `r` (its bottom for the bottom edge, and so on).
    pub fn side_of(self, r: RECT) -> i32 {
        match self {
            Edge::Top => r.top,
            Edge::Bottom => r.bottom,
            Edge::Left => r.left,
            Edge::Right => r.right,
        }
    }

    /// The strip `px` deep along this edge, inside the line `line` (a screen
    /// coordinate on this edge's axis), running along all of `screen`.
    pub fn strip(self, screen: RECT, line: i32, px: i32) -> RECT {
        match self {
            Edge::Top => RECT { top: line, bottom: line + px, ..screen },
            Edge::Bottom => RECT { top: line - px, bottom: line, ..screen },
            Edge::Left => RECT { left: line, right: line + px, ..screen },
            Edge::Right => RECT { left: line - px, right: line, ..screen },
        }
    }

    /// `r` with `px` more taken off its side on this edge.
    pub fn inset(self, r: RECT, px: i32) -> RECT {
        match self {
            Edge::Top => RECT { top: r.top + px, ..r },
            Edge::Bottom => RECT { bottom: r.bottom - px, ..r },
            Edge::Left => RECT { left: r.left + px, ..r },
            Edge::Right => RECT { right: r.right - px, ..r },
        }
    }

    /// The nearer of two lines on this edge's axis to the middle of the
    /// screen (the one further in).
    pub fn further_in(self, a: i32, b: i32) -> i32 {
        match self {
            Edge::Top | Edge::Left => a.max(b),
            Edge::Bottom | Edge::Right => a.min(b),
        }
    }

    /// The span of `r` along this edge: (left, right) or (top, bottom).
    pub fn along(self, r: RECT) -> (i32, i32) {
        if self.side() {
            (r.top, r.bottom)
        } else {
            (r.left, r.right)
        }
    }

    fn abe(self) -> u32 {
        match self {
            Edge::Top => ABE_TOP,
            Edge::Bottom => ABE_BOTTOM,
            Edge::Left => ABE_LEFT,
            Edge::Right => ABE_RIGHT,
        }
    }
}

// ------------------------------------------------------------- reserving --

/// Reserves a strip `px` deep along `edge` of `monitor` for bar `hwnd` (as
/// Windows' taskbar does), so maximised windows stop short of it. Returns
/// the strip granted. `current` is the strip granted last time; if nothing
/// changed the shell is left alone, so position-change notifications can't
/// feed back into a loop. Moving to another edge is just reserving again.
pub fn reserve(hwnd: HWND, monitor: RECT, edge: Edge, px: i32, registered: &mut bool, current: Option<RECT>) -> RECT {
    // As the shell there's no Explorer to ask: Cascade keeps the space free itself.
    if crate::shellmode::active() {
        *registered = true;
        return crate::shellmode::reserve(hwnd, monitor, edge, px);
    }
    let line = edge.side_of(monitor);
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: msg::APPBAR,
        uEdge: edge.abe(),
        rc: edge.strip(monitor, line, px),
        ..Default::default()
    };
    unsafe {
        if !*registered {
            *registered = SHAppBarMessage(ABM_NEW, &mut abd) != 0;
        }
        // Windows moves the strip in past any app bar already on that edge.
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        // Windows 11 does not always move the proposed rect clear of its
        // taskbar, so make sure the strip starts inside a visible one.
        let mut line = edge.side_of(abd.rc);
        if let Some(taskbar) = windows_taskbar_line(monitor, edge) {
            line = edge.further_in(line, taskbar);
        }
        abd.rc = edge.strip(monitor, line, px);
        if current == Some(abd.rc) {
            return abd.rc;
        }
        SHAppBarMessage(ABM_SETPOS, &mut abd);
    }
    abd.rc
}

/// Gives back the space `hwnd` reserved.
pub fn release(hwnd: HWND) {
    shell::unregister_appbar(hwnd);
}

/// The inner side of Windows' own taskbar if it is showing along `edge` of
/// `monitor` (not hidden by Cascade and not set to auto-hide).
pub fn windows_taskbar_line(monitor: RECT, edge: Edge) -> Option<i32> {
    let tray = shell::explorer_tray()?;
    unsafe {
        if !IsWindowVisible(tray).as_bool() {
            return None;
        }
        let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
        if SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32 & ABS_AUTOHIDE != 0 {
            return None;
        }
        let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: tray, ..Default::default() };
        if SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) == 0 {
            return None;
        }
        let r = abd.rc;
        let (w, h) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        let (on, line) = match edge {
            Edge::Bottom => (r.bottom >= monitor.bottom - 2 && r.top > monitor.top + h / 2, r.top),
            Edge::Top => (r.top <= monitor.top + 2 && r.bottom < monitor.top + h / 2, r.bottom),
            Edge::Left => (r.left <= monitor.left + 2 && r.right < monitor.left + w / 2, r.right),
            Edge::Right => (r.right >= monitor.right - 2 && r.left > monitor.left + w / 2, r.left),
        };
        let overlaps =
            r.left < monitor.right && r.right > monitor.left && r.top < monitor.bottom && r.bottom > monitor.top;
        (on && overlaps).then_some(line)
    }
}

/// Where a bar along `edge` of `monitor` that has no strip of its own (it
/// auto-hides, or reserving is off) puts its outer side: against the edge
/// of the work area, so it stays clear of anything that reserved that edge
/// (Windows' taskbar, another bar), or against the screen's edge when
/// `whole_edge` (Windows' taskbar is hidden by Cascade).
pub fn bar_line(monitor: RECT, edge: Edge, whole_edge: bool) -> i32 {
    let screen = edge.side_of(monitor);
    if whole_edge {
        return screen;
    }
    let work = shell::work_area_of(monitor);
    let mut line = edge.further_in(screen, edge.side_of(work));
    if let Some(taskbar) = windows_taskbar_line(monitor, edge) {
        line = edge.further_in(line, taskbar);
    }
    // Never more than half way in (a work area that's wrong for a moment).
    let (lo, hi) = if edge.side() { (monitor.left, monitor.right) } else { (monitor.top, monitor.bottom) };
    let mid = (lo + hi) / 2;
    match edge {
        Edge::Top | Edge::Left => line.min(mid),
        Edge::Bottom | Edge::Right => line.max(mid),
    }
}

// ----------------------------------------------------------------- pop-ups --

/// Where along the bar a pop-up lines up.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Along {
    /// Its left (or top) edge at this screen coordinate.
    Start(i32),
    /// Its middle here.
    Centre(i32),
    /// Its right (or bottom) edge here.
    End(i32),
    /// The middle of the screen.
    Middle,
}

/// Where a pop-up opened from a bar goes: on the bar's inner side, lined up
/// along the bar, kept on the screen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Anchor {
    /// The bar's edge; the pop-up opens away from it.
    pub edge: Edge,
    /// The pop-up's near side (screen coordinate across the bar): the bar's
    /// inner side plus a gap.
    pub line: i32,
    pub along: Along,
    /// The screen it stays on.
    pub bounds: RECT,
}

impl Default for Anchor {
    fn default() -> Self {
        Self { edge: Edge::Bottom, line: 0, along: Along::Middle, bounds: RECT::default() }
    }
}

impl Anchor {
    /// Above a bottom bar with its bottom at `bottom` (the way every pop-up
    /// was placed before bars could be on other edges).
    pub fn above(along: Along, bottom: i32, bounds: RECT) -> Self {
        Self { edge: Edge::Bottom, line: bottom, along, bounds }
    }

    /// The same, `px` further from the bar.
    pub fn further(self, px: i32) -> Self {
        Self { line: self.line + (self.edge.inward() * px as f32) as i32, ..self }
    }

    /// Top-left corner (screen px) of a `w` x `h` pop-up, at least `margin`
    /// from the screen's ends along the bar.
    pub fn place(&self, w: i32, h: i32, margin: i32) -> POINT {
        let side = self.edge.side();
        let (len, depth) = if side { (h, w) } else { (w, h) };
        let (lo, hi) = self.edge.along(self.bounds);
        let a = match self.along {
            Along::Start(a) => a,
            Along::Centre(a) => a - len / 2,
            Along::End(a) => a - len,
            Along::Middle => lo + (hi - lo - len) / 2,
        };
        let a = a.clamp(lo + margin, (hi - len - margin).max(lo + margin));
        // Across: against the line, kept on the screen.
        let (dlo, dhi) =
            if side { (self.bounds.left, self.bounds.right) } else { (self.bounds.top, self.bounds.bottom) };
        let d = match self.edge {
            Edge::Bottom | Edge::Right => self.line - depth,
            Edge::Top | Edge::Left => self.line,
        };
        let d = if dhi > dlo { d.clamp(dlo, (dhi - depth).max(dlo)) } else { d };
        if side {
            POINT { x: d, y: a }
        } else {
            POINT { x: a, y: d }
        }
    }

    /// Which way a `w` x `h` pop-up grows when it gets `more` px taller and
    /// wider: (up, left). Across the bar it always grows away from the bar,
    /// even when it's so big that the far side of the screen pushes it back
    /// (that only happens at its biggest, and must not turn it round, or the
    /// panel's free corner jumps to the bar's side). Along the bar it grows
    /// the way it really moves, since the screen's ends stop it there.
    pub fn grows(&self, w: i32, h: i32, more: (i32, i32)) -> (bool, bool) {
        let at = self.place(w, h, 0);
        match self.edge {
            Edge::Bottom | Edge::Top => (self.edge == Edge::Bottom, self.place(w + more.0, h, 0).x < at.x),
            Edge::Left | Edge::Right => (self.place(w, h + more.1, 0).y < at.y, self.edge == Edge::Right),
        }
    }

    /// How far a pop-up `px` from its place is moved while it slides in or
    /// out: towards the bar.
    pub fn slide(&self, px: i32) -> (i32, i32) {
        match self.edge {
            Edge::Bottom => (0, px),
            Edge::Top => (0, -px),
            Edge::Left => (-px, 0),
            Edge::Right => (px, 0),
        }
    }

    /// Room from the line to the far side of the screen: the most a pop-up
    /// can reach out from the bar.
    pub fn room(&self) -> i32 {
        let b = self.bounds;
        match self.edge {
            Edge::Bottom => self.line - b.top,
            Edge::Top => b.bottom - self.line,
            Edge::Left => b.right - self.line,
            Edge::Right => self.line - b.left,
        }
        .max(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn grows_away_from_the_bar_even_when_squeezed() {
        // A top bar; the panel almost as tall as the screen, lined up on its end.
        let a = Anchor { edge: Edge::Top, line: 40, along: Along::End(1900), bounds: SCREEN };
        assert_eq!(a.grows(400, 1030, (100, 100)), (false, true));
        assert_eq!(a.grows(400, 300, (100, 100)), (false, true));
        let b = Anchor { edge: Edge::Bottom, line: 1040, along: Along::Start(20), bounds: SCREEN };
        assert_eq!(b.grows(400, 1030, (100, 100)), (true, false));
        let l = Anchor { edge: Edge::Left, line: 60, along: Along::End(1060), bounds: SCREEN };
        assert_eq!(l.grows(1900, 300, (100, 100)), (true, false));
        let r = Anchor { edge: Edge::Right, line: 1860, along: Along::Start(0), bounds: SCREEN };
        assert_eq!(r.grows(300, 300, (100, 100)), (false, true));
    }

    #[test]
    fn above_a_bottom_bar_is_as_before() {
        let a = Anchor::above(Along::Centre(1000), 1020, SCREEN);
        assert_eq!(a.place(200, 100, 0), POINT { x: 900, y: 920 });
        assert_eq!(a.slide(10), (0, 10));
        assert_eq!(a.room(), 1020);
        let a = Anchor::above(Along::End(1900), 1020, SCREEN);
        assert_eq!(a.place(300, 100, 0), POINT { x: 1600, y: 920 });
    }

    #[test]
    fn side_bars_open_beside_them() {
        let a = Anchor { edge: Edge::Left, line: 60, along: Along::Start(8), bounds: SCREEN };
        assert_eq!(a.place(400, 600, 0), POINT { x: 60, y: 8 });
        assert_eq!(a.slide(10), (-10, 0));
        let a = Anchor { edge: Edge::Right, line: 1860, along: Along::Centre(1070), bounds: SCREEN };
        // Kept on the screen near its end.
        assert_eq!(a.place(400, 600, 4), POINT { x: 1460, y: 476 });
        assert_eq!(a.room(), 1860);
    }

    #[test]
    fn top_bar_drops_down() {
        let a = Anchor { edge: Edge::Top, line: 60, along: Along::Middle, bounds: SCREEN };
        assert_eq!(a.place(200, 100, 0), POINT { x: 860, y: 60 });
        assert_eq!(a.further(8).line, 68);
        let b = Anchor::above(Along::Middle, 1000, SCREEN).further(8);
        assert_eq!(b.line, 992);
    }

    #[test]
    fn strips_and_insets() {
        assert_eq!(Edge::Bottom.strip(SCREEN, 1080, 60), RECT { top: 1020, ..SCREEN });
        assert_eq!(Edge::Left.strip(SCREEN, 0, 60), RECT { right: 60, ..SCREEN });
        assert_eq!(Edge::Right.inset(SCREEN, 60), RECT { right: 1860, ..SCREEN });
        assert_eq!(Edge::Top.further_in(0, 40), 40);
        assert_eq!(Edge::Bottom.further_in(1080, 1040), 1040);
    }
}
