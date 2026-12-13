//! Review handoff: an agent that has finished an issue hands it to the user
//! with a receipt ([`Db::request_review`]) and moves on; the user approves
//! it (done) or sends it back with a reason.
//!
//! The issue goes to the `in_review` status (open, but not ready: no agent
//! should pick it up meanwhile). The receipt and the user's answer are notes
//! (`note.rs`) of kinds `receipt` and `review`, in the issue's worklog with
//! everything else, so each attempt keeps its own receipt and the history
//! reads in order. Notes are never edited: a new attempt is a new receipt.
//!
//! Approving and sending back are separate from marking an issue reviewed
//! ("I saw these changes"), though when the user does either, the issue is
//! marked reviewed too.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Db;
use crate::decision::DecisionOwner;
use crate::diffeon::{DiffeonReview, check_tour, normalize_range, with_opening};
use crate::issue::{Issue, IssueChange, IssueId, Status};
use crate::note::{Note, NoteKind, normalize_note_text};
use crate::path_map::{mapped_path, normalize_mapped_path};

/// One check run before handing work off: a command or test, and whether it
/// passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What was run, as written by the agent (`cargo test --workspace`),
    /// possibly with a short result (`cargo test: 2 failures in parser`).
    pub command: String,
    pub passed: bool,
}

/// What a `receipt` note holds besides its summary: the checks run and
/// what changed. Every list may be empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Receipt {
    pub checks: Vec<Check>,
    /// Commits (hashes or other references), as given.
    pub commits: Vec<String>,
    /// Files changed (paths), as given.
    pub files: Vec<String>,
    /// The change's tour: the diffeon notes document the agent presented
    /// it with (`diffeon.rs`), kept as given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tour: Option<Value>,
    /// The revision range the change is in (`main..feature`), to review it
    /// again in diffeon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    /// The repository the range is in, stored like a mapped path (`~/…`
    /// under the home directory).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

impl Receipt {
    /// `true` when every check passed (or there is none).
    pub fn all_passed(&self) -> bool {
        self.checks.iter().all(|c| c.passed)
    }

    /// The repository on this machine, when the receipt has one.
    pub fn repo_path(&self) -> Option<PathBuf> {
        self.repo.clone().map(|repo| mapped_path(repo).absolute)
    }

    /// Whether the change can be reviewed again in diffeon: the receipt
    /// says where it is (a revision range in a repository).
    pub fn has_range(&self) -> bool {
        self.range.is_some() && self.repo.is_some()
    }
}

/// The user's answer to a receipt, or to an issue a non-user filed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The work is accepted: the issue is done.
    Approved,
    /// The work goes back to `todo`, with the reason in the note.
    ChangesRequested,
    /// An issue awaiting triage is declined: it is cancelled, with the
    /// reason (optional) in the note.
    Declined,
}

/// The result of a review step: the issue as it now is, and the note the
/// step added to its worklog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Handoff {
    pub issue: Issue,
    pub note: Note,
    /// With a receipt handed over with the user's review
    /// ([`Db::request_review_after`]): the note that review added (the
    /// verdict, or the comments when there was none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Note>,
}

/// The latest receipt in a worklog (oldest first, as
/// [`Db::issue_notes`] lists it).
pub fn latest_receipt(notes: &[Note]) -> Option<(&Note, &Receipt)> {
    notes.iter().rev().find_map(|note| match &note.kind {
        NoteKind::Receipt(receipt) => Some((note, receipt)),
        _ => None,
    })
}

/// Trims every entry of a receipt and checks none is empty.
fn normalize_receipt(receipt: &Receipt) -> Result<Receipt> {
    let clean = |what: &str, s: &str| -> Result<String> {
        let s = s.trim();
        anyhow::ensure!(!s.is_empty(), "a receipt's {what} cannot be empty");
        Ok(s.to_owned())
    };
    Ok(Receipt {
        checks: receipt
            .checks
            .iter()
            .map(|c| {
                Ok(Check {
                    command: clean("check", &c.command)?,
                    passed: c.passed,
                })
            })
            .collect::<Result<_>>()?,
        commits: receipt
            .commits
            .iter()
            .map(|c| clean("commit", c))
            .collect::<Result<_>>()?,
        files: receipt
            .files
            .iter()
            .map(|f| clean("file", f))
            .collect::<Result<_>>()?,
        tour: match &receipt.tour {
            Some(tour) => {
                check_tour(tour)?;
                Some(tour.clone())
            }
            None => None,
        },
        range: receipt.range.as_deref().map(normalize_range).transpose()?,
        repo: match receipt.repo.as_deref() {
            Some(repo) => Some(normalize_mapped_path(repo, dirs::home_dir().as_deref())?),
            None => {
                anyhow::ensure!(
                    receipt.range.is_none(),
                    "a receipt's revision range needs its repository"
                );
                None
            }
        },
    })
}

/// Where to review an issue's change again in diffeon: its latest
/// receipt's revision range and repository, and its tour opening with the
/// issue ([`Db::issue_tour`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffeonTarget {
    pub repo: PathBuf,
    pub range: String,
    pub tour: Value,
}

/// The status a verdict puts an issue in.
fn review_status(verdict: Verdict) -> Status {
    match verdict {
        Verdict::Approved => Status::Done,
        Verdict::ChangesRequested => Status::Todo,
        Verdict::Declined => Status::Cancelled,
    }
}

impl Db {
    /// Hands an open issue to the user for review: adds a receipt note
    /// (`summary` is its text) and sets the status to `in_review`. Handing
    /// off again (after being sent back, or to add to the receipt) adds a
    /// new receipt; earlier ones stay. Without handoff review
    /// (`ReviewSettings::handoff`), the issue is done at once instead.
    pub fn request_review(&self, id: IssueId, summary: &str, receipt: &Receipt) -> Result<Handoff> {
        self.request_review_after(id, summary, receipt, None)
    }

    /// [`Db::request_review`], with the user's review of the change in
    /// diffeon when the agent presented it there: that verdict is the
    /// issue's, so it isn't approved twice. Approved, the issue is done;
    /// changes requested, it goes back to `todo`; either way with the
    /// review as a review note ([`DiffeonReview::note_text`]). Without a
    /// verdict, it is handed off as usual, with the comments as a note.
    pub fn request_review_after(
        &self,
        id: IssueId,
        summary: &str,
        receipt: &Receipt,
        review: Option<&DiffeonReview>,
    ) -> Result<Handoff> {
        let summary = normalize_note_text(summary)
            .map_err(|_| anyhow::anyhow!("a receipt needs a summary"))?;
        let receipt = normalize_receipt(receipt)?;
        let tx = self.conn.unchecked_transaction()?;
        let issue = self.get_issue(id)?;
        anyhow::ensure!(!issue.archived, "{id} is archived");
        anyhow::ensure!(
            !issue.status.is_closed(),
            "{id} is {}: set it back to an open status first",
            issue.status
        );
        let note = self.insert_note(id, &summary, &NoteKind::Receipt(receipt))?;
        let review_note = match review.and_then(|r| r.verdict().map(|v| (r, v))) {
            Some((review, verdict)) => {
                let status = review_status(verdict);
                Some(self.record_verdict(id, &review.note_text(), verdict, status)?)
            }
            None => {
                let status = if self.review_settings()?.handoff {
                    Status::InReview
                } else {
                    Status::Done
                };
                self.apply_change(id, &IssueChange::SetStatus(status))?;
                review
                    .filter(|r| r.has_text())
                    .map(|r| self.insert_note(id, &r.note_text(), &NoteKind::Note))
                    .transpose()?
            }
        };
        tx.commit()?;
        Ok(Handoff {
            issue: self.get_issue(id)?,
            note: self.get_note(note)?,
            review: review_note.map(|n| self.get_note(n)).transpose()?,
        })
    }

    /// Applies the user's review of an issue in review, made in diffeon
    /// (`diffeon.rs`): approved, the issue is done; changes requested, it
    /// goes back to `todo`; either way with the review as a review note
    /// ([`DiffeonReview::note_text`]). Without a verdict, the issue stays
    /// in review and the comments are added as a note; `None` when there
    /// was nothing to add. When the user does it, the issue is also marked
    /// reviewed, as with [`Db::approve_issues`].
    pub fn apply_diffeon_review(
        &self,
        id: IssueId,
        review: &DiffeonReview,
    ) -> Result<Option<Handoff>> {
        let tx = self.conn.unchecked_transaction()?;
        let issue = self.get_issue(id)?;
        anyhow::ensure!(
            issue.status == Status::InReview,
            "{id} isn't in review any more (it is {}): the review wasn't recorded",
            issue.status
        );
        let note = match review.verdict() {
            Some(verdict) => {
                self.record_verdict(id, &review.note_text(), verdict, review_status(verdict))?
            }
            None if review.has_text() => {
                self.insert_note(id, &review.note_text(), &NoteKind::Note)?
            }
            None => return Ok(None),
        };
        if self.actor.is_user() {
            self.set_reviewed(id)?;
        }
        tx.commit()?;
        Ok(Some(Handoff {
            issue: self.get_issue(id)?,
            note: self.get_note(note)?,
            review: None,
        }))
    }

    /// What to open in diffeon to review an issue in review again: its
    /// latest receipt's range, in its repository, with its tour. Fails
    /// when the issue isn't in review or the receipt has no range.
    pub fn diffeon_target(&self, id: IssueId) -> Result<DiffeonTarget> {
        let issue = self.get_issue(id)?;
        anyhow::ensure!(
            issue.status == Status::InReview,
            "{id} isn't in review (it is {})",
            issue.status
        );
        let notes = self.issue_notes(id)?;
        let (_, receipt) = latest_receipt(&notes)
            .ok_or_else(|| anyhow::anyhow!("{id} has no receipt to review"))?;
        let (Some(range), Some(repo)) = (&receipt.range, receipt.repo_path()) else {
            anyhow::bail!(
                "{id}'s receipt has no revision range: there is nothing to open in diffeon"
            );
        };
        Ok(DiffeonTarget {
            repo,
            range: range.clone(),
            tour: self.issue_tour(id, receipt.tour.as_ref())?,
        })
    }

    /// A diffeon notes document for an issue's change: `tour` (or a new
    /// one) opening with the issue's title, description and the decisions
    /// that apply to it ([`with_opening`]), as they are now.
    pub fn issue_tour(&self, id: IssueId, tour: Option<&Value>) -> Result<Value> {
        if let Some(tour) = tour {
            check_tour(tour)?;
        }
        let issue = self.get_issue(id)?;
        let decisions = self.inherited_decisions(&DecisionOwner::Issue { id })?;
        Ok(with_opening(tour, &issue, &decisions))
    }

    /// Adds a review note and sets the status that goes with it. Call
    /// inside a transaction.
    fn record_verdict(
        &self,
        id: IssueId,
        text: &str,
        verdict: Verdict,
        status: Status,
    ) -> Result<crate::NoteId> {
        let note = self.insert_note(id, text, &NoteKind::Review { verdict })?;
        self.apply_change(id, &IssueChange::SetStatus(status))?;
        Ok(note)
    }

    /// Approves issues in review, all or nothing: adds a review note
    /// (`reason` may be empty) and sets them done. When the user does it,
    /// the issues are also marked reviewed. Returns them in the order given.
    pub fn approve_issues(&self, ids: &[IssueId], reason: &str) -> Result<Vec<Handoff>> {
        let reason = crate::issue::normalize_description(reason);
        self.answer_reviews(ids, &reason, Verdict::Approved, Status::Done)
    }

    /// Sends issues in review back to `todo`, all or nothing, with the
    /// reason (required) in a review note. When the user does it, the
    /// issues are also marked reviewed. Returns them in the order given.
    pub fn send_back_issues(&self, ids: &[IssueId], reason: &str) -> Result<Vec<Handoff>> {
        let reason = normalize_note_text(reason)
            .map_err(|_| anyhow::anyhow!("sending work back needs a reason"))?;
        self.answer_reviews(ids, &reason, Verdict::ChangesRequested, Status::Todo)
    }

    /// Declines issues awaiting triage ([`Issue::awaiting_triage`]: filed
    /// by an agent, never accepted), all or nothing: adds a review note
    /// (`reason` may be empty) and cancels them. They are kept (not
    /// archived), so a search of closed issues still finds them and the
    /// same issue isn't filed again. When the user does it, the issues are
    /// also marked reviewed. Returns them in the order given.
    ///
    /// Accepting one is marking it reviewed ([`Db::mark_issues_reviewed`]).
    pub fn decline_issues(&self, ids: &[IssueId], reason: &str) -> Result<Vec<Handoff>> {
        let reason = crate::issue::normalize_description(reason);
        self.answer_reviews(ids, &reason, Verdict::Declined, Status::Cancelled)
    }

    fn answer_reviews(
        &self,
        ids: &[IssueId],
        reason: &str,
        verdict: Verdict,
        status: Status,
    ) -> Result<Vec<Handoff>> {
        let tx = self.conn.unchecked_transaction()?;
        let mut notes = Vec::with_capacity(ids.len());
        // Last first, so that the first one ends up on top of its new
        // status (as `update_issues` does).
        for &id in ids.iter().rev() {
            let issue = self.get_issue(id)?;
            if verdict == Verdict::Declined {
                anyhow::ensure!(
                    issue.awaiting_triage,
                    "{id} isn't awaiting triage (only open issues an agent filed \
                     and the user never reviewed are)"
                );
            } else {
                anyhow::ensure!(
                    issue.status == Status::InReview,
                    "{id} isn't in review (it is {})",
                    issue.status
                );
            }
            notes.push(self.record_verdict(id, reason, verdict, status)?);
            if self.actor.is_user() {
                self.set_reviewed(id)?;
            }
        }
        tx.commit()?;
        notes.reverse();
        ids.iter()
            .zip(notes)
            .map(|(&id, note)| {
                Ok(Handoff {
                    issue: self.get_issue(id)?,
                    note: self.get_note(note)?,
                    review: None,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diffeon::DiffeonReview;
    use crate::{ActivityKind, Actor, IssueFilter, NewIssue};

    fn receipt() -> Receipt {
        Receipt {
            checks: vec![
                Check {
                    command: " cargo test ".into(),
                    passed: true,
                },
                Check {
                    command: "make screenshot".into(),
                    passed: false,
                },
            ],
            commits: vec!["ee459b7".into()],
            files: vec!["src/note.rs".into()],
            ..Default::default()
        }
    }

    #[test]
    fn hand_off_send_back_and_approve() {
        let mut db = Db::open_in_memory().unwrap();
        let issue = db.create_issue(&NewIssue::new("x")).unwrap();
        let agent = Actor::parse("claude:x").unwrap();
        db.set_actor(agent.clone());
        db.set_status(issue.id, Status::InProgress).unwrap();

        let first = db
            .request_review(issue.id, "Added it.\n", &receipt())
            .unwrap();
        assert_eq!(first.issue.status, Status::InReview);
        assert!(first.issue.unreviewed);
        assert_eq!(first.note.text, "Added it.");
        assert_eq!(first.note.author, agent);
        let NoteKind::Receipt(stored) = &first.note.kind else {
            panic!("not a receipt: {:?}", first.note.kind);
        };
        assert_eq!(stored.checks[0].command, "cargo test");
        assert!(!stored.all_passed());
        let json = serde_json::to_value(&first.note).unwrap();
        assert_eq!(json["kind"], "receipt");
        assert_eq!(json["checks"][1]["passed"], false);
        assert_eq!(json["commits"][0], "ee459b7");

        // In review: open, not ready, and issues depending on it still wait.
        let ready = IssueFilter {
            ready: true,
            ..Default::default()
        };
        assert!(db.list_issues(&ready).unwrap().is_empty());

        // Only the user's answers mark it reviewed.
        db.set_actor(Actor::user());
        assert!(db.send_back_issues(&[issue.id], " ").is_err());
        let back = db
            .send_back_issues(&[issue.id], "The test is missing.")
            .unwrap();
        assert_eq!(back[0].issue.status, Status::Todo);
        assert!(!back[0].issue.unreviewed);
        assert_eq!(
            back[0].note.kind,
            NoteKind::Review {
                verdict: Verdict::ChangesRequested
            }
        );
        // Not in review any more.
        assert!(db.approve_issues(&[issue.id], "").is_err());

        db.set_actor(agent);
        let second = db
            .request_review(issue.id, "Added the test.", &Receipt::default())
            .unwrap();
        db.set_actor(Actor::user());
        let done = db.approve_issues(&[issue.id], "").unwrap();
        assert_eq!(done[0].issue.status, Status::Done);
        assert!(!done[0].issue.unreviewed);
        assert_eq!(done[0].note.text, "");

        // Every attempt keeps its receipt; the latest is the second.
        let notes = db.issue_notes(issue.id).unwrap();
        assert_eq!(notes.len(), 4);
        let (latest, _) = latest_receipt(&notes).unwrap();
        assert_eq!(latest.id, second.note.id);

        let kinds: Vec<_> = db
            .issue_activities(issue.id)
            .unwrap()
            .into_iter()
            .map(|a| a.kind)
            .filter(|k| *k != ActivityKind::StatusChanged)
            .collect();
        assert_eq!(
            &kinds[..4],
            [
                ActivityKind::Approved,
                ActivityKind::ReviewRequested,
                ActivityKind::SentBack,
                ActivityKind::ReviewRequested,
            ]
        );

        // Closed issues can't be handed off.
        assert!(
            db.request_review(issue.id, "again", &Receipt::default())
                .is_err()
        );
    }

    #[test]
    fn issues_agents_file_await_triage() {
        let mut db = Db::open_in_memory().unwrap();
        let ready = IssueFilter {
            ready: true,
            ..Default::default()
        };
        let triage = IssueFilter {
            awaiting_triage: true,
            ..Default::default()
        };
        let ids = |filter: &IssueFilter, db: &Db| -> Vec<IssueId> {
            db.list_issues(filter)
                .unwrap()
                .into_iter()
                .map(|i| i.id)
                .collect()
        };
        let mine = db.create_issue(&NewIssue::new("mine")).unwrap();
        assert!(!mine.awaiting_triage);

        db.set_actor(Actor::parse("claude:x").unwrap());
        let filed = db.create_issue(&NewIssue::new("filed")).unwrap();
        let other = db.create_issue(&NewIssue::new("other")).unwrap();
        let unnamed = {
            db.set_actor(Actor::cli());
            db.create_issue(&NewIssue::new("unnamed")).unwrap()
        };
        assert!(filed.awaiting_triage && unnamed.awaiting_triage);
        // An agent's write on the user's issue doesn't put it in triage.
        db.add_note(mine.id, "looked at it").unwrap();
        let mine = db.get_issue(mine.id).unwrap();
        assert!(mine.unreviewed && !mine.awaiting_triage);
        assert_eq!(ids(&ready, &db), [mine.id]);
        assert_eq!(ids(&triage, &db), [unnamed.id, other.id, filed.id]);

        // Accepting is marking reviewed: it stays out of triage after
        // later agent writes.
        db.set_actor(Actor::user());
        db.mark_issue_reviewed(filed.id).unwrap();
        db.set_actor(Actor::parse("claude:x").unwrap());
        db.add_note(filed.id, "started").unwrap();
        db.set_actor(Actor::user());
        let filed = db.get_issue(filed.id).unwrap();
        assert!(filed.unreviewed && !filed.awaiting_triage);
        assert!(filed.is_ready());

        // Declining: all or nothing, only issues awaiting triage.
        assert!(db.decline_issues(&[other.id, filed.id], "").is_err());
        assert!(db.decline_issues(&[other.id, mine.id], "").is_err());
        assert!(db.get_issue(other.id).unwrap().awaiting_triage);
        let declined = db
            .decline_issues(&[other.id, unnamed.id], "Not a bug.\n")
            .unwrap();
        assert_eq!(declined[0].issue.id, other.id);
        for handoff in &declined {
            assert_eq!(handoff.issue.status, Status::Cancelled);
            assert!(!handoff.issue.awaiting_triage && !handoff.issue.unreviewed);
            assert!(!handoff.issue.archived);
            assert_eq!(handoff.note.text, "Not a bug.");
            assert_eq!(
                handoff.note.kind,
                NoteKind::Review {
                    verdict: Verdict::Declined
                }
            );
        }
        assert_eq!(
            serde_json::to_value(&declined[0].note).unwrap()["verdict"],
            "declined"
        );
        assert_eq!(
            db.issue_activities(other.id).unwrap()[1].kind,
            ActivityKind::Declined
        );
        assert!(ids(&triage, &db).is_empty());
        // Declined, it can't be declined again.
        assert!(db.decline_issues(&[other.id], "").is_err());
    }

    #[test]
    fn receipts_are_checked() {
        let db = Db::open_in_memory().unwrap();
        let id = db.create_issue(&NewIssue::new("x")).unwrap().id;
        assert!(db.request_review(id, "  ", &Receipt::default()).is_err());
        let mut bad = receipt();
        bad.files.push(" ".into());
        assert!(db.request_review(id, "s", &bad).is_err());
        assert!(
            db.request_review(IssueId(99), "s", &Receipt::default())
                .is_err()
        );
        db.set_archived(id, true).unwrap();
        assert!(db.request_review(id, "s", &Receipt::default()).is_err());
        // Nothing was written.
        assert!(db.issue_notes(id).unwrap().is_empty());
    }

    #[test]
    fn answers_are_all_or_nothing_and_keep_the_order_given() {
        let db = Db::open_in_memory().unwrap();
        let a = db.create_issue(&NewIssue::new("a")).unwrap().id;
        let b = db.create_issue(&NewIssue::new("b")).unwrap().id;
        let c = db.create_issue(&NewIssue::new("c")).unwrap().id;
        for id in [a, b] {
            db.request_review(id, "done", &Receipt::default()).unwrap();
        }
        assert!(db.approve_issues(&[a, c], "").is_err());
        assert_eq!(db.get_issue(a).unwrap().status, Status::InReview);

        let done = db.approve_issues(&[b, a], "Looks good.").unwrap();
        assert_eq!(done[0].issue.id, b);
        assert_eq!(done[1].issue.id, a);
        assert_eq!(done[0].note.issue_id, b);
        assert_eq!(done[1].note.text, "Looks good.");
        let listed: Vec<_> = db
            .list_issues(&IssueFilter {
                statuses: vec![Status::Done],
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(listed, [b, a]);
    }

    fn diffeon_review(json: &str) -> DiffeonReview {
        DiffeonReview::parse(json).unwrap()
    }

    #[test]
    fn a_receipt_keeps_its_tour_and_range() {
        let mut db = Db::open_in_memory().unwrap();
        let issue = db.create_issue(&NewIssue::new("x")).unwrap();
        db.set_actor(Actor::parse("claude:x").unwrap());
        let repo = std::env::temp_dir();
        let tour = serde_json::json!({"version": 1, "title": "T", "notes": []});
        let with_tour = Receipt {
            tour: Some(tour.clone()),
            range: Some(" abc..def ".into()),
            repo: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let handoff = db.request_review(issue.id, "Done.", &with_tour).unwrap();
        let NoteKind::Receipt(stored) = &handoff.note.kind else {
            panic!("not a receipt");
        };
        assert_eq!(stored.tour.as_ref(), Some(&tour));
        assert_eq!(stored.range.as_deref(), Some("abc..def"));
        assert!(stored.has_range());
        let target = db.diffeon_target(issue.id).unwrap();
        assert_eq!(target.range, "abc..def");
        assert_eq!(target.tour["title"], "T");
        assert!(
            target.tour["description"]
                .as_str()
                .unwrap()
                .starts_with(&format!("## {} · x", issue.id))
        );
        assert_eq!(
            stored.repo_path().unwrap().canonicalize().unwrap(),
            repo.canonicalize().unwrap()
        );
        assert!(handoff.review.is_none());
        // Read back from the database, and in JSON.
        let notes = db.issue_notes(issue.id).unwrap();
        assert_eq!(latest_receipt(&notes).unwrap().1, stored);
        let json = serde_json::to_value(&handoff).unwrap();
        assert_eq!(json["note"]["tour"]["title"], "T");
        assert!(json.get("review").is_none());
        // Without them, the JSON is as before.
        let plain = serde_json::to_value(Receipt::default()).unwrap();
        assert_eq!(
            plain,
            serde_json::json!({"checks": [], "commits": [], "files": []})
        );

        // The latest receipt counts: without a range, nothing to open.
        db.request_review(issue.id, "Again.", &Receipt::default())
            .unwrap();
        assert!(db.diffeon_target(issue.id).is_err());

        // Refused: a tour that isn't a notes document, a range without its
        // repository, an option as a range.
        let bad = |receipt: Receipt| db.request_review(issue.id, "Again.", &receipt).is_err();
        assert!(bad(Receipt {
            tour: Some(serde_json::json!([1])),
            ..Default::default()
        }));
        assert!(bad(Receipt {
            range: Some("a..b".into()),
            ..Default::default()
        }));
        assert!(bad(Receipt {
            range: Some("--exec=x".into()),
            repo: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        }));
    }

    #[test]
    fn a_live_diffeon_review_is_the_verdict() {
        let mut db = Db::open_in_memory().unwrap();
        db.set_actor(Actor::parse("claude:x").unwrap());
        let new = |db: &Db| db.create_issue(&NewIssue::new("x")).unwrap().id;

        // Commit & close: done at once, with one approval.
        let approved = new(&db);
        let handoff = db
            .request_review_after(
                approved,
                "Done.",
                &Receipt::default(),
                Some(&diffeon_review(
                    r#"{"version":1,"verdict":"approve","action":"commit"}"#,
                )),
            )
            .unwrap();
        assert_eq!(handoff.issue.status, Status::Done);
        assert!(matches!(handoff.note.kind, NoteKind::Receipt(_)));
        let review = handoff.review.unwrap();
        assert_eq!(
            review.kind,
            NoteKind::Review {
                verdict: Verdict::Approved
            }
        );
        assert_eq!(review.text, "Approved in diffeon.");

        // Changes requested: back to todo, the comments in the note.
        let sent_back = new(&db);
        let handoff = db
            .request_review_after(
                sent_back,
                "Done.",
                &Receipt::default(),
                Some(&diffeon_review(
                    r#"{"version":1,"verdict":"changes_requested","summary":"Rename it.",
                        "comments":[{"file":"a.rs","side":"after","lines":{"start":1,"end":1},"body":"Here."}]}"#,
                )),
            )
            .unwrap();
        assert_eq!(handoff.issue.status, Status::Todo);
        assert_eq!(
            handoff.review.unwrap().text,
            "Changes requested in diffeon.\n\nRename it.\n\n- a.rs:1:\n  Here."
        );

        // No verdict: handed off as usual, the comments kept.
        let none = new(&db);
        let handoff = db
            .request_review_after(
                none,
                "Done.",
                &Receipt::default(),
                Some(&diffeon_review(
                    r#"{"version":1,"verdict":"none","summary":"Fine."}"#,
                )),
            )
            .unwrap();
        assert_eq!(handoff.issue.status, Status::InReview);
        let comments = handoff.review.unwrap();
        assert_eq!(comments.kind, NoteKind::Note);
        assert_eq!(comments.text, "Comments from diffeon.\n\nFine.");
        let silent = new(&db);
        let handoff = db
            .request_review_after(
                silent,
                "Done.",
                &Receipt::default(),
                Some(&diffeon_review(r#"{"version":1,"verdict":"none"}"#)),
            )
            .unwrap();
        assert_eq!(handoff.issue.status, Status::InReview);
        assert!(handoff.review.is_none());
    }

    #[test]
    fn a_review_from_solilog_answers_the_issue() {
        let mut db = Db::open_in_memory().unwrap();
        db.set_actor(Actor::parse("claude:x").unwrap());
        let a = db.create_issue(&NewIssue::new("a")).unwrap().id;
        let b = db.create_issue(&NewIssue::new("b")).unwrap().id;
        for id in [a, b] {
            db.request_review(id, "Done.", &Receipt::default()).unwrap();
        }
        db.set_actor(Actor::user());
        let none = diffeon_review(r#"{"version":1,"verdict":"none"}"#);
        assert!(db.apply_diffeon_review(a, &none).unwrap().is_none());
        let comment = diffeon_review(r#"{"version":1,"verdict":"none","summary":"Hm."}"#);
        let noted = db.apply_diffeon_review(a, &comment).unwrap().unwrap();
        assert_eq!(noted.issue.status, Status::InReview);
        assert_eq!(noted.note.kind, NoteKind::Note);
        assert!(!noted.issue.unreviewed);

        let approve = diffeon_review(r#"{"version":1,"verdict":"approve"}"#);
        let done = db.apply_diffeon_review(a, &approve).unwrap().unwrap();
        assert_eq!(done.issue.status, Status::Done);
        assert!(!done.issue.unreviewed);
        // Not in review any more: refused, nothing recorded.
        assert!(db.apply_diffeon_review(a, &approve).is_err());
        assert_eq!(db.issue_notes(a).unwrap().len(), 3);

        let back = diffeon_review(r#"{"version":1,"verdict":"changes_requested"}"#);
        let todo = db.apply_diffeon_review(b, &back).unwrap().unwrap();
        assert_eq!(todo.issue.status, Status::Todo);
        assert_eq!(todo.note.text, "Changes requested in diffeon.");
    }

    #[test]
    fn a_tour_opens_with_its_issue() {
        use crate::{DecisionOwner, IssueChange, tour_outline};
        let db = Db::open_in_memory().unwrap();
        let issue = db
            .create_issue(&NewIssue::new("Fade the tail").description("It stops dead.\n"))
            .unwrap();
        db.update_issue(issue.id, &IssueChange::AddLabels(vec!["audio".into()]))
            .unwrap();
        db.record_decision(&DecisionOwner::Issue { id: issue.id }, "Linear fade only.")
            .unwrap();
        db.record_decision(
            &DecisionOwner::Label {
                name: "audio".into(),
            },
            "No allocation in the\naudio thread.",
        )
        .unwrap();
        let id = issue.id;
        let mine = serde_json::json!({
            "version": 1, "title": "Add a fade", "description": "Fades over 50 ms.",
            "notes": [], "tour": []
        });

        let tour = db.issue_tour(id, Some(&mine)).unwrap();
        assert_eq!(tour["title"], "Add a fade");
        assert_eq!(
            tour["description"],
            format!(
                "## {id} · Fade the tail\n\nIt stops dead.\n\n**Decisions**\n\
                 \n- Linear fade only.\n- No allocation in the audio thread. *(label audio)*\
                 \n\n## The change\n\nFades over 50 ms."
            )
        );
        assert_eq!(tour["notes"], mine["notes"]);
        // Again on its own output: the same, not a second opening.
        assert_eq!(db.issue_tour(id, Some(&tour)).unwrap(), tour);
        // The agent's document comes back, and the issue shows only that.
        assert_eq!(crate::without_opening(&tour), mine);
        assert_eq!(
            tour_outline(&tour).description.as_deref(),
            Some("Fades over 50 ms.")
        );

        // Without a tour: the opening alone, with the issue's title.
        let bare = db.issue_tour(id, None).unwrap();
        assert_eq!(bare["version"], 1);
        assert_eq!(bare["title"], format!("{id} · Fade the tail"));
        assert!(
            bare["description"]
                .as_str()
                .unwrap()
                .ends_with("*(label audio)*")
        );
        assert_eq!(tour_outline(&bare).description, None);

        // A long issue description is cut short; the agent's stays whole.
        let long = "word ".repeat(20_000);
        let edit = crate::IssueEdit {
            description: Some(long),
            ..Default::default()
        };
        db.edit_issue(id, &edit).unwrap();
        let tour = db.issue_tour(id, Some(&mine)).unwrap();
        let description = tour["description"].as_str().unwrap();
        assert!(description.chars().count() <= 60 * 1024);
        assert!(description.contains("…\n\n## The change\n\nFades over 50 ms."));

        assert!(db.issue_tour(id, Some(&serde_json::json!([]))).is_err());
    }
}
