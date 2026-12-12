//! `waft_embedder::TextInputHost` over `wasdk::views::TextInput`, plus direct-key typing state.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use waft_embedder::{
    KeyData, Matrix4, Offset, Rect, SelectionRect, Size, TextAffinity, TextCapitalization,
    TextEditingValue, TextInputAction, TextInputConfiguration, TextInputHost, TextInputType,
    TextRange, TextSelection, ViewMetrics, transform3,
};
use wasdk::views;

use crate::typing::{ActiveTextInput, TextInputKeyEffect, inserted};

#[derive(Default)]
pub(crate) struct TypedKey {
    pub(crate) edited: Option<TextEditingValue>,
    pub(crate) action: Option<TextInputAction>,
}

pub(crate) struct WasdkTextInput {
    input: views::TextInput,
    metrics: Rc<Cell<ViewMetrics>>,
    active: Cell<Option<ActiveTextInput>>,
    latest_value: RefCell<TextEditingValue>,
    transform: Cell<Matrix4>,
}

impl WasdkTextInput {
    pub(crate) fn new(input: views::TextInput, metrics: Rc<Cell<ViewMetrics>>) -> Self {
        Self {
            input,
            metrics,
            active: Cell::new(None),
            latest_value: RefCell::new(TextEditingValue::EMPTY),
            transform: Cell::new(Matrix4::IDENTITY),
        }
    }

    /// Applies an unhandled keyboard press into the active text input and notifies the host.
    pub(crate) fn type_key(&self, key: &KeyData, chord_held: bool) -> TypedKey {
        let Some(active) = self.active.get() else {
            return TypedKey::default();
        };
        match active.key_effect(key, chord_held) {
            TextInputKeyEffect::None => TypedKey::default(),
            TextInputKeyEffect::Insert(text) => TypedKey {
                edited: Some(self.insert(&text)),
                action: None,
            },
            TextInputKeyEffect::Enter { insert, action } => TypedKey {
                edited: insert.map(|text| self.insert(&text)),
                action: Some(action),
            },
        }
    }

    /// Records an IME edit from the host so subsequent direct typing builds on top of it.
    pub(crate) fn platform_edited(&self, value: &TextEditingValue) {
        *self.latest_value.borrow_mut() = value.clone();
    }

    pub(crate) fn platform_ended_editing(&self) {
        self.active.set(None);
    }

    fn insert(&self, text: &str) -> TextEditingValue {
        let value = inserted(&self.latest_value.borrow(), text);
        self.set_editing_state(&value);
        value
    }

    fn rect_to_physical(&self, rect: Rect) -> views::PixelRect {
        let dpr = self.metrics.get().device_pixel_ratio.max(1.0);
        let transform = self.transform.get();
        let corner = |x, y| transform3(transform, Offset::new(x, y));
        let bounds =
            Rect::from_points(corner(rect.left, rect.top), corner(rect.right, rect.bottom))
                .expand_to_include(Rect::from_points(
                    corner(rect.right, rect.top),
                    corner(rect.left, rect.bottom),
                ));
        views::PixelRect {
            x: bounds.left * dpr,
            y: bounds.top * dpr,
            width: bounds.width().max(0.0) * dpr,
            height: bounds.height().max(0.0) * dpr,
        }
    }
}

impl TextInputHost for WasdkTextInput {
    fn set_client(&self, configuration: &TextInputConfiguration) {
        self.active.set(Some(ActiveTextInput::new(configuration)));
        self.input.set_client(to_wit_config(configuration));
    }

    fn show(&self) {
        self.input.show();
    }

    fn update_config(&self, configuration: &TextInputConfiguration) {
        self.active.set(Some(ActiveTextInput::new(configuration)));
        self.input.update_config(to_wit_config(configuration));
    }

    fn clear_client(&self) {
        self.active.set(None);
        self.input.clear_client();
    }

    fn hide(&self) {
        self.input.hide();
    }

    fn set_editing_state(&self, value: &TextEditingValue) {
        *self.latest_value.borrow_mut() = value.clone();
        self.input.set_editing_state(&to_wit_editing_value(value));
    }

    fn set_composing_rect(&self, rect: Rect) {
        self.input.set_composing_rect(self.rect_to_physical(rect));
    }

    fn set_caret_rect(&self, rect: Rect) {
        self.input.set_caret_rect(self.rect_to_physical(rect));
    }

    fn set_client_geometry(&self, _size: Size, transform: &Matrix4) {
        self.transform.set(*transform);
    }

    fn set_selection_rects(&self, _selection_rects: &[SelectionRect]) {}
}

fn to_wit_config(cfg: &TextInputConfiguration) -> views::TextInputConfiguration {
    let input_type = match cfg.input_type.index {
        i if i == TextInputType::MULTILINE.index => views::TextInputType::Multiline,
        i if i == TextInputType::NUMBER.index => {
            views::TextInputType::Number(views::NumberFormat {
                signed: cfg.input_type.signed.unwrap_or(false),
                decimal: cfg.input_type.decimal.unwrap_or(false),
            })
        }
        i if i == TextInputType::PHONE.index => views::TextInputType::Phone,
        i if i == TextInputType::DATETIME.index => views::TextInputType::Datetime,
        i if i == TextInputType::EMAIL_ADDRESS.index => views::TextInputType::EmailAddress,
        i if i == TextInputType::URL.index => views::TextInputType::Url,
        i if i == TextInputType::VISIBLE_PASSWORD.index => views::TextInputType::VisiblePassword,
        i if i == TextInputType::NAME.index => views::TextInputType::Name,
        i if i == TextInputType::STREET_ADDRESS.index => views::TextInputType::StreetAddress,
        i if i == TextInputType::NONE.index => views::TextInputType::None,
        i if i == TextInputType::WEB_SEARCH.index => views::TextInputType::WebSearch,
        i if i == TextInputType::TWITTER.index => views::TextInputType::Twitter,
        _ => views::TextInputType::Text,
    };
    views::TextInputConfiguration {
        input_type,
        input_action: match cfg.input_action {
            TextInputAction::None => views::TextInputAction::None,
            TextInputAction::Unspecified => views::TextInputAction::Unspecified,
            TextInputAction::Done => views::TextInputAction::Done,
            TextInputAction::Go => views::TextInputAction::Go,
            TextInputAction::Search => views::TextInputAction::Search,
            TextInputAction::Send => views::TextInputAction::Send,
            TextInputAction::Next => views::TextInputAction::Next,
            TextInputAction::Previous => views::TextInputAction::Previous,
            TextInputAction::ContinueAction => views::TextInputAction::ContinueAction,
            TextInputAction::Join => views::TextInputAction::Join,
            TextInputAction::Route => views::TextInputAction::Route,
            TextInputAction::EmergencyCall => views::TextInputAction::EmergencyCall,
            TextInputAction::Newline => views::TextInputAction::Newline,
        },
        obscure_text: cfg.obscure_text,
        autocorrect: cfg.autocorrect,
        enable_suggestions: cfg.enable_suggestions,
        text_capitalization: match cfg.text_capitalization {
            TextCapitalization::Words => views::TextCapitalization::Words,
            TextCapitalization::Sentences => views::TextCapitalization::Sentences,
            TextCapitalization::Characters => views::TextCapitalization::Characters,
            TextCapitalization::None => views::TextCapitalization::None,
        },
        read_only: cfg.read_only,
    }
}

fn to_wit_editing_value(value: &TextEditingValue) -> views::TextEditingValue {
    let selection = if value.selection.is_valid() {
        Some(views::TextSelection {
            base_offset: value.selection.base_offset.max(0) as u32,
            extent_offset: value.selection.extent_offset.max(0) as u32,
            affinity: match value.selection.affinity {
                TextAffinity::Upstream => views::TextAffinity::Upstream,
                TextAffinity::Downstream => views::TextAffinity::Downstream,
            },
            is_directional: value.selection.is_directional,
        })
    } else {
        None
    };
    let composing = if value.composing.is_valid() {
        Some(views::TextRange {
            start: value.composing.start.max(0) as u32,
            end: value.composing.end.max(0) as u32,
        })
    } else {
        None
    };
    views::TextEditingValue {
        text: value.text.clone(),
        selection,
        composing,
    }
}

pub(crate) fn from_wit_editing_value(value: views::TextEditingValue) -> TextEditingValue {
    let selection = match value.selection {
        Some(sel) => TextSelection {
            base_offset: sel.base_offset as i32,
            extent_offset: sel.extent_offset as i32,
            affinity: match sel.affinity {
                views::TextAffinity::Upstream => TextAffinity::Upstream,
                views::TextAffinity::Downstream => TextAffinity::Downstream,
            },
            is_directional: sel.is_directional,
        },
        None => TextEditingValue::EMPTY.selection,
    };
    let composing = match value.composing {
        Some(range) => TextRange::new(range.start as i32, range.end as i32),
        None => TextRange::EMPTY,
    };
    TextEditingValue {
        text: value.text,
        selection,
        composing,
    }
}

pub(crate) fn from_wit_action(action: views::TextInputAction) -> TextInputAction {
    match action {
        views::TextInputAction::None => TextInputAction::None,
        views::TextInputAction::Unspecified => TextInputAction::Unspecified,
        views::TextInputAction::Done => TextInputAction::Done,
        views::TextInputAction::Go => TextInputAction::Go,
        views::TextInputAction::Search => TextInputAction::Search,
        views::TextInputAction::Send => TextInputAction::Send,
        views::TextInputAction::Next => TextInputAction::Next,
        views::TextInputAction::Previous => TextInputAction::Previous,
        views::TextInputAction::ContinueAction => TextInputAction::ContinueAction,
        views::TextInputAction::Join => TextInputAction::Join,
        views::TextInputAction::Route => TextInputAction::Route,
        views::TextInputAction::EmergencyCall => TextInputAction::EmergencyCall,
        views::TextInputAction::Newline => TextInputAction::Newline,
    }
}
