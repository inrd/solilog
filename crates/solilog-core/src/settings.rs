//! The user's settings that change what the core does (as opposed to the
//! GUI's display settings, like the theme). They live in the database
//! (`settings` table), so the GUI and the CLI share them and backups keep
//! them.
//!
//! The review switches say which agent work waits for the user. Each is on
//! by default. Off, the core treats that kind of work as if the user had
//! seen it at once; only new work is affected: what already waits stays
//! until the user handles it, and turning a switch back on doesn't bring
//! back what went by meanwhile.

use std::fmt;
use std::str::FromStr;

use anyhow::Result;
use serde::Serialize;

use crate::Db;

/// Which agent work waits for the user's review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReviewSettings {
    /// Agents' writes mark issues unreviewed (`Issue::unreviewed`).
    pub changes: bool,
    /// Issues agents file await triage (`Issue::awaiting_triage`).
    pub triage: bool,
    /// Requesting review puts an issue in review; off, it is done at once
    /// (the receipt is kept).
    pub handoff: bool,
    /// Decisions agents record or withdraw wait for the user.
    pub decisions: bool,
}

impl Default for ReviewSettings {
    fn default() -> Self {
        Self {
            changes: true,
            triage: true,
            handoff: true,
            decisions: true,
        }
    }
}

/// Every setting, as [`Db::settings`] returns them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub review: ReviewSettings,
}

/// A setting that can be changed, named as in the CLI (`review.handoff`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Setting {
    ReviewChanges,
    ReviewTriage,
    ReviewHandoff,
    ReviewDecisions,
}

impl Setting {
    pub const ALL: [Setting; 4] = [
        Setting::ReviewChanges,
        Setting::ReviewTriage,
        Setting::ReviewHandoff,
        Setting::ReviewDecisions,
    ];

    /// Its name, as in the CLI and the JSON (`review.handoff` is
    /// `"review": {"handoff": …}`).
    pub fn key(self) -> &'static str {
        match self {
            Setting::ReviewChanges => "review.changes",
            Setting::ReviewTriage => "review.triage",
            Setting::ReviewHandoff => "review.handoff",
            Setting::ReviewDecisions => "review.decisions",
        }
    }

    /// Its key in the `settings` table.
    fn row(self) -> &'static str {
        match self {
            Setting::ReviewChanges => "review_changes",
            Setting::ReviewTriage => "review_triage",
            Setting::ReviewHandoff => "review_handoff",
            Setting::ReviewDecisions => "review_decisions",
        }
    }

    /// Its value in `settings`.
    pub fn get(self, settings: &Settings) -> bool {
        let review = &settings.review;
        match self {
            Setting::ReviewChanges => review.changes,
            Setting::ReviewTriage => review.triage,
            Setting::ReviewHandoff => review.handoff,
            Setting::ReviewDecisions => review.decisions,
        }
    }
}

impl fmt::Display for Setting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

impl FromStr for Setting {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|setting| setting.key().eq_ignore_ascii_case(s.trim()))
            .ok_or_else(|| {
                let names: Vec<_> = Self::ALL.iter().map(|s| s.key()).collect();
                format!("unknown setting {s:?} (one of: {})", names.join(", "))
            })
    }
}

impl Db {
    /// Every setting. A switch is on unless it was turned off.
    pub fn settings(&self) -> Result<Settings> {
        let on = |setting: Setting| -> Result<bool> {
            Ok(self.setting(setting.row())?.as_deref() != Some("0"))
        };
        Ok(Settings {
            review: ReviewSettings {
                changes: on(Setting::ReviewChanges)?,
                triage: on(Setting::ReviewTriage)?,
                handoff: on(Setting::ReviewHandoff)?,
                decisions: on(Setting::ReviewDecisions)?,
            },
        })
    }

    /// The review switches.
    pub fn review_settings(&self) -> Result<ReviewSettings> {
        Ok(self.settings()?.review)
    }

    /// Turns a setting on or off and returns every setting. Settings are
    /// the user's: an agent that names itself (`--actor claude:…`) can't
    /// change them.
    pub fn change_setting(&self, setting: Setting, on: bool) -> Result<Settings> {
        anyhow::ensure!(
            self.actor.is_user() || self.actor.as_str() == crate::Actor::CLI,
            "settings are the user's: {} can't change them",
            self.actor
        );
        self.set_setting(setting.row(), (!on).then_some("0"))?;
        self.settings()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionOwner, IssueFilter, NewIssue, Receipt, Status};

    fn agent() -> Actor {
        Actor::parse("claude:x").unwrap()
    }

    #[test]
    fn settings_are_on_by_default_and_parse_by_name() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.settings().unwrap(), Settings::default());
        let json = serde_json::to_value(db.settings().unwrap()).unwrap();
        assert_eq!(json["review"]["handoff"], true);

        for setting in Setting::ALL {
            assert_eq!(setting.key().parse::<Setting>().unwrap(), setting);
            let off = db.change_setting(setting, false).unwrap();
            assert!(!setting.get(&off));
            assert!(setting.get(&db.change_setting(setting, true).unwrap()));
        }
        assert!("Review.Handoff".parse::<Setting>().is_ok());
        assert!("review".parse::<Setting>().is_err());
    }

    #[test]
    fn only_the_user_or_the_plain_cli_changes_settings() {
        let mut db = Db::open_in_memory().unwrap();
        db.set_actor(Actor::cli());
        assert!(db.change_setting(Setting::ReviewTriage, false).is_ok());
        db.set_actor(agent());
        assert!(db.change_setting(Setting::ReviewTriage, true).is_err());
        assert!(!db.review_settings().unwrap().triage);
    }

    #[test]
    fn without_change_review_agent_writes_are_seen_at_once() {
        let mut db = Db::open_in_memory().unwrap();
        let waiting = db.create_issue(&NewIssue::new("waiting")).unwrap();
        let quiet = db.create_issue(&NewIssue::new("quiet")).unwrap();
        db.set_actor(agent());
        db.add_note(waiting.id, "before").unwrap();

        db.set_actor(Actor::user());
        db.change_setting(Setting::ReviewChanges, false).unwrap();
        db.set_actor(agent());
        db.add_note(quiet.id, "after").unwrap();
        db.add_note(waiting.id, "after").unwrap();
        assert!(!db.get_issue(quiet.id).unwrap().unreviewed);
        // What already waited still does, with what came after.
        let waiting = db.get_issue(waiting.id).unwrap();
        assert!(waiting.unreviewed);
        assert_eq!(db.unreviewed_activities(waiting.id).unwrap().len(), 2);

        // Back on: new writes wait again.
        db.set_actor(Actor::user());
        db.change_setting(Setting::ReviewChanges, true).unwrap();
        db.set_actor(agent());
        db.add_note(quiet.id, "again").unwrap();
        assert!(db.get_issue(quiet.id).unwrap().unreviewed);
    }

    #[test]
    fn without_triage_issues_agents_file_are_accepted() {
        let mut db = Db::open_in_memory().unwrap();
        db.set_actor(agent());
        let triaged = db.create_issue(&NewIssue::new("triaged")).unwrap();
        db.set_actor(Actor::user());
        db.change_setting(Setting::ReviewTriage, false).unwrap();
        db.set_actor(agent());
        let filed = db.create_issue(&NewIssue::new("filed")).unwrap();
        assert!(!filed.awaiting_triage);
        // Its creation is still a change to review.
        assert!(filed.unreviewed);
        let ready = IssueFilter {
            ready: true,
            ..Default::default()
        };
        let ids: Vec<_> = db
            .list_issues(&ready)
            .unwrap()
            .into_iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(ids, [filed.id]);
        assert!(db.get_issue(triaged.id).unwrap().awaiting_triage);
    }

    #[test]
    fn without_handoff_requesting_review_closes_the_issue() {
        let mut db = Db::open_in_memory().unwrap();
        let issue = db.create_issue(&NewIssue::new("x")).unwrap();
        db.change_setting(Setting::ReviewHandoff, false).unwrap();
        db.set_actor(agent());
        let handoff = db
            .request_review(issue.id, "Did it.", &Receipt::default())
            .unwrap();
        assert_eq!(handoff.issue.status, Status::Done);
        assert_eq!(handoff.note.text, "Did it.");
    }

    #[test]
    fn without_decision_review_agents_decisions_are_confirmed() {
        let mut db = Db::open_in_memory().unwrap();
        let issue = db.create_issue(&NewIssue::new("x")).unwrap();
        let owner = DecisionOwner::Issue { id: issue.id };
        db.set_actor(agent());
        let waiting = db.record_decision(&owner, "before").unwrap();
        assert!(!waiting.reviewed);

        db.set_actor(Actor::user());
        db.change_setting(Setting::ReviewDecisions, false).unwrap();
        db.set_actor(agent());
        let recorded = db.record_decision(&owner, "after").unwrap();
        assert!(recorded.reviewed);
        let withdrawn = db.withdraw_decision(recorded.id).unwrap();
        assert!(withdrawn.reviewed);
        // Replacing one that waits: the new one is confirmed, the old one
        // still waits.
        let new = db.replace_decision(waiting.id, "replaced").unwrap();
        assert!(new.reviewed);
        assert!(!db.get_decision(waiting.id).unwrap().reviewed);
    }
}
