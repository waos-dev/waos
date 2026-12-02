//! WaOS's own settings at a phone's size, in Cupertino's widgets: Back to the settings' first
//! page, then an inset list for each setting this system offers, under its name and over what
//! it does: whether apps show inside WaOS, whether WaOS is kept in the Dock or the taskbar,
//! whether WaOS reaches the phone's files, with the button that opens the system's page for it,
//! whether apps run interpreted or the certificate that signs them, each with the link to how
//! apps run at full speed, and whether computers on the network may reach WaOS's dev server,
//! with, while they may, the button that shows a code to pair one with and the computers paired,
//! each with a button that removes it.
//!
//! It shows what it is handed and keeps nothing of its own.

use std::rc::Rc;

use waft::{
    App, BuildContext, Column, CrossAxisAlignment, EdgeInsetsGeometry, IntoWidget, ListView,
    Listener, Size, SizedBox, StatelessWidget, Task, Text, ValueChanged, WidgetRef,
};
use waft_cupertino::{
    CupertinoButton, CupertinoColors, CupertinoListSection, CupertinoListTile,
    CupertinoNavigationBar, CupertinoPageScaffold, CupertinoSwitch,
    ObstructingPreferredSizeWidgetRef,
};

use super::{GeneralSettings, SettingsCallbacks};
use crate::ui::library::cupertino::{back_to_page_beneath, under_bar};
use crate::ui::library::words;

/// WaOS's own settings, in Cupertino's widgets.
#[derive(Debug)]
pub(crate) struct CupertinoGeneralSettings {
    pub(crate) settings: GeneralSettings,
    pub(crate) callbacks: SettingsCallbacks,
}

impl StatelessWidget for CupertinoGeneralSettings {
    fn build(&self, app: &mut App, _context: BuildContext) -> WidgetRef {
        let sections = [
            self.where_programs_open(),
            self.where_waos_stays(app),
            self.phone_files(),
            self.runs_interpreted(),
            self.signing_certificate(),
        ]
        .into_iter()
        .flatten();
        #[cfg(desktop)]
        let sections = sections.chain(self.developer_access());
        let sections: Vec<WidgetRef> = sections.collect();
        let bar = CupertinoNavigationBar::new()
            .leading(back_to_page_beneath(
                &self.callbacks.on_back,
                words::SETTINGS,
            ))
            .middle(Text::new(words::WAOS_SETTINGS));
        CupertinoPageScaffold::new(under_bar(move |top| {
            ListView::new()
                .padding(EdgeInsetsGeometry::from_ltrb(0.0, top, 0.0, 24.0))
                .children(sections.clone())
                .into_widget()
        }))
        .navigation_bar(ObstructingPreferredSizeWidgetRef::new(bar))
        .background_color(CupertinoColors::SYSTEM_GROUPED_BACKGROUND)
        .into_widget()
    }
}

impl CupertinoGeneralSettings {
    /// Where WaOS offers the choice, whether apps open in the deck's tabs: a row whose switch,
    /// or a tap anywhere on it, changes it.
    fn where_programs_open(&self) -> Option<WidgetRef> {
        let in_tabs = self.settings.in_tabs?;
        let on_show_inside_waos = std::rc::Rc::clone(&self.callbacks.on_show_inside_waos);
        let row = switch_row(words::PROGRAMS_INSIDE_WAOS, in_tabs, on_show_inside_waos);
        Some(section(
            words::WHERE_PROGRAMS_OPEN,
            words::PROGRAMS_INSIDE_WAOS_DETAIL,
            row,
        ))
    }

    /// In a desktop's launcher, whether WaOS is kept in the Dock or the taskbar: a row whose
    /// switch, or a tap anywhere on it, changes it.
    fn where_waos_stays(&self, app: &App) -> Option<WidgetRef> {
        let kept = self.settings.kept_in_dock?;
        let platform = app.platform().target_platform();
        let row = switch_row(
            words::keep_in_dock(platform),
            kept,
            Rc::clone(&self.callbacks.on_keep_in_dock),
        );
        Some(section(
            words::WHERE_WAOS_STAYS,
            words::keep_in_dock_detail(platform),
            row,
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
        let row = button_row(words::OPEN_ANDROID_SETTINGS, open);
        Some(section(words::PHONE_FILES, said, row))
    }

    /// Where WaOS signs apps' native code, the certificate it signs with: its name and its team,
    /// or that there is none, and the link to how apps run at full speed.
    fn signing_certificate(&self) -> Option<WidgetRef> {
        let certificate = self.settings.signing_certificate.as_ref()?;
        let said = match certificate {
            Some(shown) => words::signed_with(&shown.name, &shown.team),
            None => words::NO_CERTIFICATE.to_owned(),
        };
        Some(section_learning_more(
            words::CERTIFICATE,
            &said,
            info_row(words::CERTIFICATE_ROW),
            self.learn_about_full_speed(),
        ))
    }

    /// Where WaOS cannot sign apps' native code, whether apps run interpreted, many times slower:
    /// a row whose switch changes it, over what that does and the link to how apps run at full
    /// speed.
    fn runs_interpreted(&self) -> Option<WidgetRef> {
        let on = self.settings.runs_interpreted?;
        let row = switch_row(
            words::RUN_APPS_INTERPRETED,
            on,
            Rc::clone(&self.callbacks.on_run_interpreted),
        );
        Some(section_learning_more(
            words::RUN_APPS_INTERPRETED,
            words::RUN_APPS_INTERPRETED_DETAIL,
            row,
            self.learn_about_full_speed(),
        ))
    }

    /// Opens the page that says how apps run at full speed.
    fn learn_about_full_speed(&self) -> Listener {
        let on_learn_more = Rc::clone(&self.callbacks.on_learn_more);
        Listener::new(move |app| on_learn_more(app, words::FULL_SPEED_HELP))
    }

    #[cfg(desktop)]
    /// Where WaOS offers it, whether computers on the network may reach WaOS's dev server: a row
    /// whose switch, or a tap anywhere on it, changes it, over what that does and whether it
    /// listens.
    fn developer_access(&self) -> Vec<WidgetRef> {
        let Some(on) = self.settings.developer_access else {
            return Vec::new();
        };
        let row = switch_row(
            words::DEVELOPER_ACCESS,
            on,
            Rc::clone(&self.callbacks.on_developer_access),
        );
        let switch = section(
            words::DEVELOPER_ACCESS,
            &self.settings.developer_access_said,
            row,
        );
        if !on {
            return vec![switch];
        }
        let pairing = self.pairing(self.settings.pairing_code.as_deref());
        vec![
            switch,
            pairing,
            self.paired_computers(&self.settings.paired_computers),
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
        let row = button_row(words::SHOW_A_CODE, show);
        section(words::PAIR_A_COMPUTER, &said, row)
    }

    #[cfg(desktop)]
    /// The computers `paired`, each with the button that removes it; or that there are none.
    fn paired_computers(&self, paired: &[String]) -> WidgetRef {
        let rows: Vec<WidgetRef> = paired
            .iter()
            .map(|name| {
                let (on_remove, removed) = (
                    Rc::clone(&self.callbacks.on_remove_paired_computer),
                    name.clone(),
                );
                let remove = Listener::new(move |app| on_remove(app, removed.clone()));
                CupertinoListTile::new(Text::new(name.as_str()))
                    .trailing(CupertinoButton::new(
                        Text::new(words::REMOVE).into_widget(),
                        Some(remove),
                    ))
                    .into_widget()
            })
            .collect();
        let section =
            CupertinoListSection::inset_grouped().header(Text::new(words::PAIRED_COMPUTERS));
        if rows.is_empty() {
            let none = CupertinoListTile::new(Text::new(words::NO_PAIRED_COMPUTERS)).into_widget();
            return section.children(vec![none]).into_widget();
        }
        section.children(rows).into_widget()
    }
}

/// A row with one button at its trailing side, saying `label` and doing `click`.
fn button_row(label: &str, click: Listener) -> WidgetRef {
    CupertinoListTile::new(Text::new(""))
        .trailing(CupertinoButton::new(
            Text::new(label).into_widget(),
            Some(click),
        ))
        .into_widget()
}

/// A row that only says `text`.
fn info_row(text: &str) -> WidgetRef {
    CupertinoListTile::new(Text::new(text)).into_widget()
}

/// A row naming a setting that is `on` or off, its switch at the trailing side; a tap on the row
/// flips the setting as a tap on the switch does.
fn switch_row(name: &str, on: bool, flip: ValueChanged<bool>) -> WidgetRef {
    let row_flip = Rc::clone(&flip);
    // A list tile cuts its title to one line; a name across the whole width wraps instead.
    let name = SizedBox::new().width(f64::INFINITY).child(Text::new(name));
    CupertinoListTile::new(name)
        .trailing(CupertinoSwitch::new(on, Some(flip)))
        .on_tap(Rc::new(move |app: &mut App| {
            row_flip(app, !on);
            Task::ready(())
        }))
        .into_widget()
}

/// An inset list of one `row`, under `title` and over `said`, what the setting does.
fn section(title: &str, said: &str, row: WidgetRef) -> WidgetRef {
    section_with_footer(title, Text::new(said).into_widget(), row)
}

/// [`section`], its footer ending with the link that does `learn_more`, as iOS's Settings ends
/// a section's footer with "Learn more…".
fn section_learning_more(
    title: &str,
    said: &str,
    row: WidgetRef,
    learn_more: Listener,
) -> WidgetRef {
    let link = CupertinoButton::new(
        Text::new(words::LEARN_MORE_FOOTER).into_widget(),
        Some(learn_more),
    )
    .padding(EdgeInsetsGeometry::all(0.0))
    .minimum_size(Size::new(0.0, 0.0));
    let footer = Column::new()
        .cross_axis_alignment(CrossAxisAlignment::Start)
        .children([Text::new(said).into_widget(), link.into_widget()]);
    section_with_footer(title, footer.into_widget(), row)
}

/// An inset list of one `row`, under `title` and over `footer`.
fn section_with_footer(title: &str, footer: WidgetRef, row: WidgetRef) -> WidgetRef {
    CupertinoListSection::inset_grouped()
        .header(Text::new(title))
        .footer(footer)
        .children(vec![row])
        .into_widget()
}
