//! What the activity record keeps: an app's last seven days, newest first, while the rule its
//! caller hands holds it recorded; and nothing of it once it is forgotten or the rule leaves it
//! out. Each over the real record in memory, with the rule played by the test: an app installed
//! whose user keeps a record of it, as WaOS's is.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use crate::services::activity::{ActivityInMemory, ActivityRecord, ActivityStore};
use crate::services::permissions::{Permissions, SettingsInMemory};
use waos_capabilities::{AuditDay, DAYS_KEPT, Setting, Uses};
use waos_package::ProgramId;

/// The rule of the apps recorded, as WaOS's is: those installed, as a test installs and removes
/// them, whose user keeps a record of them.
struct Recorded {
    installed: Mutex<BTreeSet<ProgramId>>,
    permissions: Permissions,
}

impl Recorded {
    fn new() -> Recorded {
        Recorded {
            installed: Mutex::default(),
            permissions: Permissions::open(Arc::new(SettingsInMemory::default())),
        }
    }

    fn install(&self, app: &ProgramId) {
        self.installed.lock().unwrap().insert(app.clone());
    }

    /// `app` is out of the record.
    fn remove(&self, app: &ProgramId) {
        self.installed.lock().unwrap().remove(app);
    }

    /// Whether `app` is recorded.
    fn holds(&self, app: &ProgramId) -> bool {
        self.installed.lock().unwrap().contains(app) && self.permissions.keeps_record(app)
    }
}

fn notes() -> ProgramId {
    "dev.waos.notes".parse().unwrap()
}

fn camera() -> ProgramId {
    "dev.waos.camera".parse().unwrap()
}

/// The day `days_since_epoch` days after 1970, on which the app posted a notification.
fn day(days_since_epoch: u64) -> AuditDay {
    let mut day = AuditDay::starting(UNIX_EPOCH + Duration::from_secs(days_since_epoch * 86_400));
    day.notifications = Uses {
        allowed: 1,
        ..Uses::default()
    };
    day
}

#[test]
fn an_apps_last_seven_days_are_kept_newest_first_and_go_once_it_is_forgotten() {
    let store = Arc::new(ActivityInMemory::default());
    let record = ActivityRecord::open(Arc::clone(&store) as Arc<dyn ActivityStore>);
    let recorded = Recorded::new();
    let holds = |app: &ProgramId| recorded.holds(app);
    recorded.install(&notes());
    for days in 20_400..20_410 {
        record.keep(&notes(), &day(days), holds);
    }
    let mut today = day(20_409);
    today.pastes = 3;
    record.keep(&notes(), &today, holds);
    let kept = record.days(&notes(), holds);
    assert_eq!(kept.len(), DAYS_KEPT);
    assert_eq!(
        kept[0], today,
        "the day kept last, in place of the one before"
    );
    assert!(kept.windows(2).all(|pair| pair[0].start > pair[1].start));
    assert_eq!(
        store.days(&notes()).unwrap().len(),
        DAYS_KEPT,
        "the older ones removed"
    );
    assert_eq!(record.apps(holds), [notes()]);

    recorded.remove(&notes());
    assert!(
        record.days(&notes(), holds).is_empty(),
        "nothing of it once removed"
    );
    record.forget(&notes());
    assert!(store.apps().unwrap().is_empty(), "forgotten");
    record.keep(&notes(), &day(20_410), holds);
    recorded.install(&notes());
    assert!(
        record.days(&notes(), holds).is_empty(),
        "nothing kept of a run that ended after its removal"
    );
}

#[test]
fn what_is_kept_of_an_app_the_rule_leaves_out_goes_as_it_is_swept() {
    let store = Arc::new(ActivityInMemory::default());
    store.keep(&notes(), &day(20_400)).unwrap();
    let record = ActivityRecord::open(Arc::clone(&store) as Arc<dyn ActivityStore>);
    let recorded = Recorded::new();
    let holds = |app: &ProgramId| recorded.holds(app);

    record.forget_unrecorded(holds);

    assert!(store.apps().unwrap().is_empty());
    let never_installed: ProgramId = "dev.waos.neverinstalled".parse().unwrap();
    record.keep(&never_installed, &day(20_400), holds);
    assert!(
        store.apps().unwrap().is_empty(),
        "nothing kept of an app not recorded"
    );
}

#[test]
fn an_app_whose_record_is_off_has_nothing_kept() {
    let store = Arc::new(ActivityInMemory::default());
    let record = ActivityRecord::open(Arc::clone(&store) as Arc<dyn ActivityStore>);
    let recorded = Recorded::new();
    let holds = |app: &ProgramId| recorded.holds(app);
    recorded.install(&notes());
    recorded.install(&camera());
    record.keep(&notes(), &day(20_400), holds);
    record.keep(&camera(), &day(20_400), holds);
    (recorded.permissions)
        .change_app_settings(&notes(), |_| false, |own| own.record = Setting::Own(false))
        .unwrap();
    assert!(
        record.days(&notes(), holds).is_empty(),
        "none as it is turned off"
    );
    record.keep(&notes(), &day(20_401), holds);
    assert_eq!(record.days(&camera(), holds).len(), 1, "another's stays");

    record.forget_unrecorded(holds);
    assert!(
        store.days(&notes()).unwrap().is_empty(),
        "what was kept of it removed"
    );

    (recorded.permissions)
        .change_app_settings(&notes(), |_| false, |own| own.record = Setting::Own(true))
        .unwrap();
    (recorded.permissions)
        .change_global_settings(|global| global.record = false)
        .unwrap();
    assert!(
        record.days(&camera(), holds).is_empty(),
        "off for every app that follows"
    );
    record.keep(&notes(), &day(20_402), holds);
    assert_eq!(
        record.days(&notes(), holds),
        [day(20_402)],
        "on by its own setting"
    );
}
