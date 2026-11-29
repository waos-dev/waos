//! A change of the settings that turns an app's record off forgets what was kept of it.

use std::time::{Duration, UNIX_EPOCH};

use waos_capabilities::{AuditDay, Setting};
use waos_package::ProgramId;

use crate::testing::{self, Setup, installs};

const FOREVER: &str = "dev.example.forever";

#[tokio::test(flavor = "multi_thread")]
async fn turning_an_apps_record_off_forgets_its_days() {
    let folder = tempfile::tempdir().unwrap();
    let app = installs::built_app(waos_test_programs::FOREVER, FOREVER, "Forever");
    let setup = Setup::in_memory(folder.path(), vec![app], tokio::runtime::Handle::current());
    let waos = testing::start_with_no_windows(setup);
    let (handle, id): (_, ProgramId) = (waos.handle(), FOREVER.parse().unwrap());
    let day = AuditDay::starting(UNIX_EPOCH + Duration::from_secs(20_407 * 24 * 60 * 60));
    testing::keep_day(&handle, &id, &day);
    let record = |on| {
        move |settings: &mut crate::permissions::AppSettings| settings.record = Setting::Own(on)
    };

    handle
        .settings()
        .unwrap()
        .change(&id, record(false))
        .unwrap();
    handle
        .settings()
        .unwrap()
        .change(&id, record(true))
        .unwrap();

    assert_eq!(
        testing::days_kept(&handle, &id),
        [],
        "forgotten, not hidden"
    );
}
