//! The open issue's side pane: the short facts about it (status, when and
//! by whom it was created and last changed, archived), its projects and
//! labels, links, attachments and dependencies, leaving the main column to
//! the description, checklist and notes. It scrolls on its own. When the
//! window is too narrow for two columns, its sections go into the main
//! column instead, after the description (see `render_detail`).

use gpui::{
    Action, AnyElement, ClickEvent, Context, FocusHandle, IntoElement, SharedString, div,
    prelude::*, px,
};
use solilog_core::{Actor, format_age};

use super::super::section::{section_action, section_count, section_header};
use super::super::{Workspace, chip, project_chip};
use super::IssueDetail;
use crate::ui::actions::issue::{
    AddLabel, AddToProject, RemoveFromProject, RemoveLabel, SetStatus,
};
use crate::ui::status_icon::status_icon;
use crate::ui::theme;

/// Width of the side pane until the user drags its edge.
pub(in crate::ui::workspace) const DEFAULT_WIDTH: f32 = 280.;
/// The narrowest and widest the pane can be dragged.
const MIN_WIDTH: f32 = 220.;
const MAX_WIDTH: f32 = 560.;

/// A width the pane can have, given the room for both columns.
pub(in crate::ui::workspace) fn clamp_width(width: f32, available: f32) -> f32 {
    let max = (available - MIN_MAIN_WIDTH).min(MAX_WIDTH);
    width.min(max).max(MIN_WIDTH)
}

/// Dragged to resize the pane (its left edge).
pub(in crate::ui::workspace) struct ResizeAside;

/// What a drag of the pane's edge shows under the pointer: nothing, the
/// pane itself follows.
pub(super) struct ResizeGhost;

impl Render for ResizeGhost {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The narrowest the main column gets beside the pane; narrower, the pane's
/// sections go into the main column.
pub(super) const MIN_MAIN_WIDTH: f32 = 480.;

impl Workspace {
    /// The pane's sections, in order (the caller sets them apart).
    pub(super) fn render_aside_sections(
        &self,
        detail: &IssueDetail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = theme::current(cx);
        vec![
            self.render_facts(detail, &t).into_any_element(),
            self.render_projects(detail, &t).into_any_element(),
            self.render_labels(detail, &t).into_any_element(),
            self.render_links(detail, &t).into_any_element(),
            self.render_attachments(detail, &t).into_any_element(),
            self.render_dependencies(detail, &t).into_any_element(),
        ]
    }

    /// Status (clicking it opens the status picker), creation, last change,
    /// and whether the issue is archived.
    fn render_facts(&self, detail: &IssueDetail, t: &theme::Theme) -> impl IntoElement + use<> {
        let issue = detail.issue();
        let focus = detail.focus.clone();
        let row = |name: &'static str, value: AnyElement| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .w(px(64.))
                        .text_size(px(12.))
                        .text_color(t.colors.text_muted)
                        .child(name),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        // The author below the time: agent names are long. "you", as in
        // decisions and notes.
        let when = |time: i64, by: &Actor| {
            let by = if by.is_user() {
                "you".to_owned()
            } else {
                by.to_string()
            };
            div()
                .flex()
                .flex_col()
                .child(format_age(time))
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.colors.text_muted)
                        .child(format!("by {by}")),
                )
                .into_any_element()
        };
        let status = div()
            .id("aside-status")
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .ml(px(-4.))
            .rounded(t.radius_sm())
            .cursor_pointer()
            .hover(|s| s.bg(t.colors.hover))
            .child(status_icon(issue.status, t))
            .child(issue.status.label())
            .on_click(move |_: &ClickEvent, window, cx| {
                window.focus(&focus);
                window.dispatch_action(SetStatus::default().boxed_clone(), cx);
            });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .line_height(px(24.))
            .child(row("Status", div().flex().child(status).into_any_element()))
            .child(row("Created", when(issue.created_at, &issue.created_by)))
            .child(row("Updated", when(issue.updated_at, &issue.updated_by)))
            .when(issue.archived, |s| {
                s.child(row(
                    "Archived",
                    div()
                        .flex()
                        .child(chip("archived".into(), t.colors.text_muted, t))
                        .into_any_element(),
                ))
            })
    }

    fn render_projects(&self, detail: &IssueDetail, t: &theme::Theme) -> impl IntoElement + use<> {
        let projects = &detail.issue().projects;
        let chips = projects
            .iter()
            .map(|p| {
                let remove = RemoveFromProject {
                    project: Some(p.clone()),
                };
                (
                    project_chip(p.clone(), t).into_any_element(),
                    remove.boxed_clone(),
                )
            })
            .collect();
        chips_section(
            "Projects",
            "aside-projects",
            chips,
            AddToProject::default().boxed_clone(),
            "In no project",
            &detail.focus,
            t,
        )
    }

    fn render_labels(&self, detail: &IssueDetail, t: &theme::Theme) -> impl IntoElement + use<> {
        let labels = &detail.issue().labels;
        let chips = labels
            .iter()
            .map(|l| {
                let remove = RemoveLabel {
                    label: Some(l.clone()),
                };
                let chip = chip(l.clone(), self.label_chip_color(l, t), t);
                (chip.into_any_element(), remove.boxed_clone())
            })
            .collect();
        chips_section(
            "Labels",
            "aside-labels",
            chips,
            AddLabel::default().boxed_clone(),
            "No labels",
            &detail.focus,
            t,
        )
    }
}

/// A section of chips, each with its remove action (a × over its corner
/// while the pointer is on it), and "+ Add" (opening its picker).
fn chips_section(
    title: &'static str,
    id: &'static str,
    chips: Vec<(AnyElement, Box<dyn Action>)>,
    add: Box<dyn Action>,
    empty: &'static str,
    focus: &FocusHandle,
    t: &theme::Theme,
) -> impl IntoElement + use<> {
    let count = chips.len();
    let add = section_action((id, 0u64), "+ Add", add, Some(focus.clone()), t);
    let chips = chips.into_iter().enumerate().map(|(i, (chip, remove))| {
        let group = SharedString::from(format!("{id}-{i}"));
        let focus = focus.clone();
        let remove = div()
            .id((id, i as u64 + 1))
            .absolute()
            .top(px(-5.))
            .right(px(-5.))
            .size(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(t.radius_sm())
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .cursor_pointer()
            .bg(t.colors.surface)
            .border_1()
            .border_color(t.colors.border)
            .text_size(px(10.))
            .line_height(px(10.))
            .text_color(t.colors.text_muted)
            .hover(|s| s.bg(t.colors.highlight).text_color(t.colors.highlight_text))
            .child("×")
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&focus);
                window.dispatch_action(remove.boxed_clone(), cx);
            });
        div().group(group).relative().child(chip).child(remove)
    });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .line_height(px(24.))
        .child(section_header(
            title,
            section_count(count, t),
            [add.into_any_element()],
        ))
        .child(if count == 0 {
            div()
                .px_1()
                .line_height(px(20.))
                .text_size(px(12.))
                .text_color(t.colors.text_muted)
                .child(empty)
        } else {
            div().flex().flex_wrap().gap_1().children(chips)
        })
}
