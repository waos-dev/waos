//! Window text input bridging GPUI's `PlatformInputHandler` to `wasdk:views`'s `TextInput`.
//!
//! Pushes a window (`±CONTEXT_UNITS` UTF-16 code units) of the focused document around the
//! selection after frames when it changes, and turns incoming `TextEditingValue` updates from the
//! host OS IME into GPUI edits (`replace_and_mark_text_in_range` / `replace_text_in_range` /
//! `unmark_text`).
//!
//! For inputs without a document (such as a terminal, where `text_for_range` returns `None`),
//! maintains an internal `Scratch` buffer so CJK/dead-key IME composition still works seamlessly:
//! composing text is previewed, committed text is emitted as text, deleted committed text becomes
//! Backspace, and newlines become Enter.

use std::ops::Range;

use gpui::{Autocapitalize, Bounds, Pixels, PlatformInputHandler, UTF16Selection};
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
struct DocumentCopy {
    start: usize,
    value: TextEditingValue,
}

impl DocumentCopy {
    fn same_as(&self, other: &DocumentCopy) -> bool {
        let sel = |c: &DocumentCopy| {
            c.value
                .selection
                .as_ref()
                .map(|s| (s.base_offset, s.extent_offset))
        };
        let comp = |c: &DocumentCopy| c.value.composing.as_ref().map(|r| (r.start, r.end));
        self.start == other.start
            && self.value.text == other.value.text
            && sel(self) == sel(other)
            && comp(self) == comp(other)
    }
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
    started: bool,
    configuration: gpui::TextInputConfiguration,
    copy: Option<DocumentCopy>,
    scratch: Option<Scratch>,
    caret: Option<(f64, f64, f64, f64)>,
}

impl TextInputBridge {
    pub(crate) fn new(platform: TextInput) -> Self {
        Self {
            platform,
            started: false,
            configuration: gpui::TextInputConfiguration::default(),
            copy: None,
            scratch: None,
            caret: None,
        }
    }

    pub(crate) fn sync(
        &mut self,
        handler: Option<&mut PlatformInputHandler>,
        configuration: &gpui::TextInputConfiguration,
        scale: f32,
    ) {
        let Some(handler) = handler else {
            self.stop();
            return;
        };
        if !handler.query_accepts_text_input() {
            self.stop();
            return;
        }
        self.sync_configuration(configuration);
        if !has_document(handler) {
            self.copy = None;
            self.sync_scratch();
            self.sync_caret(handler, 0, scale);
            return;
        }
        self.scratch = None;
        let Some(copy) = copy_of(handler) else {
            return;
        };
        if !self.copy.as_ref().is_some_and(|prev| prev.same_as(&copy)) {
            self.platform.set_editing_state(&copy.value);
            self.copy = Some(copy.clone());
        }
        if let Some(caret) = copy
            .value
            .selection
            .as_ref()
            .map(|s| copy.start + s.extent_offset as usize)
        {
            self.sync_caret(handler, caret, scale);
        }
    }

    pub(crate) fn update_caret_bounds(&mut self, bounds: Bounds<Pixels>, scale: f32) {
        if !self.started {
            return;
        }
        let rect = pixel_rect_of(bounds, scale);
        let place = (rect.x, rect.y, rect.width, rect.height);
        if self.caret != Some(place) {
            self.platform.set_caret_rect(rect);
            self.caret = Some(place);
        }
    }

    fn sync_configuration(&mut self, configuration: &gpui::TextInputConfiguration) {
        if !self.started {
            self.platform
                .set_client(platform_configuration(configuration));
            self.platform.show();
            self.started = true;
        } else if &self.configuration != configuration {
            self.platform
                .update_config(platform_configuration(configuration));
        } else {
            return;
        }
        self.configuration = configuration.clone();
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

    fn sync_caret(&mut self, handler: &mut PlatformInputHandler, caret: usize, scale: f32) {
        if let Some(bounds) = handler.bounds_for_range(caret..caret) {
            self.update_caret_bounds(bounds, scale);
        }
    }

    pub(crate) fn apply(
        &mut self,
        value: TextEditingValue,
        handler: &mut PlatformInputHandler,
    ) -> Vec<Typing> {
        if let Some(scratch) = &mut self.scratch {
            return scratch.edit(value);
        }
        let Some(old) = self.copy.take() else {
            return Vec::new();
        };
        let start = old.start;
        let old_text = utf16(&old.value.text);
        let new_text = utf16(&value.text);
        let caret = old.value.selection.as_ref().map_or(old_text.len(), |s| {
            s.base_offset.min(s.extent_offset) as usize
        });
        let (prefix, old_end, new_end) = changed_span(&old_text, &new_text, caret);
        let replaced = start + prefix..start + old_end;
        let inserted = String::from_utf16_lossy(&new_text[prefix..new_end]);

        match (&old.value.composing, &value.composing) {
            (_, Some(composing)) => {
                let comp_start = (composing.start as usize).min(new_text.len());
                let comp_end = (composing.end as usize).clamp(comp_start, new_text.len());
                let marked = String::from_utf16_lossy(&new_text[comp_start..comp_end]);
                let marked_range = match &old.value.composing {
                    Some(old_comp) => {
                        start + old_comp.start as usize..start + old_comp.end as usize
                    }
                    None => start + prefix..start + old_end,
                };
                let selection = value.selection.as_ref().map(|s| {
                    let base = comp_start;
                    (s.base_offset as usize).saturating_sub(base)
                        ..(s.extent_offset as usize).saturating_sub(base)
                });
                handler.replace_and_mark_text_in_range(Some(marked_range), &marked, selection);
            }
            (Some(_), None) => {
                handler.replace_text_in_range(Some(replaced), &inserted);
                handler.unmark_text();
            }
            (None, None) if old_text != new_text => {
                handler.replace_text_in_range(Some(replaced), &inserted);
            }
            (None, None) => {}
        }
        self.copy = Some(DocumentCopy { start, value });
        Vec::new()
    }

    pub(crate) fn closed(&mut self, handler: Option<&mut PlatformInputHandler>) {
        if let Some(handler) = handler {
            handler.unmark_text();
        }
        self.started = false;
        self.copy = None;
        self.scratch = None;
        self.caret = None;
    }

    fn stop(&mut self) {
        if self.started {
            self.platform.clear_client();
            self.platform.hide();
            self.started = false;
            self.copy = None;
            self.scratch = None;
            self.caret = None;
        }
    }
}

fn platform_configuration(configuration: &gpui::TextInputConfiguration) -> TextInputConfiguration {
    let input_action = platform_action(configuration.input_action);
    let input_type = match input_action {
        PlatformAction::Newline => TextInputType::Multiline,
        _ => TextInputType::Text,
    };
    TextInputConfiguration {
        input_type,
        input_action,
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
            PlatformAction::Newline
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

fn changed_span(old: &[u16], new: &[u16], caret: usize) -> (usize, usize, usize) {
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(a, b)| a == b)
        .count()
        .min(caret);
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (prefix, old.len() - suffix, new.len() - suffix)
}
