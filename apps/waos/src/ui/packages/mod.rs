//! Shared native Cupertino Packages & Sources sheet for Desktop Launcher and Mobile Deck.
//!
//! Splits everyday package browsing (`Packages` tab: search + grouped `APPS` / `COMMAND-LINE TOOLS`)
//! from repository setup (`Sources` tab: friendly source cards + add-source input), keeping the
//! primary browsing experience free of raw URL plumbing.

mod browse;
mod controls;
mod sources_tab;

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BlurStyle, BorderRadius, BorderRadiusGeometry, BorderSide, BorderStyle, BoxDecoration,
    BoxShadow, BuildContext, Center, ClipRSuperellipse, ColoredBox, Column, CrossAxisAlignment,
    DecoratedBox, DecorationPosition, EdgeInsets, EdgeInsetsGeometry, Expanded, Focus,
    FocusManager, FontWeight, GestureDetector, Handle, HitTestBehavior, Icon, IntoWidget,
    KeyEventResult, Listenable, Listener, MainAxisAlignment, MainAxisSize, MediaQuery, Offset,
    Padding, Ref, RoundedSuperellipseBorder, Row, SafeArea, ShapeDecoration, SizedBox, Stack,
    StackFit, State, StateData, StatefulWidget, Text, TextEditingController,
    TextEditingControllerLeaf, TextStyle, UnfocusDisposition, ValueChanged, WidgetRef,
};
use waft_cupertino::{CupertinoActivityIndicator, CupertinoButton, CupertinoIcons};
use waft_services::{KeyEvent, LogicalKeyboardKey};

use crate::logic::sources::{SourceStatus, StoreModel};
use crate::ui::components::{RADIUS_CARD, WaosTheme};

use self::browse::build_packages_tab;
use self::controls::{hairline, inline_error_banner, segmented_switcher};
use self::sources_tab::build_sources_tab;

const DESKTOP_SHEET_WIDTH: f64 = 560.0;
const DESKTOP_SHEET_HEIGHT: f64 = 432.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackagesSheetPresentation {
    DesktopModal,
    MobileFullScreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackagesTab {
    Packages,
    Sources,
}

/// Bundled callbacks for opening, browsing, and mutating package sources and packages.
#[derive(Clone)]
pub struct StoreActions {
    pub on_open: Listener,
    pub on_close: Listener,
    pub on_refresh: Listener,
    pub on_add_source: ValueChanged<String>,
    pub on_remove_source: ValueChanged<String>,
    pub on_install: ValueChanged<String>,
    pub on_uninstall: ValueChanged<String>,
    pub on_dismiss_error: Listener,
}

impl Default for StoreActions {
    fn default() -> Self {
        Self {
            on_open: Listener::new(|_| {}),
            on_close: Listener::new(|_| {}),
            on_refresh: Listener::new(|_| {}),
            on_add_source: Rc::new(|_, _| {}),
            on_remove_source: Rc::new(|_, _| {}),
            on_install: Rc::new(|_, _| {}),
            on_uninstall: Rc::new(|_, _| {}),
            on_dismiss_error: Listener::new(|_| {}),
        }
    }
}

/// Adaptive Packages & Sources sheet driven by [`StoreModel`] and host callbacks.
pub struct PackagesSheet {
    pub model: StoreModel,
    pub presentation: PackagesSheetPresentation,
    pub on_close: Listener,
    pub on_refresh: Listener,
    pub on_add_source: ValueChanged<String>,
    pub on_remove_source: ValueChanged<String>,
    pub on_install: ValueChanged<String>,
    pub on_uninstall: ValueChanged<String>,
    pub on_open_app: ValueChanged<String>,
    pub on_dismiss_error: Listener,
}

impl fmt::Debug for PackagesSheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackagesSheet")
            .field("presentation", &self.presentation)
            .field("sources", &self.model.sources.len())
            .field("packages", &self.model.packages.len())
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for PackagesSheet {
    type State = PackagesSheetState;

    fn create_state(&self) -> PackagesSheetState {
        PackagesSheetState {
            state: StateData::new(),
            active_tab: PackagesTab::Packages,
            search_controller: None,
            source_controller: None,
            search_query: String::new(),
        }
    }
}

pub struct PackagesSheetState {
    state: StateData<PackagesSheet>,
    active_tab: PackagesTab,
    search_controller: Option<Ref<TextEditingController>>,
    source_controller: Option<Ref<TextEditingController>>,
    search_query: String,
}

impl PackagesSheetState {
    fn on_search_typed(self: Handle<Self>, app: &mut App) {
        let next = app
            .get(self)
            .search_controller
            .as_ref()
            .map(|c| c.text_value(app).to_owned())
            .unwrap_or_default();
        if app.get(self).search_query != next {
            self.set_state(app, |s| s.search_query = next);
        }
    }

    fn submit_source(self: Handle<Self>, app: &mut App) {
        let Some(ctrl) = app.get(self).source_controller.clone() else {
            return;
        };
        let raw = ctrl.text_value(app).trim().to_owned();
        if raw.is_empty() {
            return;
        }
        ctrl.clear(app);
        let cb = self.widget(app).on_add_source.clone();
        cb(app, raw);
    }

    fn switch_tab(self: Handle<Self>, app: &mut App, tab: PackagesTab) {
        if app.get(self).active_tab != tab {
            self.set_state(app, |s| s.active_tab = tab);
        }
    }

    fn handle_escape(self: Handle<Self>, app: &mut App) {
        if app.get(self).active_tab == PackagesTab::Packages
            && !app.get(self).search_query.is_empty()
        {
            if let Some(ctrl) = app.get(self).search_controller.clone() {
                ctrl.clear(app);
            }
            self.set_state(app, |s| s.search_query.clear());
            return;
        }
        let on_close = self.widget(app).on_close.clone();
        on_close.call(app);
    }
}

impl State for PackagesSheetState {
    type Widget = PackagesSheet;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let search_ctrl = TextEditingController::new(app);
        search_ctrl.add_listener(app, Listener::new(move |app| self.on_search_typed(app)));
        let source_ctrl = TextEditingController::new(app);
        let st = app.get_mut(self);
        st.search_controller = Some(search_ctrl);
        st.source_controller = Some(source_ctrl);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        let (search_ctrl, source_ctrl) = {
            let st = app.get_mut(self);
            (st.search_controller.take(), st.source_controller.take())
        };
        if let Some(ctrl) = search_ctrl {
            ctrl.dispose(app);
        }
        if let Some(ctrl) = source_ctrl {
            ctrl.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let w = self.widget(app);
        let model = w.model.clone();
        let presentation = w.presentation;
        let on_close = w.on_close.clone();
        let on_refresh = w.on_refresh.clone();
        let on_remove_source = w.on_remove_source.clone();
        let on_install = w.on_install.clone();
        let on_uninstall = w.on_uninstall.clone();
        let on_open_app = w.on_open_app.clone();
        let on_dismiss_error = w.on_dismiss_error.clone();

        let (active_tab, search_query, search_ctrl, source_ctrl) = {
            let st = app.get(self);
            (
                st.active_tab,
                st.search_query.clone(),
                st.search_controller
                    .as_ref()
                    .expect("initialized in init_state")
                    .erase(),
                st.source_controller
                    .as_ref()
                    .expect("initialized in init_state")
                    .erase(),
            )
        };

        let any_source_error = model
            .sources
            .iter()
            .any(|s| matches!(s.status, SourceStatus::Error(_)));

        let header = build_header(
            active_tab,
            model.refreshing,
            any_source_error,
            &theme,
            Listener::new(move |app| self.switch_tab(app, PackagesTab::Packages)),
            Listener::new(move |app| self.switch_tab(app, PackagesTab::Sources)),
            on_refresh,
            on_close.clone(),
        );

        let body = match active_tab {
            PackagesTab::Packages => build_packages_tab(
                &model,
                &search_query,
                search_ctrl,
                &theme,
                on_install,
                on_uninstall,
                on_open_app,
                Listener::new(move |app| self.switch_tab(app, PackagesTab::Sources)),
            ),
            PackagesTab::Sources => build_sources_tab(
                &model.sources,
                source_ctrl,
                &theme,
                Listener::new(move |app| self.submit_source(app)),
                on_remove_source,
            ),
        };

        let mut sections: Vec<WidgetRef> = vec![header, hairline(&theme)];
        if let Some(err) = &model.error {
            sections.push(inline_error_banner(err, &theme, on_dismiss_error));
        }
        sections.push(Expanded::new(body).into_widget());

        let content = Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children(sections)
            .into_widget();

        let wrapped = match presentation {
            PackagesSheetPresentation::MobileFullScreen => {
                let keyboard_bottom = MediaQuery::maybe_view_insets_of(app, context)
                    .map_or(0.0, |insets| insets.bottom)
                    .max(0.0);
                // `MediaQuery.padding` already subtracts `view_insets`, so `SafeArea` stays
                // enabled unconditionally while `Padding` lifts above the keyboard without
                // changing widget tree shape (preserving focus on `TextField`).
                let safe = Padding::new(EdgeInsets::from_ltrb(0.0, 0.0, 0.0, keyboard_bottom))
                    .child(SafeArea::new(content))
                    .into_widget();
                GestureDetector::new()
                    .behavior(HitTestBehavior::Translucent)
                    .on_tap(Listener::new(|app| {
                        if let Some(focus) = FocusManager::instance(app).primary_focus(app) {
                            focus.unfocus(app, UnfocusDisposition::Scope);
                        }
                    }))
                    .child(
                        DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg)).child(safe),
                    )
                    .into_widget()
            }
            PackagesSheetPresentation::DesktopModal => {
                wrap_desktop_modal(content, &theme, on_close)
            }
        };

        Focus::new(wrapped)
            .autofocus(true)
            .on_key_event(Rc::new(move |app, _, event| {
                if matches!(event, KeyEvent::Down(_))
                    && event.logical_key() == LogicalKeyboardKey::ESCAPE
                {
                    self.handle_escape(app);
                    KeyEventResult::Handled
                } else {
                    KeyEventResult::Ignored
                }
            }))
            .into_widget()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_header(
    active_tab: PackagesTab,
    refreshing: bool,
    source_error: bool,
    theme: &WaosTheme,
    on_packages: Listener,
    on_sources: Listener,
    on_refresh: Listener,
    on_close: Listener,
) -> WidgetRef {
    let switcher = segmented_switcher(
        "Packages",
        "Sources",
        active_tab == PackagesTab::Sources,
        source_error,
        theme,
        on_packages,
        on_sources,
    );

    let refresh_control: WidgetRef = if refreshing {
        SizedBox::new()
            .width(28.0)
            .height(28.0)
            .child(Center::new().child(CupertinoActivityIndicator::new().radius(7.0)))
            .into_widget()
    } else {
        CupertinoButton::new(
            SizedBox::new()
                .width(28.0)
                .height(28.0)
                .child(
                    Center::new().child(
                        Icon::new(Some(CupertinoIcons::arrow_clockwise()))
                            .size(15.5)
                            .color(theme.text_secondary),
                    ),
                )
                .into_widget(),
            Some(on_refresh),
        )
        .padding(EdgeInsets::ZERO)
        .into_widget()
    };

    let done_btn = CupertinoButton::new(
        Text::new("Done")
            .style(
                TextStyle::new()
                    .font_size(13.5)
                    .font_weight(FontWeight::W600)
                    .letter_spacing(0.0)
                    .color(theme.accent),
            )
            .into_widget(),
        Some(on_close),
    )
    .padding(EdgeInsets::from_ltrb(8.0, 4.0, 4.0, 4.0))
    .into_widget();

    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 10.0, 12.0, 10.0))
        .child(
            Row::new()
                .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children([
                    switcher,
                    Row::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(6.0)
                        .children([refresh_control, done_btn])
                        .into_widget(),
                ]),
        )
        .into_widget()
}

fn wrap_desktop_modal(content: WidgetRef, theme: &WaosTheme, on_close: Listener) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(RADIUS_CARD);
    let card = DecoratedBox::new(
        BoxDecoration::new()
            .border_radius(BorderRadius::circular(RADIUS_CARD))
            .box_shadow(vec![BoxShadow {
                color: waft::Color::from_argb(64, 0, 0, 0),
                offset: Offset::new(0.0, 14.0),
                blur_radius: 36.0,
                spread_radius: 0.0,
                blur_style: BlurStyle::Normal,
            }]),
    )
    .child(
        ClipRSuperellipse::new().border_radius(corners).child(
            DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                BorderSide::new(
                    theme.border,
                    1.0,
                    BorderStyle::Solid,
                    BorderSide::STROKE_ALIGN_INSIDE,
                ),
                Some(corners),
            )))
            .position(DecorationPosition::Foreground)
            .child(
                DecoratedBox::new(BoxDecoration::new().color(theme.surface)).child(
                    SizedBox::new()
                        .width(DESKTOP_SHEET_WIDTH)
                        .height(DESKTOP_SHEET_HEIGHT)
                        .child(content),
                ),
            ),
        ),
    );

    Stack::new()
        .fit(StackFit::Expand)
        .children([
            GestureDetector::new()
                .behavior(HitTestBehavior::Opaque)
                .on_tap(on_close)
                .child(ColoredBox::new(theme.scrim).child(SizedBox::expand()))
                .into_widget(),
            Center::new()
                .child(
                    GestureDetector::new()
                        .behavior(HitTestBehavior::Opaque)
                        .on_tap(Listener::new(|_| {}))
                        .child(card),
                )
                .into_widget(),
        ])
        .into_widget()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use waft::testing::{WidgetTester, find};
    use waft_cupertino::CupertinoApp;
    use waos_cap_packages::Presentation;

    use super::*;
    use crate::logic::sources::{PackageInstallState, SourceEntryModel, StorePackageModel};

    #[test]
    fn packages_sheet_separates_browse_and_sources_tabs_and_dispatches_actions() {
        let installed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let opened: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let removed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let i_cb = installed.clone();
        let o_cb = opened.clone();
        let r_cb = removed.clone();

        let model = StoreModel {
            open: true,
            refreshing: false,
            sources: vec![SourceEntryModel {
                spec: "192.168.1.10:8080".to_owned(),
                status: SourceStatus::Ready { package_count: 2 },
            }],
            packages: vec![
                StorePackageModel {
                    id: "zed".to_owned(),
                    name: "Zed".to_owned(),
                    version: Some("0.1.0".to_owned()),
                    installed_version: Some("0.1.0".to_owned()),
                    description: Some("Code editor".to_owned()),
                    presentation: Presentation::Window,
                    icon_bytes: None,
                    source_spec: Some("192.168.1.10:8080".to_owned()),
                    package_ref: Some("zed.wapk".to_owned()),
                    sha256: Some("0".repeat(64)),
                    state: PackageInstallState::Installed { updatable: false },
                },
                StorePackageModel {
                    id: "wget".to_owned(),
                    name: "GNU Wget".to_owned(),
                    version: Some("1.25.0".to_owned()),
                    installed_version: None,
                    description: Some("Network downloader".to_owned()),
                    presentation: Presentation::Terminal,
                    icon_bytes: None,
                    source_spec: Some("192.168.1.10:8080".to_owned()),
                    package_ref: Some("wget.wapk".to_owned()),
                    sha256: Some("1".repeat(64)),
                    state: PackageInstallState::Available,
                },
                StorePackageModel {
                    id: "brush".to_owned(),
                    name: "Brush".to_owned(),
                    version: None,
                    installed_version: None,
                    description: None,
                    presentation: Presentation::Terminal,
                    icon_bytes: None,
                    source_spec: None,
                    package_ref: None,
                    sha256: None,
                    state: PackageInstallState::Installed { updatable: false },
                },
            ],
            error: None,
        };

        let mut tester = WidgetTester::new();
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(PackagesSheet {
                    model,
                    presentation: PackagesSheetPresentation::DesktopModal,
                    on_close: Listener::new(|_| {}),
                    on_refresh: Listener::new(|_| {}),
                    on_add_source: Rc::new(|_, _| {}),
                    on_remove_source: Rc::new(|_, _| {}),
                    on_install: Rc::new(move |_, id| i_cb.borrow_mut().push(id)),
                    on_uninstall: Rc::new(move |_, id| r_cb.borrow_mut().push(id)),
                    on_open_app: Rc::new(move |_, id| o_cb.borrow_mut().push(id)),
                    on_dismiss_error: Listener::new(|_| {}),
                })
                .into_widget(),
        );
        tester.pump();

        // Default Packages tab shows grouped APPS & COMMAND-LINE TOOLS without source URL clutter.
        assert!(!find::text("APPS").evaluate(&tester).is_empty());
        assert!(
            !find::text("COMMAND-LINE TOOLS")
                .evaluate(&tester)
                .is_empty()
        );
        assert!(find::text("192.168.1.10:8080").evaluate(&tester).is_empty());

        // Primary row CTAs (`Get`, `Open`, `Remove`) stay strictly aligned on the same X axis.
        let get_x = tester.get_center(find::text("Get")).dx();
        let open_x = tester.get_center(find::text("Open")).dx();
        let remove_x = tester.get_center(find::text("Remove")).dx();
        assert!(
            (get_x - open_x).abs() < 1.0 && (get_x - remove_x).abs() < 1.0,
            "expected Get ({get_x}), Open ({open_x}), and Remove ({remove_x}) to align horizontally"
        );

        tester.tap(find::text("Get"));
        tester.pump();
        assert_eq!(*installed.borrow(), vec!["wget".to_owned()]);

        tester.tap(find::text("Open"));
        tester.pump();
        assert_eq!(*opened.borrow(), vec!["zed".to_owned()]);

        tester.tap(find::text("Remove"));
        tester.pump();
        assert_eq!(*removed.borrow(), vec!["brush".to_owned()]);

        // Switching to Sources tab reveals subscribed sources and Add Source controls.
        tester.tap(find::text("Sources"));
        tester.pump();
        assert!(
            !find::text("SUBSCRIBED SOURCES")
                .evaluate(&tester)
                .is_empty()
        );
        assert!(!find::text("192.168.1.10:8080").evaluate(&tester).is_empty());
        assert!(!find::text("Add").evaluate(&tester).is_empty());
    }
}
