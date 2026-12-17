//! Window text input bridging GPUI's `PlatformInputHandler` to `wasdk:views`'s `TextInput`.
//!
//! Pushes a window (`±CONTEXT_UNITS` UTF-16 code units) of the focused document around the
//! selection after frames when it changes, and turns incoming `TextEditingValue` updates from the
//! host OS IME into GPUI edits (`replace_and_mark_text_in_range` / `replace_text_in_range` /
//! `unmark_text`). A `Some` replacement range goes only to a handler with no marked text
//! ([`input_handler_calls`]).
//!
//! For inputs without a document (such as a terminal, where `text_for_range` returns `None`),
//! maintains an internal `Scratch` buffer so CJK/dead-key IME composition still works seamlessly:
//! composing text is previewed, committed text is emitted as text, deleted committed text becomes
//! Backspace, and newlines become Enter.

use std::ops::Range;

use gpui::{
    Autocapitalize, Bounds, FocusId, Pixels, PlatformInputHandler, TextInputStateChange,
    UTF16Selection,
};
use wasdk::views::{
    PixelRect, TextAffinity, TextCapitalization, TextEditingValue, TextInput,
    TextInputAction as PlatformAction, TextInputConfiguration, TextInputType, TextRange,
    TextSelection,
};

const CONTEXT_UNITS: usize = 1000;
const SCRATCH_UNITS: usize = 256;

const BACKSPACE: &str = "backspace";
pub(crate) const ENTER: &str = "enter";

#[derive(Clone)]
pub(crate) struct DocumentCopy {
    start: usize,
    value: TextEditingValue,
}

impl DocumentCopy {
    fn same_as(&self, other: &DocumentCopy) -> bool {
        self.start == other.start && same_value(&self.value, &other.value)
    }
}

/// Snapshot of the focused `PlatformInputHandler`, gathered before borrowing [`TextInputBridge`]
/// so bridge mutations never re-enter GPUI while borrowed.
pub(crate) enum SyncSnapshot {
    Inactive,
    Scratch {
        field: Option<FocusId>,
        caret: Option<Bounds<Pixels>>,
    },
    Document {
        field: Option<FocusId>,
        copy: Option<DocumentCopy>,
        caret: Option<Bounds<Pixels>>,
    },
}

pub(crate) fn snapshot_input_handler(handler: Option<&mut PlatformInputHandler>) -> SyncSnapshot {
    let Some(handler) = handler else {
        return SyncSnapshot::Inactive;
    };
    if !handler.query_accepts_text_input() {
        return SyncSnapshot::Inactive;
    }
    let field = handler.focus_id();
    if !has_document(handler) {
        let caret = handler.bounds_for_range(0..0);
        return SyncSnapshot::Scratch { field, caret };
    }
    let copy = copy_of(handler);
    let caret = copy.as_ref().and_then(|copy| {
        let offset = copy
            .value
            .selection
            .as_ref()
            .map(|s| copy.start + s.extent_offset as usize)?;
        handler.bounds_for_range(offset..offset)
    });
    SyncSnapshot::Document { field, copy, caret }
}

/// Pure state machine separating logical input focus from soft-keyboard session visibility.
///
/// Generic over field identity `F` (always [`FocusId`] in production) so transitions can be unit
/// tested directly without constructing a GPUI window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyboardSession<F = FocusId> {
    focused_field: Option<F>,
    keyboard_desired: bool,
    connected: bool,
}

impl<F> Default for KeyboardSession<F> {
    fn default() -> Self {
        Self {
            focused_field: None,
            keyboard_desired: false,
            connected: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionTransition {
    None,
    Connect,
    KeepConnected,
    Disconnect,
}

impl<F: Copy + Eq> KeyboardSession<F> {
    /// Reconciles the current focused field and desired visibility into a platform transition.
    /// Returns `(field_changed, transition)`.
    fn sync_field(&mut self, field: Option<F>) -> (bool, SessionTransition) {
        let Some(field) = field else {
            let changed = self.focused_field.take().is_some();
            self.keyboard_desired = false;
            let transition = if std::mem::replace(&mut self.connected, false) {
                SessionTransition::Disconnect
            } else {
                SessionTransition::None
            };
            return (changed, transition);
        };

        let field_changed = self.focused_field != Some(field);
        if field_changed {
            self.focused_field = Some(field);
            self.keyboard_desired = true;
        }

        let transition = if self.keyboard_desired {
            if self.connected {
                SessionTransition::KeepConnected
            } else {
                self.connected = true;
                SessionTransition::Connect
            }
        } else if std::mem::replace(&mut self.connected, false) {
            SessionTransition::Disconnect
        } else {
            SessionTransition::None
        };
        (field_changed, transition)
    }

    fn request_show(&mut self) {
        self.keyboard_desired = true;
    }

    /// Requests hiding the soft keyboard while keeping `focused_field` intact so repaints do not
    /// re-open it. Returns `true` if an active platform connection should be disconnected.
    fn request_hide(&mut self) -> bool {
        self.keyboard_desired = false;
        std::mem::replace(&mut self.connected, false)
    }

    fn on_focus_gained(&mut self) {
        self.keyboard_desired = true;
    }

    /// Clears logical focus and keyboard desire. Returns `true` if an active platform connection
    /// should be disconnected.
    fn on_focus_lost(&mut self) -> bool {
        self.focused_field = None;
        self.keyboard_desired = false;
        std::mem::replace(&mut self.connected, false)
    }

    /// Records platform/user dismissal (`TextInputClosed`) while keeping `focused_field` intact.
    fn on_platform_closed(&mut self) {
        self.connected = false;
        self.keyboard_desired = false;
    }

    fn is_connected(&self) -> bool {
        self.connected
    }
}

/// Output of applying an incoming host `TextEditingValue` update.
pub(crate) enum AppliedEdit {
    Calls(Vec<InputHandlerCall>),
    Typing(Vec<Typing>),
}

/// Ordered edit steps produced from a `Scratch` buffer update (inputs without a document).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Typing {
    Text(String),
    Preview(String),
    EndPreview,
    Key(&'static str),
}

struct Scratch {
    value: TextEditingValue,
    taken: usize,
}

impl Scratch {
    fn empty() -> Self {
        Self {
            value: TextEditingValue {
                text: String::new(),
                selection: Some(caret_at(0)),
                composing: None,
            },
            taken: 0,
        }
    }

    fn owes_emptying(&self) -> bool {
        self.taken > SCRATCH_UNITS && composing_of(&self.value).is_none()
    }

    fn edit(&mut self, value: TextEditingValue) -> Vec<Typing> {
        let old = utf16(&self.value.text);
        let new = utf16(&value.text);
        let composing = composing_of(&value);
        let finished = composing.as_ref().map_or(new.len(), |r| r.start);
        let taken = self.taken.min(old.len());
        let kept = old[..taken]
            .iter()
            .zip(&new[..finished])
            .take_while(|(a, b)| a == b)
            .count();

        let mut typing = Vec::new();
        let deleted = String::from_utf16_lossy(&old[kept..taken]).chars().count();
        typing.extend(std::iter::repeat_n(Typing::Key(BACKSPACE), deleted));

        let typed = String::from_utf16_lossy(&new[kept..finished]);
        for (line, text) in typed.split('\n').enumerate() {
            if line > 0 {
                typing.push(Typing::Key(ENTER));
            }
            if !text.is_empty() {
                typing.push(Typing::Text(text.to_owned()));
            }
        }
        match composing {
            Some(range) => typing.push(Typing::Preview(String::from_utf16_lossy(&new[range]))),
            None if composing_of(&self.value).is_some() => typing.push(Typing::EndPreview),
            None => {}
        }
        self.value = value;
        self.taken = finished;
        typing
    }
}

pub(crate) struct TextInputBridge {
    platform: TextInput,
    session: KeyboardSession,
    configuration: gpui::TextInputConfiguration,
    copy: Option<DocumentCopy>,
    scratch: Option<Scratch>,
    caret: Option<(f64, f64, f64, f64)>,
}

impl TextInputBridge {
    pub(crate) fn new(platform: TextInput) -> Self {
        Self {
            platform,
            session: KeyboardSession::default(),
            configuration: gpui::TextInputConfiguration::default(),
            copy: None,
            scratch: None,
            caret: None,
        }
    }

    /// Handles GPUI lifecycle notifications. Returns `true` when a frame should be scheduled to
    /// reconcile the platform keyboard state.
    pub(crate) fn state_changed(&mut self, change: TextInputStateChange) -> bool {
        match change {
            TextInputStateChange::FocusGained => {
                self.session.on_focus_gained();
                true
            }
            TextInputStateChange::FocusLost => {
                if self.session.on_focus_lost() {
                    self.send_disconnect();
                }
                self.clear_cached_state();
                false
            }
            TextInputStateChange::SelectionChanged | TextInputStateChange::ContentChanged => false,
        }
    }

    pub(crate) fn show_keyboard(&mut self) {
        self.session.request_show();
    }

    pub(crate) fn hide_keyboard(&mut self) {
        if self.session.request_hide() {
            self.send_disconnect();
        }
        self.clear_cached_state();
    }

    pub(crate) fn sync(
        &mut self,
        snapshot: SyncSnapshot,
        configuration: &gpui::TextInputConfiguration,
        scale: f32,
    ) {
        match snapshot {
            SyncSnapshot::Inactive => {
                let (_, transition) = self.session.sync_field(None);
                if transition == SessionTransition::Disconnect {
                    self.send_disconnect();
                }
                self.clear_cached_state();
            }
            SyncSnapshot::Scratch { field, caret } => {
                if !self.reconcile_session(field, configuration) {
                    return;
                }
                self.copy = None;
                self.sync_scratch();
                if let Some(bounds) = caret {
                    self.update_caret_bounds(bounds, scale);
                }
            }
            SyncSnapshot::Document { field, copy, caret } => {
                if !self.reconcile_session(field, configuration) {
                    return;
                }
                self.scratch = None;
                let Some(copy) = copy else {
                    return;
                };
                if !self.copy.as_ref().is_some_and(|prev| prev.same_as(&copy)) {
                    self.platform.set_editing_state(&copy.value);
                    self.copy = Some(copy);
                }
                if let Some(bounds) = caret {
                    self.update_caret_bounds(bounds, scale);
                }
            }
        }
    }

    pub(crate) fn update_caret_bounds(&mut self, bounds: Bounds<Pixels>, scale: f32) {
        if !self.session.is_connected() {
            return;
        }
        let rect = pixel_rect_of(bounds, scale);
        let place = (rect.x, rect.y, rect.width, rect.height);
        if self.caret != Some(place) {
            self.platform.set_caret_rect(rect);
            self.caret = Some(place);
        }
    }

    fn reconcile_session(
        &mut self,
        field: Option<FocusId>,
        configuration: &gpui::TextInputConfiguration,
    ) -> bool {
        let (field_changed, transition) = self.session.sync_field(field);
        if field_changed {
            self.clear_cached_state();
        }
        match transition {
            SessionTransition::None => false,
            SessionTransition::Disconnect => {
                self.send_disconnect();
                self.clear_cached_state();
                false
            }
            SessionTransition::Connect => {
                self.platform
                    .set_client(platform_configuration(configuration));
                self.platform.show();
                self.configuration = configuration.clone();
                true
            }
            SessionTransition::KeepConnected => {
                if &self.configuration != configuration {
                    self.platform
                        .update_config(platform_configuration(configuration));
                    self.configuration = configuration.clone();
                }
                true
            }
        }
    }

    fn sync_scratch(&mut self) {
        if self
            .scratch
            .as_ref()
            .is_some_and(|scratch| !scratch.owes_emptying())
        {
            return;
        }
        let scratch = Scratch::empty();
        self.platform.set_editing_state(&scratch.value);
        self.scratch = Some(scratch);
    }

    pub(crate) fn apply(
        &mut self,
        value: TextEditingValue,
        marked_text_range: Option<Range<usize>>,
    ) -> AppliedEdit {
        if let Some(scratch) = &mut self.scratch {
            return AppliedEdit::Typing(scratch.edit(value));
        }
        let Some(old) = self.copy.take() else {
            return AppliedEdit::Typing(Vec::new());
        };
        let calls = input_handler_calls(&old, marked_text_range, &value);
        self.copy = Some(DocumentCopy {
            start: old.start,
            value,
        });
        AppliedEdit::Calls(calls)
    }

    pub(crate) fn closed(&mut self) {
        self.session.on_platform_closed();
        self.clear_cached_state();
    }

    fn send_disconnect(&self) {
        self.platform.clear_client();
        self.platform.hide();
    }

    fn clear_cached_state(&mut self) {
        self.copy = None;
        self.scratch = None;
        self.caret = None;
    }
}

fn platform_configuration(configuration: &gpui::TextInputConfiguration) -> TextInputConfiguration {
    // Keep multiline text semantics while never requesting `PlatformAction::Newline`: under the
    // `wasdk:views` Return contract, only `Multiline + Newline` mutates the native buffer, whereas
    // `Multiline + Unspecified` (and explicit hints like `Send`/`Done`/`Search`) delivers Return
    // solely as `TextInputAction` so GPUI's keymap decides between submit, confirm, and newline.
    TextInputConfiguration {
        input_type: TextInputType::Multiline,
        input_action: platform_action(configuration.input_action),
        obscure_text: false,
        autocorrect: configuration.autocorrect,
        enable_suggestions: configuration.suggestions,
        text_capitalization: match configuration.autocapitalize {
            Autocapitalize::None => TextCapitalization::None,
            Autocapitalize::Words => TextCapitalization::Words,
            Autocapitalize::Sentences => TextCapitalization::Sentences,
            Autocapitalize::Characters => TextCapitalization::Characters,
        },
        read_only: false,
    }
}

fn platform_action(action: gpui::TextInputAction) -> PlatformAction {
    match action {
        gpui::TextInputAction::Unspecified | gpui::TextInputAction::Enter => {
            PlatformAction::Unspecified
        }
        gpui::TextInputAction::Done => PlatformAction::Done,
        gpui::TextInputAction::Go => PlatformAction::Go,
        gpui::TextInputAction::Next => PlatformAction::Next,
        gpui::TextInputAction::Previous => PlatformAction::Previous,
        gpui::TextInputAction::Search => PlatformAction::Search,
        gpui::TextInputAction::Send => PlatformAction::Send,
    }
}

fn copy_of(handler: &mut PlatformInputHandler) -> Option<DocumentCopy> {
    let UTF16Selection { range, reversed } = handler.selected_text_range(false)?;
    let marked = handler.marked_text_range();
    let wanted = range.start.saturating_sub(CONTEXT_UNITS)..range.end + CONTEXT_UNITS;
    let mut adjusted = None;
    let text = handler.text_for_range(wanted.clone(), &mut adjusted)?;
    let start = adjusted.unwrap_or(wanted).start;
    let local = |offset: usize| offset.saturating_sub(start) as u32;
    let (base, extent) = if reversed {
        (range.end, range.start)
    } else {
        (range.start, range.end)
    };
    Some(DocumentCopy {
        start,
        value: TextEditingValue {
            text,
            selection: Some(TextSelection {
                base_offset: local(base),
                extent_offset: local(extent),
                affinity: TextAffinity::Downstream,
                is_directional: false,
            }),
            composing: marked.map(|m: Range<usize>| TextRange {
                start: local(m.start),
                end: local(m.end),
            }),
        },
    })
}

fn has_document(handler: &mut PlatformInputHandler) -> bool {
    handler.text_for_range(0..0, &mut None).is_some()
}

fn composing_of(value: &TextEditingValue) -> Option<Range<usize>> {
    let length = value.text.encode_utf16().count();
    let range = value.composing.as_ref()?;
    let (start, end) = (range.start as usize, range.end as usize);
    (start < end && end <= length).then_some(start..end)
}

fn caret_at(offset: u32) -> TextSelection {
    TextSelection {
        base_offset: offset,
        extent_offset: offset,
        affinity: TextAffinity::Downstream,
        is_directional: false,
    }
}

fn pixel_rect_of(bounds: Bounds<Pixels>, scale: f32) -> PixelRect {
    PixelRect {
        x: f64::from(f32::from(bounds.origin.x) * scale),
        y: f64::from(f32::from(bounds.origin.y) * scale),
        width: f64::from(f32::from(bounds.size.width).max(1.0) * scale),
        height: f64::from(f32::from(bounds.size.height) * scale),
    }
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A replacement in a `DocumentCopy`, in UTF-16 code units from the copy's start: `start..old_end`
/// of the copy's text became `start..new_end` of the incoming text; the text around it is the same
/// in both.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ChangedSpan {
    start: usize,
    old_end: usize,
    new_end: usize,
}

impl ChangedSpan {
    /// The span between the common prefix and the common suffix of `old` and `new`, its start at
    /// most `caret`, so that a repeated character counts as typed at the caret.
    fn between(old: &[u16], new: &[u16], caret: usize) -> Self {
        let start = old
            .iter()
            .zip(new)
            .take_while(|(a, b)| a == b)
            .count()
            .min(caret);
        let suffix = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        Self {
            start,
            old_end: old.len() - suffix,
            new_end: new.len() - suffix,
        }
    }

    /// Widens the span over `range` of the old text.
    fn cover_old(&mut self, range: &Range<usize>) {
        let growth = range.end.saturating_sub(self.old_end);
        self.start = self.start.min(range.start);
        self.old_end += growth;
        self.new_end += growth;
    }

    /// Widens the span over `range` of the new text.
    fn cover_new(&mut self, range: &Range<usize>) {
        let growth = range.end.saturating_sub(self.new_end);
        self.start = self.start.min(range.start);
        self.old_end += growth;
        self.new_end += growth;
    }

    fn is_empty(&self) -> bool {
        self.start == self.old_end && self.start == self.new_end
    }

    fn new_range(&self) -> Range<usize> {
        self.start..self.new_end
    }
}

/// One `PlatformInputHandler` call, its ranges in UTF-16 document offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InputHandlerCall {
    ReplaceTextInRange {
        range: Option<Range<usize>>,
        text: String,
    },
    ReplaceAndMarkTextInRange {
        range: Option<Range<usize>>,
        text: String,
        selected_range: Option<Range<usize>>,
    },
    UnmarkText,
}

impl InputHandlerCall {
    pub(crate) fn perform(self, handler: &mut PlatformInputHandler) {
        match self {
            InputHandlerCall::ReplaceTextInRange { range, text } => {
                handler.replace_text_in_range(range, &text)
            }
            InputHandlerCall::ReplaceAndMarkTextInRange {
                range,
                text,
                selected_range,
            } => handler.replace_and_mark_text_in_range(range, &text, selected_range),
            InputHandlerCall::UnmarkText => handler.unmark_text(),
        }
    }
}

/// The `PlatformInputHandler` calls that take a handler holding `old`, with `marked_text_range`
/// marked, to `new`.
///
/// A `Some` replacement range goes only to a handler with no marked text. While text is marked,
/// GPUI's handlers read a `Some` range differently (Zed's `Editor` relative to the marked text,
/// GPUI's `examples/input.rs` as document offsets), and agree only on `None`: the marked text. So an
/// update of the marked text replaces it with a `None` range, as AppKit's
/// `setMarkedText:selectedRange:replacementRange:` passes `NSNotFound` during composition, and the
/// replaced span always covers the marked text, which a handler replaces as a whole.
fn input_handler_calls(
    old: &DocumentCopy,
    marked_text_range: Option<Range<usize>>,
    new: &TextEditingValue,
) -> Vec<InputHandlerCall> {
    if same_value(&old.value, new) {
        return Vec::new();
    }
    let old_text = utf16(&old.value.text);
    let new_text = utf16(&new.text);
    let composing = composing_of(new);
    let span = replaced_span(old, &old_text, &new_text, &marked_text_range, &composing);
    if span.is_empty() {
        return marked_text_range
            .map(|_| InputHandlerCall::UnmarkText)
            .into_iter()
            .collect();
    }
    let replaced = old.start + span.start..old.start + span.old_end;
    let mut calls = Vec::new();
    let range = match marked_text_range {
        Some(marked) if marked == replaced => None,
        Some(_) => {
            calls.push(InputHandlerCall::UnmarkText);
            Some(replaced)
        }
        None => Some(replaced),
    };
    let inserted = String::from_utf16_lossy(&new_text[span.new_range()]);
    match composing {
        Some(composing) if composing == span.new_range() => {
            calls.push(InputHandlerCall::ReplaceAndMarkTextInRange {
                range,
                text: inserted,
                selected_range: selected_range_in(new, &composing),
            });
        }
        Some(composing) => {
            calls.push(InputHandlerCall::ReplaceTextInRange {
                range,
                text: inserted,
            });
            calls.push(InputHandlerCall::ReplaceAndMarkTextInRange {
                range: Some(old.start + composing.start..old.start + composing.end),
                text: String::from_utf16_lossy(&new_text[composing.clone()]),
                selected_range: selected_range_in(new, &composing),
            });
        }
        None => calls.push(InputHandlerCall::ReplaceTextInRange {
            range,
            text: inserted,
        }),
    }
    calls
}

/// The span `new` replaces in `old`, widened over the handler's marked text and over the new
/// `TextEditingValue::composing`, in UTF-16 code units from `old.start`.
fn replaced_span(
    old: &DocumentCopy,
    old_text: &[u16],
    new_text: &[u16],
    marked_text_range: &Option<Range<usize>>,
    composing: &Option<Range<usize>>,
) -> ChangedSpan {
    let caret = old.value.selection.as_ref().map_or(old_text.len(), |s| {
        s.base_offset.min(s.extent_offset) as usize
    });
    let mut span = ChangedSpan::between(old_text, new_text, caret);
    let marked = marked_text_range
        .as_ref()
        .and_then(|marked| local_range(marked, old.start, old_text.len()));
    if let Some(marked) = &marked {
        span.cover_old(marked);
    }
    if let Some(composing) = composing {
        span.cover_new(composing);
    }
    span
}

/// `range` of the document in UTF-16 code units from `start`, if it lies in the `length` units
/// from there.
fn local_range(range: &Range<usize>, start: usize, length: usize) -> Option<Range<usize>> {
    let local = range.start.checked_sub(start)?..range.end.checked_sub(start)?;
    (local.end <= length).then_some(local)
}

/// `value`'s selection relative to the start of `composing`, as
/// `replace_and_mark_text_in_range` takes its `new_selected_range`; `None` for a selection outside
/// the composing text.
fn selected_range_in(value: &TextEditingValue, composing: &Range<usize>) -> Option<Range<usize>> {
    let selection = value.selection.as_ref()?;
    let base = selection.base_offset as usize;
    let extent = selection.extent_offset as usize;
    let (start, end) = (base.min(extent), base.max(extent));
    (composing.start <= start && end <= composing.end)
        .then(|| start - composing.start..end - composing.start)
}

fn same_value(a: &TextEditingValue, b: &TextEditingValue) -> bool {
    let selection = |v: &TextEditingValue| {
        v.selection
            .as_ref()
            .map(|s| (s.base_offset, s.extent_offset))
    };
    let composing = |v: &TextEditingValue| v.composing.as_ref().map(|r| (r.start, r.end));
    a.text == b.text && selection(a) == selection(b) && composing(a) == composing(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document behind a `PlatformInputHandler`, as `NSTextInputClient` defines one: a `None`
    /// replacement range is the marked text, else the selection.
    struct Document {
        text: Vec<u16>,
        selection: Range<usize>,
        marked_text_range: Option<Range<usize>>,
        copy_start: usize,
    }

    impl Document {
        fn with_caret_at_end(text: &str) -> Self {
            Self::with_copy_start(text, 0)
        }

        /// A document whose `DocumentCopy` starts `copy_start` UTF-16 code units into it.
        fn with_copy_start(text: &str, copy_start: usize) -> Self {
            let text = utf16(text);
            let end = text.len();
            Self {
                text,
                selection: end..end,
                marked_text_range: None,
                copy_start,
            }
        }

        fn text(&self) -> String {
            String::from_utf16_lossy(&self.text)
        }

        fn copy(&self) -> DocumentCopy {
            let local = |offset: usize| (offset - self.copy_start) as u32;
            DocumentCopy {
                start: self.copy_start,
                value: TextEditingValue {
                    text: String::from_utf16_lossy(&self.text[self.copy_start..]),
                    selection: Some(TextSelection {
                        base_offset: local(self.selection.start),
                        extent_offset: local(self.selection.end),
                        affinity: TextAffinity::Downstream,
                        is_directional: false,
                    }),
                    composing: self.marked_text_range.as_ref().map(|m| TextRange {
                        start: local(m.start),
                        end: local(m.end),
                    }),
                },
            }
        }

        fn receive(&mut self, value: TextEditingValue) {
            for call in input_handler_calls(&self.copy(), self.marked_text_range.clone(), &value) {
                self.perform(call);
            }
        }

        fn perform(&mut self, call: InputHandlerCall) {
            match call {
                InputHandlerCall::ReplaceTextInRange { range, text } => {
                    let inserted = self.replace(range, &text);
                    self.selection = inserted.end..inserted.end;
                    self.marked_text_range = None;
                }
                InputHandlerCall::ReplaceAndMarkTextInRange {
                    range,
                    text,
                    selected_range,
                } => {
                    let inserted = self.replace(range, &text);
                    self.selection = selected_range.map_or(inserted.end..inserted.end, |s| {
                        inserted.start + s.start..inserted.start + s.end
                    });
                    self.marked_text_range = (!text.is_empty()).then_some(inserted);
                }
                InputHandlerCall::UnmarkText => self.marked_text_range = None,
            }
        }

        fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
            assert!(
                range.is_none() || self.marked_text_range.is_none(),
                "a `Some` replacement range {range:?} reached a handler with marked text"
            );
            let replaced = range
                .or(self.marked_text_range.clone())
                .unwrap_or(self.selection.clone());
            let text = utf16(text);
            let inserted = replaced.start..replaced.start + text.len();
            self.text.splice(replaced, text);
            inserted
        }
    }

    /// The value an IME composing `composing` after `committed` sends, its caret at the end.
    fn composing_after(committed: &str, composing: &str) -> TextEditingValue {
        let start = committed.encode_utf16().count() as u32;
        let end = start + composing.encode_utf16().count() as u32;
        TextEditingValue {
            text: format!("{committed}{composing}"),
            selection: Some(caret_at(end)),
            composing: Some(TextRange { start, end }),
        }
    }

    /// The value an IME sends once `text` holds no composing text, its caret at the end.
    fn committed(text: &str) -> TextEditingValue {
        TextEditingValue {
            text: text.to_owned(),
            selection: Some(caret_at(text.encode_utf16().count() as u32)),
            composing: None,
        }
    }

    fn document_composing(committed: &str, composing: &str) -> Document {
        let mut document = Document::with_caret_at_end(committed);
        document.receive(composing_after(committed, composing));
        document
    }

    #[test]
    fn pinyin_composition_after_committed_cjk_holds_only_the_marked_text() {
        let mut document = Document::with_caret_at_end("萨达");
        for pinyin in ["a", "as", "as d", "as da", "as da s"] {
            document.receive(composing_after("萨达", pinyin));
        }
        assert_eq!(document.text(), "萨达as da s");
        assert_eq!(document.marked_text_range, Some(2..9));
    }

    #[test]
    fn an_update_of_the_marked_text_replaces_it_with_a_none_range() {
        let document = document_composing("萨达", "a");
        let calls = input_handler_calls(
            &document.copy(),
            document.marked_text_range.clone(),
            &composing_after("萨达", "as"),
        );
        assert_eq!(
            calls,
            [InputHandlerCall::ReplaceAndMarkTextInRange {
                range: None,
                text: "as".to_owned(),
                selected_range: Some(2..2),
            }]
        );
    }

    #[test]
    fn a_composition_starts_at_the_caret_in_document_offsets() {
        let document = Document::with_caret_at_end("萨达");
        let calls = input_handler_calls(&document.copy(), None, &composing_after("萨达", "a"));
        assert_eq!(
            calls,
            [InputHandlerCall::ReplaceAndMarkTextInRange {
                range: Some(2..2),
                text: "a".to_owned(),
                selected_range: Some(1..1),
            }]
        );
    }

    #[test]
    fn choosing_a_candidate_replaces_the_marked_text() {
        let mut document = document_composing("萨达", "as da");
        document.receive(committed("萨达萨达"));
        assert_eq!(document.text(), "萨达萨达");
        assert_eq!(document.marked_text_range, None);
        assert_eq!(document.selection, 4..4);
    }

    #[test]
    fn committing_the_composing_text_unchanged_keeps_it() {
        let mut document = document_composing("萨达", "ni");
        document.receive(committed("萨达ni"));
        assert_eq!(document.text(), "萨达ni");
        assert_eq!(document.marked_text_range, None);
    }

    #[test]
    fn backspace_during_composition_shortens_the_marked_text() {
        let mut document = document_composing("萨达", "as da");
        document.receive(composing_after("萨达", "as d"));
        assert_eq!(document.text(), "萨达as d");
        assert_eq!(document.marked_text_range, Some(2..6));
    }

    #[test]
    fn cancelling_the_composition_removes_the_marked_text() {
        let mut document = document_composing("萨达", "as da");
        document.receive(committed("萨达"));
        assert_eq!(document.text(), "萨达");
        assert_eq!(document.marked_text_range, None);
    }

    #[test]
    fn the_value_the_handler_already_holds_takes_no_call() {
        let document = document_composing("萨达", "as");
        let copy = document.copy();
        let calls = input_handler_calls(&copy, document.marked_text_range.clone(), &copy.value);
        assert_eq!(calls, []);
    }

    #[test]
    fn a_change_beside_the_marked_text_unmarks_it_before_a_some_range() {
        let mut document = document_composing("萨达", "as");
        let calls = input_handler_calls(
            &document.copy(),
            document.marked_text_range.clone(),
            &composing_after("萨", "as"),
        );
        assert_eq!(calls[0], InputHandlerCall::UnmarkText);
        for call in calls {
            document.perform(call);
        }
        assert_eq!(document.text(), "萨as");
        assert_eq!(document.marked_text_range, Some(1..3));
    }

    #[test]
    fn a_copy_of_a_window_of_the_document_edits_at_document_offsets() {
        let earlier = "x".repeat(CONTEXT_UNITS);
        let mut document = Document::with_copy_start(&format!("{earlier}萨达"), 200);
        let window = &earlier[200..];
        for pinyin in ["a", "as", "as d"] {
            document.receive(composing_after(&format!("{window}萨达"), pinyin));
        }
        document.receive(committed(&format!("{window}萨达撒的")));
        assert_eq!(document.text(), format!("{earlier}萨达撒的"));
        assert_eq!(document.marked_text_range, None);
    }

    #[test]
    fn platform_configuration_keeps_multiline_without_newline_action() {
        let default = platform_configuration(&gpui::TextInputConfiguration::default());
        assert!(matches!(default.input_type, TextInputType::Multiline));
        assert!(matches!(default.input_action, PlatformAction::Unspecified));

        let enter = platform_configuration(&gpui::TextInputConfiguration {
            input_action: gpui::TextInputAction::Enter,
            ..Default::default()
        });
        assert!(matches!(enter.input_type, TextInputType::Multiline));
        assert!(matches!(enter.input_action, PlatformAction::Unspecified));

        let send = platform_configuration(&gpui::TextInputConfiguration {
            input_action: gpui::TextInputAction::Send,
            ..Default::default()
        });
        assert!(matches!(send.input_type, TextInputType::Multiline));
        assert!(matches!(send.input_action, PlatformAction::Send));
    }

    #[test]
    fn keyboard_session_preserves_dismissal_across_repaints_and_reopens_on_field_switch_or_show() {
        let mut session = KeyboardSession::<u32>::default();

        // Focusing field 1 connects and shows the keyboard.
        assert_eq!(
            session.sync_field(Some(1)),
            (true, SessionTransition::Connect)
        );
        assert!(session.is_connected());

        // Subsequent repaint on field 1 stays connected with no field change.
        assert_eq!(
            session.sync_field(Some(1)),
            (false, SessionTransition::KeepConnected)
        );

        // User dismisses soft keyboard (`TextInputClosed`): disconnects and clears desire,
        // keeping `focused_field = Some(1)`.
        session.on_platform_closed();
        assert!(!session.is_connected());

        // Repaint on the same field must NOT re-open the dismissed keyboard.
        assert_eq!(
            session.sync_field(Some(1)),
            (false, SessionTransition::None)
        );
        assert!(!session.is_connected());

        // Explicit `show_soft_keyboard()` reconnects on the next sync.
        session.request_show();
        assert_eq!(
            session.sync_field(Some(1)),
            (false, SessionTransition::Connect)
        );
        assert!(session.is_connected());

        // App-requested `hide_soft_keyboard()` disconnects and stays hidden across repaints.
        assert!(session.request_hide());
        assert!(!session.is_connected());
        assert_eq!(
            session.sync_field(Some(1)),
            (false, SessionTransition::None)
        );

        // Switching directly to a different field (1 -> 2) re-enables and connects the keyboard.
        assert_eq!(
            session.sync_field(Some(2)),
            (true, SessionTransition::Connect)
        );
        assert!(session.is_connected());

        // Losing focus disconnects and resets `focused_field` so re-focusing field 2 opens again.
        assert!(session.on_focus_lost());
        assert!(!session.is_connected());
        assert_eq!(
            session.sync_field(Some(2)),
            (true, SessionTransition::Connect)
        );
    }
}
