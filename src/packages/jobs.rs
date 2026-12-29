//! A package's long jobs (a download, a backup, a print), as rows in the open
//! notch beside Cascade's own (see `bgtasks`). The package sends one line per
//! job, again whenever it moves on, and one when it's over:
//!
//! - `job <id>\t<json>`, the JSON being a `Job`
//! - `job-end <id>`
//!
//! Cascade answers `job-stop <id>` when its × is pressed (the package stops
//! the job and says `job-end`) and `job-open <id>` when the row of a job with
//! `open` is clicked.

use serde::Deserialize;

/// A job as its package describes it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Job {
    /// "Downloading Portal 2".
    pub title: String,
    /// Short, at the right ("12 min left"). Empty: the percentage, if known.
    #[serde(default)]
    pub note: String,
    /// 0 to 1; left out when it can't tell.
    #[serde(default)]
    pub progress: Option<f32>,
    /// A glyph of Windows' icon font, as hex. Empty: the package's own.
    #[serde(default)]
    pub icon: String,
    /// It can be stopped: its row gets a ×.
    #[serde(default)]
    pub stop: bool,
    /// What a click opens (https only).
    #[serde(default)]
    pub url: String,
    /// A click is for the package, which hears `job-open`.
    #[serde(default)]
    pub open: bool,
}

/// What a package said about a job.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Now(String, Job),
    End(String),
}

/// A line about a job, if it's one that can be used.
pub fn parse(line: &str) -> Option<News> {
    let id_of = |t: &str| {
        let t = t.trim();
        (!t.is_empty() && t.len() <= 64 && !t.chars().any(char::is_control)).then(|| t.to_string())
    };
    if let Some(id) = line.strip_prefix("job-end ") {
        return id_of(id).map(News::End);
    }
    let (id, json) = line.strip_prefix("job ")?.split_once('\t')?;
    let mut job: Job = serde_json::from_str(json).ok()?;
    let short = |t: &str, n: usize| -> String {
        t.chars().map(|c| if c.is_control() { ' ' } else { c }).take(n).collect::<String>().trim().to_string()
    };
    job.title = short(&job.title, 120);
    job.note = short(&job.note, 40);
    job.progress = job.progress.filter(|p| p.is_finite()).map(|p| p.clamp(0.0, 1.0));
    if !super::cards::safe_link(&job.url) {
        job.url.clear();
    }
    (!job.title.is_empty()).then_some(News::Now(id_of(id)?, job))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_job() {
        let line = "job 620\t{\"title\":\"Downloading\\nPortal 2\",\"progress\":1.5,\"stop\":true,\"url\":\"http://x\"}";
        let Some(News::Now(id, j)) = parse(line) else { panic!() };
        assert_eq!(id, "620");
        // Tidied: one line, no more than full, and only https links.
        assert_eq!(j, Job { title: "Downloading Portal 2".into(), progress: Some(1.0), stop: true, ..Default::default() });
        assert_eq!(parse("job-end 620"), Some(News::End("620".into())));
        assert_eq!(parse("job-end "), None);
        assert_eq!(parse("job 1\t{\"title\":\" \"}"), None);
        assert_eq!(parse("job 1\t{}"), None);
        assert_eq!(parse("job 1 {\"title\":\"A\"}"), None);
        assert_eq!(parse("jobs"), None);
    }
}
