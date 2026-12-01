//! The settings page: one row per setting, grouped in sections, each showing
//! its current value. Opened with `workspace::OpenSettings`.
//!
//! A row only shows a setting: changing it runs that setting's own command
//! (`workspace::SetTheme`, `backup::ChooseDirectory`…), dispatched like a key
//! binding would, so every setting can also be bound or run from the
//! palette, and the page holds no logic of its own.
//!
//! Key context: `Settings`. Like the archive, it takes the place of the issue
//! list, and its focus.

use std::path::Path;

use gpui::{
    Action, AnyElement, ClickEvent, Context, FontWeight, IntoElement, ScrollHandle, Window, div,
    prelude::*, px,
};
use solilog_core::{BackupDir, Setting, SkillEnv, SkillState, format_age, skill_status};

use super::{Page, Workspace};
use crate::ui::actions::{backup, decision, settings, settings_panel, workspace};
use crate::ui::{keymap, theme};

pub const CONTEXT: &str = "Settings";

/// The settings page's state: the highlighted row and what the page shows
/// that isn't in the workspace already (read when the page opens, and on
/// every reload while it is shown).
#[derive(Default)]
pub struct SettingsState {
    /// Index among the rows.
    cursor: usize,
    scroll: ScrollHandle,
    backup_dir: Option<BackupDir>,
    /// When this database was last backed up.
    last_backup: Option<i64>,
    /// The agent skill's state, summed up.
    skill: Option<&'static str>,
}

/// One setting: what it is, its current value and the command that
/// changes it (`None` for one that is only shown).
struct Row {
    section: &'static str,
    title: &'static str,
    description: &'static str,
    value: Option<String>,
    action: Option<Box<dyn Action>>,
}

impl Row {
    fn new(section: &'static str, title: &'static str, description: &'static str) -> Self {
        Self {
            section,
            title,
            description,
            value: None,
            action: None,
        }
    }

    fn value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    fn action(mut self, action: impl Action) -> Self {
        self.action = Some(Box::new(action));
        self
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

/// A path as people write it: `~/…` under the home directory.
fn display_path(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return Path::new("~").join(rest).display().to_string();
    }
    path.display().to_string()
}

/// The skill's state across the places agents read it, in a word or two.
fn skill_summary() -> Option<&'static str> {
    let states: Vec<SkillState> = skill_status(&SkillEnv::from_env().ok()?, &[])
        .ok()?
        .into_iter()
        .map(|s| s.state)
        .collect();
    Some(if states.contains(&SkillState::Outdated) {
        "Outdated"
    } else if states.contains(&SkillState::Current) {
        "Installed"
    } else {
        "Not installed"
    })
}

impl Workspace {
    /// Re-reads what the settings page shows from outside the workspace's
    /// cache. Errors leave the value out: the page still shows the rest.
    pub(super) fn refresh_settings(&mut self) {
        let state = &mut self.settings;
        state.backup_dir = self.db.backup_dir().ok();
        state.last_backup = self
            .db
            .list_backups()
            .ok()
            .and_then(|backups| backups.iter().filter(|b| b.own).map(|b| b.created_at).max());
        state.skill = skill_summary();
    }

    fn settings_rows(&self, cx: &Context<Self>) -> Vec<Row> {
        let state = &self.settings;
        let mut rows = vec![
            Row::new(
                "Appearance",
                "Theme",
                "Built-in themes, and your own from the themes folder.",
            )
            .value(theme::current(cx).name.clone())
            .action(workspace::SetTheme::default()),
            Row::new(
                "Appearance",
                "Themes folder",
                "Where your own themes go; they are reloaded when they change.",
            )
            .value(
                theme::user_themes_dir()
                    .map(|dir| display_path(&dir))
                    .unwrap_or_default(),
            )
            .action(workspace::OpenThemesDirectory),
            Row::new(
                "Appearance",
                "Fold long decision lists",
                "Show only the first few decisions of a label, project or issue.",
            )
            .value(on_off(self.decisions_folded))
            .action(decision::ToggleFolded),
            Row::new(
                "Keyboard",
                "Keymap",
                "Your key bindings, over the defaults; reloaded when it changes.",
            )
            .value(
                keymap::user_keymap_path()
                    .map(|path| display_path(&path))
                    .unwrap_or_default(),
            )
            .action(workspace::OpenKeymap),
        ];

        let review = self.review;
        rows.extend([
            Row::new(
                "Review",
                "Agents' changes",
                "An agent's write marks the issue unreviewed until you mark it reviewed.",
            )
            .value(on_off(review.changes))
            .action(settings::ToggleChangeReview),
            Row::new(
                "Review",
                "Triage of issues agents file",
                "They wait for you to accept or decline them before agents start them.",
            )
            .value(on_off(review.triage))
            .action(settings::ToggleTriage),
            Row::new(
                "Review",
                "Finished work",
                "Agents put an issue in review for you to approve; off, it is done at once.",
            )
            .value(on_off(review.handoff))
            .action(settings::ToggleHandoffReview),
            Row::new(
                "Review",
                "Decisions agents record",
                "They wait for you to confirm them; off, they count as confirmed.",
            )
            .value(on_off(review.decisions))
            .action(settings::ToggleDecisionReview),
        ]);

        let backup_dir = state.backup_dir.as_ref();
        rows.push(
            Row::new(
                "Backups",
                "Backup folder",
                "Backups are made after changes, at most once an hour. \
                 A synced folder keeps them off this machine.",
            )
            .value(backup_dir.map_or_else(String::new, |dir| {
                let path = display_path(&dir.path);
                if dir.is_default {
                    format!("{path} (default)")
                } else {
                    path
                }
            }))
            .action(backup::ChooseDirectory::default()),
        );
        if backup_dir.is_some_and(|dir| !dir.is_default) {
            rows.push(
                Row::new(
                    "Backups",
                    "Use the default folder",
                    "Next to the database; the backups move there.",
                )
                .action(backup::UseDefaultDirectory),
            );
        }
        rows.extend([
            Row::new("Backups", "Back up now", "")
                .value(state.last_backup.map_or_else(
                    || "No backup yet".to_owned(),
                    |at| format!("Last: {}", format_age(at)),
                ))
                .action(backup::Create),
            Row::new(
                "Backups",
                "Restore a backup…",
                "Replaces all data; the current data is backed up first.",
            )
            .action(backup::Restore::default()),
            Row::new("Backups", "Open the backup folder", "").action(backup::OpenDirectory),
        ]);

        let skill = Row::new(
            "Agents",
            if cfg!(target_os = "macos") {
                "Command line tool and agent skill"
            } else {
                "Agent skill"
            },
            if cfg!(target_os = "macos") {
                "The `solilog` command, and the skill that teaches coding agents to use it."
            } else {
                "Teaches coding agents to use `solilog`: run `solilog skill install`."
            },
        )
        .value(state.skill.unwrap_or_default());
        rows.push(if cfg!(target_os = "macos") {
            skill.action(workspace::InstallCommandLineTool)
        } else {
            skill
        });

        rows.extend([
            Row::new("Data", "Database", "With its attachments, next to it.")
                .value(
                    self.db
                        .path()
                        .map_or_else(|| "In memory".to_owned(), |path| display_path(&path)),
                )
                .action(workspace::OpenDatabaseDirectory),
            Row::new("Data", "Version", "").value(env!("CARGO_PKG_VERSION")),
        ]);
        rows
    }

    fn set_settings_cursor(&mut self, ix: usize, cx: &mut Context<Self>) {
        let rows = self.settings_rows(cx);
        // The scrolled children are the rows and their sections' headings.
        let headings = rows
            .iter()
            .take(ix + 1)
            .enumerate()
            .filter(|(i, row)| *i == 0 || rows[i - 1].section != row.section)
            .count();
        self.settings.cursor = ix;
        self.settings.scroll.scroll_to_item(ix + headings);
        cx.notify();
    }

    fn move_settings_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let last = self.settings_rows(cx).len().saturating_sub(1);
        let ix = (self.settings.cursor as isize + delta).clamp(0, last as isize) as usize;
        self.set_settings_cursor(ix, cx);
    }

    // ---- actions ------------------------------------------------------------

    pub(super) fn on_open_settings(
        &mut self,
        _: &workspace::OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_detail(cx);
        self.page = Page::Settings;
        self.footer.error = None;
        self.reload(cx);
        window.focus(&self.list_focus);
    }

    fn on_close_settings(
        &mut self,
        _: &settings_panel::Close,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_page(window, cx);
    }

    fn on_settings_next(
        &mut self,
        _: &settings_panel::SelectNext,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_settings_cursor(1, cx);
    }

    fn on_settings_previous(
        &mut self,
        _: &settings_panel::SelectPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_settings_cursor(-1, cx);
    }

    /// Runs the highlighted setting's command.
    fn on_settings_activate(
        &mut self,
        _: &settings_panel::Activate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = self
            .settings_rows(cx)
            .into_iter()
            .nth(self.settings.cursor)
            .and_then(|row| row.action);
        if let Some(action) = action {
            window.dispatch_action(action, cx);
        }
    }

    /// Turns a setting on or off, and says what that changes.
    fn toggle_setting(&mut self, setting: Setting, cx: &mut Context<Self>) {
        // From the database: another process may have changed it.
        let Some(current) = self.report(self.db.settings(), cx) else {
            return;
        };
        let on = !setting.get(&current);
        if self
            .report(self.db.change_setting(setting, on), cx)
            .is_none()
        {
            return;
        }
        self.reload(cx);
        let what = match setting {
            Setting::ReviewChanges => "Review of agents' changes",
            Setting::ReviewTriage => "Triage of issues agents file",
            Setting::ReviewHandoff => "Review of finished work",
            Setting::ReviewDecisions => "Review of agents' decisions",
        };
        self.footer.notice = Some(if on {
            format!("{what} on.")
        } else {
            format!("{what} off: what already waits for you still does.")
        });
        cx.notify();
    }

    pub(super) fn on_toggle_change_review(
        &mut self,
        _: &settings::ToggleChangeReview,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewChanges, cx);
    }

    pub(super) fn on_toggle_triage(
        &mut self,
        _: &settings::ToggleTriage,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewTriage, cx);
    }

    pub(super) fn on_toggle_handoff_review(
        &mut self,
        _: &settings::ToggleHandoffReview,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewHandoff, cx);
    }

    pub(super) fn on_toggle_decision_review(
        &mut self,
        _: &settings::ToggleDecisionReview,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewDecisions, cx);
    }

    // ---- rendering ------------------------------------------------------------

    fn render_settings_row(
        &self,
        ix: usize,
        row: Row,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme::current(cx);
        let highlight = (ix == self.settings.cursor).then(|| {
            if list_focused {
                (t.colors.highlight, t.colors.highlight_text)
            } else {
                (t.colors.hover, t.colors.text)
            }
        });
        let muted = highlight.map_or(t.colors.text_muted, |(_, fg)| fg);
        let actionable = row.action.is_some();
        div()
            .id(("settings", ix))
            .flex()
            .items_center()
            .gap_4()
            .px_4()
            .py_1()
            .when_some(highlight, |s, (bg, fg)| s.bg(bg).text_color(fg))
            .when(actionable, |s| s.cursor_pointer())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.set_settings_cursor(ix, cx);
                window.focus(&this.list_focus);
                window.dispatch_action(Box::new(settings_panel::Activate), cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().child(row.title))
                    .when(!row.description.is_empty(), |s| {
                        s.child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(muted)
                                .child(row.description),
                        )
                    }),
            )
            .children(row.value.map(|value| {
                div()
                    .flex_none()
                    .max_w(px(360.))
                    .truncate()
                    .text_color(muted)
                    .child(value)
            }))
            .into_any_element()
    }

    /// Takes the place of the new-issue input and the issue list.
    pub(super) fn render_settings(
        &self,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = theme::current(cx);
        let mut section = "";
        let mut children: Vec<AnyElement> = Vec::new();
        for (ix, row) in self.settings_rows(cx).into_iter().enumerate() {
            if row.section != section {
                section = row.section;
                children.push(
                    div()
                        .px_4()
                        .pt_3()
                        .pb_1()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.colors.text_muted)
                        .child(section.to_uppercase())
                        .into_any_element(),
                );
            }
            children.push(self.render_settings_row(ix, row, list_focused, cx));
        }

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .px_4()
                    .py_3()
                    .when(t.surface_toolbars(), |s| s.bg(t.colors.surface))
                    .border_b_1()
                    .border_color(t.colors.divider)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                    .child(
                        div()
                            .ml_3()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.colors.text_muted)
                            .child(
                                "Each one is also a command: bind it or run it from the palette.",
                            ),
                    ),
            )
            .child(
                div()
                    .id("settings")
                    .key_context(CONTEXT)
                    .track_focus(&self.list_focus)
                    .on_action(cx.listener(Self::on_settings_next))
                    .on_action(cx.listener(Self::on_settings_previous))
                    .on_action(cx.listener(Self::on_settings_activate))
                    .on_action(cx.listener(Self::on_close_settings))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings.scroll)
                    .pb_1()
                    .children(children),
            )
    }
}
