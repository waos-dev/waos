//! WaOS's own settings at a desktop's width, in Fluent's controls: Back to the settings' first
//! page and the page's title, then a settings card for each setting this system offers, its name
//! over what it does and its control at the end: whether apps show inside WaOS, whether
//! WaOS is kept in the Dock or the taskbar, whether WaOS reaches the phone's files, with
//! the button that opens the system's page for it, whether apps run interpreted where WaOS cannot
//! sign their native code, with the link to how apps run at full speed, and whether computers on the network may reach
//! WaOS's dev server, with, while they may, the button that shows a code to pair one with and the
//! computers paired, each with a button that removes it.
//!
//! It shows what it is handed and keeps nothing of its own.

use waft::{App, BuildContext, Listener, StatelessWidget, WidgetRef};
use waft_winui::ThemeResources;

#[cfg(desktop)]
use super::fluent_page::{ListRow, list_block};
use super::fluent_page::{
    Start, card_button, card_switch, page, setting_card, setting_card_learning_more,
};
use super::{GeneralSettings, SettingsCallbacks};
use crate::ui::library::words;

/// WaOS's own settings, in Fluent's controls.
#[derive(Debug)]
pub(crate) struct FluentGeneralSettings {
    pub(crate) settings: GeneralSettings,
    pub(crate) callbacks: SettingsCallbacks,
}

impl StatelessWidget for FluentGeneralSettings {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let resources = ThemeResources::of(app, context);
        let shown = Shown {
            settings: self.settings.clone(),
            callbacks: self.callbacks.clone(),
        };
        let cards = [
            shown.where_programs_open(),
            shown.where_waos_stays(app),
            shown.phone_files(),
            shown.runs_interpreted(),
        ]
        .into_iter()
        .flatten();
        #[cfg(desktop)]
        let cards = cards.chain(shown.developer_access(&resources));
        let cards: Vec<WidgetRef> = cards.collect();
        page(&self.callbacks, &resources, &[words::WAOS_SETTINGS], cards)
    }
}

/// What one build of the page reads and writes.
struct Shown {
    settings: GeneralSettings,
    callbacks: SettingsCallbacks,
}

impl Shown {
    /// Where WaOS offers the choice, whether apps open in the deck's tabs, over what the choice
    /// does.
    fn where_programs_open(&self) -> Option<WidgetRef> {
        let in_tabs = self.settings.in_tabs?;
        let on_show_inside_waos = std::rc::Rc::clone(&self.callbacks.on_show_inside_waos);
        let toggle = card_switch(in_tabs, move |app, in_tabs| {
            on_show_inside_waos(app, in_tabs)
        });
        Some(self.setting(
            words::PROGRAMS_INSIDE_WAOS,
            words::PROGRAMS_INSIDE_WAOS_DETAIL,
            toggle,
        ))
    }

    /// In a desktop's launcher, whether WaOS is kept in the Dock or the taskbar, over what
    /// turning it off does.
    fn where_waos_stays(&self, app: &App) -> Option<WidgetRef> {
        let kept = self.settings.kept_in_dock?;
        let platform = app.platform().target_platform();
        let on_keep_in_dock = std::rc::Rc::clone(&self.callbacks.on_keep_in_dock);
        let toggle = card_switch(kept, move |app, kept| on_keep_in_dock(app, kept));
        Some(self.setting(
            words::keep_in_dock(platform),
            words::keep_in_dock_detail(platform),
            toggle,
        ))
    }

    /// Where WaOS reaches the phone's files only as the user allows, whether it may, and a
    /// button that opens the system's page for it.
    fn phone_files(&self) -> Option<WidgetRef> {
        let reachable = self.settings.phone_files_reachable?;
        let open = self.callbacks.on_open_phone_files_page.clone();
        let said = if reachable {
            words::PHONE_FILES_ON
        } else {
            words::PHONE_FILES_OFF
        };
        let button = card_button(words::OPEN_ANDROID_SETTINGS, open);
        Some(self.setting(words::PHONE_FILES, said, button))
    }

    /// Where WaOS cannot sign apps' native code, whether apps run interpreted, many times slower,
    /// over what that does and the link to how apps run at full speed.
    fn runs_interpreted(&self) -> Option<WidgetRef> {
        let on = self.settings.runs_interpreted?;
        let on_run_interpreted = std::rc::Rc::clone(&self.callbacks.on_run_interpreted);
        let toggle = card_switch(on, move |app, on| on_run_interpreted(app, on));
        let on_learn_more = std::rc::Rc::clone(&self.callbacks.on_learn_more);
        let learn_more = Listener::new(move |app| on_learn_more(app, words::FULL_SPEED_HELP));
        Some(setting_card_learning_more(
            Start::Edge,
            words::RUN_APPS_INTERPRETED,
            words::RUN_APPS_INTERPRETED_DETAIL,
            learn_more,
            toggle,
        ))
    }

    #[cfg(desktop)]
    /// Where WaOS offers it, whether computers on the network may reach WaOS's dev server, over
    /// what that does and whether it listens; and while they may, pairing a computer and the
    /// computers paired.
    fn developer_access(&self, resources: &ThemeResources) -> Vec<WidgetRef> {
        let Some(on) = self.settings.developer_access else {
            return Vec::new();
        };
        let on_developer_access = std::rc::Rc::clone(&self.callbacks.on_developer_access);
        let toggle = card_switch(on, move |app, on| on_developer_access(app, on));
        let switch = self.setting(
            words::DEVELOPER_ACCESS,
            &self.settings.developer_access_said,
            toggle,
        );
        if !on {
            return vec![switch];
        }
        let pairing = self.pairing(self.settings.pairing_code.as_deref());
        vec![
            switch,
            pairing,
            self.paired_computers(&self.settings.paired_computers, resources),
        ]
    }

    #[cfg(desktop)]
    /// The code shown for a computer to pair with, or the button that shows one.
    fn pairing(&self, code: Option<&str>) -> WidgetRef {
        let show = self.callbacks.on_show_pairing_code.clone();
        let said = match code {
            Some(code) => words::pairing_code(code),
            None => words::PAIR_A_COMPUTER_DETAIL.to_owned(),
        };
        let button = card_button(words::SHOW_A_CODE, show);
        self.setting(words::PAIR_A_COMPUTER, &said, button)
    }

    #[cfg(desktop)]
    /// The computers `paired`, each with the button that removes it; or that there are none.
    fn paired_computers(&self, paired: &[String], resources: &ThemeResources) -> WidgetRef {
        let detail = paired.is_empty().then_some(words::NO_PAIRED_COMPUTERS);
        let rows = paired
            .iter()
            .map(|name| {
                let (on_remove, removed) = (
                    std::rc::Rc::clone(&self.callbacks.on_remove_paired_computer),
                    name.clone(),
                );
                let remove = waft::Listener::new(move |app| on_remove(app, removed.clone()));
                ListRow {
                    text: name.clone(),
                    control: Some(card_button(words::REMOVE, remove)),
                }
            })
            .collect();
        list_block(
            resources,
            Start::Edge,
            words::PAIRED_COMPUTERS,
            detail,
            None,
            rows,
        )
    }

    /// A setting's card: its `name` over what it does, and its `control`.
    fn setting(&self, name: &str, detail: &str, control: WidgetRef) -> WidgetRef {
        setting_card(Start::Edge, name, Some(detail), Some(control))
    }
}
