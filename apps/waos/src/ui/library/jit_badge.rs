//! The JIT badge beside the home's title: a small capsule saying JIT, shown only where apps run as
//! native code that the system needed help to make executable, as iOS's from an attached debugger,
//! the one case its user would otherwise have to guess. Where code runs the system's own way,
//! natively on a desktop or Android or interpreted on iOS, there is none. Cupertino's capsule is
//! iOS's orange, Fluent's is `InfoBadge`'s fill and shape, since WinUI's `InfoBadge` shows only a
//! number, an icon or a dot. A screen reader says what it means ([`words::JIT_BADGE_SAID`]).

use waft::{
    App, BorderRadiusGeometry, BoxDecoration, BuildContext, Container, EdgeInsetsGeometry,
    IntoWidget, Semantics, Text, TextStyle, WidgetRef,
};
use waft_cupertino::CupertinoColors;
use waft_winui::{InfoBadgeStyle, TextBlockStyle, ThemeResources};
use waos_engine::CodeExecution;

use super::home::cupertino::resolved;
use super::words;

/// iOS's second caption size, in which the capsule's word is set.
const CUPERTINO_SIZE: f64 = 11.0;
/// How far the word sits from the capsule's sides and from its top and bottom.
const SIDE_PADDING: f64 = 6.0;
const END_PADDING: f64 = 1.0;
/// Round enough for a capsule at any of the sizes here: half its height or more.
const CAPSULE_RADIUS: f64 = 10.0;

/// Whether the home shows the badge for apps' code run as `execution` says: only for native code
/// that the system needs help to make executable.
pub(crate) fn shows_jit_badge(execution: &CodeExecution) -> bool {
    matches!(
        execution,
        CodeExecution::Native {
            memory: Some(_),
            ..
        }
    )
}

/// The badge in Cupertino's colours.
pub(crate) fn cupertino_jit_badge(app: &mut App, context: BuildContext) -> WidgetRef {
    let style = TextStyle::new()
        .color(resolved(CupertinoColors::WHITE, app, context))
        .font_size(CUPERTINO_SIZE)
        .font_weight(waft::ui::FontWeight::W600);
    capsule(
        Text::new(words::JIT_BADGE).style(style),
        resolved(CupertinoColors::SYSTEM_ORANGE, app, context),
    )
}

/// The badge in Fluent's colours.
pub(crate) fn fluent_jit_badge(resources: &ThemeResources) -> WidgetRef {
    let style =
        TextBlockStyle::Caption.text_style(resources, resources.text_on_accent_fill_color_primary);
    capsule(
        Text::new(words::JIT_BADGE).style(style),
        InfoBadgeStyle::Default.background(resources),
    )
}

/// `word` on a capsule of `ground`, which a screen reader says as what the badge means.
fn capsule(word: Text, ground: waft::Color) -> WidgetRef {
    let capsule = Container::new()
        .decoration(BoxDecoration {
            color: Some(ground.into()),
            border_radius: Some(BorderRadiusGeometry::circular(CAPSULE_RADIUS)),
            ..BoxDecoration::default()
        })
        .padding(EdgeInsetsGeometry::from_ltrb(
            SIDE_PADDING,
            END_PADDING,
            SIDE_PADDING,
            END_PADDING,
        ))
        .child(word);
    Semantics::new()
        .container(true)
        .exclude_semantics(true)
        .label(words::JIT_BADGE_SAID)
        .child(capsule)
        .into_widget()
}
