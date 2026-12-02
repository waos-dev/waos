//! The settings over values: the first page leads to each page; a kind's page shows its own
//! rows, its switches and choices change the default, and it lists the apps set otherwise; an
//! app's switch says it follows the default until it has its own; an app's machines, file
//! pickers, sound output, links and roles show as set and change; a simulated device says what it
//! is; the last seven days are said; what the system refuses is said with the button to its
//! settings; WaOS's own page says what this system offers; and a page in Fluent's controls keeps
//! its way back below what the system covers of the view's top.

use std::rc::Rc;

use waft::testing::{WidgetTester, find};
use waft::ui::ViewPadding;
use waft::{IntoWidget, Listener, WidgetRef};
use waft_cupertino::CupertinoSwitch;
use waft_services::{LogicalKeyboardKey, PhysicalKeyboardKey};
use waft_winui::{FluentSymbol, FontIcon, TextBox};
use waos::permissions::{Answer, AppSettings, GlobalSettings, Role};
use waos_activity::{Activity, Counts};
use waos_engine::{AudioOutput, FileDialog, MachineChoice, SimulatedSound};
use waos_package::ProgramId;

use super::cupertino::CupertinoSettings;
use super::cupertino_general::CupertinoGeneralSettings;
use super::cupertino_root::CupertinoSettingsRoot;
use super::fluent::FluentSettings;
use super::fluent_general::FluentGeneralSettings;
use super::fluent_root::FluentSettingsRoot;
use super::{GeneralSettings, ListedApp, PageSettings, SettingsCallbacks, SettingsRoot};
use crate::logic::permissions::Permission;
use crate::logic::setting_changes::{
    Offered, SettingChange, SettingsOf, ShownSettings, Which, global_page, program_page,
};
use crate::state::library::{AppDetail, DeniedBySystem, SettingsPage};
use crate::state::shells::this_system::SIMULATED_CAMERA;
use crate::ui::library::fluent::FluentLibraryPage;
use crate::ui::library::words;
use crate::ui::test_pages::{
    Calls, desktop_tester, ignored, in_cupertino, in_fluent, phone_tester, tablet_tester,
};

fn triangle() -> ProgramId {
    "dev.example.triangle".parse().expect("an id")
}

/// The defaults, as the global pages show them.
fn defaults() -> ShownSettings {
    global_page(&GlobalSettings::default())
}

/// Triangle's settings as its pages show them, following every default.
fn triangles() -> ShownSettings {
    program_page(
        &GlobalSettings::default(),
        &AppSettings::default(),
        &Offered::default(),
    )
}

/// The global page of `only`.
fn kind_page(only: Permission) -> PageSettings {
    PageSettings {
        of: SettingsOf::Global,
        app_name: None,
        only: Some(only),
        detail: None,
        settings: Ok(defaults()),
        defaults: Some(defaults()),
        activity: None,
        denied: DeniedBySystem::default(),
        switch_asked: None,
        app: None,
        set_otherwise: Vec::new(),
    }
}

/// Triangle's page of `only`, or of `detail`, over `settings`.
fn triangles_page(
    only: Option<Permission>,
    detail: Option<AppDetail>,
    settings: ShownSettings,
) -> PageSettings {
    PageSettings {
        of: SettingsOf::Program(triangle()),
        app_name: Some("Triangle".to_owned()),
        only,
        detail,
        settings: Ok(settings),
        ..kind_page(Permission::Network)
    }
}

/// Callbacks that do nothing, a change made, for a test to replace those it looks at.
fn ignoring() -> SettingsCallbacks {
    SettingsCallbacks {
        on_back: Listener::new(|_| {}),
        on_show_page: ignored(),
        on_change: Rc::new(|_, _| true),
        on_app_action: ignored(),
        on_open_notification_settings: Listener::new(|_| {}),
        on_open_phone_files_page: Listener::new(|_| {}),
        on_show_inside_waos: ignored(),
        on_keep_in_dock: ignored(),
        on_run_interpreted: ignored(),
        on_learn_more: ignored(),
        #[cfg(desktop)]
        on_developer_access: ignored(),
        #[cfg(desktop)]
        on_show_pairing_code: Listener::new(|_| {}),
        #[cfg(desktop)]
        on_remove_paired_computer: ignored(),
    }
}

/// Callbacks that keep each change asked for, every other ignored.
fn changing(changes: &Calls<SettingChange>) -> SettingsCallbacks {
    let changed = changes.callback();
    SettingsCallbacks {
        on_change: Rc::new(move |app, change| {
            changed(app, change);
            true
        }),
        ..ignoring()
    }
}

fn on_the_phone(page: WidgetRef) -> WidgetTester {
    let mut tester = phone_tester();
    tester.pump_widget(in_cupertino(page));
    tester.pump_and_settle();
    tester
}

fn on_the_desktop(page: WidgetRef) -> WidgetTester {
    let mut tester = desktop_tester();
    tester.pump_widget(in_fluent(page));
    tester.pump_and_settle();
    tester
}

fn phone_page(page: PageSettings, callbacks: SettingsCallbacks) -> WidgetTester {
    on_the_phone(CupertinoSettings { page, callbacks }.into_widget())
}

fn desktop_page(page: PageSettings, callbacks: SettingsCallbacks) -> WidgetTester {
    on_the_desktop(FluentSettings { page, callbacks }.into_widget())
}

fn shown(tester: &WidgetTester, text: &str) -> usize {
    find::text(text).evaluate(tester).len()
}

/// The first page leads to General, to Permissions and to each app's page, and Back goes back,
/// in either layout.
#[test]
fn the_first_page_leads_to_each_page_and_back_in_either_layout() {
    let root = SettingsRoot {
        waos_has_settings: true,
        apps: vec![ListedApp {
            id: triangle(),
            name: "Triangle".to_owned(),
            icon: None,
        }],
    };
    let (pages, back) = (Calls::new(), Calls::new());
    let callbacks = SettingsCallbacks {
        on_show_page: pages.callback(),
        on_back: back.listener(),
        ..ignoring()
    };
    let roots = [
        on_the_phone(
            CupertinoSettingsRoot {
                root: root.clone(),
                callbacks: callbacks.clone(),
            }
            .into_widget(),
        ),
        on_the_desktop(
            FluentSettingsRoot {
                root,
                callbacks: callbacks.clone(),
            }
            .into_widget(),
        ),
    ];
    for mut tester in roots {
        for row in [words::WAOS_SETTINGS, words::PERMISSIONS, "Triangle"] {
            tester.tap(find::text(row));
        }
        assert_eq!(shown(&tester, words::APPS), 1);
    }
    let asked = [
        SettingsPage::General,
        SettingsPage::Permissions,
        SettingsPage::App(triangle()),
    ];
    assert_eq!(pages.made(), [asked.clone(), asked].concat());
}

/// A kind's page shows its own rows alone, its switch and its choice changing the default: the
/// network's switch and which domains, and no commands, which no page offers.
#[test]
fn a_kinds_page_shows_its_own_rows_and_its_choices_change_the_default() {
    let changes = Calls::new();
    let mut tester = phone_page(kind_page(Permission::Network), changing(&changes));
    assert_eq!(shown(&tester, words::ANY_DOMAIN), 1, "which domains");
    assert_eq!(
        shown(&tester, words::LOCAL_NETWORK),
        0,
        "the network's alone"
    );
    assert_eq!(
        shown(&tester, "Commands") + shown(&tester, "Any command"),
        0
    );
    tester.tap(find::by_type::<CupertinoSwitch>());
    let on = GlobalSettings::default().network.on;
    assert_eq!(changes.made(), [SettingChange::NetworkOn(!on)]);
}

/// A setting that is on or off is a switch on a row naming it, its value the one in force; a tap
/// on the switch or anywhere on its row changes it.
#[test]
fn a_switch_or_its_row_changes_the_setting_it_names() {
    let changes = Calls::new();
    let mut tester = phone_page(kind_page(Permission::LocalNetwork), changing(&changes));
    let on = GlobalSettings::default().local_network;
    let switch = tester.widget(
        find::by_type::<CupertinoSwitch>(),
        |switch: &CupertinoSwitch| switch.value,
    );
    assert_eq!(switch, on);
    tester.tap(find::by_type::<CupertinoSwitch>());
    tester.tap(find::text(words::LOCAL_NETWORK));
    assert_eq!(
        changes.made(),
        [
            SettingChange::LocalNetwork(!on),
            SettingChange::LocalNetwork(!on)
        ]
    );
}

/// Folders with none says so.
#[test]
fn folders_with_none_says_so() {
    let tester = desktop_page(kind_page(Permission::Folders), ignoring());
    assert_eq!(shown(&tester, words::NO_FOLDERS), 1);
}

/// An app's setting says it follows the default while it does; once it has its own, its page
/// offers to follow the default again.
#[test]
fn an_apps_setting_says_it_follows_the_default_until_it_has_its_own() {
    let following = triangles_page(Some(Permission::Network), None, triangles());
    let tester = phone_page(following.clone(), ignoring());
    assert_eq!(shown(&tester, words::FOLLOWS_GLOBAL), 1);
    assert_eq!(shown(&tester, words::USE_GLOBAL), 0);

    let mut own = triangles();
    own.network.follows_global = false;
    let changes = Calls::new();
    let mut tester = phone_page(
        PageSettings {
            settings: Ok(own),
            ..following
        },
        changing(&changes),
    );
    tester.tap(find::text(words::USE_GLOBAL));
    assert_eq!(
        changes.made(),
        [SettingChange::FollowGlobal(Which::Network)]
    );
}

/// A kind's page lists the apps that set it otherwise, each with its setting and leading to its
/// page; with none, it says every app follows the default; in either layout.
#[test]
fn a_kinds_page_lists_the_apps_set_otherwise_each_leading_to_its_page() {
    let listed = PageSettings {
        set_otherwise: vec![(
            ListedApp {
                id: triangle(),
                name: "Triangle".to_owned(),
                icon: None,
            },
            "Only some domains".to_owned(),
        )],
        ..kind_page(Permission::Network)
    };
    let pages = Calls::new();
    let callbacks = SettingsCallbacks {
        on_show_page: pages.callback(),
        ..ignoring()
    };
    for mut tester in [
        phone_page(listed.clone(), callbacks.clone()),
        desktop_page(listed, callbacks.clone()),
    ] {
        assert_eq!(shown(&tester, "Only some domains"), 1);
        tester.tap(find::text("Triangle"));
    }
    assert_eq!(
        pages.made(),
        [SettingsPage::App(triangle()), SettingsPage::App(triangle())]
    );
    let tester = phone_page(kind_page(Permission::Network), ignoring());
    assert_eq!(shown(&tester, words::NONE_SET_OTHERWISE), 1);
}

/// An app's page counts its machines; their page names each under the warning that the app
/// acts on them as the user, and Remove takes one back; with none, it says so.
#[test]
fn an_apps_machines_are_named_under_the_warning_and_taken_back() {
    let mut settings = triangles();
    settings.machines = vec![MachineChoice {
        id: "this-computer".to_owned(),
        name: "This computer".to_owned(),
    }];
    let tester = phone_page(triangles_page(None, None, settings.clone()), ignoring());
    assert_eq!(
        shown(&tester, &words::how_many(1, "machine", "machines")),
        1
    );

    let changes = Calls::new();
    let mut tester = desktop_page(
        triangles_page(None, Some(AppDetail::Machines), settings),
        changing(&changes),
    );
    assert_eq!(shown(&tester, words::MACHINES_AS_YOU), 1);
    assert_eq!(shown(&tester, "This computer"), 1);
    tester.tap(find::text(words::REMOVE));
    assert_eq!(
        changes.made(),
        [SettingChange::RemoveMachine("this-computer".to_owned())]
    );
    let tester = desktop_page(
        triangles_page(None, Some(AppDetail::Machines), triangles()),
        ignoring(),
    );
    assert_eq!(shown(&tester, words::NO_MACHINES), 1);
}

/// A file picker set to Ask shows no path; simulated with a path, it shows the path, and Ask
/// clears it.
#[test]
fn a_file_picker_asks_or_answers_the_path_set() {
    let tester = desktop_page(
        triangles_page(None, Some(AppDetail::FilePickers), triangles()),
        ignoring(),
    );
    assert_eq!(shown(&tester, "/Users/me/notes.txt"), 0);
    let mut settings = triangles();
    settings.answer_with.paths.set_file_dialog(
        FileDialog::SaveFile,
        Some(vec!["/Users/me/notes.txt".into()]),
    );
    let changes = Calls::new();
    let mut tester = phone_page(
        triangles_page(None, Some(AppDetail::FilePickers), settings),
        changing(&changes),
    );
    assert_eq!(shown(&tester, "/Users/me/notes.txt"), 1);
    tester.tap(find::text(words::ASK).last());
    assert!(
        changes.made().contains(&SettingChange::FileDialogAnswer(
            FileDialog::SaveFile,
            Vec::new()
        )),
        "{:?}",
        changes.made()
    );
}

/// On a phone, the sound output set is checked on its row among those offered, and a tap on
/// another answers that one.
#[test]
fn the_sound_output_set_is_checked_among_those_offered() {
    let speakers = AudioOutput {
        id: "speakers".to_owned(),
        label: "Speakers".to_owned(),
        group_id: None,
    };
    let headphones = AudioOutput {
        id: "headphones".to_owned(),
        label: "Headphones".to_owned(),
        group_id: None,
    };
    let mut settings = triangles();
    settings.offered.outputs = vec![speakers.clone(), headphones];
    settings.answer_with.audio_output = Some(speakers);
    let changes = Calls::new();
    let mut tester = phone_page(
        triangles_page(None, Some(AppDetail::SoundOutput), settings),
        changing(&changes),
    );
    assert_eq!(shown(&tester, "Speakers"), 1);
    tester.tap(find::text("Headphones"));
    assert_eq!(
        changes.made(),
        [SettingChange::AudioOutputAnswer(Some(
            "headphones".to_owned()
        ))]
    );
}

/// The answers to an app's links and to its roles are listed, each with Remove, which forgets
/// it.
#[test]
fn an_apps_answers_to_its_links_and_roles_are_listed_and_forgotten() {
    let mut settings = triangles();
    settings.link_schemes = vec![("waos-demo".to_owned(), Answer::Granted)];
    settings.roles = vec![(Role::Inspector, Answer::Granted)];
    for (detail, forgotten) in [
        (
            AppDetail::Links,
            SettingChange::LinkScheme("waos-demo".to_owned(), None),
        ),
        (AppDetail::Roles, SettingChange::Role(Role::Inspector, None)),
    ] {
        let changes = Calls::new();
        let mut tester = desktop_page(
            triangles_page(None, Some(detail), settings.clone()),
            changing(&changes),
        );
        tester.tap(find::text(words::REMOVE));
        assert_eq!(changes.made(), [forgotten], "{detail:?}");
    }
}

/// A camera answered Simulated says what WaOS's own camera is, or that this system has none.
#[test]
fn a_simulated_camera_says_what_it_is() {
    let mut settings = defaults();
    settings.answers.camera.value = Some(Answer::Simulated);
    let tester = desktop_page(
        PageSettings {
            settings: Ok(settings),
            ..kind_page(Permission::Camera)
        },
        ignoring(),
    );
    let said = if SIMULATED_CAMERA {
        words::SIMULATED_CAMERA_DETAIL
    } else {
        words::NO_SIMULATED_CAMERA
    };
    assert_eq!(shown(&tester, said), 1);
}

/// A microphone answered Simulated says what it records, and picking Silence sets it.
#[test]
fn a_simulated_microphone_records_what_its_page_picks() {
    let mut settings = triangles();
    settings.answers.microphone.value = Some(Answer::Simulated);
    let changes = Calls::new();
    let mut tester = phone_page(
        triangles_page(Some(Permission::Microphone), None, settings),
        changing(&changes),
    );
    assert_eq!(shown(&tester, words::SIMULATED_MICROPHONE_DETAIL), 1);
    tester.tap(find::text(words::SILENCE));
    assert_eq!(
        changes.made(),
        [SettingChange::SimulatedMicrophone(SimulatedSound::Silence)]
    );
}

/// An app's record page says what it did over the last seven days.
#[test]
fn an_apps_last_seven_days_are_said() {
    let activity = Activity {
        notifications: Counts {
            allowed: 1,
            refused: 0,
        },
        ..Activity::default()
    };
    let tester = phone_page(
        PageSettings {
            activity: Some(activity.clone()),
            ..triangles_page(Some(Permission::ActivityRecord), None, triangles())
        },
        ignoring(),
    );
    for line in activity.short() {
        assert_eq!(shown(&tester, &line), 1, "{line}");
    }
}

/// While the system refuses an app its notifications, the app's page says so with the button
/// that opens the system's settings at them; the global page never says it.
#[test]
fn the_system_refusing_an_apps_notifications_is_said_with_its_settings() {
    let opened = Calls::new();
    let denied = DeniedBySystem {
        notifications: true,
        folders: false,
    };
    let mut tester = desktop_page(
        PageSettings {
            denied,
            ..triangles_page(Some(Permission::Notifications), None, triangles())
        },
        SettingsCallbacks {
            on_open_notification_settings: opened.listener(),
            ..ignoring()
        },
    );
    tester.tap(find::text(words::OPEN_SYSTEM_SETTINGS));
    assert_eq!(opened.made().len(), 1);
    assert_eq!(shown(&tester, words::NOTIFICATIONS_REFUSED), 1);
    let tester = desktop_page(
        PageSettings {
            denied,
            ..kind_page(Permission::Notifications)
        },
        ignoring(),
    );
    assert_eq!(shown(&tester, words::NOTIFICATIONS_REFUSED), 0);
}

/// While the system keeps WaOS from a folder, the Folders page says so with the button that
/// opens the system's page for it.
#[test]
fn a_folder_the_system_keeps_from_waos_is_said_with_its_settings() {
    let opened = Calls::new();
    let mut tester = phone_page(
        PageSettings {
            denied: DeniedBySystem {
                notifications: false,
                folders: true,
            },
            ..kind_page(Permission::Folders)
        },
        SettingsCallbacks {
            on_open_phone_files_page: opened.listener(),
            ..ignoring()
        },
    );
    assert_eq!(shown(&tester, words::FOLDERS_DENIED), 1);
    tester.tap(find::text(words::OPEN_ANDROID_SETTINGS));
    assert_eq!(opened.made().len(), 1);
}

/// WaOS's own page says whether WaOS reaches the phone's files, with the button that opens the
/// system's page for it, where the system holds them; and nothing of them where WaOS reaches
/// what its user does.
#[test]
fn waos_own_page_says_whether_it_reaches_the_phones_files() {
    let opened = Calls::new();
    let reaching = GeneralSettings {
        phone_files_reachable: Some(false),
        ..GeneralSettings::default()
    };
    let mut tester = on_the_phone(
        CupertinoGeneralSettings {
            settings: reaching,
            callbacks: SettingsCallbacks {
                on_open_phone_files_page: opened.listener(),
                ..ignoring()
            },
        }
        .into_widget(),
    );
    assert_eq!(shown(&tester, words::PHONE_FILES_OFF), 1);
    tester.tap(find::text(words::OPEN_ANDROID_SETTINGS));
    assert_eq!(opened.made().len(), 1);

    let tester = on_the_desktop(
        FluentGeneralSettings {
            settings: GeneralSettings {
                kept_in_dock: Some(true),
                ..GeneralSettings::default()
            },
            callbacks: ignoring(),
        }
        .into_widget(),
    );
    assert_eq!(shown(&tester, words::PHONE_FILES), 0);
}

/// Where WaOS cannot sign apps' native code, both layouts of its own page show the switch that
/// runs apps interpreted.
#[test]
fn both_layouts_show_whether_apps_run_interpreted() {
    let interpreting = GeneralSettings {
        runs_interpreted: Some(true),
        ..GeneralSettings::default()
    };
    let phone = on_the_phone(
        CupertinoGeneralSettings {
            settings: interpreting.clone(),
            callbacks: ignoring(),
        }
        .into_widget(),
    );
    let desktop = on_the_desktop(
        FluentGeneralSettings {
            settings: interpreting,
            callbacks: ignoring(),
        }
        .into_widget(),
    );

    assert!(shown(&phone, words::RUN_APPS_INTERPRETED) > 0);
    assert_eq!(shown(&desktop, words::RUN_APPS_INTERPRETED), 1);
}

/// Under the certificate on the phone, and under running apps interpreted in either layout, a
/// Learn More opens the page that says how apps run at full speed.
#[test]
fn learn_more_under_running_at_full_speed_opens_its_page() {
    let interpreting = GeneralSettings {
        runs_interpreted: Some(true),
        ..GeneralSettings::default()
    };
    let signing = GeneralSettings {
        signing_certificate: Some(None),
        ..GeneralSettings::default()
    };
    let opened = Calls::new();
    let callbacks = || SettingsCallbacks {
        on_learn_more: opened.callback(),
        ..ignoring()
    };
    for settings in [interpreting.clone(), signing] {
        let mut phone = on_the_phone(
            CupertinoGeneralSettings {
                settings,
                callbacks: callbacks(),
            }
            .into_widget(),
        );
        phone.tap(find::text(words::LEARN_MORE_FOOTER));
    }
    let mut desktop = on_the_desktop(
        FluentGeneralSettings {
            settings: interpreting,
            callbacks: callbacks(),
        }
        .into_widget(),
    );
    desktop.tap(find::text(words::LEARN_MORE_LINK));

    assert_eq!(opened.made(), [words::FULL_SPEED_HELP; 3]);
}

/// On a desktop, what a list gains is asked for in a dialog: Escape adds nothing and keeps what
/// was typed, and Enter adds it.
#[test]
fn what_a_list_gains_is_asked_for_in_a_dialog() {
    let mut settings = defaults();
    settings.network.value.domains = waos::permissions::DomainRule::Only(Vec::new());
    let changes = Calls::new();
    let mut tester = desktop_page(
        PageSettings {
            settings: Ok(settings),
            ..kind_page(Permission::Network)
        },
        changing(&changes),
    );
    assert!(
        find::by_type::<TextBox>().evaluate(&tester).is_empty(),
        "no field on the page"
    );
    tester.tap(find::text(words::ADD));
    tester.pump_and_settle();
    tester.enter_text(find::by_type::<waft::EditableText>(), "example.com");
    tester.send_key_down_event(PhysicalKeyboardKey::ESCAPE, LogicalKeyboardKey::ESCAPE);
    tester.pump_and_settle();
    assert!(changes.made().is_empty(), "Escape adds nothing");
    tester.tap(find::text(words::ADD));
    tester.pump_and_settle();
    let typed = tester.widget(
        find::by_type::<waft::EditableText>(),
        |field: &waft::EditableText| field.controller.clone(),
    );
    assert_eq!(
        tester.update(|app| typed.text_value(app).to_owned()),
        "example.com"
    );
    tester.send_key_down_event(PhysicalKeyboardKey::ENTER, LogicalKeyboardKey::ENTER);
    tester.pump_and_settle();
    assert_eq!(
        changes.made(),
        [SettingChange::AddDomain("example.com".to_owned())]
    );
}

/// On an iPad, where the status bar and a window's buttons cover the view's top, a settings page
/// in Fluent's controls, as the library shows it, keeps its way back below them, as Flutter's
/// `SafeArea` keeps a page.
#[test]
fn a_fluent_page_keeps_its_way_back_below_what_covers_the_top() {
    let mut tester = tablet_tester();
    let covered = 52.0;
    let padding = ViewPadding {
        top: covered * tester.device_pixel_ratio(),
        ..ViewPadding::ZERO
    };
    tester.view().set_padding(padding);
    tester.view().set_view_padding(padding);
    let general = FluentGeneralSettings {
        settings: GeneralSettings::default(),
        callbacks: ignoring(),
    };
    tester.pump_widget(in_fluent(FluentLibraryPage {
        content: general.into_widget(),
    }));
    tester.pump_and_settle();

    let back = find::by_widget_predicate("the way back", |_app, widget| {
        waft::downcast_widget::<FontIcon>(widget)
            .is_some_and(|icon| icon.glyph == FluentSymbol::Back.glyph().to_string())
    });

    assert!(tester.get_rect(back).top >= covered);
}
