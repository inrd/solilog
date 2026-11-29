//! A confirmation dialog: a question, an optional line about what it means,
//! and two buttons (Cancel and the confirming one). Asked before deleting,
//! restoring a backup or marking issues reviewed.
//!
//! Key context: `Dialog` (see `assets/keymap.json`). Enter presses the
//! highlighted button, the confirming one at first. Emits [`ConfirmEvent`];
//! the owner decides what confirming means and closes the dialog.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, SharedString, Window, div,
    prelude::*, px,
};

use super::actions::dialog::{Cancel, Press, SelectNext, SelectPrevious};
use super::theme;

pub const CONTEXT: &str = "Dialog";

/// What a [`ConfirmDialog`] asks.
pub struct Confirmation {
    /// The question: "Delete label “acme”?".
    pub title: SharedString,
    /// What confirming means, when it isn't obvious: "Can't be undone."
    pub detail: Option<SharedString>,
    /// The confirming button: "Delete".
    pub confirm: SharedString,
    /// Whether confirming loses data: the button is drawn as a warning.
    pub destructive: bool,
}

impl Confirmation {
    pub fn new(title: impl Into<SharedString>, confirm: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            detail: None,
            confirm: confirm.into(),
            destructive: false,
        }
    }

    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into);
        self
    }

    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}

pub enum ConfirmEvent {
    Confirmed,
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Cancel,
    Confirm,
}

pub struct ConfirmDialog {
    confirmation: Confirmation,
    highlighted: Button,
    focus: FocusHandle,
}

impl EventEmitter<ConfirmEvent> for ConfirmDialog {}

impl ConfirmDialog {
    pub fn new(confirmation: Confirmation, cx: &mut Context<Self>) -> Self {
        Self {
            confirmation,
            highlighted: Button::Confirm,
            focus: cx.focus_handle(),
        }
    }

    fn press(&mut self, button: Button, cx: &mut Context<Self>) {
        cx.emit(match button {
            Button::Confirm => ConfirmEvent::Confirmed,
            Button::Cancel => ConfirmEvent::Cancelled,
        });
    }

    fn on_press(&mut self, _: &Press, _: &mut Window, cx: &mut Context<Self>) {
        self.press(self.highlighted, cx);
    }

    fn on_cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        self.press(Button::Cancel, cx);
    }

    /// With two buttons, next and previous both switch to the other one.
    fn switch(&mut self, cx: &mut Context<Self>) {
        self.highlighted = match self.highlighted {
            Button::Cancel => Button::Confirm,
            Button::Confirm => Button::Cancel,
        };
        cx.notify();
    }

    fn on_select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.switch(cx);
    }

    fn on_select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.switch(cx);
    }

    fn render_button(&self, button: Button, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = theme::current(cx);
        let (id, label) = match button {
            Button::Cancel => ("dialog-cancel", SharedString::from("Cancel")),
            Button::Confirm => ("dialog-confirm", self.confirmation.confirm.clone()),
        };
        let highlighted = button == self.highlighted;
        let warning = button == Button::Confirm && self.confirmation.destructive;
        let text = if highlighted && !t.is_bevel() {
            t.colors.highlight_text
        } else if warning {
            t.colors.error
        } else {
            t.colors.text
        };
        div()
            .id(id)
            .relative()
            .flex_none()
            .min_w(px(80.))
            .flex()
            .justify_center()
            .px_3()
            .py_1()
            .cursor_pointer()
            .text_color(text)
            .when(warning, |s| s.font_weight(FontWeight::SEMIBOLD))
            .when(!t.is_bevel(), |s| {
                s.rounded(t.radius_sm())
                    .border_1()
                    .border_color(if warning {
                        t.colors.error
                    } else {
                        t.colors.border
                    })
                    .when(highlighted, |s| s.bg(t.colors.highlight))
                    .when(!highlighted, |s| s.hover(|s| s.bg(t.colors.hover)))
            })
            .when(t.is_bevel(), |s| {
                s.bg(t.colors.surface)
                    .active(|s| s.pt(px(5.)).pl(px(13.)))
                    .when(highlighted, |s| s.children(t.dotted_focus(t.colors.text)))
            })
            .when(highlighted, |s| s.children(t.glass_selection_overlay()))
            .child(label)
            .children(t.raised_bevel())
            .children(t.gloss_overlay())
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.highlighted != button {
                    this.highlighted = button;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.press(button, cx)))
    }
}

impl Focusable for ConfirmDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ConfirmDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let cancel = self.render_button(Button::Cancel, cx);
        let confirm = self.render_button(Button::Confirm, cx);
        t.apply_popup_shadow(
            div()
                .key_context(CONTEXT)
                .track_focus(&self.focus)
                .on_action(cx.listener(Self::on_press))
                .on_action(cx.listener(Self::on_cancel))
                .on_action(cx.listener(Self::on_select_next))
                .on_action(cx.listener(Self::on_select_previous))
                .relative()
                .w(px(420.))
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .bg(t.colors.surface)
                .text_color(t.colors.text)
                .when(!t.is_bevel(), |d| {
                    d.border_1()
                        .border_color(t.colors.border)
                        .rounded(t.radius_md())
                })
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.confirmation.title.clone()),
                )
                .children(self.confirmation.detail.clone().map(|detail| {
                    div()
                        .text_size(px(13.))
                        .text_color(t.colors.text_muted)
                        .child(detail)
                }))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .pt_1()
                        .child(cancel)
                        .child(confirm),
                )
                .children(t.raised_bevel()),
        )
    }
}
