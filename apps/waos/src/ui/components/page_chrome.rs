//! Adaptive native Cupertino navigation chrome for pushed `CupertinoPageRoute` screens.
//!
//! All secondary screens (`Packages`, `PackageDetail`, `Sources`, ...) push through Waft's
//! `Navigator` + `CupertinoPageRoute` so every platform gets native horizontal slide transitions,
//! iOS interactive edge swipe-back, Android system back pop, and a real navigation stack.
//!
//! - [`PageChrome::Mobile`] renders Waft's native `CupertinoPageScaffold` + `CupertinoNavigationBar`.
//! - [`PageChrome::Desktop`] renders a 52pt macOS-style unified navigation bar with traffic-light
//!   clearance, draggable titlebar, `< Back` button, and Escape-to-pop.

use std::fmt;
use std::rc::Rc;

use waft::{
    Align, Alignment, App, Border, BorderSide, BorderStyle, BoxDecoration, BuildContext,
    ColoredBox, Column, CrossAxisAlignment, DecoratedBox, EdgeInsets, EdgeInsetsGeometry, Expanded,
    Focus, FocusManager, FontWeight, GestureDetector, HitTestBehavior, Icon, IntoWidget,
    KeyEventResult, Listener, MainAxisSize, MouseRegion, Navigator, Padding, RouteResult, Row,
    SafeArea, SizedBox, Stack, StackFit, Text, TextOverflow, TextStyle, UnfocusDisposition,
    WidgetBuilder, WidgetRef,
};
use waft_cupertino::{
    CupertinoButton, CupertinoIcons, CupertinoNavigationBar, CupertinoPageRoute,
    CupertinoPageScaffold, ObstructingPreferredSizeWidgetRef,
};
use waft_embedder::{TitleBarAction, WindowRef};
use waft_services::{KeyEvent, LogicalKeyboardKey, SystemMouseCursors};

use crate::ui::components::WaosTheme;
use crate::ui::launcher::{MACOS_TRAFFIC_LIGHTS_INSET, UNIFIED_TOOLBAR_HEIGHT};

/// Platform presentation chrome for screens pushed onto the shell's `Navigator`.
#[derive(Clone)]
pub enum PageChrome {
    Mobile,
    Desktop {
        window: Option<WindowRef>,
        inset_traffic_lights: bool,
        has_vibrancy: bool,
    },
}

impl fmt::Debug for PageChrome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageChrome::Mobile => f.write_str("PageChrome::Mobile"),
            PageChrome::Desktop {
                inset_traffic_lights,
                has_vibrancy,
                ..
            } => f
                .debug_struct("PageChrome::Desktop")
                .field("inset_traffic_lights", inset_traffic_lights)
                .field("has_vibrancy", has_vibrancy)
                .finish_non_exhaustive(),
        }
    }
}

/// Pushes a screen onto the enclosing `Navigator` with a native `CupertinoPageRoute` slide
/// transition and title (used automatically for the next page's `< Back` label).
pub fn push_cupertino_page(
    app: &mut App,
    context: BuildContext,
    title: impl Into<String>,
    builder: WidgetBuilder,
) {
    let route = CupertinoPageRoute::new(app, builder)
        .title(app, title.into())
        .into_erased();
    drop(Navigator::push(app, context, route));
}

/// Pops the current route from the enclosing `Navigator` when possible.
pub fn pop_page(app: &mut App, context: BuildContext) {
    let _ = Navigator::maybe_pop(app, context, RouteResult::None);
}

/// Pops all pushed routes back to the root launcher/deck screen.
pub fn pop_to_root(app: &mut App, context: BuildContext) {
    Navigator::pop_until(app, context, Rc::new(|app, route| route.is_first(app)));
}

/// Options describing a pushed page's top navigation bar and body.
pub struct PageScaffoldSpec {
    pub title: String,
    pub previous_title: Option<String>,
    pub middle: Option<WidgetRef>,
    pub trailing: Option<WidgetRef>,
    pub body: WidgetRef,
    /// Optional custom handler for Escape on desktop (defaults to popping the current route).
    pub on_escape: Option<Listener>,
}

impl PageChrome {
    /// Wraps `spec.body` with the appropriate native navigation bar and keyboard/escape behavior.
    pub fn build_page(
        &self,
        app: &mut App,
        context: BuildContext,
        spec: PageScaffoldSpec,
    ) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        match self {
            PageChrome::Mobile => build_mobile_page(&theme, spec),
            PageChrome::Desktop {
                window,
                inset_traffic_lights,
                has_vibrancy,
            } => build_desktop_page(
                context,
                &theme,
                window.clone(),
                *inset_traffic_lights,
                *has_vibrancy,
                spec,
            ),
        }
    }
}

fn build_mobile_page(theme: &WaosTheme, spec: PageScaffoldSpec) -> WidgetRef {
    let middle = spec
        .middle
        .unwrap_or_else(|| title_text(&spec.title, 16.0, theme));

    let mut nav_bar = CupertinoNavigationBar::new()
        .automatically_imply_leading(true)
        .middle(middle)
        .background_color(theme.surface)
        .border(Some(Border {
            top: BorderSide::NONE,
            right: BorderSide::NONE,
            bottom: BorderSide::new(
                theme.divider,
                0.5,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            ),
            left: BorderSide::NONE,
        }))
        // Custom middle widgets (such as segmented controls) differ across routes; disabling
        // cross-route Hero flight avoids duplicate-tag assertions while keeping full native
        // `CupertinoPageRoute` slide + edge swipe-back transitions.
        .transition_between_routes(false);

    if let Some(prev) = spec.previous_title {
        nav_bar = nav_bar.previous_page_title(prev);
    }
    if let Some(trailing) = spec.trailing {
        nav_bar = nav_bar.trailing(trailing);
    }

    let body = GestureDetector::new()
        .behavior(HitTestBehavior::Translucent)
        .on_tap(Listener::new(dismiss_keyboard))
        .child(SafeArea::new(spec.body).top(false))
        .into_widget();

    CupertinoPageScaffold::new(body)
        .background_color(theme.canvas_bg)
        .navigation_bar(ObstructingPreferredSizeWidgetRef::new(nav_bar))
        .into_widget()
}

fn build_desktop_page(
    context: BuildContext,
    theme: &WaosTheme,
    window: Option<WindowRef>,
    inset_traffic_lights: bool,
    has_vibrancy: bool,
    spec: PageScaffoldSpec,
) -> WidgetRef {
    let left_pad = if inset_traffic_lights {
        MACOS_TRAFFIC_LIGHTS_INSET
    } else {
        16.0
    };

    let back_label = spec.previous_title.unwrap_or_else(|| "Back".to_owned());
    let back_btn = MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            CupertinoButton::new(
                Row::new()
                    .main_axis_size(MainAxisSize::Min)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .spacing(2.0)
                    .children([
                        Icon::new(Some(CupertinoIcons::chevron_back()))
                            .size(16.0)
                            .color(theme.accent)
                            .into_widget(),
                        Text::new(back_label)
                            .max_lines(1)
                            .overflow(TextOverflow::Ellipsis)
                            .style(
                                TextStyle::new()
                                    .font_size(13.5)
                                    .font_weight(FontWeight::W500)
                                    .letter_spacing(0.0)
                                    .color(theme.accent),
                            )
                            .into_widget(),
                    ])
                    .into_widget(),
                Some(Listener::new(move |app| pop_page(app, context))),
            )
            .padding(EdgeInsets::from_ltrb(0.0, 4.0, 6.0, 4.0)),
        )
        .into_widget();

    let middle = spec
        .middle
        .unwrap_or_else(|| title_text(&spec.title, 14.5, theme));

    let mut bar_layers: Vec<WidgetRef> = vec![
        titlebar_drag_area(window),
        Padding::new(EdgeInsetsGeometry::from_ltrb(left_pad, 0.0, 14.0, 0.0))
            .child(
                Align::new()
                    .alignment(Alignment::CENTER_LEFT.into())
                    .child(back_btn),
            )
            .into_widget(),
        Align::new()
            .alignment(Alignment::CENTER.into())
            .child(middle)
            .into_widget(),
    ];
    if let Some(trailing) = spec.trailing {
        bar_layers.push(
            Padding::new(EdgeInsetsGeometry::from_ltrb(left_pad, 0.0, 14.0, 0.0))
                .child(
                    Align::new()
                        .alignment(Alignment::CENTER_RIGHT.into())
                        .child(trailing),
                )
                .into_widget(),
        );
    }

    let bar = DecoratedBox::new(BoxDecoration::new().color(theme.toolbar_tint)).child(
        SizedBox::new()
            .height(UNIFIED_TOOLBAR_HEIGHT)
            .child(Stack::new().fit(StackFit::Expand).children(bar_layers)),
    );

    let surface = DecoratedBox::new(BoxDecoration::new().color(theme.window_surface(has_vibrancy)))
        .child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .children([
                    bar.into_widget(),
                    ColoredBox::new(theme.divider)
                        .child(SizedBox::new().height(1.0))
                        .into_widget(),
                    Expanded::new(spec.body).into_widget(),
                ]),
        );

    let on_escape = spec
        .on_escape
        .unwrap_or_else(|| Listener::new(move |app| pop_page(app, context)));
    Focus::new(surface)
        .autofocus(true)
        .on_key_event(Rc::new(move |app, _, event| {
            if matches!(event, KeyEvent::Down(_))
                && event.logical_key() == LogicalKeyboardKey::ESCAPE
            {
                on_escape.call(app);
                KeyEventResult::Handled
            } else {
                KeyEventResult::Ignored
            }
        }))
        .into_widget()
}

fn title_text(title: &str, font_size: f64, theme: &WaosTheme) -> WidgetRef {
    Text::new(title)
        .max_lines(1)
        .overflow(TextOverflow::Ellipsis)
        .style(
            TextStyle::new()
                .font_size(font_size)
                .font_weight(FontWeight::W600)
                .letter_spacing(-0.1)
                .color(theme.text_primary),
        )
        .into_widget()
}

fn titlebar_drag_area(window: Option<WindowRef>) -> WidgetRef {
    let drag_window = window.clone();
    let dbl_window = window;
    GestureDetector::new()
        .behavior(HitTestBehavior::Opaque)
        .on_pan_start(Rc::new(move |_app, _details| {
            if let Some(w) = &drag_window {
                w.drag();
            }
        }))
        .on_double_tap(Listener::new(move |_app| {
            if let Some(w) = &dbl_window {
                match w.title_bar_double_click_action() {
                    TitleBarAction::Maximize => w.set_maximized(!w.is_maximized()),
                    TitleBarAction::Minimize => w.set_minimized(true),
                    TitleBarAction::Nothing | TitleBarAction::Unknown => {}
                }
            }
        }))
        .child(SizedBox::expand())
        .into_widget()
}

fn dismiss_keyboard(app: &mut App) {
    if let Some(focus) = FocusManager::instance(app).primary_focus(app) {
        focus.unfocus(app, UnfocusDisposition::Scope);
    }
}
