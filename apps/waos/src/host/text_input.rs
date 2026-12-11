//! Waft <-> `waos-cap-views` text-input / IME capability adapter and pure type conversions.
//!
//! Both Waft and `waos-cap-views` follow Flutter's push-state text-input model with UTF-16 code
//! unit offsets. The sole encoding difference is how absent selections/composing ranges are
//! represented (`Option<...>` in `waos-cap-views`, `-1` offsets in Waft).

use tokio::sync::mpsc;
use waft_embedder::{
    Rect as WaftRect, TextAffinity as WaftAffinity, TextCapitalization as WaftCapitalization,
    TextEditingValue as WaftEditingValue, TextInputAction as WaftAction,
    TextInputConfiguration as WaftConfiguration, TextInputType as WaftInputType,
    TextRange as WaftRange, TextSelection as WaftSelection, ViewId as WaftViewId,
};
use waos_cap_views::{
    PixelRect, TextAffinity, TextCapitalization, TextEditingValue, TextInput, TextInputAction,
    TextInputConfiguration, TextInputType, TextRange, TextSelection,
};

use super::display::GuestViewCmd;

/// Commands sent from a guest view's [`WaftTextInput`] to the main-thread `ProgramTextInput`.
#[derive(Clone, Debug)]
pub enum TextInputCmd {
    SetClient(TextInputConfiguration),
    UpdateConfig(TextInputConfiguration),
    SetEditingState(TextEditingValue),
    SetCaretRect(PixelRect),
    SetComposingRect(PixelRect),
    Show,
    Hide,
    ClearClient,
}

/// Guest-side [`TextInput`] capability handle forwarding commands to `GuestViews`.
pub struct WaftTextInput {
    waft_id: WaftViewId,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
}

impl WaftTextInput {
    pub fn new(waft_id: WaftViewId, view_tx: mpsc::UnboundedSender<GuestViewCmd>) -> Self {
        Self { waft_id, view_tx }
    }

    fn send(&self, cmd: TextInputCmd) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::TextInput(self.waft_id, cmd));
    }
}

impl TextInput for WaftTextInput {
    fn set_client(&self, config: TextInputConfiguration) {
        self.send(TextInputCmd::SetClient(config));
    }

    fn update_config(&self, config: TextInputConfiguration) {
        self.send(TextInputCmd::UpdateConfig(config));
    }

    fn set_editing_state(&self, value: TextEditingValue) {
        self.send(TextInputCmd::SetEditingState(value));
    }

    fn set_caret_rect(&self, rect: PixelRect) {
        self.send(TextInputCmd::SetCaretRect(rect));
    }

    fn set_composing_rect(&self, rect: PixelRect) {
        self.send(TextInputCmd::SetComposingRect(rect));
    }

    fn show(&self) {
        self.send(TextInputCmd::Show);
    }

    fn hide(&self) {
        self.send(TextInputCmd::Hide);
    }

    fn clear_client(&self) {
        self.send(TextInputCmd::ClearClient);
    }
}

pub(crate) fn logical_rect(rect: PixelRect, device_pixel_ratio: f64) -> WaftRect {
    let scale = device_pixel_ratio.max(0.1);
    WaftRect::from_ltwh(
        rect.x / scale,
        rect.y / scale,
        rect.width / scale,
        rect.height / scale,
    )
}

pub(crate) fn to_waft_editing_value(value: &TextEditingValue) -> WaftEditingValue {
    WaftEditingValue::new()
        .text(value.text.clone())
        .selection(
            value
                .selection
                .map_or(WaftEditingValue::EMPTY.selection, to_waft_selection),
        )
        .composing(value.composing.map_or(WaftRange::EMPTY, to_waft_range))
}

pub(crate) fn from_waft_editing_value(value: &WaftEditingValue) -> TextEditingValue {
    TextEditingValue {
        text: value.text.clone(),
        selection: value
            .selection
            .is_valid()
            .then(|| from_waft_selection(value.selection)),
        composing: value
            .composing
            .is_valid()
            .then(|| from_waft_range(value.composing)),
    }
}

pub(crate) fn to_waft_configuration(
    config: &TextInputConfiguration,
    view: WaftViewId,
) -> WaftConfiguration {
    WaftConfiguration {
        input_type: to_waft_input_type(config.input_type),
        input_action: to_waft_action(config.input_action),
        obscure_text: config.obscure_text,
        autocorrect: config.autocorrect,
        enable_suggestions: config.enable_suggestions,
        text_capitalization: to_waft_capitalization(config.text_capitalization),
        read_only: config.read_only,
        view_id: i32::try_from(view.0).ok(),
        ..WaftConfiguration::default()
    }
}

pub(crate) fn from_waft_action(action: WaftAction) -> TextInputAction {
    match action {
        WaftAction::None => TextInputAction::None,
        WaftAction::Unspecified => TextInputAction::Unspecified,
        WaftAction::Done => TextInputAction::Done,
        WaftAction::Go => TextInputAction::Go,
        WaftAction::Search => TextInputAction::Search,
        WaftAction::Send => TextInputAction::Send,
        WaftAction::Next => TextInputAction::Next,
        WaftAction::Previous => TextInputAction::Previous,
        WaftAction::ContinueAction => TextInputAction::ContinueAction,
        WaftAction::Join => TextInputAction::Join,
        WaftAction::Route => TextInputAction::Route,
        WaftAction::EmergencyCall => TextInputAction::EmergencyCall,
        WaftAction::Newline => TextInputAction::Newline,
    }
}

fn to_waft_action(action: TextInputAction) -> WaftAction {
    match action {
        TextInputAction::None => WaftAction::None,
        TextInputAction::Unspecified => WaftAction::Unspecified,
        TextInputAction::Done => WaftAction::Done,
        TextInputAction::Go => WaftAction::Go,
        TextInputAction::Search => WaftAction::Search,
        TextInputAction::Send => WaftAction::Send,
        TextInputAction::Next => WaftAction::Next,
        TextInputAction::Previous => WaftAction::Previous,
        TextInputAction::ContinueAction => WaftAction::ContinueAction,
        TextInputAction::Join => WaftAction::Join,
        TextInputAction::Route => WaftAction::Route,
        TextInputAction::EmergencyCall => WaftAction::EmergencyCall,
        TextInputAction::Newline => WaftAction::Newline,
    }
}

fn to_waft_selection(s: TextSelection) -> WaftSelection {
    WaftSelection::new(
        to_waft_offset(s.base_offset),
        to_waft_offset(s.extent_offset),
    )
    .affinity(to_waft_affinity(s.affinity))
    .is_directional(s.is_directional)
}

fn from_waft_selection(s: WaftSelection) -> TextSelection {
    TextSelection {
        base_offset: from_waft_offset(s.base_offset),
        extent_offset: from_waft_offset(s.extent_offset),
        affinity: from_waft_affinity(s.affinity),
        is_directional: s.is_directional,
    }
}

fn to_waft_range(r: TextRange) -> WaftRange {
    WaftRange::new(to_waft_offset(r.start), to_waft_offset(r.end))
}

fn from_waft_range(r: WaftRange) -> TextRange {
    TextRange {
        start: from_waft_offset(r.start),
        end: from_waft_offset(r.end),
    }
}

fn to_waft_offset(offset: u32) -> i32 {
    i32::try_from(offset).unwrap_or(i32::MAX)
}

fn from_waft_offset(offset: i32) -> u32 {
    u32::try_from(offset).unwrap_or(0)
}

fn to_waft_affinity(affinity: TextAffinity) -> WaftAffinity {
    match affinity {
        TextAffinity::Upstream => WaftAffinity::Upstream,
        TextAffinity::Downstream => WaftAffinity::Downstream,
    }
}

fn from_waft_affinity(affinity: WaftAffinity) -> TextAffinity {
    match affinity {
        WaftAffinity::Upstream => TextAffinity::Upstream,
        WaftAffinity::Downstream => TextAffinity::Downstream,
    }
}

fn to_waft_input_type(input_type: TextInputType) -> WaftInputType {
    match input_type {
        TextInputType::Text => WaftInputType::TEXT,
        TextInputType::Multiline => WaftInputType::MULTILINE,
        TextInputType::Number(format) => WaftInputType::number_with_options()
            .signed(format.signed)
            .decimal(format.decimal),
        TextInputType::Phone => WaftInputType::PHONE,
        TextInputType::Datetime => WaftInputType::DATETIME,
        TextInputType::EmailAddress => WaftInputType::EMAIL_ADDRESS,
        TextInputType::Url => WaftInputType::URL,
        TextInputType::VisiblePassword => WaftInputType::VISIBLE_PASSWORD,
        TextInputType::Name => WaftInputType::NAME,
        TextInputType::StreetAddress => WaftInputType::STREET_ADDRESS,
        TextInputType::None => WaftInputType::NONE,
        TextInputType::WebSearch => WaftInputType::WEB_SEARCH,
        TextInputType::Twitter => WaftInputType::TWITTER,
    }
}

fn to_waft_capitalization(cap: TextCapitalization) -> WaftCapitalization {
    match cap {
        TextCapitalization::Words => WaftCapitalization::Words,
        TextCapitalization::Sentences => WaftCapitalization::Sentences,
        TextCapitalization::Characters => WaftCapitalization::Characters,
        TextCapitalization::None => WaftCapitalization::None,
    }
}

#[cfg(test)]
mod tests {
    use waos_cap_views::NumberFormat;

    use super::*;

    #[test]
    fn editing_value_roundtrips_with_utf16_offsets() {
        let value = TextEditingValue {
            text: "😀a你好".to_owned(),
            selection: Some(TextSelection {
                base_offset: 5,
                extent_offset: 3,
                affinity: TextAffinity::Upstream,
                is_directional: true,
            }),
            composing: Some(TextRange { start: 3, end: 5 }),
        };
        let waft = to_waft_editing_value(&value);
        assert_eq!(
            (waft.selection.base_offset, waft.selection.extent_offset),
            (5, 3)
        );
        assert_eq!(waft.composing, WaftRange::new(3, 5));
        assert_eq!(from_waft_editing_value(&waft), value);
    }

    #[test]
    fn absent_selection_and_composing_map_to_invalid_waft_ranges() {
        let value = TextEditingValue {
            text: "draft".to_owned(),
            selection: None,
            composing: None,
        };
        let waft = to_waft_editing_value(&value);
        assert!(!waft.selection.is_valid());
        assert_eq!(waft.composing, WaftRange::EMPTY);
        assert_eq!(from_waft_editing_value(&waft), value);
    }

    #[test]
    fn configuration_carries_all_hints_and_view_id() {
        let config = TextInputConfiguration {
            input_type: TextInputType::Number(NumberFormat {
                signed: true,
                decimal: false,
            }),
            input_action: TextInputAction::Search,
            obscure_text: true,
            autocorrect: false,
            enable_suggestions: false,
            text_capitalization: TextCapitalization::Words,
            read_only: true,
        };
        let waft = to_waft_configuration(&config, WaftViewId(7));
        assert_eq!(waft.view_id, Some(7));
        assert_eq!(waft.input_action, WaftAction::Search);
        assert!(waft.obscure_text && waft.read_only);
        assert!(!waft.autocorrect && !waft.enable_suggestions);
        assert_eq!(waft.text_capitalization, WaftCapitalization::Words);
    }
}
