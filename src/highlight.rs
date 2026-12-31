//! A highlight: something the game itself said happened (a kill, a round
//! won), marked on a clip's or the timeline's timeline in Clips. Where they
//! come from is `capture::highlights`; this is what's kept of one, and how
//! they share a crowded timeline.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Highlight {
    /// Seconds from the clip's (or session's) start.
    #[serde(default)]
    pub at: f64,
    /// "kill", "multi", "ace", "death", "win", "mvp" or "match".
    #[serde(default)]
    pub kind: String,
    /// What it says when pointed at ("Triple kill").
    #[serde(default)]
    pub title: String,
    /// How many kills it makes in the round ("multi": shown as the number).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub count: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// How long before a highlight a jump to it lands, to see it happen.
pub const LEAD: f64 = 3.0;

impl Highlight {
    pub fn new(kind: &str, title: impl Into<String>) -> Self {
        Self { at: 0.0, kind: kind.into(), title: title.into(), count: 0 }
    }

    /// Which of several in one place is the one shown: the highest.
    pub fn rank(&self) -> u32 {
        match self.kind.as_str() {
            "match" => 90,
            "ace" => 80,
            "multi" => 60 + self.count.min(9),
            "mvp" => 50,
            "win" => 40,
            "kill" => 30,
            "death" => 20,
            _ => 10,
        }
    }

    /// Where a jump to it goes.
    pub fn lead_in(&self) -> f64 {
        (self.at - LEAD).max(0.0)
    }
}

/// The highlights from `from` to `to` seconds, counted from `from`.
pub fn cut(all: &[Highlight], from: f64, to: f64) -> Vec<Highlight> {
    all.iter()
        .filter(|h| h.at >= from && h.at <= to)
        .map(|h| Highlight { at: ((h.at - from) * 10.0).round() / 10.0, ..h.clone() })
        .collect()
}

/// An icon on the timeline: the highlight it shows, and all of those it
/// stands for (itself too), in order.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub show: usize,
    pub all: Vec<usize>,
}

/// Shares a timeline out between highlights, given each one's place (in
/// pixels) and rank: where it's crowded (icons closer than `gap`) the
/// highest ranked is shown, and stands for those it covers.
pub fn spots(at: &[(f32, u32)], gap: f32) -> Vec<Spot> {
    let mut order: Vec<usize> = (0..at.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(at[i].1), i));
    let mut out: Vec<Spot> = Vec::new();
    for i in order {
        let away = |s: &Spot| (at[s.show].0 - at[i].0).abs();
        match out.iter_mut().filter(|s| away(s) < gap).min_by(|a, b| away(a).total_cmp(&away(b))) {
            Some(s) => s.all.push(i),
            None => out.push(Spot { show: i, all: vec![i] }),
        }
    }
    for s in &mut out {
        s.all.sort_unstable();
    }
    out.sort_by_key(|s| s.show);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(at: f64, kind: &str) -> Highlight {
        Highlight { at, ..Highlight::new(kind, kind) }
    }

    #[test]
    fn cut_counts_from_the_new_start() {
        let all = [h(2.0, "kill"), h(12.34, "win"), h(30.0, "death")];
        let c = cut(&all, 10.0, 20.0);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].at, c[0].kind.as_str()), (2.3, "win"));
    }

    #[test]
    fn a_crowded_timeline_shows_what_matters_most() {
        let kinds = ["kill", "multi", "ace", "death"];
        let place = [10.0, 14.0, 22.0, 200.0];
        let at: Vec<(f32, u32)> = kinds.iter().zip(place).map(|(k, x)| (x, h(0.0, k).rank())).collect();
        let s = spots(&at, 18.0);
        assert_eq!(s, vec![Spot { show: 2, all: vec![0, 1, 2] }, Spot { show: 3, all: vec![3] }]);
        // With room (zoomed in), each has its own.
        assert_eq!(spots(&[(10.0, 30), (60.0, 30)], 18.0).len(), 2);
        assert!(spots(&[], 18.0).is_empty());
    }

    #[test]
    fn a_jump_lands_a_little_before() {
        assert_eq!(h(10.0, "kill").lead_in(), 7.0);
        assert_eq!(h(1.0, "kill").lead_in(), 0.0);
    }

    #[test]
    fn plain_ones_are_written_short() {
        let text = serde_json::to_string(&h(1.5, "kill")).unwrap();
        assert_eq!(text, r#"{"at":1.5,"kind":"kill","title":"kill"}"#);
        assert_eq!(serde_json::from_str::<Highlight>(&text).unwrap(), h(1.5, "kill"));
    }
}
