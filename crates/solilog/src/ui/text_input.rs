//! Text input: single-line (the default) or multi-line ([`TextInput::multiline`]).
//!
//! GPUI ships no input widget; this is adapted from gpui's `examples/input.rs`.
//! A single-line input emits [`Submit`] when Enter is pressed; a multi-line
//! one inserts a line break and wraps its text to its width. A single-line
//! input scrolls sideways to keep the cursor in view, or wraps its text
//! like a multi-line one ([`TextInput::wrap`]). Key bindings
//! live in the keymap (`assets/keymap.json`, context `TextInput`; multi-line
//! inputs also have `multiline` in their context, for bindings like `up`).
//!
//! Parts of the text can be links ([`TextInput::links`]), shown in another
//! color and possibly as other text (a label), except while the cursor is
//! on them. Clicking a link runs its action; while the input is being
//! edited, that takes a secondary-click (cmd on macOS, ctrl elsewhere).

use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Action, App, AvailableSpace, Bounds, ClipboardItem, ContentMask, Context, CursorStyle,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, Hitbox, HitboxBehavior, Hsla, KeyContext, LayoutId,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Point, ScrollHandle, SharedString, Style, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::*;

use crate::ui::theme;
use crate::ui::tooltip::TooltipState;

const CONTEXT: &str = "TextInput";
/// Added to [`CONTEXT`] for multi-line inputs.
const MULTILINE: &str = "multiline";
const CURSOR_WIDTH: Pixels = px(1.5);

actions!(
    text_input,
    [
        Backspace,
        Delete,
        /// Delete back to the start of the previous word.
        DeleteWordLeft,
        Left,
        Right,
        /// Move to the start of the previous word.
        WordLeft,
        /// Move to the end of the next word.
        WordRight,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        /// Move to the start of the (visual) line.
        Home,
        /// Move to the end of the (visual) line.
        End,
        SelectHome,
        SelectEnd,
        /// Multi-line: move up a line.
        Up,
        /// Multi-line: move down a line.
        Down,
        SelectUp,
        SelectDown,
        /// Multi-line: move to the start of the text.
        MoveToStart,
        /// Multi-line: move to the end of the text.
        MoveToEnd,
        SelectToStart,
        SelectToEnd,
        /// Single-line: submit. Multi-line: insert a line break.
        Enter,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        /// Open the link the cursor is on (e.g. an issue id or a web address in a
        /// description).
        OpenLink,
        /// Undo the last change to the text (typing is undone a word at a time).
        Undo,
        /// Redo the last change undone.
        Redo,
    ]
);

/// Typing or deleting after a pause this long starts a new undo step.
const UNDO_PAUSE: Duration = Duration::from_secs(1);
/// Undo steps kept per input; older ones are dropped.
const UNDO_LIMIT: usize = 500;

/// The text and selection, as an undo step restores them.
#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    text: SharedString,
    selection: Range<usize>,
    reversed: bool,
}

/// What an edit does, for grouping edits into undo steps.
#[derive(Clone, Copy, Debug, PartialEq)]
enum EditKind {
    /// Typing (or an IME composition): consecutive typing is one step per word.
    Typing,
    /// Deleting next to the cursor: consecutive deletions are one step.
    Deleting,
    /// Anything else (paste, cut, deleting a selection): a step of its own.
    Other,
}

/// Undo and redo stacks of a text input.
#[derive(Default)]
struct History {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The step being extended: its kind, when it was last extended, and
    /// where the cursor was left.
    open: Option<(EditKind, Instant, usize)>,
}

impl History {
    /// Called before an edit of `kind` to `before`, which `inserted` text
    /// replaces the selection of. Starts a new undo step unless the edit
    /// continues the open one: same kind, no pause, cursor where the last
    /// edit left it, and (typing) not the start of a new word.
    fn record(&mut self, kind: EditKind, before: Snapshot, inserted: &str, now: Instant) {
        self.redo.clear();
        let cursor = before.selection.start;
        let continues = self.open.is_some_and(|(open, at, left)| {
            open == kind
                && kind != EditKind::Other
                && now.duration_since(at) < UNDO_PAUSE
                && before.selection == (left..left)
        }) && !(kind == EditKind::Typing
            && starts_word(&before.text[..cursor], inserted));
        if !continues {
            self.undo.push(before);
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
        }
    }

    /// Called after an edit recorded with [`History::record`], with where it
    /// left the cursor.
    fn edited(&mut self, kind: EditKind, cursor: usize, now: Instant) {
        self.open = (kind != EditKind::Other).then_some((kind, now, cursor));
    }

    /// The state to go back to, given the current one (kept for redo).
    fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let previous = self.undo.pop()?;
        self.redo.push(current);
        self.open = None;
        Some(previous)
    }

    /// The state to go forward to, given the current one (kept for undo).
    fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        self.open = None;
        Some(next)
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Whether typing `inserted` after `before` begins a new word.
fn starts_word(before: &str, inserted: &str) -> bool {
    let after_space = before.chars().next_back().is_some_and(char::is_whitespace);
    let word = inserted.chars().next().is_some_and(|c| !c.is_whitespace());
    after_space && word
}

/// A part of the text shown as a link (see [`TextInput::links`]).
pub struct Link {
    /// Byte range in the text.
    pub range: Range<usize>,
    /// Shown in place of that text, except while the cursor is on it.
    pub label: Option<SharedString>,
    /// Run when the link is clicked or opened with [`OpenLink`].
    pub action: Box<dyn Action>,
}

/// Finds the links in a text, in order and not overlapping.
type LinkFinder = Rc<dyn Fn(&str, &App) -> Vec<Link>>;

/// Finds the colored parts of a text (byte ranges and their colors), in
/// order and not overlapping.
type ColorFinder = Rc<dyn Fn(&str, &App) -> Vec<(Range<usize>, Hsla)>>;

/// Emitted when the user presses Enter in a single-line input.
pub struct Submit;

/// Emitted whenever the text changes.
pub struct Changed;

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    multiline: bool,
    /// Single-line, but wrapped to the input's width.
    wrap: bool,
    /// How far the text of a single-line input that doesn't wrap is
    /// scrolled to the left, to keep the cursor in view.
    scroll_x: Pixels,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// Where up/down movement tries to stay (x, from the left edge), so
    /// that crossing a short line doesn't lose the column.
    goal_x: Option<Pixels>,
    /// The scrolling container to scroll so that the cursor stays visible.
    autoscroll: Option<ScrollHandle>,
    links: Option<LinkFinder>,
    colors: Option<ColorFinder>,
    /// The cursor moved since the last paint: scroll to it.
    cursor_moved: bool,
    last_layout: Option<TextLayout>,
    /// Where the text was drawn: the input's bounds, moved by the
    /// sideways scroll.
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    /// Edits made here, to undo; cleared when the text is set from elsewhere.
    history: History,
    /// Show the full text in a tooltip on hover when clipped and not focused.
    tooltip_when_cropped: bool,
    tooltip: TooltipState,
}

impl EventEmitter<Submit> for TextInput {}
impl EventEmitter<Changed> for TextInput {}

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            multiline: false,
            wrap: false,
            scroll_x: px(0.),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            goal_x: None,
            autoscroll: None,
            links: None,
            colors: None,
            cursor_moved: false,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            history: History::default(),
            tooltip_when_cropped: false,
            tooltip: TooltipState::default(),
        }
    }

    /// Makes this a multi-line input: Enter inserts a line break and the
    /// text wraps to the input's width.
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    /// Wraps the text of a single-line input to its width instead of
    /// scrolling it sideways, so all of it shows. Enter still submits.
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// Shows the full text in a tooltip on hover when a single-line input
    /// clips it and isn't being edited.
    pub fn tooltip_when_cropped(mut self) -> Self {
        self.tooltip_when_cropped = true;
        self
    }

    /// Whether the text wraps to the input's width (else it is one row).
    fn wraps(&self) -> bool {
        self.multiline || self.wrap
    }

    /// Keeps the cursor visible by scrolling this container, which holds
    /// the input.
    pub fn autoscroll(mut self, scroll: ScrollHandle) -> Self {
        self.autoscroll = Some(scroll);
        self
    }

    /// Shows links in the text, as `find` finds them. It is called whenever
    /// the input is drawn, so links follow the text and what they point to.
    pub fn links(mut self, find: impl Fn(&str, &App) -> Vec<Link> + 'static) -> Self {
        self.links = Some(Rc::new(find));
        self
    }

    /// Colors parts of the text, as `find` finds them (links keep their
    /// own color). Like [`TextInput::links`], it is called whenever the
    /// input is drawn.
    pub fn colors(
        mut self,
        find: impl Fn(&str, &App) -> Vec<(Range<usize>, Hsla)> + 'static,
    ) -> Self {
        self.colors = Some(Rc::new(find));
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Whether an IME composition is in progress (Enter then belongs to it).
    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    /// Replaces the text and selects all of it, so typing replaces it.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = self.sanitize(text.into());
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.history.clear();
        cx.emit(Changed);
        cx.notify();
    }

    /// Replaces the text, keeping the cursor where it was as far as the new
    /// text allows. For updates from elsewhere that the user didn't make:
    /// they can't be undone, and earlier edits can no longer be either.
    pub fn reset_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = self.sanitize(text.into());
        if text == self.content {
            return;
        }
        self.content = text;
        let clamp = |ix: usize| {
            let mut ix = ix.min(self.content.len());
            while !self.content.is_char_boundary(ix) {
                ix -= 1;
            }
            ix
        };
        self.selected_range = clamp(self.selected_range.start)..clamp(self.selected_range.end);
        self.marked_range = None;
        self.history.clear();
        cx.emit(Changed);
        cx.notify();
    }

    /// Puts the cursor at the end of the text.
    pub fn move_to_end(&mut self, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.content = SharedString::default();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.history.clear();
        cx.emit(Changed);
        cx.notify();
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.content.clone(),
            selection: self.selected_range.clone(),
            reversed: self.selection_reversed,
        }
    }

    /// Replaces `range` with `new_text`, as an undoable edit of `kind`,
    /// and puts the cursor after it.
    fn edit(
        &mut self,
        range: Range<usize>,
        new_text: &str,
        kind: EditKind,
        cx: &mut Context<Self>,
    ) {
        if range.is_empty() && new_text.is_empty() && self.marked_range.is_none() {
            return;
        }
        let now = Instant::now();
        // An IME composition was recorded when it started.
        if self.marked_range.is_none() {
            self.history.record(kind, self.snapshot(), new_text, now);
        }
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        let cursor = range.start + new_text.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range.take();
        self.goal_x = None;
        self.cursor_moved = true;
        self.history.edited(kind, cursor, now);
        cx.emit(Changed);
        cx.notify();
    }

    /// Deletes the selection, or else from the cursor to `to`.
    fn delete_to(&mut self, to: usize, cx: &mut Context<Self>) {
        let (range, kind) = if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            (cursor.min(to)..cursor.max(to), EditKind::Deleting)
        } else {
            (self.selected_range.clone(), EditKind::Other)
        };
        if !range.is_empty() {
            self.edit(range, "", kind, cx);
        }
    }

    fn restore(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.content = snapshot.text;
        self.selected_range = snapshot.selection;
        self.selection_reversed = snapshot.reversed;
        self.marked_range = None;
        self.goal_x = None;
        self.cursor_moved = true;
        cx.emit(Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        match self.history.undo(self.snapshot()) {
            Some(previous) => self.restore(previous, cx),
            None => cx.propagate(),
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        match self.history.redo(self.snapshot()) {
            Some(next) => self.restore(next, cx),
            None => cx.propagate(),
        }
    }

    /// Single-line inputs hold no line breaks.
    fn sanitize(&self, text: SharedString) -> SharedString {
        if self.multiline {
            if text.contains('\r') {
                text.replace("\r\n", "\n").replace('\r', "\n").into()
            } else {
                text
            }
        } else if text.contains(['\n', '\r']) {
            text.replace("\r\n", " ").replace(['\n', '\r'], " ").into()
        } else {
            text
        }
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        // Ignore Enter while an IME composition is in progress.
        if self.marked_range.is_some() {
            return;
        }
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(Submit);
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_word_start(self.cursor_offset()), cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_word_end(self.cursor_offset()), cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_word_start(self.cursor_offset()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_word_end(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_start(self.cursor_offset()), cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_end(self.cursor_offset()), cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_start(self.cursor_offset()), cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_end(self.cursor_offset()), cx);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(-1, false, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(1, false, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(1, true, cx);
    }

    fn move_to_start(&mut self, _: &MoveToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn move_to_end_action(&mut self, _: &MoveToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn select_to_start(&mut self, _: &SelectToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, cx);
    }

    fn select_to_text_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_to(self.previous_boundary(self.cursor_offset()), cx)
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_to(self.previous_word_start(self.cursor_offset()), cx)
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_to(self.next_boundary(self.cursor_offset()), cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing = self.focus_handle.is_focused(window);
        if (!editing || event.modifiers.secondary())
            && let Some(action) = self.link_at(event.position)
        {
            cx.stop_propagation();
            window.dispatch_action(action, cx);
            return;
        }
        window.focus(&self.focus_handle);
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    /// The action of the link drawn at `position`, if any.
    fn link_at(&self, position: Point<Pixels>) -> Option<Box<dyn Action>> {
        let (bounds, layout) = (self.last_bounds?, self.last_layout.as_ref()?);
        let local = position - bounds.origin;
        layout
            .links
            .iter()
            .find(|link| {
                layout
                    .rects(link.display.clone(), bounds.size.width)
                    .iter()
                    .any(|rect| rect.contains(&local))
            })
            .map(|link| link.action.boxed_clone())
    }

    fn open_link(&mut self, _: &OpenLink, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let link = self
            .links
            .as_ref()
            .map(|find| find(&self.content, cx))
            .unwrap_or_default()
            .into_iter()
            .find(|link| link.range.start <= cursor && cursor <= link.range.end);
        match link {
            Some(link) => window.dispatch_action(link.action, cx),
            None => cx.propagate(),
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = self.sanitize(text.into());
            self.edit(self.selected_range.clone(), &text, EditKind::Other, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.edit(self.selected_range.clone(), "", EditKind::Other, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.goal_x = None;
        self.cursor_moved = true;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// Moves the cursor `rows` visual lines down (up when negative), keeping
    /// its column; past the first or last line, to the start or end.
    fn move_vertically(&mut self, rows: i32, select: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.last_layout.as_ref() else {
            return;
        };
        let cursor = if select || self.selected_range.is_empty() {
            self.cursor_offset()
        } else if rows < 0 {
            self.selected_range.start
        } else {
            self.selected_range.end
        };
        let pos = layout.position_for_index(cursor);
        let x = self.goal_x.unwrap_or(pos.x);
        let y = pos.y + layout.line_height * rows as f32 + layout.line_height / 2.;
        let target = if y < px(0.) {
            0
        } else if y >= layout.height() {
            self.content.len()
        } else {
            layout.index_for_position(point(x, y))
        };
        if select {
            self.select_to(target, cx);
        } else {
            self.move_to(target, cx);
        }
        self.goal_x = Some(x);
    }

    /// Start of the visual line holding `offset`.
    fn line_start(&self, offset: usize) -> usize {
        match &self.last_layout {
            Some(layout) => {
                let pos = layout.position_for_index(offset);
                layout.index_for_position(point(px(0.), pos.y + layout.line_height / 2.))
            }
            None => 0,
        }
    }

    /// End of the visual line holding `offset`.
    fn line_end(&self, offset: usize) -> usize {
        match &self.last_layout {
            Some(layout) => {
                let pos = layout.position_for_index(offset);
                layout.index_for_position(point(Pixels::MAX, pos.y + layout.line_height / 2.))
            }
            None => self.content.len(),
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(layout)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.top() + layout.height() {
            return self.content.len();
        }
        layout.index_for_position(position - bounds.origin)
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.goal_x = None;
        self.cursor_moved = true;
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn previous_word_start(&self, offset: usize) -> usize {
        previous_word_start(&self.content, offset)
    }

    fn next_word_end(&self, offset: usize) -> usize {
        next_word_end(&self.content, offset)
    }
}

/// Start of the word before `offset` (skipping whitespace and punctuation
/// in between).
fn previous_word_start(text: &str, offset: usize) -> usize {
    text.split_word_bound_indices()
        .rev()
        .find(|(ix, word)| *ix < offset && is_word(word))
        .map_or(0, |(ix, _)| ix)
}

/// End of the word after `offset` (skipping whitespace and punctuation in
/// between).
fn next_word_end(text: &str, offset: usize) -> usize {
    text.split_word_bound_indices()
        .map(|(ix, word)| (ix + word.len(), word))
        .find(|(end, word)| *end > offset && is_word(word))
        .map_or(text.len(), |(end, _)| end)
}

fn is_word(segment: &str) -> bool {
    segment.chars().any(char::is_alphanumeric)
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.edit(range, new_text, EditKind::Typing, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        // A composition is one edit, recorded when it starts.
        let now = Instant::now();
        if self.marked_range.is_none() {
            self.history
                .record(EditKind::Typing, self.snapshot(), new_text, now);
        }
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .map(|new_range| new_range.start + range.start..new_range.end + range.end)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.goal_x = None;
        self.cursor_moved = true;
        self.history
            .edited(EditKind::Typing, self.selected_range.end, now);

        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let start = layout.position_for_index(range.start);
        let end = layout.position_for_index(range.end);
        Some(Bounds::from_corners(
            bounds.origin + start,
            bounds.origin + point(end.x, end.y + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let layout = self.last_layout.as_ref()?;
        let utf8_index = layout.index_for_position(point - bounds.origin);
        Some(self.offset_to_utf16(utf8_index))
    }
}

/// Maps offsets in the content to offsets in the text shown, which differs
/// where links are shown as labels.
#[derive(Default)]
struct OffsetMap {
    /// Content ranges shown as other text, with the range of that text in
    /// the text shown, in order.
    replaced: Vec<(Range<usize>, Range<usize>)>,
}

impl OffsetMap {
    /// Offsets within a replaced range go to the start of its label.
    fn to_display(&self, offset: usize) -> usize {
        let mut shift = 0isize;
        for (content, display) in &self.replaced {
            if offset <= content.start {
                break;
            }
            if offset < content.end {
                return display.start;
            }
            shift = display.end as isize - content.end as isize;
        }
        offset.saturating_add_signed(shift)
    }

    /// Offsets within a label go to the nearest end of the range it replaces.
    fn to_content(&self, offset: usize) -> usize {
        let mut shift = 0isize;
        for (content, display) in &self.replaced {
            if offset <= display.start {
                break;
            }
            if offset < display.end {
                let closer_to_start = offset - display.start < display.end - offset;
                return if closer_to_start {
                    content.start
                } else {
                    content.end
                };
            }
            shift = content.end as isize - display.end as isize;
        }
        offset.saturating_add_signed(shift)
    }
}

/// A link as drawn.
struct LaidOutLink {
    /// Range in the text shown.
    display: Range<usize>,
    action: Box<dyn Action>,
}

/// Shaped text: one [`WrappedLine`] per line of the text shown (split at
/// `\n`), each taking one or more visual lines. Offsets taken and returned
/// are in the content; `display_*` ones, in the text shown.
struct TextLayout {
    lines: Vec<WrappedLine>,
    /// Byte offset where each line starts in the text shown.
    starts: Vec<usize>,
    /// Distance from the top to each line.
    tops: Vec<Pixels>,
    line_height: Pixels,
    map: OffsetMap,
    links: Vec<LaidOutLink>,
}

impl TextLayout {
    fn new(lines: Vec<WrappedLine>, line_height: Pixels) -> Self {
        let mut starts = Vec::with_capacity(lines.len());
        let mut tops = Vec::with_capacity(lines.len());
        let (mut start, mut top) = (0, px(0.));
        for line in &lines {
            starts.push(start);
            tops.push(top);
            start += line.len() + 1;
            top += line.size(line_height).height;
        }
        Self {
            lines,
            starts,
            tops,
            line_height,
            map: OffsetMap::default(),
            links: Vec::new(),
        }
    }

    fn height(&self) -> Pixels {
        match (self.lines.last(), self.tops.last()) {
            (Some(line), Some(top)) => *top + line.size(self.line_height).height,
            _ => self.line_height,
        }
    }

    /// Top-left corner of the character at `offset`, from the top-left of the text.
    fn position_for_index(&self, offset: usize) -> Point<Pixels> {
        self.display_position(self.map.to_display(offset))
    }

    /// The offset closest to `position` (from the top-left of the text).
    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        self.map.to_content(self.display_index(position))
    }

    // Rows are worked out here rather than with `WrappedLine`'s own
    // methods: those put the offset where a line wraps at the end of the row
    // above, so moving down from the start of a row went nowhere.
    fn display_position(&self, offset: usize) -> Point<Pixels> {
        let ix = self
            .starts
            .partition_point(|s| *s <= offset)
            .saturating_sub(1);
        let Some(line) = self.lines.get(ix) else {
            return point(px(0.), px(0.));
        };
        let local = (offset - self.starts[ix]).min(line.len());
        let starts = row_starts(line);
        // The offset where a line wraps starts the next row.
        let row = starts.partition_point(|s| *s <= local).saturating_sub(1);
        let layout = &line.unwrapped_layout;
        let x = layout.x_for_index(local) - layout.x_for_index(starts[row]);
        point(x, self.tops[ix] + self.line_height * row as f32)
    }

    fn display_index(&self, position: Point<Pixels>) -> usize {
        let ix = self
            .tops
            .partition_point(|top| *top <= position.y)
            .saturating_sub(1);
        let Some(line) = self.lines.get(ix) else {
            return 0;
        };
        let starts = row_starts(line);
        let row = ((position.y - self.tops[ix]) / self.line_height).max(0.) as usize;
        let row = row.min(starts.len() - 1);
        let start = starts[row];
        let last_row = row + 1 == starts.len();
        let end = if last_row {
            line.len()
        } else {
            starts[row + 1]
        };
        let layout = &line.unwrapped_layout;
        let x = position.x + layout.x_for_index(start);
        let local = layout.closest_index_for_x(x).clamp(start, end);
        // Past the end of a wrapped row: before its last character (usually
        // the space it wrapped at), as `end` is the start of the next row.
        let local = if local == end && !last_row {
            line.text[start..end]
                .char_indices()
                .next_back()
                .map_or(start, |(i, _)| start + i)
        } else {
            local
        };
        self.starts[ix] + local
    }

    /// The area covered by a range of the text shown, one rectangle per
    /// visual line, from the top-left of the text; `width` is the text's.
    fn rects(&self, range: Range<usize>, width: Pixels) -> Vec<Bounds<Pixels>> {
        let start = self.display_position(range.start);
        let end = self.display_position(range.end);
        let row = |top: Pixels, left: Pixels, right: Pixels| {
            Bounds::from_corners(point(left, top), point(right, top + self.line_height))
        };
        if start.y == end.y {
            return vec![row(start.y, start.x, end.x)];
        }
        // First row to the right edge, full rows, last row from the left edge.
        let mut rects = vec![row(start.y, start.x, width)];
        let mut top = start.y + self.line_height;
        while top < end.y {
            rects.push(row(top, px(0.), width));
            top += self.line_height;
        }
        rects.push(row(end.y, px(0.), end.x));
        rects
    }
}

/// Where each visual row of `line` starts, as offsets in it (the first is 0).
fn row_starts(line: &WrappedLine) -> Vec<usize> {
    let runs = &line.unwrapped_layout.runs;
    std::iter::once(0)
        .chain(
            line.wrap_boundaries()
                .iter()
                .map(|b| runs[b.run_ix].glyphs[b.glyph_ix].index),
        )
        .collect()
}

/// Low-level element that shapes and paints the text, selection and cursor.
struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    layout: Option<TextLayout>,
    /// The input's bounds, moved left by the sideways scroll: where the
    /// text starts.
    text_bounds: Bounds<Pixels>,
    scroll_x: Pixels,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
    /// Where the pointer shows that a link can be clicked.
    link_hitboxes: Vec<Hitbox>,
    /// Set when the input's text is clipped and a hover tooltip should show.
    tooltip_hitbox: Option<(Hitbox, Bounds<Pixels>)>,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// What to shape: the content, with links shown as their labels unless
/// the cursor is on them, or the placeholder when empty.
struct Display {
    text: SharedString,
    runs: Vec<TextRun>,
    map: OffsetMap,
    links: Vec<LaidOutLink>,
}

fn display(input: &TextInput, window: &Window, cx: &App) -> Display {
    let style = window.text_style();
    let base = TextRun {
        len: 0,
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        // Inherited from the element's text style.
        strikethrough: style.strikethrough,
    };
    if input.content.is_empty() {
        return Display {
            runs: vec![TextRun {
                len: input.placeholder.len(),
                color: style.color.opacity(0.35),
                ..base
            }],
            text: input.placeholder.clone(),
            map: OffsetMap::default(),
            links: Vec::new(),
        };
    }
    let content = input.content.as_str();
    let links = input
        .links
        .as_ref()
        .map(|find| find(content, cx))
        .unwrap_or_default();
    let editing = input.focus_handle.is_focused(window);
    let selection = &input.selected_range;
    let accent = theme::current(cx).colors.accent;
    let link_run = TextRun {
        color: accent,
        underline: Some(UnderlineStyle {
            color: Some(accent),
            thickness: px(1.),
            wavy: false,
        }),
        ..base.clone()
    };

    let colors = input
        .colors
        .as_ref()
        .map(|find| find(content, cx))
        .unwrap_or_default();

    let mut text = String::with_capacity(content.len());
    let mut runs = Vec::new();
    let mut map = OffsetMap::default();
    let mut laid_out = Vec::new();
    let push = |text: &mut String, runs: &mut Vec<TextRun>, shown: &str, run: &TextRun| {
        if !shown.is_empty() {
            text.push_str(shown);
            runs.push(TextRun {
                len: shown.len(),
                ..run.clone()
            });
        }
    };
    // Text outside links: in its colors where it has some.
    let push_plain = |text: &mut String, runs: &mut Vec<TextRun>, range: Range<usize>| {
        let mut at = range.start;
        for (colored, color) in &colors {
            let colored = colored.start.max(at)..colored.end.min(range.end);
            if colored.is_empty() || content.get(colored.clone()).is_none() {
                continue;
            }
            push(text, runs, &content[at..colored.start], &base);
            let run = TextRun {
                color: *color,
                ..base.clone()
            };
            push(text, runs, &content[colored.clone()], &run);
            at = colored.end;
        }
        push(text, runs, &content[at..range.end], &base);
    };
    let mut done = 0;
    for link in links {
        let range = link.range.clone();
        if range.start < done || content.get(range.clone()).is_none() {
            continue;
        }
        push_plain(&mut text, &mut runs, done..range.start);
        let cursor_on_it = editing && selection.start <= range.end && range.start <= selection.end;
        let label = link
            .label
            .filter(|label| !cursor_on_it && !label.is_empty() && !label.contains('\n'));
        let start = text.len();
        let shown = label
            .as_ref()
            .map_or(&content[range.clone()], |l| l.as_str());
        push(&mut text, &mut runs, shown, &link_run);
        if label.is_some() {
            map.replaced.push((range.clone(), start..text.len()));
        }
        laid_out.push(LaidOutLink {
            display: start..text.len(),
            action: link.action,
        });
        done = range.end;
    }
    push_plain(&mut text, &mut runs, done..content.len());

    if let Some(marked) = &input.marked_range {
        let marked = map.to_display(marked.start)..map.to_display(marked.end);
        runs = underline(runs, marked);
    }
    Display {
        text: text.into(),
        runs,
        map,
        links: laid_out,
    }
}

/// Underlines `range` (an IME composition) in `runs`, splitting them where needed.
fn underline(runs: Vec<TextRun>, range: Range<usize>) -> Vec<TextRun> {
    let mut split = Vec::with_capacity(runs.len() + 2);
    let mut start = 0;
    for run in runs {
        let end = start + run.len;
        let cuts = [
            start,
            range.start.clamp(start, end),
            range.end.clamp(start, end),
            end,
        ];
        for pair in cuts.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a == b {
                continue;
            }
            let mut piece = TextRun {
                len: b - a,
                ..run.clone()
            };
            if range.start <= a && b <= range.end {
                piece.underline = Some(UnderlineStyle {
                    color: Some(run.color),
                    thickness: px(1.0),
                    wavy: false,
                });
            }
            split.push(piece);
        }
        start = end;
    }
    split
}

/// Font size and line height of the text, from the styles around the input.
#[derive(Clone, Copy)]
struct Metrics {
    font_size: Pixels,
    line_height: Pixels,
}

impl Metrics {
    fn of(window: &Window) -> Self {
        Self {
            font_size: window.text_style().font_size.to_pixels(window.rem_size()),
            line_height: window.line_height(),
        }
    }
}

fn shape(
    text: SharedString,
    runs: &[TextRun],
    wrap_width: Option<Pixels>,
    metrics: Metrics,
    window: &Window,
) -> TextLayout {
    let lines = window
        .text_system()
        .shape_text(text, metrics.font_size, runs, wrap_width, None)
        .map(|lines| lines.into_vec())
        .unwrap_or_default();
    TextLayout::new(lines, metrics.line_height)
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let input = self.input.read(cx);
        if !input.wraps() {
            style.size.height = window.line_height().into();
            return (window.request_layout(style, [], cx), ());
        }
        // Wrapping: as tall as the text, wrapped to the width given. The
        // text is measured outside the styles around the input: take their
        // metrics now.
        let Display { text, runs, .. } = display(input, window, cx);
        let metrics = Metrics::of(window);
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let layout = shape(text.clone(), &runs, width, metrics, window);
                size(width.unwrap_or_default(), layout.height())
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let focused = input.focus_handle.is_focused(window);
        let display = display(input, window, cx);
        let wrap_width = input.wraps().then_some(bounds.size.width);
        let mut layout = shape(
            display.text,
            &display.runs,
            wrap_width,
            Metrics::of(window),
            window,
        );
        layout.map = display.map;
        layout.links = display.links;
        let line_height = layout.line_height;
        let t = theme::current(cx);
        let cursor_color = t.colors.accent;
        let selection_color = t.colors.text_selection;
        let cursor_pos = layout.position_for_index(cursor);

        // A single row scrolls sideways to keep the cursor in view, and
        // back to the start when not being edited.
        let scroll_x = if input.wraps() || !focused {
            px(0.)
        } else {
            // The input can be wider than what its container shows.
            let right = bounds.right().min(window.content_mask().bounds.right());
            let width = (right - bounds.left()).max(CURSOR_WIDTH);
            let text_width = layout.lines.first().map_or(px(0.), |line| line.width());
            let max = (text_width + CURSOR_WIDTH - width).max(px(0.));
            let mut x = input.scroll_x;
            if cursor_pos.x < x {
                x = cursor_pos.x;
            } else if cursor_pos.x + CURSOR_WIDTH > x + width {
                x = cursor_pos.x + CURSOR_WIDTH - width;
            }
            x.clamp(px(0.), max)
        };
        let text_bounds = Bounds::new(bounds.origin - point(scroll_x, px(0.)), bounds.size);

        let selection = if selected_range.is_empty() {
            Vec::new()
        } else {
            let range = layout.map.to_display(selected_range.start)
                ..layout.map.to_display(selected_range.end);
            layout
                .rects(range, bounds.size.width)
                .into_iter()
                .map(|rect| fill(rect + text_bounds.origin, selection_color))
                .collect()
        };
        let link_hitboxes = layout
            .links
            .iter()
            .flat_map(|link| layout.rects(link.display.clone(), bounds.size.width))
            .filter_map(|rect| {
                // Parts scrolled out of view can't be clicked.
                let rect = (rect + text_bounds.origin).intersect(&bounds);
                (!rect.is_empty()).then(|| window.insert_hitbox(rect, HitboxBehavior::Normal))
            })
            .collect();
        let cursor_quad = selected_range.is_empty().then(|| {
            fill(
                Bounds::new(
                    text_bounds.origin + cursor_pos,
                    size(CURSOR_WIDTH, line_height),
                ),
                cursor_color,
            )
        });

        // Keep the cursor in view.
        if input.cursor_moved
            && focused
            && let Some(scroll) = &input.autoscroll
        {
            let view = scroll.bounds();
            let top = bounds.top() + cursor_pos.y;
            let bottom = top + line_height;
            let margin = line_height;
            let mut offset = scroll.offset();
            let old_y = offset.y;
            if top < view.top() + margin {
                offset.y += view.top() + margin - top;
            } else if bottom > view.bottom() - margin {
                offset.y -= bottom - (view.bottom() - margin);
            }
            offset.y = offset.y.clamp(-scroll.max_offset().height, px(0.));
            if offset.y != old_y {
                scroll.set_offset(offset);
                window.request_animation_frame();
            }
        }

        let visible_bounds = bounds.intersect(&window.content_mask().bounds);
        let text_width = layout.lines.first().map_or(px(0.), |line| line.width());
        let cropped = input.tooltip_when_cropped
            && !input.wraps()
            && !focused
            && !input.content.is_empty()
            && !visible_bounds.is_empty()
            && text_width > visible_bounds.size.width;
        input.tooltip.prepaint(cropped, &input.content, window);
        let tooltip_hitbox = cropped.then(|| {
            (
                window.insert_hitbox(visible_bounds, HitboxBehavior::Normal),
                visible_bounds,
            )
        });

        PrepaintState {
            layout: Some(layout),
            text_bounds,
            scroll_x,
            cursor: cursor_quad,
            selection,
            link_hitboxes,
            tooltip_hitbox,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        let text_bounds = prepaint.text_bounds;
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(text_bounds, self.input.clone()),
            cx,
        );
        let Some(layout) = prepaint.layout.take() else {
            return;
        };
        let focused = focus_handle.is_focused(window);
        // Text scrolled sideways is cut off at the input's edges.
        let wraps = self.input.read(cx).wraps();
        let mask = (!wraps).then_some(ContentMask { bounds });
        window.with_content_mask(mask, |window| {
            for selection in prepaint.selection.drain(..) {
                window.paint_quad(selection)
            }
            for (line, top) in layout.lines.iter().zip(&layout.tops) {
                let origin = text_bounds.origin + point(px(0.), *top);
                // Painting only fails if a glyph can't be rasterized; skip it then.
                line.paint(
                    origin,
                    layout.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
            }
            if focused && let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        });
        // While editing, the pointer is for the text unless a click would
        // open the link.
        if !focused || window.modifiers().secondary() {
            for hitbox in &prepaint.link_hitboxes {
                window.set_cursor_style(CursorStyle::PointingHand, hitbox);
            }
        }

        if let Some((hitbox, visible_bounds)) = prepaint.tooltip_hitbox.take() {
            let (tooltip, text) = {
                let input = self.input.read(cx);
                (input.tooltip.clone(), input.content.clone())
            };
            tooltip.paint(hitbox, visible_bounds, text, window);
        }

        self.input.update(cx, |input, _| {
            input.last_layout = Some(layout);
            input.last_bounds = Some(text_bounds);
            input.scroll_x = prepaint.scroll_x;
            if focused {
                input.cursor_moved = false;
            }
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut context = KeyContext::new_with_defaults();
        context.add(CONTEXT);
        if self.multiline {
            context.add(MULTILINE);
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .when(self.multiline, |s| s.flex_1())
            .key_context(context)
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .when(self.multiline, |s| {
                s.on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
                    .on_action(cx.listener(Self::move_to_start))
                    .on_action(cx.listener(Self::move_to_end_action))
                    .on_action(cx.listener(Self::select_to_start))
                    .on_action(cx.listener(Self::select_to_text_end))
            })
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::open_link))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            // The pointer over links depends on the modifiers (see `paint`).
            .when(self.links.is_some(), |s| {
                s.on_modifiers_changed(
                    cx.listener(|_, _: &ModifiersChangedEvent, _, cx| cx.notify()),
                )
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        FontId, GlyphId, LineLayout, ShapedGlyph, ShapedRun, WrapBoundary, WrappedLineLayout,
    };
    use std::sync::Arc;

    /// `text` laid out in 10px-wide characters, wrapped before each offset
    /// of `wraps`, with 20px rows.
    fn wrapped(text: &str, wraps: &[usize]) -> TextLayout {
        // `GlyphId` can't be made outside gpui; it is a `repr(C)` u32.
        let id = unsafe { std::mem::transmute::<u32, GlyphId>(0) };
        let glyphs: Vec<ShapedGlyph> = text
            .char_indices()
            .enumerate()
            .map(|(n, (index, _))| ShapedGlyph {
                id,
                position: point(px(10. * n as f32), px(0.)),
                index,
                is_emoji: false,
            })
            .collect();
        let wrap_boundaries = wraps
            .iter()
            .map(|w| WrapBoundary {
                run_ix: 0,
                glyph_ix: glyphs.iter().position(|g| g.index == *w).unwrap(),
            })
            .collect();
        let unwrapped_layout = Arc::new(LineLayout {
            width: px(10. * glyphs.len() as f32),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs,
            }],
            len: text.len(),
            ..Default::default()
        });
        let mut line = WrappedLine::default();
        *line = Arc::new(WrappedLineLayout {
            unwrapped_layout,
            wrap_boundaries,
            wrap_width: Some(px(100.)),
        });
        line.text = text.to_owned().into();
        TextLayout::new(vec![line], px(20.))
    }

    #[test]
    fn wrapped_rows() {
        // Rows: "aaaa " | "bbbb " | "cc".
        let layout = wrapped("aaaa bbbb cc", &[5, 10]);
        let row = |n: f32| px(20. * n + 10.);
        // Where a line wraps starts the next row.
        assert_eq!(layout.position_for_index(5), point(px(0.), px(20.)));
        assert_eq!(layout.position_for_index(12), point(px(20.), px(40.)));
        // Down from the start of each row, then from mid-row.
        assert_eq!(layout.index_for_position(point(px(0.), row(1.))), 5);
        assert_eq!(layout.index_for_position(point(px(0.), row(2.))), 10);
        assert_eq!(layout.index_for_position(point(px(20.), row(1.))), 7);
        // Past a row's end: before the space it wrapped at; the last row's end.
        assert_eq!(layout.index_for_position(point(px(500.), row(0.))), 4);
        assert_eq!(layout.index_for_position(point(px(500.), row(2.))), 12);
        // Below the text: in its last row.
        assert_eq!(layout.index_for_position(point(px(0.), row(5.))), 10);
    }

    #[test]
    fn word_movement() {
        let text = "fix the  reverb-tail, now";
        assert_eq!(previous_word_start(text, text.len()), 22);
        assert_eq!(previous_word_start(text, 22), 16);
        assert_eq!(previous_word_start(text, 9), 4);
        assert_eq!(previous_word_start(text, 2), 0);
        assert_eq!(previous_word_start(text, 0), 0);
        assert_eq!(next_word_end(text, 0), 3);
        assert_eq!(next_word_end(text, 3), 7);
        assert_eq!(next_word_end(text, 7), 15);
        assert_eq!(next_word_end(text, 22), text.len());
        assert_eq!(next_word_end(text, text.len()), text.len());
    }

    /// Applies edits to a text as the input does, recording them in `history`.
    struct Editor {
        history: History,
        state: Snapshot,
        now: Instant,
    }

    impl Editor {
        fn new(text: &str) -> Self {
            Self {
                history: History::default(),
                state: Snapshot {
                    text: text.to_owned().into(),
                    selection: text.len()..text.len(),
                    reversed: false,
                },
                now: Instant::now(),
            }
        }

        fn edit(&mut self, range: Range<usize>, new_text: &str, kind: EditKind) {
            self.history
                .record(kind, self.state.clone(), new_text, self.now);
            let text = &self.state.text;
            self.state.text =
                format!("{}{new_text}{}", &text[..range.start], &text[range.end..]).into();
            let cursor = range.start + new_text.len();
            self.state.selection = cursor..cursor;
            self.history.edited(kind, cursor, self.now);
        }

        fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                let at = self.state.selection.clone();
                self.edit(at, &c.to_string(), EditKind::Typing);
            }
        }

        fn backspace(&mut self) {
            let cursor = self.state.selection.start;
            self.edit(cursor - 1..cursor, "", EditKind::Deleting);
        }

        fn undo(&mut self) -> bool {
            self.history
                .undo(self.state.clone())
                .map(|s| self.state = s)
                .is_some()
        }

        fn redo(&mut self) -> bool {
            self.history
                .redo(self.state.clone())
                .map(|s| self.state = s)
                .is_some()
        }

        fn text(&self) -> &str {
            &self.state.text
        }
    }

    #[test]
    fn undo_typing_a_word_at_a_time() {
        let mut e = Editor::new("");
        e.type_text("fix the reverb");
        assert!(e.undo());
        assert_eq!(e.text(), "fix the ");
        assert!(e.undo());
        assert_eq!(e.text(), "fix ");
        assert!(e.undo());
        assert_eq!(e.text(), "");
        assert!(!e.undo());
        assert!(e.redo());
        assert!(e.redo());
        assert_eq!(e.text(), "fix the ");
        assert_eq!(e.state.selection, 8..8);
        assert!(e.redo());
        assert!(!e.redo());
        assert_eq!(e.text(), "fix the reverb");
    }

    #[test]
    fn pauses_and_cursor_moves_split_steps() {
        let mut e = Editor::new("");
        e.type_text("rev");
        e.now += UNDO_PAUSE;
        e.type_text("erb");
        assert!(e.undo());
        assert_eq!(e.text(), "rev");

        let mut e = Editor::new("tail");
        e.type_text("s");
        e.state.selection = 0..0;
        e.type_text("x");
        assert!(e.undo());
        assert_eq!(e.text(), "tails");
    }

    #[test]
    fn deletions_group_but_not_with_typing() {
        let mut e = Editor::new("reverb");
        e.backspace();
        e.backspace();
        e.type_text("x");
        assert!(e.undo());
        assert_eq!(e.text(), "reve");
        assert!(e.undo());
        assert_eq!(e.text(), "reverb");
    }

    #[test]
    fn selection_replacements_are_their_own_step() {
        let mut e = Editor::new("old text");
        e.type_text("!");
        // Select all, then type over it: one step, extended by what follows.
        e.state.selection = 0..e.state.text.len();
        e.type_text("new");
        assert!(e.undo());
        assert_eq!(e.text(), "old text!");
        assert_eq!(e.state.selection, 0..9);

        // A paste is a step of its own, and typing after it starts another.
        let mut e = Editor::new("a");
        e.type_text("b");
        e.edit(2..2, "pasted", EditKind::Other);
        e.type_text("c");
        assert!(e.undo());
        assert_eq!(e.text(), "abpasted");
        assert!(e.undo());
        assert_eq!(e.text(), "ab");
    }

    #[test]
    fn a_new_edit_drops_the_redo_steps() {
        let mut e = Editor::new("");
        e.type_text("one two");
        e.undo();
        e.type_text("three");
        assert!(!e.redo());
        assert_eq!(e.text(), "one three");
    }

    #[test]
    fn offset_map() {
        // "see SOL-1 now" shown as "see Fix it now": 4..9 -> 4..10.
        let map = OffsetMap {
            replaced: vec![(4..9, 4..10)],
        };
        assert_eq!(map.to_display(2), 2);
        assert_eq!(map.to_display(4), 4);
        assert_eq!(map.to_display(6), 4);
        assert_eq!(map.to_display(9), 10);
        assert_eq!(map.to_display(13), 14);
        assert_eq!(map.to_content(4), 4);
        assert_eq!(map.to_content(6), 4);
        assert_eq!(map.to_content(8), 9);
        assert_eq!(map.to_content(10), 9);
        assert_eq!(map.to_content(14), 13);
    }

    #[test]
    fn underline_splits_runs() {
        let run = |len| TextRun {
            len,
            font: gpui::font("Helvetica"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = underline(vec![run(4), run(6)], 2..7);
        let parts: Vec<_> = runs
            .iter()
            .map(|r| (r.len, r.underline.is_some()))
            .collect();
        assert_eq!(parts, [(2, false), (2, true), (3, true), (3, false)]);
    }
}
