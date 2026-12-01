//! The settings page: settings grouped in sections, each in a card, with
//! a control showing its current value (a switch, a button, a value).
//! Opened with `workspace::OpenSettings`.
//!
//! A row only shows a setting: changing it runs that setting's own command
//! (`workspace::SetTheme`, `backup::ChooseDirectory`…), dispatched like a key
//! binding would, so every setting can also be bound or run from the
//! palette, and the page holds no logic of its own. Clicking anywhere on a
//! row runs it, like Enter on the highlighted one.
//!
//! Key context: `Settings`. Like the archive, it takes the place of the issue
//! list, and its focus.

use std::path::Path;

use gpui::{
    Action, AnyElement, ClickEvent, Context, FontWeight, Hsla, IntoElement, ScrollHandle, Window,
    div, prelude::*, px,
};
use solilog_core::{BackupDir, Setting, SkillEnv, SkillState, format_age, skill_status};

use super::{Page, Workspace};
use crate::ui::actions::{backup, decision, issue, settings, settings_panel, workspace};
use crate::ui::confirm::Confirmation;
use crate::ui::{SHOW_IN_FILE_MANAGER, keymap, theme};

pub const CONTEXT: &str = "Settings";

/// Room for a row's control (the widest is a button like "Show in Finder").
const CONTROL_WIDTH: f32 = 120.;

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

/// What a row shows on its right.
enum Control {
    /// A switch, on or off.
    Switch(bool),
    /// A button running the row's command.
    Button(&'static str),
    /// The current value, as a button that opens a picker.
    Choice(String),
    /// A value that can't be changed here.
    Text(String),
}

/// One setting: what it is, a detail line (a path, a status), its control
/// and the command that changes it (`None` for one that is only shown).
struct Row {
    section: &'static str,
    title: &'static str,
    description: &'static str,
    detail: Option<String>,
    control: Control,
    action: Option<Box<dyn Action>>,
}

impl Row {
    fn new(
        section: &'static str,
        title: &'static str,
        description: &'static str,
        control: Control,
    ) -> Self {
        Self {
            section,
            title,
            description,
            detail: None,
            control,
            action: None,
        }
    }

    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into()).filter(|d| !d.is_empty());
        self
    }

    fn action(mut self, action: impl Action) -> Self {
        self.action = Some(Box::new(action));
        self
    }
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
        "Agent skill outdated"
    } else if states.contains(&SkillState::Current) {
        "Agent skill installed"
    } else {
        "Agent skill not installed"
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
        let review = self.review;
        let mut rows = vec![
            Row::new(
                "Appearance",
                "Theme",
                "Built-in themes, and your own from the themes folder.",
                Control::Choice(theme::current(cx).name.clone()),
            )
            .action(workspace::SetTheme::default()),
            Row::new(
                "Appearance",
                "Fold long decision lists",
                "Show only the first few decisions of a label, project or issue.",
                Control::Switch(self.decisions_folded),
            )
            .action(decision::ToggleFolded),
            Row::new(
                "Appearance",
                "Themes folder",
                "Your own themes go here; they are reloaded when they change.",
                Control::Button("Open"),
            )
            .detail(
                theme::user_themes_dir()
                    .map(|dir| display_path(&dir))
                    .unwrap_or_default(),
            )
            .action(workspace::OpenThemesDirectory),
            Row::new(
                "Keyboard",
                "Keymap",
                "Your key bindings, over the defaults; reloaded when it changes.",
                Control::Button("Open"),
            )
            .detail(
                keymap::user_keymap_path()
                    .map(|path| display_path(&path))
                    .unwrap_or_default(),
            )
            .action(workspace::OpenKeymap),
            Row::new(
                "Review",
                "Agents' changes",
                "An agent's write marks the issue unreviewed until you mark it reviewed.",
                Control::Switch(review.changes),
            )
            .action(settings::ToggleChangeReview),
            Row::new(
                "Review",
                "Triage of issues agents file",
                "They wait for you to accept or decline them before agents start them.",
                Control::Switch(review.triage),
            )
            .action(settings::ToggleTriage),
            Row::new(
                "Review",
                "Finished work",
                "Agents put an issue in review for you to approve. Off, it is done at once.",
                Control::Switch(review.handoff),
            )
            .action(settings::ToggleHandoffReview),
            Row::new(
                "Review",
                "Decisions agents record",
                "They wait for you to confirm them. Off, they count as confirmed.",
                Control::Switch(review.decisions),
            )
            .action(settings::ToggleDecisionReview),
        ];

        let backup_dir = state.backup_dir.as_ref();
        rows.push(
            Row::new(
                "Backups",
                "Backup folder",
                "Backups are made after changes, at most once an hour. \
                 A synced folder keeps them off this machine.",
                Control::Button("Change…"),
            )
            .detail(backup_dir.map_or_else(String::new, |dir| {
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
                    "Default folder",
                    "Next to the database; the backups move there.",
                    Control::Button("Use"),
                )
                .action(backup::UseDefaultDirectory),
            );
        }
        rows.extend([
            Row::new("Backups", "Last backup", "", Control::Button("Back up now"))
                .detail(state.last_backup.map_or_else(
                    || "No backup yet".to_owned(),
                    |at| {
                        let age = format_age(at);
                        let mut chars = age.chars();
                        chars
                            .next()
                            .map(|c| c.to_uppercase().chain(chars).collect())
                            .unwrap_or(age)
                    },
                ))
                .action(backup::Create),
            Row::new(
                "Backups",
                "Restore a backup",
                "Replaces all data; the current data is backed up first, so it can be undone.",
                Control::Button("Restore…"),
            )
            .action(backup::Restore::default()),
        ]);

        let skill = state.skill.unwrap_or_default();
        rows.push(if cfg!(target_os = "macos") {
            Row::new(
                "Agents",
                "Command line tool",
                "The solilog command, and the skill that teaches coding agents to use it.",
                Control::Button("Install"),
            )
            .detail(skill)
            .action(workspace::InstallCommandLineTool)
        } else {
            Row::new(
                "Agents",
                "Agent skill",
                "Teaches coding agents to use Solilog: run solilog skill install.",
                Control::Text(String::new()),
            )
            .detail(skill)
        });

        rows.extend([
            Row::new(
                "Data",
                "Database",
                "Its attachments are next to it.",
                Control::Button(SHOW_IN_FILE_MANAGER),
            )
            .detail(
                self.db
                    .path()
                    .map_or_else(|| "In memory".to_owned(), |path| display_path(&path)),
            )
            .action(workspace::OpenDatabaseDirectory),
            Row::new(
                "Data",
                "Version",
                "",
                Control::Text(env!("CARGO_PKG_VERSION").to_owned()),
            ),
        ]);
        rows
    }

    fn set_settings_cursor(&mut self, ix: usize, cx: &mut Context<Self>) {
        let rows = self.settings_rows(cx);
        // The scrolled children are the rows, each section's after its
        // heading.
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
    fn toggle_setting(&mut self, setting: Setting, window: &mut Window, cx: &mut Context<Self>) {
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
        // Changes from before still wait, and keep the Unreviewed view
        // shown: offer to clear them too.
        let waiting = self.all_issues.iter().filter(|i| i.unreviewed).count();
        if setting == Setting::ReviewChanges && !on && waiting > 0 {
            let title = match waiting {
                1 => "Also mark the issue waiting for review as reviewed?".to_owned(),
                n => format!("Also mark the {n} issues waiting for review as reviewed?"),
            };
            let confirmation = Confirmation::new(title, "Mark Reviewed").detail(Some(
                "Their agents' changes are from before review was turned off. \
                 Marked reviewed, they leave the Unreviewed view; issues an agent \
                 filed among them are accepted.",
            ));
            let confirm = issue::MarkAllReviewed { confirmed: true };
            self.confirm(confirmation, Box::new(confirm), window, cx);
        }
    }

    pub(super) fn on_toggle_change_review(
        &mut self,
        _: &settings::ToggleChangeReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewChanges, window, cx);
    }

    pub(super) fn on_toggle_triage(
        &mut self,
        _: &settings::ToggleTriage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewTriage, window, cx);
    }

    pub(super) fn on_toggle_handoff_review(
        &mut self,
        _: &settings::ToggleHandoffReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewHandoff, window, cx);
    }

    pub(super) fn on_toggle_decision_review(
        &mut self,
        _: &settings::ToggleDecisionReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_setting(Setting::ReviewDecisions, window, cx);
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
        let highlighted = list_focused && ix == self.settings.cursor;
        div()
            .id(("settings", ix))
            .relative()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pl_3()
            // Room for the control, pinned on the right.
            .pr(px(CONTROL_WIDTH + 24.))
            .py_2()
            .rounded(t.radius_sm())
            .when(highlighted, |s| {
                s.bg(t.colors.hover).children(t.dotted_focus(t.colors.text))
            })
            .when(row.action.is_some(), |s| s.cursor_pointer())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.set_settings_cursor(ix, cx);
                window.focus(&this.list_focus);
                window.dispatch_action(Box::new(settings_panel::Activate), cx);
            }))
            .child(div().child(row.title))
            .when(!row.description.is_empty(), |s| {
                s.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.colors.text_muted)
                        .child(row.description),
                )
            })
            .children(row.detail.map(|detail| {
                // Clipped rather than cut with an ellipsis: GPUI measures
                // ellipsized text once, before this column has its width.
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(t.colors.text_muted)
                    .child(detail)
            }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_3()
                    .flex()
                    .items_center()
                    .child(control(row.control, &t)),
            )
            .into_any_element()
    }

    /// Takes the place of the new-issue input and the issue list.
    pub(super) fn render_settings(
        &self,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = theme::current(cx);
        // Each section: a heading, then its rows, each a slice of the
        // section's card (rows are the scrolled children, so that the
        // highlighted one can be scrolled into view).
        let rows = self.settings_rows(cx);
        let count = rows.len();
        let sections: Vec<&'static str> = rows.iter().map(|row| row.section).collect();
        let mut children: Vec<AnyElement> = Vec::new();
        for (ix, row) in rows.into_iter().enumerate() {
            let first = ix == 0 || sections[ix - 1] != row.section;
            let last = ix + 1 == count || sections[ix + 1] != row.section;
            if first {
                children.push(
                    div()
                        .flex_none()
                        .pt_5()
                        .pb_2()
                        .px_3()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.colors.text_muted)
                        .child(row.section.to_uppercase())
                        .into_any_element(),
                );
            }
            let edge = if t.is_bevel() {
                t.colors.bevel_shadow
            } else {
                t.colors.border
            };
            let radius = if t.is_bevel() { px(0.) } else { t.radius_md() };
            let slice = div()
                .flex_none()
                .flex()
                .flex_col()
                .px_1()
                .bg(t.colors.surface)
                .border_l_1()
                .border_r_1()
                .border_color(edge)
                .when(first, |s| s.border_t_1().rounded_t(radius).pt_1())
                .when(last, |s| s.border_b_1().rounded_b(radius).pb_1())
                .when(!first, |s| {
                    s.child(div().mx_3().h(px(1.)).bg(t.colors.divider))
                })
                .child(self.render_settings_row(ix, row, list_focused, cx));
            children.push(slice.into_any_element());
        }

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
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
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings.scroll)
                    .px_6()
                    .pb_6()
                    .children(children),
            )
    }
}

/// The right side of a row. Only shows the value: a click on the row (or
/// Enter) runs its command.
fn control(control: Control, t: &theme::Theme) -> AnyElement {
    match control {
        Control::Switch(on) => switch(on, t),
        Control::Button(label) => button(t).child(label).into_any_element(),
        Control::Choice(value) => button(t)
            .flex()
            .items_center()
            .gap_1()
            .child(value)
            .child(
                gpui::svg()
                    .path(crate::ui::assets::icon_for(
                        crate::ui::assets::CHEVRON_DOWN,
                        t.is_pixel_icons(),
                    ))
                    .size(px(12.))
                    .text_color(t.colors.text_muted),
            )
            .into_any_element(),
        Control::Text(text) => div()
            .flex_none()
            .text_color(t.colors.text_muted)
            .child(text)
            .into_any_element(),
    }
}

/// A small button, the size of the switches.
fn button(t: &theme::Theme) -> gpui::Div {
    div()
        .relative()
        .flex_none()
        .min_w(px(64.))
        .flex()
        .justify_center()
        .px_2()
        .py(px(1.))
        .text_size(px(12.))
        .text_color(t.colors.text)
        .when(!t.is_bevel(), |s| {
            s.rounded(t.radius_sm())
                .border_1()
                .border_color(t.colors.border)
                .bg(t.colors.input)
        })
        .when(t.is_bevel(), |s| s.bg(t.colors.surface))
        .children(t.raised_bevel())
        .children(t.gloss_overlay())
}

/// An on/off switch: a track with a knob, in the accent color when on.
/// Classic (bevel) themes get their checkbox instead.
fn switch(on: bool, t: &theme::Theme) -> AnyElement {
    if t.is_bevel() {
        return div()
            .relative()
            .flex_none()
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .bg(t.colors.input)
            .text_size(px(11.))
            .line_height(px(16.))
            .font_weight(FontWeight::BOLD)
            .text_color(t.colors.text)
            .when(on, |s| s.child("✓"))
            .children(t.sunken_bevel())
            .into_any_element();
    }
    let knob: Hsla = if on {
        t.colors.status.glyph
    } else {
        t.colors.text_muted
    };
    div()
        .flex_none()
        .w(px(32.))
        .h(px(18.))
        .p(px(2.))
        .flex()
        .items_center()
        .when(on, |s| s.justify_end())
        .rounded_full()
        .border_1()
        .border_color(if on { t.colors.accent } else { t.colors.border })
        .bg(if on { t.colors.accent } else { t.colors.input })
        .child(div().size(px(12.)).rounded_full().bg(knob))
        .into_any_element()
}
