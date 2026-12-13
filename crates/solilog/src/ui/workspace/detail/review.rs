//! The review handoff in the GUI: approving issues in review or sending
//! them back (`issue::Approve`, `issue::SendBack`), declining issues
//! awaiting triage (`issue::Decline`), reviewing the change again in
//! diffeon (`issue::ReviewInDiffeon`, the verdict sent there is the
//! issue's), and the panel an open issue in review shows above its
//! description, with its latest receipt.

use gpui::{
    Action, AnyElement, ClickEvent, Context, FocusHandle, FontWeight, Hsla, IntoElement,
    SharedString, Window, div, prelude::*, px,
};
use solilog_core::{
    DiffeonReview, DiffeonSession, IssueId, Receipt, Status, Verdict, diffeon_missing,
    find_diffeon, format_age, latest_receipt, tour_outline,
};

use super::super::{CreateAction, Page, Workspace};
use super::IssueDetail;
use crate::ui::actions::issue::{Approve, Decline, ReviewInDiffeon, SendBack};
use crate::ui::theme;
use crate::ui::tooltip::truncated_text;

/// The checks, commits and files of a receipt, one per line, then its
/// range and its tour as plain text.
pub(super) fn receipt_details(receipt: &Receipt, t: &theme::Theme) -> impl IntoElement + use<> {
    let line = |mark: &'static str, color: Hsla, text: &str| {
        div()
            .flex()
            .gap_2()
            .text_size(px(12.))
            .line_height(px(18.))
            .child(div().flex_none().w(px(44.)).text_color(color).child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(t.colors.text)
                    .child(SharedString::from(text.to_owned())),
            )
    };
    let checks = receipt.checks.iter().map(|check| {
        if check.passed {
            line("✓ pass", t.colors.passed, &check.command)
        } else {
            line("✗ fail", t.colors.error, &check.command)
        }
    });
    let commits = receipt
        .commits
        .iter()
        .map(|c| line("commit", t.colors.text_muted, c));
    let files = receipt
        .files
        .iter()
        .map(|f| line("file", t.colors.text_muted, f));
    let range = receipt
        .range
        .iter()
        .map(|r| line("range", t.colors.text_muted, r));
    div()
        .flex()
        .flex_col()
        .children(checks)
        .children(commits)
        .children(files)
        .children(range)
        .children(receipt.tour.as_ref().map(|tour| tour_text(tour, t)))
}

/// A tour as plain text, readable without diffeon: its title and
/// description, then each stop's place, title and note.
fn tour_text(tour: &serde_json::Value, t: &theme::Theme) -> impl IntoElement + use<> {
    let tour = tour_outline(tour);
    let small = |text: String, color: Hsla| {
        div()
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(color)
            .child(SharedString::from(text))
    };
    let stops = tour.stops.into_iter().map(|stop| {
        let place = match stop.title {
            Some(title) => format!("{}  {title}", stop.anchor),
            None => stop.anchor,
        };
        div()
            .flex()
            .flex_col()
            .pl_2()
            .child(small(place, t.colors.text_muted))
            .children(stop.body.map(|body| small(body, t.colors.text)))
    });
    div()
        .mt_1()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .gap_2()
                .text_size(px(12.))
                .line_height(px(18.))
                .child(
                    div()
                        .flex_none()
                        .w(px(44.))
                        .text_color(t.colors.review)
                        .child("tour"),
                )
                .children(tour.title.map(|title| {
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.colors.text)
                        .child(SharedString::from(title))
                })),
        )
        .children(tour.description.map(|d| small(d, t.colors.text)))
        .children(stops)
}

/// A small button in a panel above the description; `primary` is outlined
/// in the review color.
pub(super) fn button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    focus: &FocusHandle,
    t: &theme::Theme,
    action: Box<dyn Action>,
) -> impl IntoElement {
    let focus = focus.clone();
    div()
        .id(id)
        .relative()
        .flex_none()
        .px_2()
        .py(px(1.))
        .when(!t.is_bevel(), |s| {
            s.rounded(t.radius_sm())
                .border_1()
                .border_color(if primary {
                    t.colors.review
                } else {
                    t.colors.border
                })
        })
        .when(t.is_bevel(), |s| s.bg(t.colors.surface))
        .text_size(px(12.))
        .text_color(t.colors.text)
        .cursor_pointer()
        .hover(|s| {
            if t.is_bevel() {
                s.bg(t.colors.hover)
            } else {
                s.bg(t.colors.highlight)
            }
        })
        .when(t.is_bevel(), |s| s.active(|s| s.pt(px(2.)).pl(px(9.))))
        .child(label)
        .children(t.raised_bevel())
        .children(t.gloss_overlay())
        .on_click(move |_: &ClickEvent, window, cx| {
            window.focus(&focus);
            window.dispatch_action(action.boxed_clone(), cx);
        })
}

impl Workspace {
    /// Whether the list is a review queue: filtered on unreviewed changes or
    /// on triage, or on the In Review status alone. Answering a review there
    /// moves on to the next issue (`advance_after_review`).
    fn is_review_queue(&self) -> bool {
        let filter = &self.scope.filter;
        filter.unreviewed || filter.awaiting_triage || filter.statuses == [Status::InReview]
    }

    /// Before answering the reviews of `ids`: the open issue's row in the
    /// list, when it is the one answered and the list is a review queue.
    /// Pass it to `advance_after_review` once the answer is saved.
    pub(in crate::ui::workspace) fn review_position(&self, ids: &[IssueId]) -> Option<usize> {
        let open = self.detail.as_ref()?.issue.id;
        if ids != [open] || self.page != Page::Issues || !self.is_review_queue() {
            return None;
        }
        self.list.issues.iter().position(|i| i.id == open)
    }

    /// After a review answer was saved (and the data reloaded), with
    /// `from` from `review_position`: when the open issue has left the
    /// list, opens the next one that still needs an answer, or goes back
    /// to the list when none is left. Shows `notice`, saying where it went.
    pub(in crate::ui::workspace) fn advance_after_review(
        &mut self,
        from: Option<usize>,
        notice: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let still_listed = self
            .detail
            .as_ref()
            .is_some_and(|d| self.list.issues.iter().any(|i| i.id == d.issue.id));
        let notice = match from {
            Some(_) if still_listed => notice,
            Some(from) => match self.list.next_to_review(from) {
                Some(ix) => {
                    let id = self.list.issues[ix].id;
                    self.list.select(ix);
                    self.open_issue(id, window, cx);
                    format!("{notice}, now {id}")
                }
                None => {
                    self.close_detail(cx);
                    window.focus(&self.list_focus);
                    format!("{notice}. Nothing left to review")
                }
            },
            None => notice,
        };
        self.footer.notice = Some(notice);
        cx.notify();
    }

    /// The target issues that are in review; an error is shown when there
    /// is none.
    fn target_issues_in_review(&mut self, cx: &mut Context<Self>) -> Vec<IssueId> {
        let ids: Vec<IssueId> = self
            .target_issues(cx)
            .into_iter()
            .filter(|i| i.status == Status::InReview)
            .map(|i| i.id)
            .collect();
        if ids.is_empty() && self.footer.error.is_none() {
            self.footer.error = Some("No issue in review selected".into());
            cx.notify();
        }
        ids
    }

    pub(in crate::ui::workspace) fn on_approve(
        &mut self,
        _: &Approve,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.target_issues_in_review(cx);
        if ids.is_empty() {
            return;
        }
        let from = self.review_position(&ids);
        if self.report(self.db.approve_issues(&ids, ""), cx).is_some() {
            self.reload(cx);
            let notice = match ids.as_slice() {
                [id] => format!("Approved {id}"),
                many => format!("Approved {} issues", many.len()),
            };
            self.advance_after_review(from, notice, window, cx);
        }
    }

    /// Opens the issue's change in diffeon, in the background, and records
    /// the verdict when the review is sent.
    pub(in crate::ui::workspace) fn on_review_in_diffeon(
        &mut self,
        _: &ReviewInDiffeon,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.target_issues_in_review(cx);
        let id = match ids.as_slice() {
            [] => return,
            [id] => *id,
            _ => {
                self.footer.error = Some("Review one issue at a time in diffeon".into());
                return cx.notify();
            }
        };
        let Some(target) = self.report(self.db.diffeon_target(id), cx) else {
            return;
        };
        let Some(diffeon) = find_diffeon() else {
            self.report(Err::<(), _>(diffeon_missing()), cx);
            return;
        };
        self.footer.notice = Some(format!("Opening {id} in diffeon…"));
        cx.notify();
        let started = cx.background_executor().spawn(async move {
            DiffeonSession::start(&diffeon, &target.repo, &target.range, target.tour.as_ref())
        });
        cx.spawn(async move |this, cx| {
            let session = started.await;
            let Ok(Some(session)) = this.update(cx, |this, cx| {
                let session = this.report(session, cx)?;
                this.footer.notice = Some(format!("Reviewing {id} in diffeon: {}", session.url));
                cx.notify();
                Some(session)
            }) else {
                return;
            };
            // Blocks until the review is sent; the server stops after.
            let review = cx
                .background_executor()
                .spawn(async move { session.wait() })
                .await;
            this.update(cx, |this, cx| this.record_diffeon_review(id, review, cx))
                .ok();
        })
        .detach();
    }

    /// Applies a review sent from diffeon to the issue and says so.
    fn record_diffeon_review(
        &mut self,
        id: IssueId,
        review: anyhow::Result<Option<DiffeonReview>>,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = self.report(review, cx) else {
            return;
        };
        let Some(review) = review else {
            self.footer.notice = Some(format!(
                "{id}'s diffeon review was closed without a verdict"
            ));
            return cx.notify();
        };
        let Some(handoff) = self.report(self.db.apply_diffeon_review(id, &review), cx) else {
            return;
        };
        self.reload(cx);
        self.footer.notice = Some(match (review.verdict(), handoff) {
            (Some(Verdict::Approved), _) => format!("Approved {id} in diffeon"),
            (Some(_), _) => format!("Sent {id} back from diffeon"),
            (None, Some(_)) => format!("Added the diffeon comments to {id}"),
            (None, None) => format!("{id}'s diffeon review had no verdict or comments"),
        });
        cx.notify();
    }

    pub(in crate::ui::workspace) fn on_decline(
        &mut self,
        _: &Decline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<IssueId> = self
            .target_issues(cx)
            .into_iter()
            .filter(|i| i.awaiting_triage)
            .map(|i| i.id)
            .collect();
        if ids.is_empty() {
            if self.footer.error.is_none() {
                self.footer.error = Some("No issue awaiting triage selected".into());
                cx.notify();
            }
            return;
        }
        let from = self.review_position(&ids);
        if self.report(self.db.decline_issues(&ids, ""), cx).is_some() {
            self.reload(cx);
            let notice = match ids.as_slice() {
                [id] => format!("Declined {id}"),
                many => format!("Declined {} issues", many.len()),
            };
            self.advance_after_review(from, notice, window, cx);
        }
    }

    pub(in crate::ui::workspace) fn on_send_back(
        &mut self,
        action: &SendBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = if action.ids.is_empty() {
            self.target_issues_in_review(cx)
        } else {
            action.ids.clone()
        };
        if ids.is_empty() {
            return;
        }
        let Some(message) = &action.message else {
            let create: CreateAction = Box::new(move |message| {
                Box::new(SendBack {
                    ids: ids.clone(),
                    message: Some(message),
                })
            });
            return self.open_creatable_action_picker(
                "What should change?",
                Vec::new(),
                0,
                Some(("Send back", create)),
                window,
                cx,
            );
        };
        let from = self.review_position(&ids);
        if self
            .report(self.db.send_back_issues(&ids, message), cx)
            .is_some()
        {
            self.reload(cx);
            let notice = match ids.as_slice() {
                [id] => format!("Sent {id} back"),
                many => format!("Sent {} issues back", many.len()),
            };
            self.advance_after_review(from, notice, window, cx);
        }
    }

    /// Above the description of an issue in review: its latest receipt, and
    /// buttons to approve it or send it back.
    pub(super) fn render_review_panel(
        &self,
        detail: &IssueDetail,
        focus: &FocusHandle,
        t: &theme::Theme,
    ) -> Option<AnyElement> {
        if detail.issue().status != Status::InReview {
            return None;
        }
        let receipt = latest_receipt(detail.notes.all());
        let byline = receipt.map(|(note, _)| {
            let author = if note.author.is_user() {
                "you".to_owned()
            } else {
                note.author.to_string()
            };
            format!("from {author}, {}", format_age(note.created_at))
        });
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.colors.review)
                    .child("Ready for review"),
            )
            .child(div().flex_1())
            .when(receipt.is_some_and(|(_, r)| r.has_range()), |s| {
                s.child(button(
                    "review-diffeon",
                    "Review in diffeon",
                    false,
                    focus,
                    t,
                    Box::new(ReviewInDiffeon),
                ))
            })
            .child(button(
                "review-send-back",
                "Send back…",
                false,
                focus,
                t,
                Box::new(SendBack::default()),
            ))
            .child(button(
                "review-approve",
                "Approve",
                true,
                focus,
                t,
                Box::new(Approve),
            ));
        let body = match receipt {
            Some((note, receipt)) => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .line_height(px(22.))
                        .child(SharedString::from(note.text.clone())),
                )
                .child(receipt_details(receipt, t)),
            None => div()
                .text_size(px(12.))
                .text_color(t.colors.text_muted)
                .child("No receipt: set to In Review by hand."),
        };
        Some(
            div()
                .relative()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .rounded(t.radius_sm())
                .bg(t.colors.surface)
                .border_l_2()
                .border_color(t.colors.review)
                .child(header)
                // On a line of its own, where the buttons don't cut it
                // short. In a row: truncated text in a column is measured
                // at no width and shows only "…".
                .children(byline.map(|b| {
                    div().flex().child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.colors.text_muted)
                            .child(truncated_text("review-byline", b)),
                    )
                }))
                .child(body)
                .children(t.raised_bevel_thin())
                .into_any_element(),
        )
    }
}
