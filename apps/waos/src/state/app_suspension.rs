//! Telling WaOS when the system suspends it and resumes it, as Waft's app lifecycle reports it:
//! `paused` is the system having sent the app away, as a native app's `didEnterBackground` and
//! `onStop` are, and leaving `paused` is it coming back. A phone ends a backgrounded app without
//! asking it, so WaOS keeps what each app did as it is suspended. A desktop never reports
//! `paused`, so there WaOS is told nothing, nothing is suspended, and switching windows, hiding
//! WaOS or covering it writes nothing.
//!
//! The invariant: WaOS is told on the main thread as the state changes, before the system takes
//! the app's time away; and what waits for the days to be kept and the GPU's work in flight runs
//! off the main thread, since it blocks.

use std::rc::Rc;
use std::sync::Arc;

use waft::{App, AppLifecycleListener};
use waos::WaOS;

/// From now on, `waos` is suspended as the system suspends the app and resumed as it resumes it.
pub(crate) fn follow_app_suspension(app: &mut App, waos: Arc<WaOS>) {
    let suspend = {
        let waos = Arc::clone(&waos);
        move |app: &mut App| {
            let suspended = waos.suspend();
            app.spawn(async move |cx| {
                cx.run_in_background(move || futures::executor::block_on(suspended))
                    .await;
            });
        }
    };
    let resume = move |_: &mut App| waos.resume();
    AppLifecycleListener::new(app)
        .on_pause(app, Rc::new(suspend))
        .on_restart(app, Rc::new(resume));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use waft::AppLifecycleState;
    use waft_services::ServicesBinding;
    use waft_test::TestPlatform;

    use crate::state::test_system::{Lines, TestSystem};

    const FOREVER: &str = "dev.example.forever";

    /// The system sends the app to `state`, as Waft's host reports it.
    fn system_reports(system: &TestSystem, state: AppLifecycleState) {
        let mut app = system.shell.app();
        ServicesBinding::instance(&mut app).handle_lifecycle_message(&mut app, state);
    }

    #[test]
    fn an_app_is_frozen_as_the_system_suspends_waos() {
        let system = TestSystem::new(TestPlatform::new());
        let lines = Arc::new(Lines::default());
        let running = system.run_as(waos_test_programs::FOREVER, FOREVER, &lines);
        system.run_tasks_until("the app counts", || !lines.all().is_empty());

        system_reports(&system, AppLifecycleState::Paused);
        system.run_tasks_until_frozen(&running);
    }
}
