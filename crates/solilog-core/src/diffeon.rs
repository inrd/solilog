//! The bridge to diffeon, the reviewer that presents a changeset in the
//! browser as a guided tour and returns the user's review as JSON.
//!
//! The link points one way: Solilog knows about diffeon (optionally), never
//! the other way round, and each works without the other. The only contract
//! is diffeon's versioned JSON: the notes document an agent writes (its
//! tour, stored with a receipt: [`Receipt::tour`](crate::Receipt)) and the
//! review document `diffeon wait --json` prints ([`DiffeonReview`]). Solilog
//! stores and passes them along; it reads no more of them than it shows.
//!
//! - A tour is shown as plain text in the issue ([`tour_outline`]), whether
//!   or not diffeon is installed.
//! - A receipt with a revision range can be reviewed again in diffeon
//!   ([`DiffeonSession`]), and the verdict applied to the issue
//!   ([`Db::apply_diffeon_review`]).
//! - An agent that ran a live review hands its review over with the
//!   receipt ([`Db::request_review_after`]): the user's verdict there is
//!   the verdict on the issue, so the work isn't approved twice.
//! - A tour opens with the issue it is for: its title, description and
//!   the decisions that apply ([`with_opening`], [`Db::issue_tour`]), in
//!   the notes document's own `title` and `description`, so diffeon shows
//!   them without knowing what an issue is.

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::decision::{Decision, DecisionOwner};
use crate::issue::Issue;
use crate::review::Verdict;

/// Environment variable naming the `diffeon` binary, when it isn't found on
/// its own.
pub const DIFFEON_ENV: &str = "SOLILOG_DIFFEON";

/// `diffeon wait`'s exit code when the review was closed without one.
const CLOSED_WITHOUT_REVIEW: i32 = 4;

/// The user's verdict in diffeon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffeonVerdict {
    Approve,
    ChangesRequested,
    None,
}

/// Lines of a file, 1-based and inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

/// A comment on lines of the changeset.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiffeonComment {
    pub file: String,
    /// `before` or `after`.
    #[serde(default)]
    pub side: Option<String>,
    pub lines: LineRange,
    pub body: String,
    /// The id of the tour note the comment answers.
    #[serde(default)]
    pub note: Option<String>,
    /// Its lines changed after it was written.
    #[serde(default)]
    pub outdated: bool,
}

/// What `diffeon wait --json` prints (format version 1; later versions
/// only add fields). Only the fields Solilog uses are read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiffeonReview {
    pub version: u32,
    pub verdict: DiffeonVerdict,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub comments: Vec<DiffeonComment>,
    /// `commit` when the user pressed "Commit & close".
    #[serde(default)]
    pub action: Option<String>,
}

impl DiffeonReview {
    /// Reads a review document.
    pub fn parse(json: &str) -> Result<Self> {
        let review: Self = serde_json::from_str(json).context("not a diffeon review document")?;
        anyhow::ensure!(
            review.version >= 1,
            "not a diffeon review document (version {})",
            review.version
        );
        Ok(review)
    }

    /// The verdict on the issue: none when the user gave none.
    pub fn verdict(&self) -> Option<Verdict> {
        match self.verdict {
            DiffeonVerdict::Approve => Some(Verdict::Approved),
            DiffeonVerdict::ChangesRequested => Some(Verdict::ChangesRequested),
            DiffeonVerdict::None => None,
        }
    }

    /// Whether there is anything to keep besides the verdict.
    pub fn has_text(&self) -> bool {
        !self.summary.trim().is_empty() || !self.comments.is_empty()
    }

    /// The review as a note: what happened, the summary, then each comment
    /// after where it is (`src/a.rs:4-6`).
    pub fn note_text(&self) -> String {
        let mut text = String::from(match self.verdict {
            DiffeonVerdict::Approve => "Approved in diffeon.",
            DiffeonVerdict::ChangesRequested => "Changes requested in diffeon.",
            DiffeonVerdict::None => "Comments from diffeon.",
        });
        let summary = self.summary.trim();
        if !summary.is_empty() {
            text.push_str("\n\n");
            text.push_str(summary);
        }
        if !self.comments.is_empty() {
            text.push('\n');
        }
        for comment in &self.comments {
            let LineRange { start, end } = comment.lines;
            let lines = if start == end {
                format!("{start}")
            } else {
                format!("{start}-{end}")
            };
            let mut place = format!("{}:{lines}", comment.file);
            if comment.side.as_deref() == Some("before") {
                place.push_str(" (before)");
            }
            if let Some(note) = &comment.note {
                place.push_str(&format!(" (on note {note})"));
            }
            if comment.outdated {
                place.push_str(" (outdated)");
            }
            text.push_str(&format!("\n- {place}:"));
            for line in comment.body.trim().lines() {
                text.push_str("\n  ");
                text.push_str(line);
            }
        }
        text
    }
}

/// Checks that `tour` is a diffeon notes document (an object with a
/// `version`); the rest is diffeon's to read.
pub fn check_tour(tour: &Value) -> Result<()> {
    let version = tour
        .as_object()
        .context("a tour must be a diffeon notes document (a JSON object)")?
        .get("version")
        .and_then(Value::as_u64);
    anyhow::ensure!(
        version.is_some_and(|v| v >= 1),
        "a tour must be a diffeon notes document (with \"version\": 1)"
    );
    Ok(())
}

/// A tour as plain text: its title, description and stops in reading order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TourOutline {
    pub title: Option<String>,
    pub description: Option<String>,
    pub stops: Vec<TourStop>,
}

/// One stop of a tour: where it is, and its note (none for a change shown
/// without one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TourStop {
    /// `src/a.rs:4-6`, `src/a.rs:4 (before)`, or `src/a.rs op-3`.
    pub anchor: String,
    pub title: Option<String>,
    pub body: Option<String>,
}

/// The tour of a notes document, for reading without diffeon: the notes in
/// the tour's order, then those left out of it. Anything it doesn't
/// understand is skipped.
pub fn tour_outline(tour: &Value) -> TourOutline {
    // In the issue, its own opening would only repeat it.
    let tour = &without_opening(tour);
    let text = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let notes: Vec<&Value> = tour
        .get("notes")
        .and_then(Value::as_array)
        .map(|n| n.iter().filter(|n| n.is_object()).collect())
        .unwrap_or_default();
    let note_stop = |note: &Value| {
        let file = text(note, "file").unwrap_or_else(|| "?".into());
        let mut anchor = match note.get("lines") {
            Some(lines) => {
                let n = |k| lines.get(k).and_then(Value::as_u64);
                match (n("start"), n("end")) {
                    (Some(s), Some(e)) if s != e => format!("{file}:{s}-{e}"),
                    (Some(s), _) => format!("{file}:{s}"),
                    _ => file,
                }
            }
            None => match text(note, "op") {
                Some(op) => format!("{file} {op}"),
                None => file,
            },
        };
        if text(note, "side").as_deref() == Some("before") {
            anchor.push_str(" (before)");
        }
        TourStop {
            anchor,
            title: text(note, "title"),
            body: text(note, "body"),
        }
    };

    let mut stops = Vec::new();
    let mut shown = vec![false; notes.len()];
    for item in tour
        .get("tour")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(id) = item.as_str() {
            let found = notes
                .iter()
                .position(|n| n.get("id").and_then(Value::as_str) == Some(id));
            if let Some(ix) = found.filter(|&ix| !shown[ix]) {
                shown[ix] = true;
                stops.push(note_stop(notes[ix]));
            }
        } else if let (Some(file), Some(op)) = (text(item, "file"), text(item, "op")) {
            stops.push(TourStop {
                anchor: format!("{file} {op}"),
                title: None,
                body: None,
            });
        }
    }
    for (note, shown) in notes.iter().zip(shown) {
        if !shown {
            stops.push(note_stop(note));
        }
    }
    TourOutline {
        title: text(tour, "title"),
        description: text(tour, "description"),
        stops,
    }
}

/// The field of a notes document where [`with_opening`] keeps the opening
/// it wrote, so that it can take it out again. diffeon ignores fields it
/// doesn't know.
const OPENING_FIELD: &str = "solilog_opening";

/// Heading of the agent's own description, after the opening.
const CHANGE_HEADING: &str = "## The change";

/// diffeon's limits on a notes document's title and description, in
/// characters (UTF-16 units there; a margin covers the difference).
const TITLE_LIMIT: usize = 200;
const DESCRIPTION_LIMIT: usize = 60 * 1024;

/// A notes document (or a new one, without `tour`) that opens with the
/// issue: its id and title, its description, and the decisions that apply
/// to it, before the agent's own description. Without a title of its own,
/// the tour takes the issue's. Writing it again replaces the earlier
/// opening rather than adding another.
pub fn with_opening(tour: Option<&Value>, issue: &Issue, decisions: &[Decision]) -> Value {
    let mut tour = tour.map(without_opening).unwrap_or_else(|| {
        let mut new = serde_json::Map::new();
        new.insert("version".into(), 1.into());
        Value::Object(new)
    });
    let Some(doc) = tour.as_object_mut() else {
        return tour;
    };

    let mut opening = format!("## {} · {}", issue.id, issue.title.trim());
    let description = issue.description.trim();
    if !description.is_empty() {
        opening.push_str("\n\n");
        opening.push_str(description);
    }
    if !decisions.is_empty() {
        opening.push_str("\n\n**Decisions**\n");
        for decision in decisions {
            let text = decision
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            opening.push_str(&format!("\n- {text}"));
            if !matches!(decision.owner, DecisionOwner::Issue { .. }) {
                opening.push_str(&format!(" *({})*", decision.owner));
            }
        }
    }
    let own = doc
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_owned);
    // The agent's description is kept whole; the issue's is cut short
    // when both don't fit.
    let room = DESCRIPTION_LIMIT.saturating_sub(
        own.as_ref()
            .map_or(0, |d| d.chars().count() + CHANGE_HEADING.len() + 4),
    );
    if opening.chars().count() > room {
        opening = opening
            .chars()
            .take(room.saturating_sub(1))
            .collect::<String>();
        opening.push('…');
    }
    let full = match own {
        Some(own) => format!("{opening}\n\n{CHANGE_HEADING}\n\n{own}"),
        None => opening.clone(),
    };
    doc.insert("description".into(), full.into());
    doc.insert(OPENING_FIELD.into(), opening.into());

    let has_title = doc
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|t| !t.trim().is_empty());
    if !has_title {
        let title = format!("{} · {}", issue.id, issue.title.trim());
        doc.insert(
            "title".into(),
            title.chars().take(TITLE_LIMIT).collect::<String>().into(),
        );
    }
    tour
}

/// A notes document as the agent wrote it: [`with_opening`]'s opening
/// taken out of its description (the title it may have added stays).
pub fn without_opening(tour: &Value) -> Value {
    let mut tour = tour.clone();
    let Some(doc) = tour.as_object_mut() else {
        return tour;
    };
    let Some(Value::String(opening)) = doc.remove(OPENING_FIELD) else {
        return tour;
    };
    if let Some(rest) = doc
        .get("description")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix(opening.as_str()))
    {
        let rest = rest.trim_start();
        let rest = rest.strip_prefix(CHANGE_HEADING).unwrap_or(rest).trim();
        if rest.is_empty() {
            doc.remove("description");
        } else {
            doc.insert("description".into(), rest.to_owned().into());
        }
    }
    tour
}

/// Checks a revision range for diffeon (`main..feature`, `3f2a9c1`): one
/// word, not an option.
pub fn normalize_range(range: &str) -> Result<String> {
    let range = range.trim();
    anyhow::ensure!(!range.is_empty(), "a revision range cannot be empty");
    anyhow::ensure!(
        !range.starts_with('-') && !range.chars().any(|c| c.is_whitespace() || c.is_control()),
        "invalid revision range {range:?}"
    );
    Ok(range.to_owned())
}

/// Where the `diffeon` binary is: `$SOLILOG_DIFFEON`, else on the `PATH`,
/// else where installers put it (`~/.local/bin`, Homebrew's,
/// `/usr/local/bin`), which an app started from the Finder doesn't have on
/// its `PATH`. `None` when it isn't installed.
pub fn find_diffeon() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(DIFFEON_ENV).filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let name = if cfg!(windows) {
        "diffeon.exe"
    } else {
        "diffeon"
    };
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let known = [
        dirs::home_dir().map(|h| h.join(".local/bin")),
        Some(PathBuf::from("/opt/homebrew/bin")),
        Some(PathBuf::from("/usr/local/bin")),
    ];
    path_dirs
        .into_iter()
        .chain(known.into_iter().flatten())
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// The error when diffeon isn't installed.
pub fn diffeon_missing() -> anyhow::Error {
    anyhow::anyhow!(
        "diffeon isn't installed (not on the PATH, nor in ${DIFFEON_ENV}): \
         nothing was opened"
    )
}

/// A diffeon review running in the background: its server, showing a
/// revision range with a tour. Stopped when dropped.
pub struct DiffeonSession {
    diffeon: PathBuf,
    repo: PathBuf,
    /// The review page.
    pub url: String,
    /// diffeon's session id.
    pub session: String,
    server: Child,
    notes_file: Option<PathBuf>,
}

impl DiffeonSession {
    /// Starts diffeon on `range` in the repository at `repo`, with `tour`
    /// as its notes, and opens the review in the browser.
    pub fn start(diffeon: &Path, repo: &Path, range: &str, tour: Option<&Value>) -> Result<Self> {
        let range = normalize_range(range)?;
        anyhow::ensure!(
            repo.is_dir(),
            "the repository {} isn't on this machine",
            repo.display()
        );
        let notes_file = tour.map(write_notes_file).transpose()?;
        let mut command = Command::new(diffeon);
        command.arg(&range);
        if let Some(file) = &notes_file {
            command.arg("--notes").arg(file);
        }
        let spawned = command
            .current_dir(repo)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("running {}", diffeon.display()));
        let mut server = match spawned {
            Ok(server) => server,
            Err(err) => {
                if let Some(file) = &notes_file {
                    let _ = std::fs::remove_file(file);
                }
                return Err(err);
            }
        };
        // The session is built first, so that a failure below stops the
        // server and removes the notes file.
        let mut stdout = BufReader::new(server.stdout.take().context("no stdout")?);
        let mut stderr = server.stderr.take().context("no stderr")?;
        let mut session = Self {
            diffeon: diffeon.to_owned(),
            repo: repo.to_owned(),
            url: String::new(),
            session: String::new(),
            server,
            notes_file,
        };
        // It prints {"url", "session"} once listening, then serves.
        let mut line = String::new();
        stdout.read_line(&mut line)?;
        if line.trim().is_empty() {
            let mut err = String::new();
            let _ = stderr.read_to_string(&mut err);
            anyhow::bail!("diffeon didn't start: {}", last_lines(&err));
        }
        // Its logs go on: read them so that it never blocks on a full pipe.
        std::thread::spawn(move || std::io::copy(&mut stderr, &mut std::io::sink()));
        std::thread::spawn(move || std::io::copy(&mut stdout, &mut std::io::sink()));
        #[derive(Deserialize)]
        struct Started {
            url: String,
            session: String,
        }
        let output: Value = serde_json::from_str(line.trim())
            .with_context(|| format!("unexpected output from diffeon: {}", line.trim()))?;
        // A failure is {"error": {"code", "message"}}, e.g. a tour that
        // doesn't fit the range.
        if let Some(message) = output.pointer("/error/message").and_then(Value::as_str) {
            let message = match &session.notes_file {
                Some(file) => message.replace(&*file.to_string_lossy(), "the tour"),
                None => message.to_owned(),
            };
            anyhow::bail!("diffeon refused to open it: {message}");
        }
        let started: Started = serde_json::from_value(output)
            .with_context(|| format!("unexpected output from diffeon: {}", line.trim()))?;
        session.url = started.url;
        session.session = started.session;
        Ok(session)
    }

    /// Blocks until the user sends their review; `None` when they closed
    /// it without one.
    pub fn wait(&self) -> Result<Option<DiffeonReview>> {
        let out = Command::new(&self.diffeon)
            .args(["wait", "--session", &self.session, "--json"])
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("running {} wait", self.diffeon.display()))?;
        match out.status.code() {
            Some(0) => DiffeonReview::parse(&String::from_utf8_lossy(&out.stdout)).map(Some),
            Some(CLOSED_WITHOUT_REVIEW) => Ok(None),
            _ => anyhow::bail!(
                "diffeon wait failed: {}",
                last_lines(&String::from_utf8_lossy(&out.stderr))
            ),
        }
    }
}

impl Drop for DiffeonSession {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        if let Some(file) = &self.notes_file {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Writes a tour to a file of its own in the temporary directory, for
/// `--notes` (outside the repository, where it would show as a change).
fn write_notes_file(tour: &Value) -> Result<PathBuf> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "solilog-tour-{}-{}.json",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, serde_json::to_vec(tour)?)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// The end of a command's error output, on one line.
fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    match lines.len() {
        0 => "no error output".into(),
        n => lines[n.saturating_sub(3)..].join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_a_review_and_writes_it_as_a_note() {
        let review = DiffeonReview::parse(
            r#"{"version":1,"session":"s1","source":{"before":"a","after":"b"},
                "sentAt":"2026-12-13T10:00:00Z","verdict":"changes_requested",
                "summary":" Nearly. ","comments":[
                  {"file":"src/a.rs","side":"after","lines":{"start":4,"end":6},
                   "body":"Why?\nIt was fine.","note":"policy","op":"op-2"},
                  {"file":"src/b.rs","side":"before","lines":{"start":9,"end":9},
                   "body":"Keep this.","outdated":true}]}"#,
        )
        .unwrap();
        assert_eq!(review.verdict(), Some(Verdict::ChangesRequested));
        assert!(review.has_text());
        assert_eq!(
            review.note_text(),
            "Changes requested in diffeon.\n\nNearly.\n\
             \n- src/a.rs:4-6 (on note policy):\n  Why?\n  It was fine.\
             \n- src/b.rs:9 (before) (outdated):\n  Keep this."
        );

        let commit = DiffeonReview::parse(
            r#"{"version":1,"verdict":"approve","summary":"","comments":[],"action":"commit"}"#,
        )
        .unwrap();
        assert_eq!(commit.verdict(), Some(Verdict::Approved));
        assert!(!commit.has_text());
        assert_eq!(commit.note_text(), "Approved in diffeon.");

        assert!(DiffeonReview::parse(r#"{"verdict":"approve"}"#).is_err());
        assert!(DiffeonReview::parse(r#"{"version":1,"verdict":"maybe"}"#).is_err());
        assert!(DiffeonReview::parse("[]").is_err());
    }

    #[test]
    fn outlines_a_tour_in_reading_order() {
        let tour = json!({
            "version": 1,
            "title": "Extract the retry policy",
            "description": "Moves the loop.\n\nUploads retry too.",
            "notes": [
                {"id": "moved", "file": "src/fetch.ts", "op": "op-4", "body": "The old loop."},
                {"id": "policy", "file": "src/retry.ts", "lines": {"start": 1, "end": 40},
                 "title": "The new policy", "body": "Same backoff."},
                {"file": "src/old.ts", "side": "before", "lines": {"start": 3, "end": 3},
                 "body": "Gone."}
            ],
            "tour": ["policy", "moved", {"file": "src/upload.ts", "op": "op-2"}, "nope", 7]
        });
        check_tour(&tour).unwrap();
        let outline = tour_outline(&tour);
        assert_eq!(outline.title.as_deref(), Some("Extract the retry policy"));
        assert_eq!(
            outline.description.as_deref(),
            Some("Moves the loop.\n\nUploads retry too.")
        );
        let anchors: Vec<_> = outline.stops.iter().map(|s| s.anchor.as_str()).collect();
        assert_eq!(
            anchors,
            [
                "src/retry.ts:1-40",
                "src/fetch.ts op-4",
                "src/upload.ts op-2",
                "src/old.ts:3 (before)"
            ]
        );
        assert_eq!(outline.stops[0].title.as_deref(), Some("The new policy"));
        assert_eq!(outline.stops[2].body, None);

        assert!(check_tour(&json!([])).is_err());
        assert!(check_tour(&json!({"notes": []})).is_err());
        assert_eq!(tour_outline(&json!({"version": 1})), TourOutline::default());
    }

    #[test]
    fn ranges_are_one_word() {
        assert_eq!(normalize_range(" main..HEAD ").unwrap(), "main..HEAD");
        assert!(normalize_range("").is_err());
        assert!(normalize_range("--output=x").is_err());
        assert!(normalize_range("a b").is_err());
    }
}
