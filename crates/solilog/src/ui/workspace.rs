//! The main window: sidebar, new-issue input, issue list (or the archive, or
//! an open issue), modals (command palette, pickers) and a footer (errors,
//! context, shortcuts).
//!
//! Every user-facing behavior here is an action handler (see `actions.rs`);
//! mouse handlers only select things and dispatch the same actions.

mod archive;
mod backup;
mod chip_row;
mod cli_install;
mod decisions;
mod dependency;
mod detail;
mod filter;
mod history;
mod label_header;
mod list;
mod manage;
mod path_chips;
mod project_header;
mod scope;
mod search;
mod section;
mod settings;
mod sidebar;
mod skill_update;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Action, AnyView, App, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    KeyBinding, MouseButton, MouseDownEvent, Pixels, Point, SharedString, Subscription, Task,
    Window, anchored, deferred, div, prelude::*, px, relative, svg,
};
use solilog_core::{
    Actor, Db, Issue, IssueChange, IssueEdit, IssueFilter, IssueId, Label, NewProject, Placement,
    Project, ReviewSettings, RevisionId, Status, View,
};

use super::actions::{
    self, command_palette, humanize_action_name,
    issue::{self, AddLabel, AddToProject, Edit, RemoveFromProject, RemoveLabel, SetStatus},
    issue_list, status, view,
    workspace::{
        OpenDatabaseDirectory, OpenKeymap, OpenThemesDirectory, OpenUrl, ReloadKeymap, SetTheme,
    },
};
use super::confirm::{ConfirmDialog, ConfirmEvent, Confirmation};
use super::keymap;
use super::picker::{Picker, PickerEvent, PickerItem};
use super::status_icon::status_icon;
use super::text_input::{Submit, TextInput};
use super::tooltip::{tooltip, truncated_text};
use super::{SHOW_IN_FILE_MANAGER, assets, theme};
use archive::{ArchiveItem, ArchiveState};
use chip_row::chip_row;
use detail::IssueDetail;
use list::ListState;
use project_header::ProjectDescription;
use scope::Scope;
use settings::SettingsState;
use sidebar::{SidebarItem, SidebarState};

/// How often to check the database (and keymap file) for outside changes.
const POLL_INTERVAL: Duration = Duration::from_millis(500);

enum Modal {
    CommandPalette {
        picker: Entity<Picker>,
        actions: Vec<Box<dyn Action>>,
    },
    StatusPicker {
        picker: Entity<Picker>,
        issue_ids: Vec<IssueId>,
    },
    Relation {
        picker: Entity<Picker>,
        issue_ids: Vec<IssueId>,
        relation: Relation,
        /// Label or project names, by picker index.
        names: Vec<String>,
    },
    /// A picker whose items each dispatch an action (open view, project…).
    ActionPicker {
        picker: Entity<Picker>,
        actions: Vec<Box<dyn Action>>,
        /// Builds the action for the "Create …" row from the typed text.
        create: Option<CreateAction>,
    },
    /// Issues to add as dependencies of the target issues, or to remove
    /// (see `dependency.rs`).
    Dependency {
        picker: Entity<Picker>,
        issue_ids: Vec<IssueId>,
        add: bool,
        /// Issues, by picker index.
        on: Vec<IssueId>,
    },
    /// An issue's revisions (see `history.rs`).
    History {
        picker: Entity<Picker>,
        revisions: Vec<RevisionId>,
    },
    /// Quick search (see `search.rs`).
    Search {
        picker: Entity<Picker>,
        /// The issues found for the current query, by picker index.
        ids: Rc<RefCell<Vec<IssueId>>>,
    },
    /// The actions of a sidebar row or archived item.
    ContextMenu {
        picker: Entity<Picker>,
        actions: Vec<Box<dyn Action>>,
        target: MenuTarget,
        /// Where it was opened with the mouse (window coordinates); centered
        /// like other pickers otherwise.
        position: Option<Point<Pixels>>,
    },
    /// A yes/no question before an action (see `confirm.rs`).
    Confirm {
        dialog: Entity<ConfirmDialog>,
        /// Dispatched when confirmed.
        action: Box<dyn Action>,
    },
}

type CreateAction = Box<dyn Fn(String) -> Box<dyn Action>>;

/// A context menu entry: its label and the action it dispatches.
type MenuEntry = (&'static str, Box<dyn Action>);

/// What a context menu is about (highlighted while the menu is open).
#[derive(Clone, Debug, PartialEq, Eq)]
enum MenuTarget {
    Sidebar(SidebarItem),
    Archive(ArchiveItem),
    Issue(IssueId),
}

/// A change to an issue's labels or projects, each an action that picks the
/// label or project interactively when not given one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Relation {
    AddLabel,
    RemoveLabel,
    AddToProject,
    RemoveFromProject,
}

impl Relation {
    fn placeholder(self) -> &'static str {
        match self {
            Relation::AddLabel => "Add label…",
            Relation::RemoveLabel => "Remove label…",
            Relation::AddToProject => "Add to project…",
            Relation::RemoveFromProject => "Remove from project…",
        }
    }

    /// Prefix of the picker's "Create …" row, for relations that can create.
    fn create_label(self) -> Option<&'static str> {
        match self {
            Relation::AddLabel => Some("Create label"),
            Relation::AddToProject => Some("Create project"),
            Relation::RemoveLabel | Relation::RemoveFromProject => None,
        }
    }

    fn change(self, name: String) -> IssueChange {
        let names = vec![name];
        match self {
            Relation::AddLabel => IssueChange::AddLabels(names),
            Relation::RemoveLabel => IssueChange::RemoveLabels(names),
            Relation::AddToProject => IssueChange::AddToProjects(names),
            Relation::RemoveFromProject => IssueChange::RemoveFromProjects(names),
        }
    }
}

/// What a modal shows.
enum ModalContent<'a> {
    Picker(&'a Entity<Picker>),
    Dialog(&'a Entity<ConfirmDialog>),
}

impl Modal {
    fn content(&self) -> ModalContent<'_> {
        match self {
            Modal::CommandPalette { picker, .. }
            | Modal::StatusPicker { picker, .. }
            | Modal::Relation { picker, .. }
            | Modal::Dependency { picker, .. }
            | Modal::ActionPicker { picker, .. }
            | Modal::History { picker, .. }
            | Modal::Search { picker, .. }
            | Modal::ContextMenu { picker, .. } => ModalContent::Picker(picker),
            Modal::Confirm { dialog, .. } => ModalContent::Dialog(dialog),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.content() {
            ModalContent::Picker(picker) => picker.focus_handle(cx),
            ModalContent::Dialog(dialog) => dialog.focus_handle(cx),
        }
    }

    fn view(&self) -> AnyView {
        match self.content() {
            ModalContent::Picker(picker) => picker.clone().into(),
            ModalContent::Dialog(dialog) => dialog.clone().into(),
        }
    }
}

/// What the footer says, instead of context about the list.
#[derive(Default)]
struct FooterMessages {
    /// The last error; shown until the next successful operation.
    error: Option<String>,
    /// News about the last command (e.g. a backup made), shown until the
    /// next error or successful operation.
    notice: Option<String>,
}

impl FooterMessages {
    fn clear(&mut self) {
        self.error = None;
        self.notice = None;
    }
}

/// What the main pane shows when no issue is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    /// The issue list (with the new-issue input and the scope's header).
    #[default]
    Issues,
    /// See `archive.rs`.
    Archive,
    /// See `settings.rs`.
    Settings,
}

struct OpenModal {
    modal: Modal,
    /// Focus to restore when the modal closes.
    restore_focus: Option<FocusHandle>,
    _subscription: Subscription,
}

pub struct Workspace {
    db: Db,
    /// Cache of the database (like the fields below); reloaded whenever it
    /// changes.
    list: ListState,
    /// Every issue but archived ones, for the sidebar's counts.
    all_issues: Vec<Issue>,
    archive: ArchiveState,
    /// Width of the issue id column (list, archive, dependencies): fits
    /// the widest id in the database. Updated on every render.
    id_width: Pixels,
    /// Width of the open issue's side pane, as the user dragged it (saved
    /// in the database; see `detail/aside.rs`).
    aside_width: f32,
    /// Long lists of decisions show only their first few (saved in the
    /// database; see `decisions.rs`).
    decisions_folded: bool,
    views: Vec<View>,
    /// Including done and archived ones.
    projects: Vec<Project>,
    labels: Vec<Label>,
    data_version: i64,
    /// What the issue list shows. Re-read on every reload, so outside
    /// edits (e.g. from the CLI) apply.
    scope: Scope,
    input: Entity<TextInput>,
    list_focus: FocusHandle,
    sidebar: SidebarState,
    /// What had focus when the footer was last rendered.
    footer_focus: Option<FocusHandle>,
    /// What takes the place of the issue list (the archive, the settings);
    /// `scope` is kept for when it closes.
    page: Page,
    settings: SettingsState,
    /// Which agent work waits for the user (see `solilog_core::ReviewSettings`).
    review: ReviewSettings,
    /// The open issue, shown in place of the list (or the archive).
    detail: Option<IssueDetail>,
    /// The description field of the project header.
    project_description: ProjectDescription,
    /// The decisions shown in the label or project header (see
    /// `decisions.rs`).
    scope_decisions: Vec<solilog_core::Decision>,
    modal: Option<OpenModal>,
    footer: FooterMessages,
    _poll: Task<()>,
    _auto_backups: Task<()>,
    _skill_update: Task<()>,
}

impl Workspace {
    pub fn new(db: Db, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("New issue…", cx));
        cx.subscribe_in(&input, window, |this, input, _: &Submit, _, cx| {
            let title = input.read(cx).text().to_owned();
            if title.trim().is_empty() {
                return;
            }
            // On failure the text stays in the input so nothing is lost.
            if let Some(issue) = this.report(this.db.create_issue(&this.new_issue(title)), cx) {
                input.update(cx, |input, cx| input.clear(cx));
                // Show it, even if its section was collapsed.
                if this.list.collapsed_statuses.contains(&issue.status) {
                    this.report(this.db.set_status_collapsed(issue.status, false), cx);
                }
                this.list.selected = Some(issue.id);
                this.reload(cx);
            }
        })
        .detach();

        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let alive = this.update(cx, |this, cx| {
                    keymap::reload_if_changed(cx);
                    if theme::reload_if_changed(cx) {
                        cx.notify();
                    }
                    if this.db.data_version().ok() != Some(this.data_version) {
                        this.reload(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        // When the focused element goes away (e.g. the open issue was
        // deleted), focus the list.
        cx.on_focus_lost(window, |this, window, _| window.focus(&this.list_focus))
            .detach();
        cx.on_app_quit(|this, cx| {
            this.save_detail(false, cx);
            this.save_project_description(cx);
            async {}
        })
        .detach();

        let aside_width = db
            .aside_width()
            .ok()
            .flatten()
            .unwrap_or(detail::aside::DEFAULT_WIDTH);
        let decisions_folded = db.decisions_folded().unwrap_or(true);
        let mut this = Self {
            db,
            aside_width,
            decisions_folded,
            list: ListState::default(),
            all_issues: Vec::new(),
            archive: ArchiveState::default(),
            id_width: px(0.),
            views: Vec::new(),
            projects: Vec::new(),
            labels: Vec::new(),
            data_version: 0,
            scope: Scope::default(),
            input,
            list_focus: cx.focus_handle(),
            sidebar: SidebarState::new(cx.focus_handle()),
            footer_focus: None,
            page: Page::Issues,
            settings: SettingsState::default(),
            review: ReviewSettings::default(),
            detail: None,
            project_description: ProjectDescription::new(window, cx),
            scope_decisions: Vec::new(),
            modal: None,
            footer: FooterMessages::default(),
            _poll: poll,
            _auto_backups: Self::auto_backups(cx),
            _skill_update: Self::update_skills(cx),
        };
        this.reload(cx);
        if let Some(id) = std::env::var("SOLILOG_OPEN_ISSUE")
            .ok()
            .and_then(|raw| raw.parse::<IssueId>().ok())
        {
            this.open_issue(id, window, cx);
        } else if std::env::var_os("SOLILOG_OPEN_SETTINGS").is_some() {
            // For screenshots, like `SOLILOG_OPEN_ISSUE`.
            this.on_open_settings(&actions::workspace::OpenSettings, window, cx);
        } else if this.list.issues.is_empty() {
            window.focus(&this.input.focus_handle(cx));
        } else {
            window.focus(&this.list_focus);
        }
        this
    }

    /// Records an error for display; returns the success value otherwise.
    fn report<T>(&mut self, result: anyhow::Result<T>, cx: &mut Context<Self>) -> Option<T> {
        match result {
            Ok(value) => {
                self.footer.clear();
                Some(value)
            }
            Err(err) => {
                self.footer.error = Some(format!("{err:#}"));
                cx.notify();
                None
            }
        }
    }

    /// Re-reads everything from the database (the source of truth).
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.data_version = self.db.data_version().unwrap_or_default();
        let prev_ix = self.list.selected_index();
        let prev_archive_ix = self.archive_index();
        let scope_error = self.refresh_scope();
        let sidebar_data = self
            .db
            .list_issues(&IssueFilter::default())
            .and_then(|issues| {
                Ok((
                    issues,
                    self.db.list_archived_issues(&IssueFilter::default())?,
                    self.db.list_views()?,
                    self.db.list_projects(true)?,
                    self.db.list_labels()?,
                    self.db.collapsed_statuses()?,
                    self.db.review_settings()?,
                ))
            });
        let loaded = self.report(sidebar_data, cx);
        let loaded_ok = loaded.is_some();
        if let Some((all_issues, archived_issues, views, projects, labels, collapsed, review)) =
            loaded
        {
            self.review = review;
            self.list.collapsed_statuses = collapsed;
            self.all_issues = all_issues;
            self.archive.issues = archived_issues;
            self.views = views;
            self.projects = projects;
            self.labels = labels;
        }
        self.archive.fix_cursor(&self.projects, prev_archive_ix);
        if self.page == Page::Settings {
            self.refresh_settings();
        }
        self.refresh_detail(cx);
        self.refresh_project_description(cx);
        self.refresh_scope_decisions();
        // The scope's issues come from all of them (loaded once, above);
        // after a failed load they would be stale.
        let scope_issues = if loaded_ok {
            let filtered = self.db.filter_issues(&self.all_issues, &self.scope.filter);
            self.report(filtered, cx)
        } else {
            None
        };
        let Some(issues) = scope_issues else {
            self.list.clear();
            return;
        };
        self.list.set_issues(issues, prev_ix);
        if scope_error.is_some() {
            self.footer.error = scope_error;
        }
        if !self.sidebar_items().contains(&self.sidebar.cursor) {
            self.sidebar.cursor = self.active_sidebar_item();
        }
        cx.notify();
    }

    /// Highlights the issue at `ix`; a later range selection starts there.
    fn select_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.list.select(ix) {
            cx.notify();
        }
    }

    /// Moves the highlight to `ix`, selecting the issues from the anchor
    /// (where the range started) to it, instead of the previous range.
    fn extend_selection_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.list.extend_selection_to(ix) {
            cx.notify();
        }
    }

    // ---- modals ---------------------------------------------------------

    fn open_modal(
        &mut self,
        picker: Entity<Picker>,
        make: impl FnOnce(Entity<Picker>) -> Modal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let restore_focus = window.focused(cx);
        let subscription = cx.subscribe_in(&picker, window, Self::on_picker_event);
        window.focus(&picker.focus_handle(cx));
        self.modal = Some(OpenModal {
            modal: make(picker),
            restore_focus,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Modal> {
        let open = self.modal.take()?;
        let focus = open
            .restore_focus
            .filter(|f| *f != open.modal.focus_handle(cx))
            .unwrap_or_else(|| self.list_focus.clone());
        window.focus(&focus);
        cx.notify();
        Some(open.modal)
    }

    fn on_picker_event(
        &mut self,
        _: &Entity<Picker>,
        event: &PickerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = self.close_modal(window, cx) else {
            return;
        };
        match (modal, event) {
            (_, PickerEvent::Dismissed) => {}
            (Modal::CommandPalette { actions, .. }, PickerEvent::Confirmed(ix)) => {
                // Focus has been restored, so the action reaches the same
                // handlers it would have reached from a key binding.
                window.dispatch_action(actions[*ix].boxed_clone(), cx);
            }
            (Modal::StatusPicker { issue_ids, .. }, PickerEvent::Confirmed(ix)) => {
                self.set_status(&issue_ids, Status::ALL[*ix], cx);
            }
            (
                Modal::Relation {
                    issue_ids,
                    relation,
                    names,
                    ..
                },
                PickerEvent::Confirmed(ix),
            ) => {
                self.apply_relation(relation, &issue_ids, names[*ix].clone(), cx);
            }
            (
                Modal::Relation {
                    issue_ids,
                    relation,
                    ..
                },
                PickerEvent::Create(name),
            ) => {
                if relation == Relation::AddToProject
                    && self
                        .report(self.db.create_project(&NewProject::new(name.clone())), cx)
                        .is_none()
                {
                    return;
                }
                self.apply_relation(relation, &issue_ids, name.clone(), cx);
            }
            (
                Modal::ActionPicker { actions, .. } | Modal::ContextMenu { actions, .. },
                PickerEvent::Confirmed(ix),
            ) => {
                window.dispatch_action(actions[*ix].boxed_clone(), cx);
            }
            (
                Modal::ActionPicker {
                    create: Some(create),
                    ..
                },
                PickerEvent::Create(text),
            ) => {
                window.dispatch_action(create(text.clone()), cx);
            }
            (
                Modal::Dependency {
                    issue_ids, add, on, ..
                },
                PickerEvent::Confirmed(ix),
            ) => {
                self.apply_dependency(add, &issue_ids, on[*ix], cx);
            }
            (Modal::History { revisions, .. }, PickerEvent::Confirmed(ix)) => {
                self.restore_revision(revisions[*ix], cx);
            }
            (Modal::Search { ids, .. }, PickerEvent::Confirmed(ix)) => {
                let id = ids.borrow().get(*ix).copied();
                if let Some(id) = id {
                    self.open_search_result(id, window, cx);
                }
            }
            (_, PickerEvent::Create(_)) => {}
            (Modal::Confirm { .. }, _) => {}
        }
    }

    /// Asks `confirmation`; dispatches `action` if confirmed (an action's
    /// `confirmed: true` variant, so its handler then does the work).
    fn confirm(
        &mut self,
        confirmation: Confirmation,
        action: Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| ConfirmDialog::new(confirmation, cx));
        let restore_focus = window.focused(cx);
        let subscription = cx.subscribe_in(&dialog, window, Self::on_confirm_event);
        window.focus(&dialog.focus_handle(cx));
        self.modal = Some(OpenModal {
            modal: Modal::Confirm { dialog, action },
            restore_focus,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn on_confirm_event(
        &mut self,
        _: &Entity<ConfirmDialog>,
        event: &ConfirmEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Modal::Confirm { action, .. }) = self.close_modal(window, cx) else {
            return;
        };
        if matches!(event, ConfirmEvent::Confirmed) {
            // Focus has been restored, as for a picker's actions.
            window.dispatch_action(action, cx);
        }
    }

    fn toggle_command_palette(
        &mut self,
        _: &command_palette::Toggle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.modal,
            Some(OpenModal {
                modal: Modal::CommandPalette { .. },
                ..
            })
        ) {
            self.close_modal(window, cx);
            return;
        }
        self.close_modal(window, cx);

        let mut entries: Vec<(String, Box<dyn Action>)> = window
            .available_actions(cx)
            .into_iter()
            .filter(|a| actions::is_palette_visible(a.name()))
            .map(|a| (humanize_action_name(a.name()), a))
            .collect();
        // Every saved view is a command of its own.
        if entries.iter().any(|(_, a)| a.name() == "view::Open")
            && let Ok(views) = self.db.list_views()
        {
            entries.extend(views.into_iter().map(|v| {
                let label = format!("View: Open › {}", v.name);
                let action = view::Open { name: Some(v.name) };
                (label, Box::new(action) as Box<dyn Action>)
            }));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        // Hints are the bindings that would run the action from where the
        // palette was opened (bindings can be specific to nested contexts).
        let focused = window.focused(cx);
        let items = entries
            .iter()
            .map(|(label, action)| {
                let binding = simplest_binding(action.as_ref(), focused.as_ref(), window);
                let hint = binding.map(|b| keystrokes_text(&b));
                PickerItem::new(label.clone()).hint(hint)
            })
            .collect();
        let actions = entries.into_iter().map(|(_, a)| a).collect();
        let picker = cx.new(|cx| Picker::new("Run a command…", items, 0, cx));
        self.open_modal(
            picker,
            |picker| Modal::CommandPalette { picker, actions },
            window,
            cx,
        );
    }

    fn open_status_picker(
        &mut self,
        issues: &[Issue],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = theme::current(cx);
        let items = Status::ALL
            .into_iter()
            .map(|s| {
                let t = t.clone();
                PickerItem::new(s.label()).icon(move || status_icon(s, &t))
            })
            .collect();
        // The issues' status, if they share one.
        let current = Status::ALL
            .iter()
            .position(|s| issues.iter().all(|i| i.status == *s));
        let picker = cx.new(|cx| {
            Picker::new(
                &format!("Change status{}…", of_issues(issues)),
                items,
                current.unwrap_or(0),
                cx,
            )
        });
        let issue_ids = issues.iter().map(|i| i.id).collect();
        self.open_modal(
            picker,
            |picker| Modal::StatusPicker { picker, issue_ids },
            window,
            cx,
        );
    }

    fn open_relation_picker(
        &mut self,
        relation: Relation,
        issues: &[Issue],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        fn labels(issue: &Issue) -> &[String] {
            &issue.labels
        }
        fn projects(issue: &Issue) -> &[String] {
            &issue.projects
        }
        type Names = fn(&Issue) -> &[String];
        // Names to add: those not every issue has already.
        let not_on_all = |all: Vec<String>, current: Names| {
            all.into_iter()
                .filter(|name| {
                    !issues
                        .iter()
                        .all(|i| current(i).iter().any(|c| c.eq_ignore_ascii_case(name)))
                })
                .collect::<Vec<_>>()
        };
        // Names to remove: those any issue has.
        let on_any = |current: Names| {
            let names: BTreeSet<_> = issues.iter().flat_map(|i| current(i).to_vec()).collect();
            names.into_iter().collect::<Vec<_>>()
        };
        let names = match relation {
            Relation::AddLabel => {
                let Some(all) = self.report(self.db.list_labels(), cx) else {
                    return;
                };
                not_on_all(all.into_iter().map(|l| l.name).collect(), labels)
            }
            Relation::AddToProject => {
                let Some(all) = self.report(self.db.list_projects(false), cx) else {
                    return;
                };
                not_on_all(all.into_iter().map(|p| p.name).collect(), projects)
            }
            Relation::RemoveLabel => on_any(labels),
            Relation::RemoveFromProject => on_any(projects),
        };
        if names.is_empty() && relation.create_label().is_none() {
            let what = match relation {
                Relation::RemoveLabel => "no labels",
                _ => "no projects",
            };
            self.footer.error = Some(match issues {
                [issue] => format!("{} has {what}", issue.id),
                _ => format!("The selected issues have {what}"),
            });
            cx.notify();
            return;
        }
        let items = names.iter().map(|n| PickerItem::new(n.clone())).collect();
        let placeholder = relation
            .placeholder()
            .replace('…', &format!("{}…", of_issues(issues)));
        let picker = cx.new(|cx| {
            let picker = Picker::new(&placeholder, items, 0, cx);
            match relation.create_label() {
                Some(label) => picker.creatable(label),
                None => picker,
            }
        });
        let issue_ids = issues.iter().map(|i| i.id).collect();
        self.open_modal(
            picker,
            |picker| Modal::Relation {
                picker,
                issue_ids,
                relation,
                names,
            },
            window,
            cx,
        );
    }

    // ---- domain actions ---------------------------------------------------

    /// The selected issue: the open one, else the highlighted one (in the
    /// archive, the highlighted archived issue).
    fn selected_issue(&mut self, cx: &mut Context<Self>) -> Option<Issue> {
        let issue = if let Some(detail) = &self.detail {
            Some(detail.issue().clone())
        } else if self.page == Page::Archive {
            self.archive_selected_issue()
        } else if self.page == Page::Settings {
            None
        } else {
            self.list.highlighted().cloned()
        };
        if issue.is_none() {
            self.footer.error = Some("No issue selected".into());
            cx.notify();
        }
        issue
    }

    /// What issue commands act on: the open issue, else the selected
    /// issues, in list order, or else the highlighted one (in the archive,
    /// the highlighted archived issue). Empty, with an error shown, when
    /// there is none.
    fn target_issues(&mut self, cx: &mut Context<Self>) -> Vec<Issue> {
        if self.detail.is_none() && self.page == Page::Issues && !self.list.selection.is_empty() {
            return self
                .list
                .issues
                .iter()
                .filter(|i| self.list.selection.contains(&i.id))
                .cloned()
                .collect();
        }
        self.selected_issue(cx).into_iter().collect()
    }

    fn update_issues(&mut self, ids: &[IssueId], change: IssueChange, cx: &mut Context<Self>) {
        if self
            .report(self.db.update_issues(ids, &change), cx)
            .is_some()
        {
            self.reload(cx);
        }
    }

    fn apply_relation(
        &mut self,
        relation: Relation,
        ids: &[IssueId],
        name: String,
        cx: &mut Context<Self>,
    ) {
        self.update_issues(ids, relation.change(name), cx);
    }

    /// Applies `relation` to the target issues, or opens a picker when no
    /// name is given.
    fn on_relation(
        &mut self,
        relation: Relation,
        name: Option<&String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let issues = self.target_issues(cx);
        if issues.is_empty() {
            return;
        }
        match name {
            Some(name) => {
                let ids: Vec<_> = issues.iter().map(|i| i.id).collect();
                self.apply_relation(relation, &ids, name.clone(), cx);
            }
            None => self.open_relation_picker(relation, &issues, window, cx),
        }
    }

    fn on_add_label(&mut self, action: &AddLabel, window: &mut Window, cx: &mut Context<Self>) {
        self.on_relation(Relation::AddLabel, action.label.as_ref(), window, cx);
    }

    fn on_remove_label(
        &mut self,
        action: &RemoveLabel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_relation(Relation::RemoveLabel, action.label.as_ref(), window, cx);
    }

    fn on_add_to_project(
        &mut self,
        action: &AddToProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_relation(Relation::AddToProject, action.project.as_ref(), window, cx);
    }

    fn on_remove_from_project(
        &mut self,
        action: &RemoveFromProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_relation(
            Relation::RemoveFromProject,
            action.project.as_ref(),
            window,
            cx,
        );
    }

    fn set_status(&mut self, ids: &[IssueId], status: Status, cx: &mut Context<Self>) {
        self.update_issues(ids, IssueChange::SetStatus(status), cx);
    }

    fn on_set_status(&mut self, action: &SetStatus, window: &mut Window, cx: &mut Context<Self>) {
        let issues = self.target_issues(cx);
        if issues.is_empty() {
            return;
        }
        match action.status {
            Some(status) => {
                let ids: Vec<_> = issues.iter().map(|i| i.id).collect();
                self.set_status(&ids, status, cx);
            }
            None => self.open_status_picker(&issues, window, cx),
        }
    }

    /// Edits one issue: the action's, else the single target issue.
    fn on_edit_issue(&mut self, action: &Edit, window: &mut Window, cx: &mut Context<Self>) {
        let issue = match action.id {
            Some(id) => self.report(self.db.get_issue(id), cx),
            None => match self.target_issues(cx).as_slice() {
                [] => None,
                [issue] => Some(issue.clone()),
                _ => {
                    self.footer.error = Some("Select a single issue to edit".into());
                    cx.notify();
                    None
                }
            },
        };
        let Some(issue) = issue else {
            return;
        };
        if action.title.is_none() && action.description.is_none() {
            return self.show_issue(issue.id, window, cx);
        };
        let edit = IssueEdit {
            title: action.title.clone(),
            description: action.description.clone(),
            ..Default::default()
        };
        if self
            .report(self.db.edit_issue(issue.id, &edit), cx)
            .is_some()
        {
            self.reload(cx);
        }
    }

    /// Opens the menu of the target issues, at `position` (window
    /// coordinates) when opened with the mouse.
    fn show_issue_menu(
        &mut self,
        position: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let issues = self.target_issues(cx);
        let Some(first) = issues.first() else {
            return;
        };
        let highlighted = self.list.selected.unwrap_or(first.id);
        let mut entries: Vec<MenuEntry> = Vec::new();
        if let [issue] = issues.as_slice() {
            if self.detail.is_none() {
                entries.push(("Open", Box::new(issue::Open { id: Some(issue.id) })));
            }
            let edit = Edit {
                id: Some(issue.id),
                ..Default::default()
            };
            entries.push(("Edit", Box::new(edit)));
        }
        let copy = if issues.len() == 1 {
            "Copy ID"
        } else {
            "Copy IDs"
        };
        entries.push((copy, Box::new(issue::CopyId)));
        if issues.len() == 1 {
            entries.push(("History…", Box::new(issue::ShowHistory)));
        }
        if issues.iter().any(|i| i.status == Status::InReview) {
            entries.push(("Approve", Box::new(issue::Approve)));
            entries.push(("Send Back…", Box::new(issue::SendBack::default())));
        }
        if issues.iter().any(|i| i.awaiting_triage) {
            entries.push(("Accept", Box::new(issue::MarkReviewed)));
            entries.push(("Decline", Box::new(issue::Decline)));
        } else if issues.iter().any(|i| i.unreviewed) {
            entries.push(("Mark Reviewed", Box::new(issue::MarkReviewed)));
        }
        entries.push(("Set Status…", Box::new(SetStatus::default())));
        entries.push(("Add Label…", Box::new(AddLabel::default())));
        if issues.iter().any(|i| !i.labels.is_empty()) {
            entries.push(("Remove Label…", Box::new(RemoveLabel::default())));
        }
        entries.push(("Add to Project…", Box::new(AddToProject::default())));
        if issues.iter().any(|i| !i.projects.is_empty()) {
            entries.push((
                "Remove from Project…",
                Box::new(RemoveFromProject::default()),
            ));
        }
        entries.push(("Add Dependency…", Box::new(issue::AddDependency::default())));
        if issues.iter().any(|i| !i.depends_on.is_empty()) {
            entries.push((
                "Remove Dependency…",
                Box::new(issue::RemoveDependency::default()),
            ));
        }
        entries.push(("Archive", Box::new(issue::Archive)));
        entries.push((
            "Delete…",
            Box::new(issue::Delete {
                ids: issues.iter().map(|i| i.id).collect(),
                ..Default::default()
            }),
        ));
        let title = match issues.as_slice() {
            [issue] => issue.id.to_string(),
            _ => format!("{} issues", issues.len()),
        };
        // The entries act on the open issue, or the selection from the issue list.
        let focus = match &self.detail {
            Some(detail) => detail.focus_handle().clone(),
            None => self.list_focus.clone(),
        };
        window.focus(&focus);
        self.open_context_menu(
            &title,
            entries,
            MenuTarget::Issue(highlighted),
            position,
            window,
            cx,
        );
    }

    fn on_open_url(&mut self, action: &OpenUrl, _: &mut Window, cx: &mut Context<Self>) {
        cx.open_url(&action.url);
    }

    fn on_copy_issue_id(&mut self, _: &issue::CopyId, _: &mut Window, cx: &mut Context<Self>) {
        let issues = self.target_issues(cx);
        if issues.is_empty() {
            return;
        }
        let ids: Vec<String> = issues.iter().map(|i| i.id.to_string()).collect();
        let ids = ids.join(", ");
        cx.write_to_clipboard(ClipboardItem::new_string(ids.clone()));
        self.footer.error = None;
        self.footer.notice = Some(format!("Copied {ids}"));
        cx.notify();
    }

    fn on_mark_reviewed(
        &mut self,
        _: &issue::MarkReviewed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<IssueId> = self
            .target_issues(cx)
            .into_iter()
            .filter(|i| i.unreviewed || i.awaiting_triage)
            .map(|i| i.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let from = self.review_position(&ids);
        if self
            .report(self.db.mark_issues_reviewed(&ids), cx)
            .is_some()
        {
            self.reload(cx);
            let notice = match ids.as_slice() {
                [id] => format!("Marked {id} reviewed"),
                many => format!("Marked {} issues reviewed", many.len()),
            };
            self.advance_after_review(from, notice, window, cx);
        }
    }

    fn on_mark_all_reviewed(
        &mut self,
        action: &issue::MarkAllReviewed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The Unreviewed view may be narrowed by filters: what it lists.
        let filter = if self.page == Page::Issues
            && self.detail.is_none()
            && matches!(self.scope.source, scope::Source::Unreviewed)
        {
            self.scope.filter.clone()
        } else {
            IssueFilter {
                unreviewed: true,
                ..Default::default()
            }
        };
        let Some(listed) = self.report(self.db.list_issues(&filter), cx) else {
            return;
        };
        let ids: Vec<IssueId> = listed
            .into_iter()
            .filter(|i| i.unreviewed)
            .map(|i| i.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        if !action.confirmed {
            let (title, detail) = match ids.as_slice() {
                [id] => (
                    format!("Mark {id} as reviewed?"),
                    "An agent's next change to it marks it unreviewed again.",
                ),
                many => (
                    format!("Mark {} issues as reviewed?", many.len()),
                    "An agent's next change to one marks it unreviewed again.",
                ),
            };
            let confirmation = Confirmation::new(title, "Mark Reviewed").detail(Some(detail));
            let confirm = issue::MarkAllReviewed { confirmed: true };
            return self.confirm(confirmation, Box::new(confirm), window, cx);
        }
        if self
            .report(self.db.mark_issues_reviewed(&ids), cx)
            .is_some()
        {
            self.reload(cx);
            self.footer.notice = Some(match ids.as_slice() {
                [id] => format!("Marked {id} reviewed"),
                many => format!("Marked {} issues reviewed", many.len()),
            });
            cx.notify();
        }
    }

    fn on_show_issue_menu(
        &mut self,
        _: &issue_list::ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_issue_menu(None, window, cx);
    }

    /// Back to the issue list from the archive or the settings, showing
    /// what it showed before.
    fn close_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Issues {
            self.page = Page::Issues;
            window.focus(&self.list_focus);
            cx.notify();
        }
    }

    fn on_new_issue(&mut self, _: &issue::New, window: &mut Window, cx: &mut Context<Self>) {
        self.close_modal(window, cx);
        self.close_detail(cx);
        self.close_page(window, cx);
        window.focus(&self.input.focus_handle(cx));
    }

    fn on_open_keymap(&mut self, _: &OpenKeymap, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.report(keymap::ensure_user_keymap(), cx) {
            cx.open_with_system(&path);
        }
    }

    fn on_open_database_directory(
        &mut self,
        _: &OpenDatabaseDirectory,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = anyhow::Context::context(self.db.path(), "the database is in memory");
        if let Some(path) = self.report(path, cx) {
            cx.reveal_path(&path);
        }
    }

    fn on_reload_keymap(&mut self, _: &ReloadKeymap, _: &mut Window, cx: &mut Context<Self>) {
        keymap::load(cx);
    }

    fn on_open_themes_directory(
        &mut self,
        _: &OpenThemesDirectory,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dir) = self.report(theme::ensure_user_themes_dir(), cx) {
            cx.reveal_path(&dir);
        }
    }

    fn on_set_theme(&mut self, action: &SetTheme, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = &action.name {
            if let Some(chosen) = self.report(theme::select(name, cx), cx) {
                let _ = self.report(self.db.set_theme(Some(&chosen.id)), cx);
                cx.notify();
            }
            return;
        }
        let current = theme::current(cx);
        let entries_list = theme::entries(cx);
        let highlighted = entries_list
            .iter()
            .position(|e| e.theme.id == current.id)
            .unwrap_or(0);
        let entries: Vec<(PickerItem, Box<dyn Action>)> = entries_list
            .into_iter()
            .map(|entry| {
                let hint = if entry.theme.id == current.id {
                    Some("current")
                } else if entry.is_user {
                    Some("user")
                } else {
                    None
                };
                let swatch_bg = entry.theme.colors.background;
                let swatch_border = entry.theme.colors.accent;
                let item = PickerItem::new(entry.theme.name.clone())
                    .hint(hint)
                    .icon(move || {
                        div()
                            .size(px(12.))
                            .rounded_full()
                            .bg(swatch_bg)
                            .border_2()
                            .border_color(swatch_border)
                    });
                let action: Box<dyn Action> = Box::new(SetTheme {
                    name: Some(entry.theme.id.clone()),
                });
                (item, action)
            })
            .collect();
        self.open_action_picker("Choose theme…", entries, highlighted, window, cx);
    }

    // ---- list navigation --------------------------------------------------

    fn on_focus_list(
        &mut self,
        _: &issue_list::Focus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus);
        cx.notify();
    }

    fn select_next(&mut self, _: &issue_list::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.list.selected_index().map_or(0, |ix| ix + 1);
        self.select_index(ix.min(self.list.last_index()), cx);
    }

    /// Moves the highlighted issue past its neighbor with the same status:
    /// the previous one (`down` false) or the next one.
    fn move_highlighted_issue(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.list.selected_index() else {
            return;
        };
        let neighbor = if down {
            ix.checked_add(1)
        } else {
            ix.checked_sub(1)
        };
        let (issue, Some(neighbor)) = (
            &self.list.issues[ix],
            neighbor.and_then(|n| self.list.issues.get(n)),
        ) else {
            return;
        };
        if neighbor.status != issue.status {
            return;
        }
        let placement = if down {
            Placement::After(neighbor.id)
        } else {
            Placement::Before(neighbor.id)
        };
        let moved = self.db.move_issue(issue.id, &placement);
        if self.report(moved, cx).is_some() {
            self.reload(cx);
            self.list.scroll_to_selected();
        }
    }

    fn on_move_issue_up(&mut self, _: &issue_list::MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_highlighted_issue(false, cx);
    }

    fn on_move_issue_down(
        &mut self,
        _: &issue_list::MoveDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_highlighted_issue(true, cx);
    }

    fn on_move_issue(&mut self, action: &issue::Move, _: &mut Window, cx: &mut Context<Self>) {
        let moved = Placement::from_options(action.before, action.after)
            .and_then(|placement| self.db.move_issue(action.id, &placement));
        if self.report(moved, cx).is_some() {
            self.reload(cx);
        }
    }

    fn select_previous(
        &mut self,
        _: &issue_list::SelectPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ix = self
            .list
            .selected_index()
            .map_or(0, |ix| ix.saturating_sub(1));
        self.select_index(ix, cx);
    }

    fn select_first(
        &mut self,
        _: &issue_list::SelectFirst,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_index(0, cx);
    }

    fn select_last(&mut self, _: &issue_list::SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        self.select_index(self.list.last_index(), cx);
    }

    // ---- status sections ----------------------------------------------------

    fn on_toggle_status_collapsed(
        &mut self,
        action: &status::ToggleCollapsed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(status) = action.status else {
            return self.open_section_picker(window, cx);
        };
        let collapsed = !self.list.collapsed_statuses.contains(&status);
        if self
            .report(self.db.set_status_collapsed(status, collapsed), cx)
            .is_some()
        {
            self.reload(cx);
        }
    }

    /// Asks which section to collapse or expand, starting from the
    /// highlighted issue's.
    fn open_section_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.list.sections.is_empty() {
            self.report::<()>(Err(anyhow::anyhow!("No sections to collapse")), cx);
            return;
        }
        let current = self.list.highlighted().map(|i| i.status);
        let highlighted = self
            .list
            .sections
            .iter()
            .position(|(s, _)| Some(*s) == current)
            .unwrap_or(0);
        let entries = self
            .list
            .sections
            .iter()
            .map(|&(s, _)| {
                let verb = if self.list.collapsed_statuses.contains(&s) {
                    "Expand"
                } else {
                    "Collapse"
                };
                let t = theme::current(cx);
                let item = PickerItem::new(format!("{verb} {}", s.label()))
                    .icon(move || status_icon(s, &t));
                let action: Box<dyn Action> = Box::new(status::ToggleCollapsed { status: Some(s) });
                (item, action)
            })
            .collect();
        self.open_action_picker(
            "Collapse or expand a section…",
            entries,
            highlighted,
            window,
            cx,
        );
    }

    fn on_expand_all_statuses(
        &mut self,
        _: &status::ExpandAll,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .report(self.db.set_collapsed_statuses(&[]), cx)
            .is_some()
        {
            self.reload(cx);
        }
    }

    // ---- multiple selection -------------------------------------------------

    fn toggle_selected(
        &mut self,
        _: &issue_list::ToggleSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.list.toggle_selected() {
            cx.notify();
        }
    }

    fn select_all(&mut self, _: &issue_list::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.list.select_all();
        cx.notify();
    }

    fn clear_selection(
        &mut self,
        _: &issue_list::ClearSelection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.list.clear_selection() {
            cx.notify();
        } else {
            // Leave the key to other bindings.
            cx.propagate();
        }
    }

    fn extend_selection_down(
        &mut self,
        _: &issue_list::ExtendSelectionDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ix = self.list.selected_index().map_or(0, |ix| ix + 1);
        self.extend_selection_to(ix, cx);
    }

    fn extend_selection_up(
        &mut self,
        _: &issue_list::ExtendSelectionUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ix = self
            .list
            .selected_index()
            .map_or(0, |ix| ix.saturating_sub(1));
        self.extend_selection_to(ix, cx);
    }

    // ---- rendering --------------------------------------------------------

    fn render_issue(
        &self,
        ix: usize,
        issue: &Issue,
        columns: RowColumns,
        list_focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let issue_id = issue.id;
        let selected = self.list.selected == Some(issue_id);
        let in_selection = self.list.selection.contains(&issue_id);
        let menu_open = matches!(
            &self.modal,
            Some(OpenModal {
                modal: Modal::ContextMenu {
                    target: MenuTarget::Issue(id),
                    ..
                },
                ..
            }) if *id == issue_id
        );

        let t = theme::current(cx);
        let status = div()
            .id(("status", issue_id.0 as u64))
            .size(px(20.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(t.radius_sm())
            .cursor_pointer()
            .hover(|s| s.bg(t.colors.hover))
            .child(status_icon(issue.status, &t))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.point_at(ix, window, cx);
                window.dispatch_action(SetStatus::default().boxed_clone(), cx);
            }));

        let dragged = DraggedIssue {
            id: issue_id,
            status: issue.status,
            title: issue.title.clone().into(),
            index: ix,
        };
        let accepts = move |d: &DraggedIssue| d.status == dragged.status && d.id != issue_id;
        let drop_accent = t.colors.accent;
        let highlighted = selected && (list_focused || menu_open);
        let row_colors = match (in_selection, highlighted) {
            (true, true) => Some((t.colors.selection_highlight, t.colors.selection_text)),
            (true, false) => Some((t.colors.selection, t.colors.selection_text)),
            (false, true) => Some((t.colors.highlight, t.colors.highlight_text)),
            (false, false) => selected.then_some((t.colors.hover, t.colors.text)),
        };
        let row_muted = match row_colors {
            Some((_, fg)) if in_selection || highlighted => fg,
            _ => t.colors.text_muted,
        };
        // On a painted row, the accent gives way to the row's text color
        // when it doesn't stand out from the row (navy on navy in MMX).
        let painted = in_selection || highlighted;
        let row_accent = match row_colors {
            Some((bg, fg))
                if painted && theme::contrast_ratio(t.colors.accent, bg) < MIN_ACCENT_CONTRAST =>
            {
                fg
            }
            _ => t.colors.accent,
        };
        div()
            .id(("issue", issue_id.0 as u64))
            .relative()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_1()
            .on_drag(dragged.clone(), |dragged, _, _, cx| {
                cx.new(|_| dragged.clone())
            })
            .can_drop(move |value, _, _| value.downcast_ref::<DraggedIssue>().is_some_and(accepts))
            .drag_over::<DraggedIssue>(move |style, d, _, _| {
                if !accepts(d) {
                    return style;
                }
                // A line where the issue will land; the padding it replaces
                // keeps the row height.
                let style = style.border_color(drop_accent);
                if d.index < ix {
                    style.border_b_2().pb(px(2.))
                } else {
                    style.border_t_2().pt(px(2.))
                }
            })
            // Not a `cx.listener`: the action is handled by this workspace,
            // which can't be updated while it already is.
            .on_drop({
                let list_focus = self.list_focus.clone();
                move |d: &DraggedIssue, window, cx| {
                    if !accepts(d) {
                        return;
                    }
                    let (before, after) = if d.index < ix {
                        (None, Some(issue_id))
                    } else {
                        (Some(issue_id), None)
                    };
                    let action = issue::Move {
                        id: d.id,
                        before,
                        after,
                    };
                    list_focus.dispatch_action(&action, window, cx);
                }
            })
            .when_some(row_colors, |s, (bg, fg)| s.bg(bg).text_color(fg))
            .when(highlighted || in_selection, |s| {
                s.children(t.glass_selection_overlay())
            })
            .when(highlighted, |s| {
                let focus_color = if in_selection {
                    t.colors.selection_text
                } else {
                    t.colors.highlight_text
                };
                s.children(t.dotted_focus(focus_color))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let modifiers = event.modifiers();
                window.focus(&this.list_focus);
                if modifiers.shift {
                    this.extend_selection_to(ix, cx);
                } else if modifiers.secondary() {
                    this.select_index(ix, cx);
                    window.dispatch_action(issue_list::ToggleSelected.boxed_clone(), cx);
                } else {
                    this.select_index(ix, cx);
                    window.dispatch_action(issue_list::ClearSelection.boxed_clone(), cx);
                    if event.click_count() >= 2 {
                        window.dispatch_action(issue::Open::default().boxed_clone(), cx);
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.point_at(ix, window, cx);
                    this.show_issue_menu(Some(event.position), window, cx);
                }),
            )
            .child(status)
            .child(
                div()
                    .w(self.id_width)
                    .flex_none()
                    .whitespace_nowrap()
                    .text_color(row_muted)
                    .child(issue_id.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(MIN_TITLE_WIDTH))
                    .truncate()
                    .when(issue.status.is_closed(), |s| s.text_color(row_muted))
                    .child(truncated_text(
                        ("issue-title", issue_id.0 as u64),
                        issue.title.clone(),
                    )),
            )
            .when(issue.unreviewed, |row| {
                row.child(unreviewed_badge(&issue.unreviewed_actors, row_accent))
            })
            .child(self.issue_chips(issue, painted, &t))
            .child(row_markers(issue, columns, row_accent, row_muted, &t))
    }

    /// An issue's project and label chips, in a row that gives way to the
    /// title: chips that don't fit are counted in a last "+N" chip.
    /// `painted`: the row has a highlight or selection background, so the
    /// chips get a background of their own to stay legible on it.
    pub(super) fn issue_chips(
        &self,
        issue: &Issue,
        painted: bool,
        t: &theme::Theme,
    ) -> impl IntoElement + use<> {
        let projects = issue.projects.iter().map(|project| {
            project_chip(project.clone(), t)
                .when(painted, |s| s.border_color(t.colors.input))
                .into_any_element()
        });
        let labels = issue.labels.iter().map(|label| {
            chip(label.clone(), self.label_chip_color(label, t), t)
                .when(painted, |s| filled_chip(s, t))
                .into_any_element()
        });
        let overflow_color = t.colors.text_muted;
        let t_overflow = t.clone();
        chip_row(projects.chain(labels).collect(), move |hidden| {
            chip(format!("+{hidden}"), overflow_color, &t_overflow)
                .when(painted, |s| filled_chip(s, &t_overflow))
                .into_any_element()
        })
    }

    /// Chip color of an issue's label.
    pub(super) fn label_chip_color(&self, name: &str, t: &theme::Theme) -> gpui::Hsla {
        let color = self
            .labels
            .iter()
            .find(|l| l.name.eq_ignore_ascii_case(name))
            .and_then(|l| l.display_color);
        t.label_color(color)
    }

    /// Header of an issue list section: the status and how many issues it
    /// has ("3 hidden" when collapsed). Clicking it collapses or expands
    /// the section.
    fn status_header(
        &self,
        status: Status,
        count: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = theme::current(cx);
        let count = if collapsed {
            format!("{count} hidden")
        } else {
            count.to_string()
        };
        let header = div()
            .id(("status-section", status.list_rank()))
            .flex()
            .items_center()
            .gap_2()
            // The padding lines the icon up with the rows' status icons.
            .px_1()
            .ml(px(-4.))
            .rounded(t.radius_sm())
            .cursor_pointer()
            .hover(|s| s.bg(t.colors.hover))
            .child(status_icon(status, &t))
            .child(div().text_color(t.colors.text).child(status.label()))
            .child(count)
            .child(
                svg()
                    .path(assets::icon_for(
                        if collapsed {
                            assets::CHEVRON_RIGHT
                        } else {
                            assets::CHEVRON_DOWN
                        },
                        t.is_pixel_icons(),
                    ))
                    .size(px(14.))
                    .text_color(t.colors.text_muted),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.list_focus);
                let action = status::ToggleCollapsed {
                    status: Some(status),
                };
                window.dispatch_action(action.boxed_clone(), cx);
            }));
        div()
            .flex()
            .px_4()
            .pt_3()
            .pb_1()
            .text_size(px(12.))
            .text_color(t.colors.text_muted)
            .child(header)
    }

    /// Highlights the issue at `ix` to act on it with the mouse: within the
    /// selection, the selection stays (and is acted on); elsewhere, it is
    /// cleared so that only this issue is.
    fn point_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .list
            .issues
            .get(ix)
            .is_some_and(|i| !self.list.selection.contains(&i.id))
        {
            self.list.selection.clear();
        }
        self.select_index(ix, cx);
        window.focus(&self.list_focus);
    }

    fn render_modal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let modal = &self.modal.as_ref()?.modal;
        let view = modal.view();
        let position = match modal {
            Modal::ContextMenu { position, .. } => *position,
            _ => None,
        };
        // Clicks inside the picker must not reach the backdrop.
        let content = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(view);
        let backdrop = div()
            .id("modal-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_modal(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    this.close_modal(window, cx);
                }),
            );
        let backdrop = match position {
            Some(position) => backdrop.child(
                anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.))
                    .child(content),
            ),
            None => backdrop.flex().justify_center().pt(px(80.)).child(content),
        };
        Some(deferred(backdrop).with_priority(1))
    }
}

/// " (3 issues)" when acting on several issues, to append to a prompt.
fn of_issues(issues: &[Issue]) -> String {
    match issues.len() {
        0 | 1 => String::new(),
        n => format!(" ({n} issues)"),
    }
}

/// Which markers the listed issues have: each gets a column at the end of
/// every row (empty where an issue doesn't have it), so they line up; a
/// marker no listed issue has takes no room.
#[derive(Clone, Copy, Default)]
struct RowColumns {
    description: bool,
    attachments: bool,
    checklist: bool,
    waiting: bool,
}

impl RowColumns {
    fn of(issues: &[Issue]) -> Self {
        issues.iter().fold(Self::default(), |c, i| Self {
            description: c.description || !i.description.is_empty(),
            attachments: c.attachments || !i.attachments.is_empty(),
            checklist: c.checklist || i.checklist_progress().is_some(),
            waiting: c.waiting || i.is_waiting(),
        })
    }
}

/// Column widths of the row markers.
const DESCRIPTION_COLUMN: f32 = 12.;
const ATTACHMENTS_COLUMN: f32 = 13.;
/// Fits "✓ 3/12"; longer counts widen their row's column.
const CHECKLIST_COLUMN: f32 = 42.;
const WAITING_COLUMN: f32 = 28.;

/// The end of an issue's row: its markers (description, attachments,
/// checklist progress, open dependencies), each in its column and named
/// by a tooltip.
fn row_markers(
    issue: &Issue,
    columns: RowColumns,
    accent: gpui::Hsla,
    muted: gpui::Hsla,
    t: &theme::Theme,
) -> impl IntoElement + use<> {
    let n = issue.id.0 as u64;
    let pixel = t.is_pixel_icons();
    let slot = |id: &'static str, width: f32| div().id((id, n)).flex().flex_none().min_w(px(width));
    let description = columns.description.then(|| {
        slot("row-description", DESCRIPTION_COLUMN).when(!issue.description.is_empty(), |s| {
            s.child(description_icon(muted))
                .tooltip(tooltip("Has a description"))
        })
    });
    let attachments = columns.attachments.then(|| {
        let count = issue.attachments.len();
        slot("row-attachments", ATTACHMENTS_COLUMN).when(count > 0, |s| {
            s.child(attachments_icon(muted, pixel))
                .tooltip(tooltip(plural(count, "attachment")))
        })
    });
    let checklist = columns.checklist.then(|| {
        let progress = issue.checklist_progress();
        slot("row-checklist", CHECKLIST_COLUMN).when_some(progress, |s, (done, total)| {
            s.child(checklist_badge(done, total, accent, muted))
                .tooltip(tooltip(format!("Checklist: {done} of {total} done")))
        })
    });
    let waiting = columns.waiting.then(|| {
        let open = &issue.waiting_on;
        slot("row-waiting", WAITING_COLUMN).when(issue.is_waiting(), |s| {
            let ids: Vec<String> = open.iter().map(ToString::to_string).collect();
            s.child(waiting_badge(open.len(), muted, pixel))
                .tooltip(tooltip(format!("Waiting on {}", ids.join(", "))))
        })
    });
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .children(description)
        .children(attachments)
        .children(checklist)
        .children(waiting)
}

/// "1 attachment", "3 attachments".
fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// Shown in the list for issues with a description: a few lines of text.
fn description_icon(color: gpui::Hsla) -> impl IntoElement {
    let line = |width: f32| div().w(px(width)).h(px(1.5)).rounded_full().bg(color);
    div()
        .flex_none()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.5))
        .size(px(12.))
        .child(line(12.))
        .child(line(12.))
        .child(line(8.))
}

/// Shown in the list for issues with attachments: a paperclip.
fn attachments_icon(color: gpui::Hsla, pixel: bool) -> impl IntoElement {
    svg()
        .path(super::assets::icon_for(super::assets::PAPERCLIP, pixel))
        .flex_none()
        .size(px(13.))
        .text_color(color)
}

/// Shown in the list for waiting issues: how many of the issues they
/// depend on are still open.
fn waiting_badge(open: usize, color: gpui::Hsla, pixel: bool) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .text_size(px(12.))
        .text_color(color)
        .child(
            svg()
                .path(super::assets::icon_for(super::assets::CLOCK, pixel))
                .size(px(12.))
                .text_color(color),
        )
        .child(open.to_string())
}

/// Shown in the list for issues with unreviewed non-user changes.
fn unreviewed_badge(actors: &[Actor], accent: gpui::Hsla) -> impl IntoElement {
    let label = match actors {
        [] => "unreviewed".to_owned(),
        [only] => only.to_string(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .text_size(px(12.))
        .text_color(accent)
        .child(div().size(px(6.)).rounded_full().bg(accent))
        .child(label)
}

/// Checklist progress of an issue in the list: done/total items.
fn checklist_badge(
    done: usize,
    total: usize,
    accent: gpui::Hsla,
    muted: gpui::Hsla,
) -> impl IntoElement {
    div()
        .flex_none()
        .text_size(px(12.))
        .text_color(if done == total { accent } else { muted })
        .child(format!("✓ {done}/{total}"))
}

/// The width an issue title keeps in a list row, however many chips follow it.
pub(super) const MIN_TITLE_WIDTH: f32 = 160.;

/// Below this contrast with a painted row, accent-colored badges use the
/// row's text color instead (WCAG's minimum for large text and icons).
const MIN_ACCENT_CONTRAST: f32 = 3.;

/// Text size of the workspace, unless an element sets its own.
const BODY_TEXT_SIZE: f32 = 14.;

/// A small rounded tag, used for labels (outlined, text in `color`).
fn chip(text: String, color: gpui::Hsla, t: &theme::Theme) -> gpui::Div {
    div()
        .relative()
        .flex_none()
        .px_2()
        .when(t.is_bevel(), |s| s.bg(t.colors.surface))
        .when(!t.is_bevel(), |s| {
            s.when(t.radius > 0., |s| s.rounded_full())
                .border_1()
                .border_color(t.colors.border)
        })
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(color)
        .child(text)
        .children(t.raised_bevel_thin())
}

/// A chip on a highlighted or selected row: on the input color, so its
/// text keeps its color and stays legible on any highlight. Bevel chips
/// already sit on the surface color.
fn filled_chip(chip: gpui::Div, t: &theme::Theme) -> gpui::Div {
    if t.is_bevel() {
        chip
    } else {
        chip.bg(t.colors.input).border_color(t.colors.input)
    }
}

/// Width of an issue id column whose widest id is `widest`, at
/// `font_size` in the window's font: an id of that many digits (at least
/// two), all zeros so it doesn't depend on which digits they are.
fn id_column_width(widest: Option<IssueId>, font_size: Pixels, window: &Window) -> Pixels {
    let digits = widest.map_or(0, |id| id.0.max(0).to_string().len()).max(2);
    let text: SharedString = IssueId(10_i64.pow(digits as u32 - 1))
        .to_string()
        .replace(|c: char| c.is_ascii_digit(), "0")
        .into();
    let style = window.text_style();
    let run = style.to_run(text.len());
    let line = window
        .text_system()
        .shape_line(text, font_size, &[run], None);
    px(f32::from(line.width).ceil() + 1.)
}

/// A project's chip: filled, to tell it apart from label chips.
fn project_chip(name: String, t: &theme::Theme) -> gpui::Div {
    chip(name, t.colors.status.glyph, t)
        .border_color(t.colors.accent)
        .bg(t.colors.accent)
        .children(t.gloss_overlay())
}

/// An issue being dragged to reorder it; also renders what follows the mouse.
#[derive(Clone)]
struct DraggedIssue {
    id: IssueId,
    /// Issues only move among those with the same status.
    status: Status,
    title: SharedString,
    /// Index in the list, to tell moving up from moving down.
    index: usize,
}

impl Render for DraggedIssue {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        div()
            .max_w(px(480.))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(t.radius_sm())
            .bg(t.colors.highlight)
            .border_1()
            .border_color(t.colors.border)
            .text_color(t.colors.highlight_text)
            .child(status_icon(self.status, &t))
            .child(div().truncate().child(self.title.clone()))
    }
}

/// A footer hint: the keystrokes running `action`, then what it does.
/// Clicking it runs the action from the focused element too.
fn footer_hint(
    action: Box<dyn Action>,
    label: &'static str,
    binding: &KeyBinding,
    t: &theme::Theme,
) -> impl IntoElement + use<> {
    div()
        .id(action.name())
        .relative()
        .flex_none()
        .flex()
        .gap_1p5()
        .px_1()
        .rounded(t.radius_sm())
        .cursor_pointer()
        .hover(|s| s.bg(t.colors.hover))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        .child(
            div()
                .text_color(t.colors.text)
                .child(keystrokes_text(binding)),
        )
        .child(label)
        .children(t.sunken_bevel_thin())
}

/// "g g" -> "G G", "cmd-k" -> "⌘K" (platform display form).
/// Enter and escape show as "⏎" and "esc".
fn keystrokes_text(binding: &KeyBinding) -> String {
    binding
        .keystrokes()
        .iter()
        .map(|k| {
            let text = k.to_string();
            // GPUI writes the modifiers, then "enter" or "⎋" ("escape" off macOS).
            let named = match k.key() {
                "enter" => text.strip_suffix("enter").map(|m| (m, "⏎")),
                "escape" => text
                    .strip_suffix('⎋')
                    .or_else(|| text.strip_suffix("escape"))
                    .map(|m| (m, "esc")),
                _ => None,
            };
            match named {
                Some((modifiers, key)) => format!("{modifiers}{key}"),
                None => text,
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The binding shown as an action's shortcut: of those that run it from
/// `focus` (else from anywhere), the one with the fewest keystrokes, then
/// modifiers (`m` over `shift-f10`, `cmd-k` over `cmd-shift-p`).
///
/// Bindings are looked up in the last rendered frame, so an element focused
/// since then has none yet (see `Workspace::footer_focus`).
fn simplest_binding(
    action: &dyn Action,
    focus: Option<&FocusHandle>,
    window: &Window,
) -> Option<KeyBinding> {
    let bindings = match focus {
        Some(focus) => window.bindings_for_action_in(action, focus),
        None => window.bindings_for_action(action),
    };
    bindings.into_iter().min_by_key(|b| {
        let modifiers: usize = b
            .keystrokes()
            .iter()
            .map(|k| k.modifiers().number_of_modifiers() as usize)
            .sum();
        (b.keystrokes().len(), modifiers)
    })
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_checklist(window, cx);
        self.sync_image_preview(window);
        self.sync_project_description(window, cx);
        let widest = self
            .all_issues
            .iter()
            .chain(&self.archive.issues)
            .map(|i| i.id)
            .max();
        self.id_width = id_column_width(widest, px(BODY_TEXT_SIZE), window);
        // The footer's hints come from the last rendered frame, which does
        // not have a newly focused element yet: render once more.
        let focused = window.focused(cx);
        if focused != self.footer_focus {
            self.footer_focus = focused;
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let list_focused = self.list_focus.is_focused(window);
        div()
            .key_context("Workspace")
            // Here rather than on the pane: the edge can be let go anywhere.
            .on_drop(cx.listener(|this, _: &detail::aside::ResizeAside, _, cx| {
                this.save_aside_width(this.aside_width, cx)
            }))
            .on_action(cx.listener(Self::toggle_command_palette))
            .on_action(cx.listener(Self::on_new_issue))
            .on_action(cx.listener(Self::on_set_status))
            .on_action(cx.listener(Self::on_edit_issue))
            .on_action(cx.listener(Self::on_open_issue))
            .on_action(cx.listener(Self::on_search))
            .on_action(cx.listener(Self::on_copy_issue_id))
            .on_action(cx.listener(Self::on_show_history))
            .on_action(cx.listener(Self::on_open_url))
            .on_action(cx.listener(Self::on_add_checklist_item))
            .on_action(cx.listener(Self::on_add_note))
            .on_action(cx.listener(Self::on_record_decision))
            .on_action(cx.listener(Self::on_replace_decision))
            .on_action(cx.listener(Self::on_withdraw_decision))
            .on_action(cx.listener(Self::on_mark_decision_reviewed))
            .on_action(cx.listener(Self::on_toggle_decisions_folded))
            .on_action(cx.listener(Self::on_add_label))
            .on_action(cx.listener(Self::on_remove_label))
            .on_action(cx.listener(Self::on_add_to_project))
            .on_action(cx.listener(Self::on_remove_from_project))
            .on_action(cx.listener(Self::on_add_dependency))
            .on_action(cx.listener(Self::on_remove_dependency))
            .on_action(cx.listener(Self::on_add_link))
            .on_action(cx.listener(Self::on_open_link))
            .on_action(cx.listener(Self::on_copy_link))
            .on_action(cx.listener(Self::on_remove_link))
            .on_action(cx.listener(Self::on_open_view))
            .on_action(cx.listener(Self::on_show_all))
            .on_action(cx.listener(Self::on_show_unreviewed))
            .on_action(cx.listener(Self::on_open_project))
            .on_action(cx.listener(Self::on_open_label))
            .on_action(cx.listener(Self::on_toggle_closed_projects))
            .on_action(cx.listener(Self::on_toggle_label_collapsed))
            .on_action(cx.listener(Self::on_move_project))
            .on_action(cx.listener(Self::on_move_label))
            .on_action(cx.listener(Self::on_toggle_label_filter))
            .on_action(cx.listener(Self::on_exclude_label_filter))
            .on_action(cx.listener(Self::on_toggle_project_filter))
            .on_action(cx.listener(Self::on_toggle_status_filter))
            .on_action(cx.listener(Self::on_toggle_open_only))
            .on_action(cx.listener(Self::on_toggle_no_project))
            .on_action(cx.listener(Self::on_toggle_ready))
            .on_action(cx.listener(Self::on_toggle_waiting))
            .on_action(cx.listener(Self::on_toggle_unreviewed))
            .on_action(cx.listener(Self::on_mark_reviewed))
            .on_action(cx.listener(Self::on_mark_all_reviewed))
            .on_action(cx.listener(Self::on_approve))
            .on_action(cx.listener(Self::on_review_in_diffeon))
            .on_action(cx.listener(Self::on_send_back))
            .on_action(cx.listener(Self::on_decline))
            .on_action(cx.listener(Self::on_clear_filter))
            .on_action(cx.listener(Self::on_all_statuses))
            .on_action(cx.listener(Self::on_save_view))
            .on_action(cx.listener(Self::on_save_view_as))
            .on_action(cx.listener(Self::on_revert_view))
            .on_action(cx.listener(Self::on_rename_view))
            .on_action(cx.listener(Self::on_delete_view))
            .on_action(cx.listener(Self::on_create_project))
            .on_action(cx.listener(Self::on_edit_project_description))
            .on_action(cx.listener(Self::on_add_project_label))
            .on_action(cx.listener(Self::on_remove_project_label))
            .on_action(cx.listener(Self::on_add_project_path))
            .on_action(cx.listener(Self::on_remove_project_path))
            .on_action(cx.listener(Self::on_rename_project))
            .on_action(cx.listener(Self::on_set_project_status))
            .on_action(cx.listener(Self::on_delete_project))
            .on_action(cx.listener(Self::on_rename_label))
            .on_action(cx.listener(Self::on_set_label_color))
            .on_action(cx.listener(Self::on_add_label_path))
            .on_action(cx.listener(Self::on_remove_label_path))
            .on_action(cx.listener(Self::on_delete_label))
            .on_action(cx.listener(Self::on_focus_list))
            .on_action(cx.listener(Self::on_open_keymap))
            .on_action(cx.listener(Self::on_open_database_directory))
            .on_action(cx.listener(Self::on_create_backup))
            .on_action(cx.listener(Self::on_restore_backup))
            .on_action(cx.listener(Self::on_choose_backup_directory))
            .on_action(cx.listener(Self::on_use_default_backup_directory))
            .on_action(cx.listener(Self::on_open_backup_directory))
            .on_action(cx.listener(Self::on_reload_keymap))
            .on_action(cx.listener(Self::on_set_theme))
            .on_action(cx.listener(Self::on_open_themes_directory))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_focus_sidebar))
            .on_action(cx.listener(Self::on_open_archive))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_toggle_change_review))
            .on_action(cx.listener(Self::on_toggle_triage))
            .on_action(cx.listener(Self::on_toggle_handoff_review))
            .on_action(cx.listener(Self::on_toggle_decision_review))
            .when(cfg!(target_os = "macos"), |d| {
                d.on_action(cx.listener(Self::on_install_command_line_tool))
            })
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(if theme::current(cx).is_bevel() {
                theme::current(cx).colors.surface
            } else {
                theme::current(cx).colors.background
            })
            .text_color(theme::current(cx).colors.text)
            .when_some(theme::current(cx).resolved_font_family(), |d, f| {
                d.font_family(f)
            })
            .text_size(px(BODY_TEXT_SIZE))
            .line_height(px(20.))
            .child({
                let t = theme::current(cx);
                let content = if let Some(detail) = &self.detail {
                    self.render_detail(detail, window, cx).into_any_element()
                } else if self.page == Page::Archive {
                    self.render_archive(list_focused, cx).into_any_element()
                } else if self.page == Page::Settings {
                    self.render_settings(list_focused, cx).into_any_element()
                } else {
                    self.render_main(list_focused, window, cx)
                        .into_any_element()
                };
                let main_pane = div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .bg(t.colors.background)
                    .when(t.is_bevel(), |s| s.p(px(2.)))
                    .child(content)
                    .children(t.sunken_bevel());
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(t.is_bevel(), |s| s.gap(px(2.)).p(px(2.)))
                    .children(self.render_sidebar(window, cx))
                    .child(main_pane)
            })
            .child(self.render_footer(window, cx))
            .children(theme::current(cx).crt_scanlines_overlay())
            .children(self.render_image_preview(cx))
            .children(self.render_modal(cx))
    }
}

impl Workspace {
    /// The window's title: what it shows (the open issue, the archive or
    /// the list's scope), then the app's name, for window lists.
    pub fn window_title(&self) -> String {
        let shown = match &self.detail {
            Some(detail) => {
                let issue = detail.issue();
                format!("{} · {}", issue.id, issue.title)
            }
            None if self.page == Page::Archive => "Archive".to_owned(),
            None if self.page == Page::Settings => "Settings".to_owned(),
            None => self.scope.source.title().to_owned(),
        };
        format!("{shown} — {}", super::APP_NAME)
    }

    /// Status bar at the bottom: the last error, else context about the
    /// list (selected issues); the command palette shortcut on the right.
    fn render_footer(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let t = theme::current(cx);
        let (text, color) = match (&self.footer.error, &self.footer.notice) {
            (Some(err), _) => (Some(err.clone()), t.colors.error),
            (None, Some(notice)) => (Some(notice.clone()), t.colors.text_muted),
            (None, None) => {
                let n = self.list.selection.len();
                let text = (n > 0 && self.detail.is_none() && self.page == Page::Issues)
                    .then(|| format!("{n} selected"));
                (text, t.colors.text_muted)
            }
        };
        // Hints for what can be done from the focused element: those of
        // `footer_hints` that have a binding there, then search and the
        // palette.
        let focus = window.focused(cx);
        let hints = self
            .footer_hints()
            .into_iter()
            .chain([
                (
                    Box::new(actions::workspace::Search) as Box<dyn Action>,
                    "Search",
                ),
                (Box::new(command_palette::Toggle), "Commands"),
            ])
            // Not on the settings page itself.
            .chain((self.page != Page::Settings).then(|| {
                (
                    Box::new(actions::workspace::OpenSettings) as Box<dyn Action>,
                    "Settings",
                )
            }))
            .filter_map(|(action, label)| {
                let binding = simplest_binding(action.as_ref(), focus.as_ref(), window)?;
                Some(footer_hint(action, label, &binding, &t))
            })
            .collect::<Vec<_>>();
        div()
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(px(24.))
            .px_3()
            .border_t_1()
            .border_color(t.colors.divider)
            .bg(t.colors.sidebar)
            .text_size(px(12.))
            .text_color(t.colors.text_muted)
            .children(t.glass_bar_overlay())
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .when(t.is_bevel(), |s| s.px_1())
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(color)
                    .children(text)
                    .children(t.sunken_bevel_thin()),
            )
            .children(hints)
    }

    /// Candidate footer hints, most useful first. Only those bound from the
    /// focused element show, so each context gets its own.
    fn footer_hints(&self) -> Vec<(Box<dyn Action>, &'static str)> {
        use actions::{
            archive, attachment, checklist, dialog, image_preview, issue_detail, note, picker,
            settings_panel, sidebar,
        };
        let mut hints: Vec<(Box<dyn Action>, &'static str)> = vec![
            (Box::new(picker::Confirm), "Choose"),
            (Box::new(picker::Dismiss), "Cancel"),
            (Box::new(dialog::Press), "Press"),
            (Box::new(dialog::Cancel), "Cancel"),
            (Box::new(image_preview::Previous), "Previous"),
            (Box::new(image_preview::Next), "Next"),
            (
                Box::new(attachment::Reveal::default()),
                SHOW_IN_FILE_MANAGER,
            ),
            (Box::new(image_preview::Close), "Close"),
            (Box::new(issue::Open::default()), "Open"),
            (Box::new(sidebar::Open), "Open"),
            (Box::new(issue_detail::Close), "Back"),
            (Box::new(archive::Close), "Back"),
            (Box::new(settings_panel::Activate), "Change"),
            (Box::new(settings_panel::Close), "Back"),
            (Box::new(note::AddDraft), "Add note"),
            (Box::new(issue_detail::StopEditing), "Done"),
            (Box::new(checklist::ToggleItem::default()), "Check"),
            (Box::new(issue_detail::EditDescription), "Description"),
            (Box::new(checklist::AddItem::default()), "Add item"),
            (Box::new(SetStatus::default()), "Status"),
            (Box::new(issue_list::ToggleSelected), "Select"),
        ];
        if !self.list.selection.is_empty() {
            hints.push((Box::new(issue_list::ClearSelection), "Deselect"));
        }
        hints.extend([
            (
                Box::new(issue_list::ShowContextMenu) as Box<dyn Action>,
                "Menu",
            ),
            (Box::new(sidebar::ShowContextMenu), "Menu"),
            (Box::new(archive::ShowContextMenu), "Menu"),
            (Box::new(issue_list::Focus), "Issues"),
        ]);
        hints
    }

    /// Project header (when showing one), new-issue input, view header and
    /// issue list.
    fn render_main(
        &self,
        list_focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // One section per status, each a header then its issues (none when
        // collapsed); the list's children stay flat so `list_child_index`
        // can find a row.
        let mut rows = Vec::new();
        let mut ix = 0;
        let columns = RowColumns::of(&self.list.issues);
        for &(status, count) in &self.list.sections {
            let collapsed = self.list.collapsed_statuses.contains(&status);
            rows.push(
                self.status_header(status, count, collapsed, cx)
                    .into_any_element(),
            );
            if collapsed {
                continue;
            }
            while let Some(issue) = self.list.issues.get(ix).filter(|i| i.status == status) {
                rows.push(
                    self.render_issue(ix, issue, columns, list_focused, cx)
                        .into_any_element(),
                );
                ix += 1;
            }
        }
        let empty = self.list.sections.is_empty();
        let project_header = self
            .shown_project()
            .map(|project| self.render_project_header(project, window, cx));
        let label_header = self
            .shown_label()
            .map(|label| self.render_label_header(label, cx));
        let t = theme::current(cx);
        // Flex boxes, not blocks: in a block, the input (as wide as its
        // parent) is laid out with no width when a header above is taller
        // than its maximum height, and nothing of it shows.
        let new_issue_bar = if t.is_bevel() {
            div()
                .key_context("NewIssue")
                .flex()
                .px_3()
                .py_2()
                .bg(t.colors.surface)
                .border_b_1()
                .border_color(t.colors.divider)
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .px_2()
                        .py_1()
                        .bg(t.colors.input)
                        .child(self.input.clone())
                        .children(t.sunken_bevel()),
                )
        } else {
            div()
                .key_context("NewIssue")
                .flex()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(t.colors.divider)
                .child(self.input.clone())
        };
        // A tall header (a long description, many decisions) scrolls on its
        // own, up to half the column, so the list keeps the rest.
        let header = (project_header.is_some() || label_header.is_some()).then(|| {
            div()
                .id("list-header")
                .flex_shrink_0()
                .max_h(relative(0.5))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .children(project_header)
                        .children(label_header),
                )
        });
        div()
            .flex_1()
            .min_w_0()
            // Without it, a header taller than the window pushes the list
            // out of sight: the column grows to fit, nothing scrolls.
            .min_h_0()
            .flex()
            .flex_col()
            .children(header)
            .child(new_issue_bar)
            .child(self.render_filter_header(cx))
            .child(
                div()
                    .id("issues")
                    .key_context("IssueList")
                    .track_focus(&self.list_focus)
                    .on_action(cx.listener(Self::select_next))
                    .on_action(cx.listener(Self::select_previous))
                    .on_action(cx.listener(Self::select_first))
                    .on_action(cx.listener(Self::select_last))
                    .on_action(cx.listener(Self::toggle_selected))
                    .on_action(cx.listener(Self::select_all))
                    .on_action(cx.listener(Self::clear_selection))
                    .on_action(cx.listener(Self::extend_selection_down))
                    .on_action(cx.listener(Self::extend_selection_up))
                    .on_action(cx.listener(Self::on_archive_issue))
                    .on_action(cx.listener(Self::on_delete_issue))
                    .on_action(cx.listener(Self::on_show_issue_menu))
                    .on_action(cx.listener(Self::on_move_issue))
                    .on_action(cx.listener(Self::on_move_issue_up))
                    .on_action(cx.listener(Self::on_move_issue_down))
                    .on_action(cx.listener(Self::on_toggle_status_collapsed))
                    .on_action(cx.listener(Self::on_expand_all_statuses))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.list.scroll)
                    .py_1()
                    .children(rows)
                    .when(empty, |s| {
                        s.child(div().px_4().py_2().text_color(t.colors.text_muted).child(
                            if self.scope.filter == IssueFilter::default() {
                                "No issues yet. Type a title above and press Enter."
                            } else if self.scope.filter == scope::Source::All.filter() {
                                "No open issues. Type a title above and press Enter."
                            } else if self.scope.filter == scope::Source::Unreviewed.filter() {
                                "Nothing to review."
                            } else {
                                "No issues here."
                            },
                        ))
                    }),
            )
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}
