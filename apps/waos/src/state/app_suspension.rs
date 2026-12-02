//! Telling WaOS when the system suspends it and resumes it, as Waft's app lifecycle reports it:
//! WaOS is suspended while the state is `paused` or `detached`, the system having the app in the
//! background, as a native app's `didEnterBackground` and `onStop` are, or with no window at all,
//! and resumed in any other. A phone ends a backgrounded app without asking it, so WaOS keeps what
//! each app did as it is suspended. A desktop never reports `paused`, so there WaOS is told
//! nothing, nothing is suspended, and switching windows, hiding WaOS or covering it writes nothing.
//!
//! The invariant: WaOS is told on the main thread as the state changes, once per change, before
//! the system takes the app's time away; and what waits for the days to be kept and the GPU's work
//! in flight runs off the main thread, since it blocks.

use std::cell::Cell;
use std::rc::Rc;

use waft::{App, AppLifecycleListener, AppLifecycleState};
use waos::WaOSHandle;

/// From now on, `waos` is suspended as the system takes the app to the background and resumed as
/// it brings it back.
pub(crate) fn follow_app_suspension(app: &mut App, waos: WaOSHandle) {
    let suspended = Cell::new(false);
    let follow = move |app: &mut App, state: AppLifecycleState| {
        let in_background = matches!(
            state,
            AppLifecycleState::Paused | AppLifecycleState::Detached
        );
        if suspended.replace(in_background) == in_background {
            return;
        }
        if in_background {
            suspend(app, &waos);
        } else {
            waos.resume();
        }
    };
    AppLifecycleListener::new(app).on_state_change(app, Rc::new(follow));
}

/// Suspends `waos`, waiting off the main thread for its days to be kept and its GPU work in
/// flight.
fn suspend(app: &mut App, waos: &WaOSHandle) {
    let suspended = waos.suspend();
    app.spawn(async move |cx| {
        cx.run_in_background(move || futures::executor::block_on(suspended))
            .await;
    });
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
    fn an_app_frozen_as_the_system_suspends_waos_runs_again_as_waos_comes_back_from_detached() {
        let system = TestSystem::new(TestPlatform::new());
        let lines = Arc::new(Lines::default());
        let running = system.run_as(waos_test_programs::FOREVER, FOREVER, &lines);
        system.run_tasks_until("the app counts", || !lines.all().is_empty());
        system_reports(&system, AppLifecycleState::Paused);
        system.run_tasks_until_frozen(&running);
        system_reports(&system, AppLifecycleState::Detached);
        let counted = lines.all().len();

        system_reports(&system, AppLifecycleState::Resumed);

        system.run_tasks_until("the app counts again", || lines.all().len() > counted);
    }
}
