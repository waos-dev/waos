//! The settings' pages that lead to others, at a desktop's width, in Fluent's controls, as
//! Windows's Settings leads to its pages: a settings card to click for each place, its icon, its
//! name and what it holds. The first page leads to General, where this system has settings of
//! WaOS's own, to Permissions, and, under Apps, to each installed app; Permissions leads to
//! each permission, saying what its default is.
//!
//! They show what they are handed and keep nothing of their own.

use waft::{App, BuildContext, StatelessWidget, WidgetRef};
use waft_winui::{FluentSymbol, ThemeResources};

use super::fluent_page::{Start, heading, link_card, page, permission_symbol};
use super::{SettingsCallbacks, SettingsRoot};
use crate::logic::permissions::Permission;
use crate::state::library::SettingsPage;
use crate::ui::library::words;

/// The settings' first page, in Fluent's controls.
#[derive(Debug)]
pub(crate) struct FluentSettingsRoot {
    pub(crate) root: SettingsRoot,
    pub(crate) callbacks: SettingsCallbacks,
}

impl StatelessWidget for FluentSettingsRoot {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let resources = ThemeResources::of(app, context);
        let on_show_page = &self.callbacks.on_show_page;
        let mut rows = Vec::new();
        if self.root.waos_has_settings {
            rows.push(link_card(
                on_show_page,
                Start::symbol(FluentSymbol::Settings),
                words::WAOS_SETTINGS,
                Some(words::WAOS_SETTINGS_DETAIL),
                SettingsPage::General,
            ));
        }
        rows.push(link_card(
            on_show_page,
            Start::symbol(FluentSymbol::Shield),
            words::PERMISSIONS,
            Some(words::PERMISSIONS_DETAIL),
            SettingsPage::Permissions,
        ));
        let apps = self.root.apps.clone();
        if !apps.is_empty() {
            rows.push(heading(words::APPS, &resources));
        }
        for listed in apps {
            rows.push(link_card(
                on_show_page,
                Start::app_icon(listed.icon),
                &listed.name,
                None,
                SettingsPage::App(listed.id),
            ));
        }
        page(&self.callbacks, &resources, &[words::SETTINGS], rows)
    }
}

/// The list of permissions, each leading to its page saying what its default holds, in Fluent's
/// controls.
#[derive(Debug)]
pub(crate) struct FluentPermissions {
    pub(crate) defaults: Vec<(Permission, String)>,
    pub(crate) callbacks: SettingsCallbacks,
}

impl StatelessWidget for FluentPermissions {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let resources = ThemeResources::of(app, context);
        let rows = (self.defaults.iter())
            .map(|(permission, default)| {
                link_card(
                    &self.callbacks.on_show_page,
                    Start::symbol(permission_symbol(*permission)),
                    words::permission_name(*permission),
                    Some(default),
                    SettingsPage::Permission(*permission),
                )
            })
            .collect();
        page(&self.callbacks, &resources, &[words::PERMISSIONS], rows)
    }
}
