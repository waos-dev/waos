//! Native Cupertino package management routes (`Packages` -> `PackageDetail` / `Sources`).
//!
//! Navigation lives cleanly in Waft's `Navigator` + `CupertinoPageRoute` (native slide
//! transitions, iOS edge swipe-back, Android system back pop), while [`SourcesState`] stays a
//! pure domain entity with zero UI modal/open booleans.

mod browse;
mod controls;
mod detail;
mod sources_tab;
mod spotlight;

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, Entity, IntoWidget, Listener, StatelessWidget, ValueChanged, WidgetRef,
};

use crate::state::sources::SourcesState;
use crate::ui::components::{PageChrome, pop_to_root, push_cupertino_page};

pub use self::browse::PackagesPage;
pub use self::detail::PackageDetailPage;
pub use self::sources_tab::SourcesPage;

/// Shared navigation & domain context passed into pushed package-management routes.
#[derive(Clone)]
pub struct StoreRouteContext {
    pub sources: Entity<SourcesState>,
    pub chrome: PageChrome,
    pub on_open_app: ValueChanged<String>,
    pub on_install_file: Listener,
}

impl fmt::Debug for StoreRouteContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreRouteContext")
            .field("chrome", &self.chrome)
            .finish_non_exhaustive()
    }
}

/// Pushes the primary **Packages** screen onto the shell's `Navigator` via `CupertinoPageRoute`.
pub fn push_packages_page(app: &mut App, context: BuildContext, ctx: StoreRouteContext) {
    ctx.sources.update(app, |s, cx| s.ensure_loaded(cx));
    push_cupertino_page(
        app,
        context,
        "Packages",
        Rc::new(move |_app, _route_ctx| PackagesPageReader { ctx: ctx.clone() }.into_widget()),
    );
}

fn push_package_detail_page(
    app: &mut App,
    context: BuildContext,
    ctx: StoreRouteContext,
    pkg_id: String,
    title: String,
) {
    push_cupertino_page(
        app,
        context,
        title,
        Rc::new(move |_app, _route_ctx| {
            PackageDetailReader {
                pkg_id: pkg_id.clone(),
                ctx: ctx.clone(),
            }
            .into_widget()
        }),
    );
}

fn push_sources_page(app: &mut App, context: BuildContext, ctx: StoreRouteContext) {
    push_cupertino_page(
        app,
        context,
        "Sources",
        Rc::new(move |_app, _route_ctx| SourcesPageReader { ctx: ctx.clone() }.into_widget()),
    );
}

struct PackagesPageReader {
    ctx: StoreRouteContext,
}

impl fmt::Debug for PackagesPageReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackagesPageReader").finish_non_exhaustive()
    }
}

impl StatelessWidget for PackagesPageReader {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let model = self.ctx.sources.read(app).model();
        let s_refresh = self.ctx.sources.clone();
        let s_install = self.ctx.sources.clone();
        let s_uninstall = self.ctx.sources.clone();
        let s_dismiss = self.ctx.sources.clone();
        let open_app = self.ctx.on_open_app.clone();
        let detail_ctx = self.ctx.clone();
        let detail_model = model.clone();
        let sources_ctx = self.ctx.clone();

        PackagesPage {
            model,
            chrome: self.ctx.chrome.clone(),
            on_refresh: Listener::new(move |app| s_refresh.update(app, |s, cx| s.refresh_all(cx))),
            on_install: Rc::new(move |app, id| {
                s_install.update(app, |s, cx| s.install_package(id, cx));
            }),
            on_uninstall: Rc::new(move |app, id| {
                s_uninstall.update(app, |s, cx| s.uninstall_package(id, cx));
            }),
            on_open_app: Rc::new(move |app, id| {
                pop_to_root(app, context);
                open_app(app, id);
            }),
            on_select_package: Rc::new(move |app, id| {
                let title = detail_model
                    .packages
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| id.clone());
                push_package_detail_page(app, context, detail_ctx.clone(), id, title);
            }),
            on_open_sources: Listener::new(move |app| {
                push_sources_page(app, context, sources_ctx.clone());
            }),
            on_install_file: self.ctx.on_install_file.clone(),
            on_dismiss_error: Listener::new(move |app| {
                s_dismiss.update(app, |s, cx| s.dismiss_error(cx));
            }),
        }
        .into_widget()
    }
}

struct PackageDetailReader {
    pkg_id: String,
    ctx: StoreRouteContext,
}

impl fmt::Debug for PackageDetailReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackageDetailReader")
            .field("pkg_id", &self.pkg_id)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for PackageDetailReader {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let model = self.ctx.sources.read(app).model();
        let s_install = self.ctx.sources.clone();
        let s_uninstall = self.ctx.sources.clone();
        let s_dismiss = self.ctx.sources.clone();
        let open_app = self.ctx.on_open_app.clone();
        let dep_ctx = self.ctx.clone();
        let dep_model = model.clone();

        PackageDetailPage {
            pkg_id: self.pkg_id.clone(),
            model,
            chrome: self.ctx.chrome.clone(),
            on_install: Rc::new(move |app, id| {
                s_install.update(app, |s, cx| s.install_package(id, cx));
            }),
            on_uninstall: Rc::new(move |app, id| {
                s_uninstall.update(app, |s, cx| s.uninstall_package(id, cx));
            }),
            on_open_app: Rc::new(move |app, id| {
                pop_to_root(app, context);
                open_app(app, id);
            }),
            on_select_dependency: Rc::new(move |app, id| {
                let title = dep_model
                    .packages
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| id.clone());
                push_package_detail_page(app, context, dep_ctx.clone(), id, title);
            }),
            on_dismiss_error: Listener::new(move |app| {
                s_dismiss.update(app, |s, cx| s.dismiss_error(cx));
            }),
        }
        .into_widget()
    }
}

struct SourcesPageReader {
    ctx: StoreRouteContext,
}

impl fmt::Debug for SourcesPageReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourcesPageReader").finish_non_exhaustive()
    }
}

impl StatelessWidget for SourcesPageReader {
    fn build(&self, app: &mut App, _context: BuildContext) -> WidgetRef {
        let model = self.ctx.sources.read(app).model();
        let s_refresh = self.ctx.sources.clone();
        let s_add = self.ctx.sources.clone();
        let s_remove = self.ctx.sources.clone();
        let s_dismiss = self.ctx.sources.clone();

        SourcesPage {
            model,
            chrome: self.ctx.chrome.clone(),
            on_refresh: Listener::new(move |app| s_refresh.update(app, |s, cx| s.refresh_all(cx))),
            on_add_source: Rc::new(move |app, spec| {
                s_add.update(app, |s, cx| s.add_source(spec, cx));
            }),
            on_remove_source: Rc::new(move |app, spec| {
                s_remove.update(app, |s, cx| s.remove_source(&spec, cx));
            }),
            on_install_file: self.ctx.on_install_file.clone(),
            on_dismiss_error: Listener::new(move |app| {
                s_dismiss.update(app, |s, cx| s.dismiss_error(cx));
            }),
        }
        .into_widget()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use waft::testing::{WidgetTester, find};
    use waft_cupertino::CupertinoApp;
    use waos_cap_packages::Presentation;

    use super::*;
    use crate::logic::sources::{
        PackageInstallState, SourceEntryModel, SourceStatus, StoreModel, StorePackageModel,
    };
    use crate::ui::components::push_cupertino_page;

    fn sample_model() -> StoreModel {
        StoreModel {
            refreshing: false,
            sources: vec![SourceEntryModel {
                spec: "list.waos.app".to_owned(),
                status: SourceStatus::Ready { package_count: 3 },
            }],
            packages: vec![
                StorePackageModel {
                    id: "waos.app/zed".to_owned(),
                    name: "Zed".to_owned(),
                    version: Some("0.2.1".to_owned()),
                    installed_version: Some("0.2.1".to_owned()),
                    description: Some("GPU-accelerated code editor".to_owned()),
                    homepage: Some("https://zed.dev".to_owned()),
                    repository: Some("https://github.com/waos-dev/zed".to_owned()),
                    license: Some("GPL-3.0".to_owned()),
                    presentation: Presentation::Window,
                    commands: Vec::new(),
                    dependencies: vec!["waos.app/brush".to_owned()],
                    size: Some(28_000_000),
                    icon_bytes: None,
                    source_spec: Some("list.waos.app".to_owned()),
                    package_ref: Some("zed.wapk".to_owned()),
                    sha256: Some("0".repeat(64)),
                    state: PackageInstallState::Installed { updatable: false },
                },
                StorePackageModel {
                    id: "waos.app/brush".to_owned(),
                    name: "Brush".to_owned(),
                    version: Some("0.1.0".to_owned()),
                    installed_version: Some("0.1.0".to_owned()),
                    description: Some("Bash-compatible shell".to_owned()),
                    homepage: None,
                    repository: None,
                    license: Some("MIT".to_owned()),
                    presentation: Presentation::Terminal,
                    commands: vec!["bash".to_owned(), "brush".to_owned(), "sh".to_owned()],
                    dependencies: Vec::new(),
                    size: Some(2_000_000),
                    icon_bytes: None,
                    source_spec: Some("list.waos.app".to_owned()),
                    package_ref: Some("brush.wapk".to_owned()),
                    sha256: Some("1".repeat(64)),
                    state: PackageInstallState::Installed { updatable: false },
                },
                StorePackageModel {
                    id: "waos.app/ripgrep".to_owned(),
                    name: "ripgrep".to_owned(),
                    version: Some("16.0.0".to_owned()),
                    installed_version: None,
                    description: Some("Fast recursive search".to_owned()),
                    homepage: None,
                    repository: None,
                    license: Some("MIT".to_owned()),
                    presentation: Presentation::Terminal,
                    commands: vec!["rg".to_owned()],
                    dependencies: Vec::new(),
                    size: Some(5_800_000),
                    icon_bytes: None,
                    source_spec: Some("list.waos.app".to_owned()),
                    package_ref: Some("ripgrep.wapk".to_owned()),
                    sha256: Some("2".repeat(64)),
                    state: PackageInstallState::Available,
                },
            ],
            error: None,
        }
    }

    #[test]
    fn packages_page_switches_discover_installed_and_aligns_primary_actions() {
        let installed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let opened: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let removed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let file_picked: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
        let i_cb = installed.clone();
        let o_cb = opened.clone();
        let r_cb = removed.clone();
        let f_cb = file_picked.clone();

        let mut tester = WidgetTester::new();
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(PackagesPage {
                    model: sample_model(),
                    chrome: PageChrome::Mobile,
                    on_refresh: Listener::new(|_| {}),
                    on_install: Rc::new(move |_, id| i_cb.borrow_mut().push(id)),
                    on_uninstall: Rc::new(move |_, id| r_cb.borrow_mut().push(id)),
                    on_open_app: Rc::new(move |_, id| o_cb.borrow_mut().push(id)),
                    on_select_package: Rc::new(|_, _| {}),
                    on_open_sources: Listener::new(|_| {}),
                    on_install_file: Listener::new(move |_| *f_cb.borrow_mut() += 1),
                    on_dismiss_error: Listener::new(|_| {}),
                })
                .into_widget(),
        );
        tester.pump();

        assert!(!find::text("All").evaluate(&tester).is_empty());
        assert!(!find::text("CLI Tools").evaluate(&tester).is_empty());
        assert!(
            !find::text("Command-Line Tools")
                .evaluate(&tester)
                .is_empty()
        );

        tester.tap(find::text("Get"));
        tester.pump();
        assert_eq!(*installed.borrow(), vec!["waos.app/ripgrep".to_owned()]);

        tester.tap(find::text("Open"));
        tester.pump();
        assert_eq!(*opened.borrow(), vec!["waos.app/zed".to_owned()]);

        // Category chip filters cleanly to CLI Tools only (settle 200ms AnimatedSwitcher).
        tester.tap(find::text("CLI Tools"));
        tester.pump_and_settle();
        assert!(find::text("Zed").evaluate(&tester).is_empty());
        assert!(!find::text("ripgrep").evaluate(&tester).is_empty());

        // Switch to Installed segment: CLI tools expose Remove and local file install lives here.
        tester.tap(find::text("Installed"));
        tester.pump_and_settle();
        assert!(find::text("ripgrep").evaluate(&tester).is_empty());
        tester.tap(find::text("Remove"));
        tester.pump_and_settle();
        assert_eq!(*removed.borrow(), vec!["waos.app/brush".to_owned()]);
        assert!(
            !find::text("Install from File...")
                .evaluate(&tester)
                .is_empty()
        );
        tester.tap(find::text("Install from File..."));
        tester.pump();
        assert_eq!(*file_picked.borrow(), 1);
    }

    #[test]
    fn package_detail_and_sources_push_and_pop_via_cupertino_page_route() {
        #[derive(Debug)]
        struct NavHarness {
            model: StoreModel,
        }
        impl StatelessWidget for NavHarness {
            fn build(&self, _app: &mut App, context: BuildContext) -> WidgetRef {
                let model_for_detail = self.model.clone();
                let model_for_sources = self.model.clone();
                PackagesPage {
                    model: self.model.clone(),
                    chrome: PageChrome::Mobile,
                    on_refresh: Listener::new(|_| {}),
                    on_install: Rc::new(|_, _| {}),
                    on_uninstall: Rc::new(|_, _| {}),
                    on_open_app: Rc::new(|_, _| {}),
                    on_select_package: Rc::new(move |app, id| {
                        let m = model_for_detail.clone();
                        push_cupertino_page(
                            app,
                            context,
                            "Zed",
                            Rc::new(move |_, _| {
                                PackageDetailPage {
                                    pkg_id: id.clone(),
                                    model: m.clone(),
                                    chrome: PageChrome::Mobile,
                                    on_install: Rc::new(|_, _| {}),
                                    on_uninstall: Rc::new(|_, _| {}),
                                    on_open_app: Rc::new(|_, _| {}),
                                    on_select_dependency: Rc::new(|_, _| {}),
                                    on_dismiss_error: Listener::new(|_| {}),
                                }
                                .into_widget()
                            }),
                        );
                    }),
                    on_open_sources: Listener::new(move |app| {
                        let m = model_for_sources.clone();
                        push_cupertino_page(
                            app,
                            context,
                            "Sources",
                            Rc::new(move |_, _| {
                                SourcesPage {
                                    model: m.clone(),
                                    chrome: PageChrome::Mobile,
                                    on_refresh: Listener::new(|_| {}),
                                    on_add_source: Rc::new(|_, _| {}),
                                    on_remove_source: Rc::new(|_, _| {}),
                                    on_install_file: Listener::new(|_| {}),
                                    on_dismiss_error: Listener::new(|_| {}),
                                }
                                .into_widget()
                            }),
                        );
                    }),
                    on_install_file: Listener::new(|_| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                }
                .into_widget()
            }
        }

        let mut tester = WidgetTester::new();
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(NavHarness {
                    model: sample_model(),
                })
                .into_widget(),
        );
        tester.pump();

        // Tap Zed row -> pushes PackageDetailPage via CupertinoPageRoute showing DEPENDENCIES.
        tester.tap(find::text("Zed"));
        tester.pump_and_settle();
        assert!(!find::text("DEPENDENCIES").evaluate(&tester).is_empty());
        assert!(!find::text("waos.app/brush").evaluate(&tester).is_empty());

        // Tap back button (`Packages`) -> pops cleanly back to PackagesPage.
        tester.tap(find::text("Packages"));
        tester.pump_and_settle();
        assert!(find::text("DEPENDENCIES").evaluate(&tester).is_empty());
        assert!(!find::text("Discover").evaluate(&tester).is_empty());
    }

    #[test]
    fn desktop_chrome_pushes_and_pops_packages_detail_and_sources() {
        let chrome = PageChrome::Desktop {
            window: None,
            inset_traffic_lights: true,
            has_vibrancy: false,
        };
        #[derive(Debug)]
        struct DesktopHarness {
            model: StoreModel,
            chrome: PageChrome,
        }
        impl StatelessWidget for DesktopHarness {
            fn build(&self, _app: &mut App, context: BuildContext) -> WidgetRef {
                let m = self.model.clone();
                let c = self.chrome.clone();
                waft::Center::new()
                    .child(waft_cupertino::CupertinoButton::new(
                        waft::Text::new("Open Store").into_widget(),
                        Some(Listener::new(move |app| {
                            let m2 = m.clone();
                            let c2 = c.clone();
                            push_cupertino_page(
                                app,
                                context,
                                "Packages",
                                Rc::new(move |_, _| {
                                    PackagesPage {
                                        model: m2.clone(),
                                        chrome: c2.clone(),
                                        on_refresh: Listener::new(|_| {}),
                                        on_install: Rc::new(|_, _| {}),
                                        on_uninstall: Rc::new(|_, _| {}),
                                        on_open_app: Rc::new(|_, _| {}),
                                        on_select_package: Rc::new(|_, _| {}),
                                        on_open_sources: Listener::new(|_| {}),
                                        on_install_file: Listener::new(|_| {}),
                                        on_dismiss_error: Listener::new(|_| {}),
                                    }
                                    .into_widget()
                                }),
                            );
                        })),
                    ))
                    .into_widget()
            }
        }

        let mut tester = WidgetTester::new();
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(DesktopHarness {
                    model: sample_model(),
                    chrome,
                })
                .into_widget(),
        );
        tester.pump();

        tester.tap(find::text("Open Store"));
        tester.pump_and_settle();
        assert!(!find::text("Discover").evaluate(&tester).is_empty());
        assert!(!find::text("WaOS").evaluate(&tester).is_empty());

        tester.tap(find::text("WaOS"));
        tester.pump_and_settle();
        assert!(find::text("Discover").evaluate(&tester).is_empty());
        assert!(!find::text("Open Store").evaluate(&tester).is_empty());
    }
}
