//! The archive: archived projects and issues, which the sidebar and the issue
//! list leave out. Opened from the command palette (`workspace::OpenArchive`);
//! each item has a context menu (right click, or `archive::ShowContextMenu`)
//! to delete it or bring it back.
//!
//! Key context: `Archive`. It takes the place of the issue list, and its
//! focus; while it is shown, "the selected issue" is the highlighted archived
//! issue.

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, IntoElement, MouseButton, MouseDownEvent, Pixels,
    Point, ScrollHandle, Window, div, prelude::*, px,
};
use solilog_core::{Issue, IssueChange, IssueId, Project, ProjectStatus};

use super::{MIN_TITLE_WIDTH, MenuEntry, MenuTarget, Modal, OpenModal, Workspace};
use crate::ui::actions::{archive, issue, project, workspace};
use crate::ui::confirm::Confirmation;
use crate::ui::status_icon::{project_status_icon, status_icon};
use crate::ui::theme;
use crate::ui::tooltip::truncated_text;

pub const CONTEXT: &str = "Archive";

/// A selectable archived item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveItem {
    Project(String),
    Issue(IssueId),
}

/// A rendered row: a section heading or an item.
enum Row {
    Heading(&'static str),
    Item(ArchiveItem),
}

/// The archive's state: the archived issues, the highlighted item and the
/// scroll position. Its rows also list the archived projects, which it
/// takes from the workspace's projects (`projects` below: all of them).
#[derive(Default)]
pub struct ArchiveState {
    /// Newest first.
    pub issues: Vec<Issue>,
    pub cursor: Option<ArchiveItem>,
    pub scroll: ScrollHandle,
}

impl ArchiveState {
    /// Archived projects (in project order), then archived issues (newest first).
    fn rows(&self, projects: &[Project]) -> Vec<Row> {
        let mut rows = Vec::new();
        let projects: Vec<_> = archived_projects(projects)
            .map(|p| Row::Item(ArchiveItem::Project(p.name.clone())))
            .collect();
        if !projects.is_empty() {
            rows.push(Row::Heading("Projects"));
            rows.extend(projects);
        }
        if !self.issues.is_empty() {
            rows.push(Row::Heading("Issues"));
            rows.extend(
                self.issues
                    .iter()
                    .map(|i| Row::Item(ArchiveItem::Issue(i.id))),
            );
        }
        rows
    }

    fn items(&self, projects: &[Project]) -> Vec<ArchiveItem> {
        self.rows(projects)
            .into_iter()
            .filter_map(|row| match row {
                Row::Item(item) => Some(item),
                Row::Heading(_) => None,
            })
            .collect()
    }

    /// Index of the highlighted item among the archive's items.
    pub fn index(&self, projects: &[Project]) -> Option<usize> {
        let cursor = self.cursor.as_ref()?;
        self.items(projects).iter().position(|i| i == cursor)
    }

    /// After a reload: keeps the cursor on the same item, or on the same
    /// row (`prev_ix`) if the item left the archive.
    pub fn fix_cursor(&mut self, projects: &[Project], prev_ix: Option<usize>) {
        let items = self.items(projects);
        if self.cursor.as_ref().is_some_and(|c| items.contains(c)) {
            return;
        }
        let ix = prev_ix.unwrap_or(0).min(items.len().saturating_sub(1));
        self.cursor = items.get(ix).cloned();
    }

    /// The highlighted archived issue.
    pub fn selected_issue(&self) -> Option<&Issue> {
        match &self.cursor {
            Some(ArchiveItem::Issue(id)) => self.issues.iter().find(|i| i.id == *id),
            _ => None,
        }
    }

    /// Highlights `item`, scrolling it into view.
    fn set_cursor(&mut self, projects: &[Project], item: ArchiveItem) {
        let row = self
            .rows(projects)
            .iter()
            .position(|r| matches!(r, Row::Item(i) if *i == item));
        if let Some(row) = row {
            self.scroll.scroll_to_item(row);
        }
        self.cursor = Some(item);
    }

    /// Moves the highlight `delta` items, staying within the archive.
    /// False if it is empty.
    fn move_cursor(&mut self, projects: &[Project], delta: isize) -> bool {
        let items = self.items(projects);
        if items.is_empty() {
            return false;
        }
        let ix = match self.index(projects) {
            Some(ix) => (ix as isize + delta).clamp(0, items.len() as isize - 1) as usize,
            None => 0,
        };
        self.set_cursor(projects, items[ix].clone());
        true
    }
}

fn archived_projects(projects: &[Project]) -> impl Iterator<Item = &Project> {
    projects
        .iter()
        .filter(|p| p.status == ProjectStatus::Archived)
}

impl Workspace {
    /// Index of the highlighted item among the archive's items.
    pub(super) fn archive_index(&self) -> Option<usize> {
        self.archive.index(&self.projects)
    }

    /// The highlighted archived issue.
    pub(super) fn archive_selected_issue(&self) -> Option<Issue> {
        self.archive.selected_issue().cloned()
    }

    fn set_archive_cursor(&mut self, item: ArchiveItem, cx: &mut Context<Self>) {
        self.archive.set_cursor(&self.projects, item);
        cx.notify();
    }

    fn move_archive_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.archive.move_cursor(&self.projects, delta) {
            cx.notify();
        }
    }

    // ---- actions ------------------------------------------------------------

    pub(super) fn on_open_archive(
        &mut self,
        _: &workspace::OpenArchive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_detail(cx);
        self.showing_archive = true;
        self.footer.error = None;
        self.reload(cx);
        window.focus(&self.list_focus);
    }

    /// Back to the issue list, showing what it showed before.
    pub(super) fn close_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.showing_archive = false;
        window.focus(&self.list_focus);
        cx.notify();
    }

    fn on_close_archive(
        &mut self,
        _: &archive::Close,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_archive(window, cx);
    }

    fn on_archive_next(&mut self, _: &archive::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_archive_cursor(1, cx);
    }

    fn on_archive_previous(
        &mut self,
        _: &archive::SelectPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_archive_cursor(-1, cx);
    }

    /// Opens the menu of the highlighted item, at `position` (window
    /// coordinates) when opened with the mouse.
    fn show_archive_menu(
        &mut self,
        position: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.archive.cursor.clone() else {
            return;
        };
        let (title, entries): (String, Vec<MenuEntry>) = match &item {
            ArchiveItem::Project(name) => (
                name.clone(),
                vec![
                    (
                        "Set Status…",
                        Box::new(project::SetStatus {
                            name: Some(name.clone()),
                            status: None,
                        }),
                    ),
                    (
                        "Delete…",
                        Box::new(project::Delete {
                            name: Some(name.clone()),
                            confirmed: false,
                        }),
                    ),
                ],
            ),
            ArchiveItem::Issue(id) => (
                id.to_string(),
                vec![
                    ("Unarchive", Box::new(issue::Unarchive)),
                    (
                        "Delete…",
                        Box::new(issue::Delete {
                            id: Some(*id),
                            ..Default::default()
                        }),
                    ),
                ],
            ),
        };
        self.open_context_menu(
            &title,
            entries,
            MenuTarget::Archive(item),
            position,
            window,
            cx,
        );
    }

    fn on_show_archive_menu(
        &mut self,
        _: &archive::ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_archive_menu(None, window, cx);
    }

    fn set_archived(&mut self, archived: bool, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.target_issues(cx).iter().map(|i| i.id).collect();
        if !ids.is_empty() {
            self.update_issues(&ids, IssueChange::SetArchived(archived), cx);
        }
    }

    pub(super) fn on_archive_issue(
        &mut self,
        _: &issue::Archive,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_archived(true, cx);
    }

    pub(super) fn on_unarchive_issue(
        &mut self,
        _: &issue::Unarchive,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_archived(false, cx);
    }

    pub(super) fn on_delete_issue(
        &mut self,
        action: &issue::Delete,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut ids: Vec<IssueId> = action.id.into_iter().chain(action.ids.clone()).collect();
        if ids.is_empty() {
            ids = self.target_issues(cx).iter().map(|i| i.id).collect();
            if ids.is_empty() {
                return;
            }
        }
        if !action.confirmed {
            let (title, detail) = match ids.as_slice() {
                [id] => {
                    let Some(issue) = self.report(self.db.get_issue(*id), cx) else {
                        return;
                    };
                    (
                        format!("Delete issue {id}?"),
                        format!(
                            "“{}” is deleted for good, with its notes and attachments. \
                             This can't be undone.",
                            issue.title
                        ),
                    )
                }
                _ => (
                    format!("Delete {} issues?", ids.len()),
                    "They are deleted for good, with their notes and attachments. \
                     This can't be undone."
                        .to_string(),
                ),
            };
            let confirmation = Confirmation::new(title, "Delete")
                .detail(Some(detail))
                .destructive();
            let delete = issue::Delete {
                id: None,
                ids,
                confirmed: true,
            };
            return self.confirm(confirmation, Box::new(delete), window, cx);
        }
        if self.report(self.db.delete_issues(&ids), cx).is_some() {
            self.reload(cx);
        }
    }

    // ---- rendering ------------------------------------------------------------

    fn render_archive_item(
        &self,
        ix: usize,
        item: ArchiveItem,
        highlight: Option<(gpui::Hsla, gpui::Hsla)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme::current(cx);
        let row = div()
            .id(("archive", ix))
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_1()
            .when_some(highlight, |s, (bg, fg)| s.bg(bg).text_color(fg))
            .on_click(cx.listener({
                let item = item.clone();
                move |this, _: &ClickEvent, window, cx| {
                    this.set_archive_cursor(item.clone(), cx);
                    window.focus(&this.list_focus);
                }
            }))
            .on_mouse_down(MouseButton::Right, {
                let item = item.clone();
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.set_archive_cursor(item.clone(), cx);
                    this.show_archive_menu(Some(event.position), window, cx);
                })
            });
        let muted = highlight.map_or(t.colors.text_muted, |(_, fg)| fg);
        // The focused cursor's row, not the faint unfocused one.
        let painted = highlight.is_some_and(|(bg, _)| bg == t.colors.highlight);
        match item {
            ArchiveItem::Project(name) => {
                let count = self
                    .projects
                    .iter()
                    .find(|p| p.name == name)
                    .map_or(0, |p| p.issue_count);
                row.child(
                    div()
                        .w(px(20.))
                        .flex()
                        .flex_none()
                        .justify_center()
                        .child(project_status_icon(ProjectStatus::Archived, &t)),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .child(truncated_text(("archive-project-name", ix), name)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(muted)
                        .child(match count {
                            1 => "1 issue".to_string(),
                            n => format!("{n} issues"),
                        }),
                )
                .into_any_element()
            }
            ArchiveItem::Issue(id) => {
                let Some(issue) = self.archive.issues.iter().find(|i| i.id == id) else {
                    return row.into_any_element();
                };
                row.child(
                    div()
                        .w(px(20.))
                        .flex()
                        .flex_none()
                        .justify_center()
                        .child(status_icon(issue.status, &t)),
                )
                .child(
                    div()
                        .w(self.id_width)
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(muted)
                        .child(id.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(MIN_TITLE_WIDTH))
                        .truncate()
                        .child(truncated_text(
                            ("archive-issue-title", id.0 as u64),
                            issue.title.clone(),
                        )),
                )
                .child(self.issue_chips(issue, painted, &t))
                .into_any_element()
            }
        }
    }

    /// Takes the place of the new-issue input and the issue list.
    pub(super) fn render_archive(
        &self,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = theme::current(cx);
        let menu_item = match &self.modal {
            Some(OpenModal {
                modal:
                    Modal::ContextMenu {
                        target: MenuTarget::Archive(item),
                        ..
                    },
                ..
            }) => Some(item.clone()),
            _ => None,
        };
        let rows = self.archive.rows(&self.projects);
        let empty = rows.is_empty();
        let count = self.archive.items(&self.projects).len();
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(ix, row)| match row {
                Row::Heading(text) => div()
                    .px_4()
                    .pt_3()
                    .pb_1()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.colors.text_muted)
                    .child(text.to_uppercase())
                    .into_any_element(),
                Row::Item(item) => {
                    let highlight = if menu_item.as_ref() == Some(&item)
                        || (list_focused && self.archive.cursor.as_ref() == Some(&item))
                    {
                        Some((t.colors.highlight, t.colors.highlight_text))
                    } else if self.archive.cursor.as_ref() == Some(&item) {
                        Some((t.colors.hover, t.colors.text))
                    } else {
                        None
                    };
                    self.render_archive_item(ix, item, highlight, cx)
                }
            })
            .collect();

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
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Archive"))
                    .child(
                        div()
                            .ml_3()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.colors.text_muted)
                            .child("Right-click an item to delete it or bring it back."),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .pl_3()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(t.colors.text_muted)
                            .child(count.to_string()),
                    ),
            )
            .child(
                div()
                    .id("archive")
                    .key_context(CONTEXT)
                    .track_focus(&self.list_focus)
                    .on_action(cx.listener(Self::on_archive_next))
                    .on_action(cx.listener(Self::on_archive_previous))
                    .on_action(cx.listener(Self::on_show_archive_menu))
                    .on_action(cx.listener(Self::on_close_archive))
                    .on_action(cx.listener(Self::on_unarchive_issue))
                    .on_action(cx.listener(Self::on_delete_issue))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.archive.scroll)
                    .pb_1()
                    .children(rows)
                    .when(empty, |s| {
                        s.child(
                            div()
                                .px_4()
                                .py_2()
                                .text_color(t.colors.text_muted)
                                .child("Nothing archived."),
                        )
                    }),
            )
    }
}
