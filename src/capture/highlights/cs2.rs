//! Counter-Strike 2's own feed, Game State Integration: a file in its cfg
//! folder names an address, and the game posts its state there (as JSON)
//! whenever it changes. It's Valve's, made for overlays and lights: it says
//! no more than the player's screen does.
//! <https://developer.valvesoftware.com/wiki/Counter-Strike:_Global_Offensive_Game_State_Integration>
//!
//! `Game` listens to those states for what's new between one and the next.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::highlight::Highlight;

/// Where the game posts to on this PC.
pub const PORT: u16 = 27653;
/// The file in its cfg folder (the game reads every `gamestate_integration_*.cfg`).
pub const FILE: &str = "gamestate_integration_cascade.cfg";

/// Its cfg folder, in a Steam library's `common` folder.
pub fn cfg_dir(common: &Path) -> PathBuf {
    common.join("Counter-Strike Global Offensive").join("game").join("csgo").join("cfg")
}

/// Its cfg folder, from its program's path (`...\game\bin\win64\cs2.exe`). None for any other game.
pub fn cfg_dir_of(exe: &str) -> Option<PathBuf> {
    let lower = exe.replace('/', "\\").to_ascii_lowercase();
    let game = lower.strip_suffix("\\bin\\win64\\cs2.exe")?;
    Some(PathBuf::from(format!("{}\\csgo\\cfg", exe.get(..game.len())?)))
}

/// The file: what to post, where, and how often (times in seconds).
pub fn file_text(token: &str) -> String {
    format!(
        r#""Cascade Clips highlights"
{{
	"uri"       "http://127.0.0.1:{PORT}"
	"timeout"   "2.0"
	"buffer"    "0.0"
	"throttle"  "0.2"
	"heartbeat" "30.0"
	"auth"
	{{
		"token" "{token}"
	}}
	"data"
	{{
		"provider"           "1"
		"map"                "1"
		"round"              "1"
		"player_id"          "1"
		"player_state"       "1"
		"player_match_stats" "1"
	}}
}}
"#
    )
}

/// The word in a file of ours that says a post is the game's.
pub fn token(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut parts = l.split('"').skip(1).step_by(2);
        (parts.next()? == "token").then(|| parts.next().map(str::to_string)).flatten().filter(|t| !t.is_empty())
    })
}

/// 100 ns units a second, as the clock states are heard on.
const SECOND: i64 = 10_000_000;
/// An MVP is told a moment after the round's won: up to this long after, it belongs there.
const MVP_LATE: i64 = 40 * SECOND;

/// The player, as last heard.
struct Me {
    health: i64,
    kills: i64,
    round_kills: i64,
    headshots: i64,
}

/// A game as heard so far.
#[derive(Default)]
pub struct Game {
    /// The map and mode: another one starts everything afresh.
    on: String,
    phase: String,
    round: String,
    /// The player's side ("ct" or "t").
    team: String,
    me: Option<Me>,
    mvps: Option<i64>,
    /// When the last round was won.
    won: Option<i64>,
}

/// A number, however it's written.
fn num(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str()?.parse().ok()).unwrap_or(0)
}

fn word(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_ascii_lowercase()
}

/// What the `n`th kill of a round is called.
fn kill(n: i64, mode: &str, headshot: bool) -> Highlight {
    // Everyone on the other side: five of them, or two in Wingman.
    let ace = matches!((mode, n), ("competitive", 5) | ("scrimcomp2v2", 2));
    let (kind, title) = match n {
        _ if ace => ("ace", "Ace".to_string()),
        ..=1 => return Highlight::new("kill", if headshot { "Headshot" } else { "Kill" }),
        2 => ("multi", "Double kill".to_string()),
        3 => ("multi", "Triple kill".to_string()),
        4 => ("multi", "Quad kill".to_string()),
        _ => ("multi", format!("{n} kills")),
    };
    let title = if headshot { format!("{title} (headshot)") } else { title };
    Highlight { count: n as u32, ..Highlight::new(kind, title) }
}

impl Game {
    /// The game's state now: what happened since the last one, and when.
    pub fn hear(&mut self, state: &Value, now: i64) -> Vec<(i64, Highlight)> {
        let mut out = Vec::new();
        let map = &state["map"];
        let mode = word(&map["mode"]);
        let on = format!("{} {mode}", word(&map["name"]));
        if !map.is_object() || on != self.on {
            *self = Game { on, ..Default::default() };
        }
        if !map.is_object() {
            return out; // in the menus
        }
        let phase = word(&map["phase"]);
        // Warm-up doesn't count.
        let counts = phase != "warmup" && !self.phase.is_empty();
        // Modes without rounds: a kill is a kill, and nobody wins one.
        let rounds = !matches!(mode.as_str(), "deathmatch" | "gungameprogressive");

        // Dead or watching, the "player" is whoever's on the screen.
        let player = &state["player"];
        let id = word(&state["provider"]["steamid"]);
        if !id.is_empty() && word(&player["steamid"]) == id {
            let team = word(&player["team"]);
            if !team.is_empty() {
                self.team = team;
            }
            let (s, stats) = (&player["state"], &player["match_stats"]);
            // (In the menus over a game it can leave these out.)
            if s.is_object() && stats.is_object() {
                let me = Me {
                    health: num(&s["health"]),
                    kills: num(&stats["kills"]),
                    round_kills: num(&s["round_kills"]),
                    headshots: num(&s["round_killhs"]),
                };
                if let Some(was) = self.me.as_ref().filter(|_| counts) {
                    if rounds && me.round_kills > was.round_kills {
                        out.push((now, kill(me.round_kills, &mode, me.headshots > was.headshots)));
                    } else if !rounds && me.kills > was.kills {
                        out.push((now, kill(1, &mode, me.headshots > was.headshots)));
                    }
                    if was.health > 0 && me.health <= 0 && phase != "gameover" {
                        out.push((now, Highlight::new("death", "Death")));
                    }
                }
                self.me = Some(me);
                let mvps = num(&stats["mvps"]);
                if counts && self.mvps.is_some_and(|m| mvps > m) {
                    let at = self.won.filter(|w| now - w < MVP_LATE).unwrap_or(now);
                    out.push((at, Highlight::new("mvp", "Round MVP")));
                }
                self.mvps = Some(mvps);
            }
        } else {
            // What's missed meanwhile isn't news by the time it's seen.
            self.me = None;
        }

        let round = &state["round"];
        let stage = word(&round["phase"]);
        let ours = !self.team.is_empty() && word(&round["win_team"]) == self.team;
        if rounds && counts && stage == "over" && !self.round.is_empty() && self.round != "over" && ours {
            self.won = Some(now);
            out.push((now, Highlight::new("win", "Round won")));
        }
        self.round = stage;

        if counts && phase == "gameover" && self.phase != "gameover" {
            let score = |side: &str| num(&map[format!("team_{side}").as_str()]["score"]);
            let (us, them) = match self.team.as_str() {
                "ct" => (score("ct"), score("t")),
                "t" => (score("t"), score("ct")),
                _ => (0, 0),
            };
            if us > them && rounds {
                out.push((now, Highlight::new("match", format!("Match won {us}\u{2013}{them}"))));
            }
        }
        self.phase = phase;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A game being played, state by state.
    struct Play {
        game: Game,
        state: Value,
        t: i64,
    }

    impl Play {
        fn new(mode: &str) -> Self {
            let state = json!({
                "provider": { "name": "Counter-Strike 2", "appid": 730, "steamid": "76561190000000001" },
                "map": { "mode": mode, "name": "de_dust2", "phase": "live", "round": 3,
                    "team_ct": { "score": 2 }, "team_t": { "score": 1 } },
                "round": { "phase": "live" },
                "player": { "steamid": "76561190000000001", "team": "CT", "activity": "playing",
                    "state": { "health": 100, "round_kills": 0, "round_killhs": 0 },
                    "match_stats": { "kills": 4, "deaths": 2, "mvps": 0 } },
            });
            let mut p = Play { game: Game::default(), state, t: 0 };
            assert!(p.now(&[]).is_empty(), "the first state is only where things stand");
            p
        }

        /// A second later, with these changed (a JSON pointer each): what's new.
        fn now(&mut self, set: &[(&str, Value)]) -> Vec<String> {
            self.at(set).into_iter().map(|(_, h)| h.title).collect()
        }

        fn at(&mut self, set: &[(&str, Value)]) -> Vec<(i64, Highlight)> {
            for (path, v) in set {
                let (up, key) = path.rsplit_once('/').unwrap();
                self.state.pointer_mut(up).unwrap()[key] = v.clone();
            }
            self.t += SECOND;
            self.game.hear(&self.state, self.t)
        }
    }

    const RK: &str = "/player/state/round_kills";
    const HS: &str = "/player/state/round_killhs";
    const HP: &str = "/player/state/health";

    #[test]
    fn a_round_of_kills() {
        let mut p = Play::new("competitive");
        assert_eq!(p.now(&[(RK, json!(1))]), ["Kill"]);
        assert!(p.now(&[(HP, json!(60))]).is_empty());
        assert_eq!(p.now(&[(RK, json!(2)), (HS, json!(1))]), ["Double kill (headshot)"]);
        // Two in one state: said once, as what they make.
        assert_eq!(p.now(&[(RK, json!(4))]), ["Quad kill"]);
        let ace = p.at(&[(RK, json!(5))]);
        assert_eq!((ace[0].1.kind.as_str(), ace[0].1.count), ("ace", 5));
        // The next round starts from none.
        assert!(p.now(&[(RK, json!(0)), (HS, json!(0))]).is_empty());
        assert_eq!(p.now(&[(RK, json!(1)), (HS, json!(1))]), ["Headshot"]);
    }

    #[test]
    fn numbers_written_as_text_count() {
        let mut p = Play::new("competitive");
        assert_eq!(p.now(&[(RK, json!("1"))]), ["Kill"]);
    }

    #[test]
    fn a_round_won_and_its_mvp() {
        let mut p = Play::new("competitive");
        let won = p.at(&[("/round/phase", json!("over")), ("/round/win_team", json!("CT"))]);
        assert_eq!(won[0].1.title, "Round won");
        assert!(p.now(&[]).is_empty(), "said once");
        // The MVP comes later, but goes where the round was won.
        let mvp = p.at(&[("/player/match_stats/mvps", json!(1))]);
        assert_eq!((mvp[0].0, mvp[0].1.kind.as_str()), (won[0].0, "mvp"));
        // One lost isn't marked.
        p.now(&[("/round/phase", json!("live")), ("/round/win_team", Value::Null)]);
        assert!(p.now(&[("/round/phase", json!("over")), ("/round/win_team", json!("T"))]).is_empty());
    }

    #[test]
    fn dead_it_is_someone_elses_kills() {
        let mut p = Play::new("competitive");
        assert_eq!(p.now(&[(HP, json!(0))]), ["Death"]);
        // Watching a team mate who has 3 kills, and gets another.
        let me = p.state["player"].clone();
        let mate = json!({ "steamid": "76561190000000002", "team": "CT",
            "state": { "health": 80, "round_kills": 3 }, "match_stats": { "kills": 9, "mvps": 4 } });
        assert!(p.now(&[("/player", mate)]).is_empty());
        assert!(p.now(&[(RK, json!(4))]).is_empty());
        // The round's still won.
        assert_eq!(p.now(&[("/round/phase", json!("over")), ("/round/win_team", json!("CT"))]), ["Round won"]);
        // Back in the next round.
        assert!(p.now(&[("/player", me), (HP, json!(100)), ("/round/phase", json!("freezetime"))]).is_empty());
        assert_eq!(p.now(&[(RK, json!(1))]), ["Kill"]);
    }

    #[test]
    fn warm_up_and_menus_do_not_count() {
        let mut p = Play::new("competitive");
        p.now(&[("/map/phase", json!("warmup"))]);
        assert!(p.now(&[(RK, json!(1)), (HP, json!(0))]).is_empty());
        // Out to the menu and into another game: nothing's left over.
        let map = p.state["map"].clone();
        assert!(p.now(&[("/map", Value::Null)]).is_empty());
        assert!(p.now(&[("/map", map), ("/map/phase", json!("live")), (RK, json!(3)), (HP, json!(100))]).is_empty());
        assert_eq!(p.now(&[(RK, json!(4))]), ["Quad kill"]);
    }

    #[test]
    fn a_match_won() {
        let mut p = Play::new("competitive");
        let end = [("/map/phase", json!("gameover")), ("/map/team_ct/score", json!(13)), ("/map/team_t/score", json!(9))];
        assert_eq!(p.now(&end), ["Match won 13\u{2013}9"]);
        assert!(p.now(&[]).is_empty());
        let mut p = Play::new("competitive");
        assert!(p.now(&[("/map/phase", json!("gameover")), ("/map/team_t/score", json!(13))]).is_empty());
    }

    #[test]
    fn modes_differ() {
        // Deathmatch has no rounds to count kills in.
        let mut p = Play::new("deathmatch");
        assert_eq!(p.now(&[("/player/match_stats/kills", json!(5)), (RK, json!(1))]), ["Kill"]);
        assert_eq!(p.now(&[("/player/match_stats/kills", json!(6)), (RK, json!(2))]), ["Kill"]);
        // Wingman's other side is two; Casual's is ten.
        let mut p = Play::new("scrimcomp2v2");
        p.now(&[(RK, json!(1))]);
        assert_eq!(p.now(&[(RK, json!(2))]), ["Ace"]);
        let mut p = Play::new("casual");
        assert_eq!(p.now(&[(RK, json!(5))]), ["5 kills"]);
    }

    #[test]
    fn the_file_and_where_it_goes() {
        let text = file_text("abc123");
        assert_eq!(token(&text).as_deref(), Some("abc123"));
        assert!(text.contains(&format!("\"http://127.0.0.1:{PORT}\"")));
        assert_eq!(text.matches('{').count(), text.matches('}').count());
        assert_eq!(token("\"something else\"\n{\n}"), None);
        let exe = "D:\\Steam\\steamapps\\common\\Counter-Strike Global Offensive\\game\\bin\\win64\\cs2.exe";
        let dir = cfg_dir_of(exe).unwrap();
        assert_eq!(
            dir.to_string_lossy(),
            "D:\\Steam\\steamapps\\common\\Counter-Strike Global Offensive\\game\\csgo\\cfg"
        );
        assert_eq!(cfg_dir_of("D:\\Games\\Raft\\Raft.exe"), None);
    }
}
