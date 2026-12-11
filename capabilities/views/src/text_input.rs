//! Platform text-input / IME capability types and trait (`TextInput`).
//!
//! Models Flutter/Waft's push-state text-input protocol: the program pushes its current editing
//! value (with UTF-16 offsets) and caret/composing rectangles, and the host OS input method edits
//! that copy asynchronously and sends back `ViewEvent::TextInputEditingValue`,
//! `ViewEvent::TextInputAction`, and `ViewEvent::TextInputClosed`.

/// A rectangle in a view's physical pixels from its top-left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PixelRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Which side of a line break an offset at the break belongs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAffinity {
    Upstream,
    #[default]
    Downstream,
}

/// Selection range in UTF-16 code units; collapsed (`base == extent`) represents a caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    pub base_offset: u32,
    pub extent_offset: u32,
    pub affinity: TextAffinity,
    pub is_directional: bool,
}

/// Half-open UTF-16 code unit range `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRange {
    pub start: u32,
    pub end: u32,
}

/// Snapshot of text, selection, and active IME composition (UTF-16 offsets).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextEditingValue {
    pub text: String,
    pub selection: Option<TextSelection>,
    pub composing: Option<TextRange>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NumberFormat {
    pub signed: bool,
    pub decimal: bool,
}

/// Keyboard / input-method kind hint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextInputType {
    #[default]
    Text,
    Multiline,
    Number(NumberFormat),
    Phone,
    Datetime,
    EmailAddress,
    Url,
    VisiblePassword,
    Name,
    StreetAddress,
    None,
    WebSearch,
    Twitter,
}

/// Action advertised on the return/enter key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextInputAction {
    None,
    #[default]
    Unspecified,
    Done,
    Go,
    Search,
    Send,
    Next,
    Previous,
    ContinueAction,
    Join,
    Route,
    EmergencyCall,
    Newline,
}

/// Automatic capitalization hint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextCapitalization {
    Words,
    Sentences,
    Characters,
    #[default]
    None,
}

/// Configuration for a text-input / IME session on a `View`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextInputConfiguration {
    pub input_type: TextInputType,
    pub input_action: TextInputAction,
    pub obscure_text: bool,
    pub autocorrect: bool,
    pub enable_suggestions: bool,
    pub text_capitalization: TextCapitalization,
    pub read_only: bool,
}

/// Host text-input / IME controller attached to a [`crate::View`].
pub trait TextInput: Send + Sync + 'static {
    fn set_client(&self, config: TextInputConfiguration);
    fn update_config(&self, config: TextInputConfiguration);
    fn set_editing_state(&self, value: TextEditingValue);
    fn set_caret_rect(&self, rect: PixelRect);
    fn set_composing_rect(&self, rect: PixelRect);
    fn show(&self);
    fn hide(&self);
    fn clear_client(&self);
}
