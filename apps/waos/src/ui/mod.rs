//! Waft shell UI assembly mounting both the Launcher window and guest `ProgramCanvas` windows
//! inside one unified `MultiViewApp`.

pub mod components;
pub mod deck;
pub mod guest;
pub mod launcher;
pub mod packages;
pub mod permission_dialog;

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{
    App, BoxDecoration, BuildContext, DecoratedBox, Entity, IntoWidget, Listener, MultiViewApp,
    RouteSettingsRef, Stack, StackFit, StatelessWidget, ViewId, WidgetRef, WindowConfig,
    run_widget,
};
use waft_cupertino::{CupertinoApp, CupertinoPageRoute, install_cupertino_icon_font};
use waft_embedder::{MacosTitleBar, MacosWindowConfig, WindowBackground, WindowRef};
use waos_cap_permissions::Decision;

use crate::host::{EmulationPatch, PromptOverlay, WaftPrompter};
use crate::logic::deck::PHONE_WINDOW_SIZE;
use crate::logic::placement::DECK_VIEW_TAG;
use crate::state::deck::DeckState;
use crate::state::guest_views::GuestViews;
use crate::state::ios_signing::IosSigningState;
use crate::state::launcher::LauncherState;
use crate::state::sources::SourcesState;
use crate::ui::components::{PageChrome, WaosTheme};
use crate::ui::deck::DeckReader;
use crate::ui::guest::{InputLockOverlay, ProgramCanvas};
use crate::ui::launcher::{LauncherPage, UNIFIED_TOOLBAR_HEIGHT};
use crate::ui::packages::{StoreRouteContext, push_packages_page};
use crate::ui::permission_dialog::{PermissionDialog, PermissionPresentation};

pub(crate) const LAUNCHER_VIEW_TAG: &str = "waos:launcher";

/// Which top-level shell window `mount_shell` opens alongside guest windows.
pub enum ShellSurface {
    /// Direct single-app launch (no WaOS launcher window).
    Direct,
    /// Desktop multi-app Launcher window + independent OS windows per guest app.
    Desktop {
        launcher: Entity<LauncherState>,
        sources: Entity<SourcesState>,
    },
    /// Single phone-sized window hosting the Safari-style Deck + embedded guest tabs + overlay prompts.
    Phone {
        launcher: Entity<LauncherState>,
        sources: Entity<SourcesState>,
        deck: Entity<DeckState>,
        prompt_overlay: Entity<PromptOverlay>,
        ios_signing: Option<Entity<IosSigningState>>,
    },
}

/// Opens the configured WaOS shell surface and mounts the unified `MultiViewApp`.
pub fn mount_shell(
    app: &mut App,
    surface: ShellSurface,
    guest_views: Entity<GuestViews>,
    prompter: Arc<WaftPrompter>,
) {
    install_cupertino_icon_font(app);

    let is_macos = cfg!(target_os = "macos");
    let launcher_for_close = match &surface {
        ShellSurface::Direct => None,
        ShellSurface::Desktop { launcher, .. } => {
            let config = WindowConfig {
                title: "WaOS".to_owned(),
                size: [720.0, 480.0],
                background: if is_macos {
                    WindowBackground::Blurred
                } else {
                    WindowBackground::Solid
                },
                macos: MacosWindowConfig {
                    title_bar: MacosTitleBar::Hidden {
                        height: UNIFIED_TOOLBAR_HEIGHT,
                    },
                },
                ..WindowConfig::default()
            };
            if let Err(err) = app
                .platform()
                .request_view(config, Some(LAUNCHER_VIEW_TAG.to_owned()))
            {
                tracing::error!("failed to open launcher window: {err}");
            } else {
                crate::os::activate_application();
            }
            Some(launcher.clone())
        }
        ShellSurface::Phone { launcher, .. } => {
            if let Some(primary) = app
                .platform()
                .views()
                .into_iter()
                .find(|v| v.initial_data().is_none() && v.request_id().is_none())
            {
                guest_views.update(app, |views, cx| views.bind_deck_host(&primary, cx));
            } else if cfg!(not(any(target_os = "ios", target_os = "android"))) {
                let config = WindowConfig {
                    title: "WaOS".to_owned(),
                    size: PHONE_WINDOW_SIZE,
                    ..WindowConfig::default()
                };
                if let Err(err) = app
                    .platform()
                    .request_view(config, Some(DECK_VIEW_TAG.to_owned()))
                {
                    tracing::error!("failed to open phone deck window: {err}");
                } else {
                    crate::os::activate_application();
                }
            }
            Some(launcher.clone())
        }
    };

    let (desktop_bundle, phone_bundle) = match surface {
        ShellSurface::Direct => (None, None),
        ShellSurface::Desktop { launcher, sources } => (Some((launcher, sources)), None),
        ShellSurface::Phone {
            launcher,
            sources,
            deck,
            prompt_overlay,
            ios_signing,
        } => (
            None,
            Some((launcher, sources, deck, prompt_overlay, ios_signing)),
        ),
    };

    let close_prompter = prompter.clone();
    let views = MultiViewApp::new(move |app, view| {
        if view.initial_data().as_deref() == Some(LAUNCHER_VIEW_TAG) {
            let (state, sources) = desktop_bundle.as_ref()?;
            return Some(themed_root(
                LauncherReader {
                    state: state.clone(),
                    sources: sources.clone(),
                    view_id: view.id(),
                    window: view.window(),
                    has_vibrancy: is_macos,
                    inset_traffic_lights: is_macos,
                }
                .into_widget(),
            ));
        }

        // An untagged view is the deck's unless the deck is shown in another: a duplicate WaOS
        // window (iPadOS New Window), which `GuestViews` closes, shows nothing.
        let is_deck_view = view.initial_data().as_deref() == Some(DECK_VIEW_TAG)
            || phone_bundle.as_ref().is_some_and(|(_, _, deck, _, _)| {
                view.initial_data().is_none()
                    && view.request_id().is_none()
                    && deck
                        .read(app)
                        .host_view_id()
                        .is_none_or(|host| host == view.id())
            });
        if is_deck_view {
            let (launcher, sources, deck, prompt_overlay, ios_signing) = phone_bundle.as_ref()?;
            return Some(themed_root(
                DeckReader {
                    launcher: launcher.clone(),
                    sources: sources.clone(),
                    deck: deck.clone(),
                    guest_views: guest_views.clone(),
                    prompt_overlay: prompt_overlay.clone(),
                    ios_signing: ios_signing.clone(),
                    prompter: prompter.clone(),
                    host_view_id: view.id(),
                }
                .into_widget(),
            ));
        }

        if let Some(prompt_id) = WaftPrompter::parse_view_tag(view.initial_data().as_deref()) {
            let model = prompter.model(prompt_id)?;
            let icon_bytes = desktop_bundle
                .as_ref()
                .and_then(|(l, _)| l.read(app).icon_for(&model.requester));
            let view_id = view.id();
            let allow_prompter = prompter.clone();
            let deny_prompter = prompter.clone();
            return Some(themed_root(
                PermissionDialog {
                    model,
                    icon_bytes,
                    presentation: PermissionPresentation::DesktopWindow,
                    window: view.window(),
                    on_allow: Listener::new(move |app| {
                        allow_prompter.resolve(prompt_id, Decision::Allow, app, Some(view_id));
                    }),
                    on_deny: Listener::new(move |app| {
                        deny_prompter.resolve(prompt_id, Decision::Deny, app, Some(view_id));
                    }),
                }
                .into_widget(),
            ));
        }

        if guest_views.read(app).is_guest_view(view.id()) {
            // Android tasks and iPadOS scenes show their app's permission prompts over its view.
            let is_mobile_window = cfg!(any(target_os = "android", target_os = "ios"));
            let mobile_overlay = if is_mobile_window {
                phone_bundle
                    .as_ref()
                    .map(|(launcher, _, _, prompt_overlay, _)| {
                        (launcher.clone(), prompt_overlay.clone(), prompter.clone())
                    })
            } else {
                None
            };
            let reader = GuestCanvasReader {
                guest_views: guest_views.clone(),
                view_id: view.id(),
                mobile_overlay,
            }
            .into_widget();
            return Some(if is_mobile_window {
                themed_root(reader)
            } else {
                reader
            });
        }

        None
    })
    .on_close_requested(Rc::new(move |app, view| {
        let tag = view.initial_data();
        if matches!(
            tag.as_deref(),
            Some(LAUNCHER_VIEW_TAG) | Some(DECK_VIEW_TAG)
        ) {
            if let Some(state) = &launcher_for_close {
                state.read(app).stop_all();
            }
            if let Some(exit) = app.platform().app_exit() {
                exit.quit(0);
            } else {
                std::process::exit(0);
            }
            return;
        }
        if let Some(prompt_id) = WaftPrompter::parse_view_tag(tag.as_deref()) {
            close_prompter.resolve(prompt_id, Decision::Deny, app, Some(view.id()));
        }
    }));
    run_widget(app, views.into_widget());
}

/// Wraps a top-level view in `CupertinoApp` with `fullscreen_dialog(true)` on its root route so
/// `CupertinoPageRoute`'s translucent transition barrier (`0x18000000`) is not painted behind
/// transparent or macOS vibrancy windows, and sets the root route title (`"WaOS"`) so pushed
/// pages automatically show `< WaOS` in their Cupertino back button.
fn themed_root(child: WidgetRef) -> WidgetRef {
    CupertinoApp::new()
        .debug_show_checked_mode_banner(false)
        .on_generate_route(move |app, settings| {
            let content = child.clone();
            let route = CupertinoPageRoute::new(app, Rc::new(move |_, _| content.clone()))
                .title(app, "WaOS".to_owned())
                .fullscreen_dialog(app, true)
                .settings(app, RouteSettingsRef::Settings(settings.clone()));
            Some(route.into_erased())
        })
        .into_widget()
}

/// Thin reactive bridge reading `Entity<LauncherState>` and feeding values + callbacks into
/// [`LauncherPage`]. Secondary routes (`Packages`, `PackageDetail`, `Sources`) push through
/// Waft's `Navigator` rather than layering modal booleans inside `LauncherPage`.
struct LauncherReader {
    state: Entity<LauncherState>,
    sources: Entity<SourcesState>,
    view_id: ViewId,
    window: Option<WindowRef>,
    has_vibrancy: bool,
    inset_traffic_lights: bool,
}

impl fmt::Debug for LauncherReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LauncherReader").finish_non_exhaustive()
    }
}

impl StatelessWidget for LauncherReader {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let model = self.state.read(app).model();
        let add_state = self.state.clone();
        let view_id = self.view_id;
        let launch_state = self.state.clone();
        let launch_from_store = self.state.clone();
        let stop_state = self.state.clone();
        let remove_state = self.state.clone();
        let dismiss_state = self.state.clone();

        let store_ctx = StoreRouteContext {
            sources: self.sources.clone(),
            chrome: PageChrome::Desktop {
                window: self.window.clone(),
                inset_traffic_lights: self.inset_traffic_lights,
                has_vibrancy: self.has_vibrancy,
            },
            on_open_app: Rc::new(move |app, id| {
                launch_from_store.update(app, |s, cx| s.launch_or_focus(id, cx));
            }),
            on_install_file: Listener::new(move |app| {
                add_state.update(app, |s, cx| s.pick_and_add_wasm(Some(view_id), cx));
            }),
        };

        LauncherPage {
            model,
            window: self.window.clone(),
            has_vibrancy: self.has_vibrancy,
            inset_traffic_lights: self.inset_traffic_lights,
            on_open_packages: Listener::new(move |app| {
                push_packages_page(app, context, store_ctx.clone());
            }),
            on_launch_or_focus: Rc::new(move |app, id| {
                launch_state.update(app, |s, cx| s.launch_or_focus(id, cx));
            }),
            on_stop: Rc::new(move |app, id| {
                stop_state.update(app, |s, cx| s.stop(&id, cx));
            }),
            on_remove: Rc::new(move |app, id| {
                remove_state.update(app, |s, cx| s.remove(&id, cx));
            }),
            on_dismiss_error: Listener::new(move |app| {
                dismiss_state.update(app, |s, cx| s.dismiss_error(cx));
            }),
        }
        .into_widget()
    }
}

/// Thin reactive bridge reading `Entity<GuestViews>` so cursor updates rebuild `ProgramCanvas`.
///
/// On Android multi-task activities and iPadOS window scenes, renders the guest canvas
/// edge-to-edge (forwarding real `padding`/`view_insets` in `ViewMetrics`, matching Deck tabs) and
/// overlays any active mobile permission prompt directly above the requesting app's window.
struct GuestCanvasReader {
    guest_views: Entity<GuestViews>,
    view_id: ViewId,
    mobile_overlay: Option<(
        Entity<LauncherState>,
        Entity<PromptOverlay>,
        Arc<WaftPrompter>,
    )>,
}

impl fmt::Debug for GuestCanvasReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestCanvasReader")
            .field("view_id", &self.view_id)
            .finish()
    }
}

impl StatelessWidget for GuestCanvasReader {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        // Subscribe to Waft's `WindowScope` so macOS occlusion / minimize / restore / move
        // changes immediately push authoritative `in_sight` into `FrameScheduler` and `Lifecycle`.
        if let Some(window) = waft::WindowScope::maybe_of(app, context) {
            let in_sight = !window.is_minimized() && !window.is_occluded();
            self.guest_views.update(app, |views, cx| {
                views.on_native_window_visibility_changed(self.view_id, in_sight, cx);
            });
        }

        let mut canvas = match self
            .guest_views
            .read(app)
            .canvas_for_waft_view(self.view_id)
        {
            Some(handle) => ProgramCanvas::new(handle).into_widget(),
            None => waft::SizedBox::new().into_widget(),
        };

        if let Some((logical_id, emulation)) = self
            .guest_views
            .read(app)
            .emulation_for_waft_view(self.view_id)
            && emulation.ignore_physical_input
        {
            let views = self.guest_views.clone();
            canvas = InputLockOverlay {
                child: canvas,
                on_unlock: Listener::new(move |app| {
                    views.update(app, |gv, cx| {
                        gv.apply_emulation(logical_id, EmulationPatch::clear(), cx);
                    });
                }),
            }
            .into_widget();
        }

        let Some((launcher, prompt_overlay, prompter)) = &self.mobile_overlay else {
            return canvas;
        };

        let owner_app_id = self
            .guest_views
            .read(app)
            .app_id_for_waft_view(self.view_id)
            .map(str::to_owned);
        let theme = WaosTheme::from_context(app, context);
        let mut layers = vec![canvas];
        if let Some((prompt_id, model)) = prompt_overlay
            .read(app)
            .current()
            .filter(|(_, m)| owner_app_id.as_deref() == Some(m.requester.as_str()))
            .map(|(id, m)| (id, m.clone()))
        {
            let icon_bytes = launcher.read(app).icon_for(&model.requester);
            let allow_prompter = prompter.clone();
            let deny_prompter = prompter.clone();
            layers.push(
                PermissionDialog {
                    model,
                    icon_bytes,
                    presentation: PermissionPresentation::ModalOverlay,
                    window: None,
                    on_allow: Listener::new(move |app| {
                        allow_prompter.resolve(prompt_id, Decision::Allow, app, None);
                    }),
                    on_deny: Listener::new(move |app| {
                        deny_prompter.resolve(prompt_id, Decision::Deny, app, None);
                    }),
                }
                .into_widget(),
            );
        }

        DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg))
            .child(Stack::new().fit(StackFit::Expand).children(layers))
            .into_widget()
    }
}
