//! Carrying out a freeze under the test shell, on time the test moves (`EngineTime::Manual`)
//! rather than real time: `examples/forever-shown`, frozen, stops counting, and goes on from the
//! same count once shown, which ends the freeze, and once unfrozen; one a tool watches, covered,
//! is in sight, and a freeze takes once it is minimized, or once the watch ends; the app suspending pauses every
//! program and resolves, and frozen they stop until it resumes; `examples/survey`, asked to exit
//! while frozen, answers; frozen, it hears its last view taken away and ends, and hears a request
//! to close its view, since both decide whether a program goes on; and `stop` ends a frozen
//! program. When to freeze is not the engine's to decide (`waos`'s app instances do), so each test
//! freezes its program itself.
//!
//! A frozen program stops at its next epoch check, before more of its code runs: a freeze moves
//! the epoch, and wasmtime checks it right after a fuel yield too. So forever, which only runs,
//! stands at its freeze at once; survey, which waits in a host call, stands there once an event
//! has woken it and it has reached one. A test sees that through `AppInstance::frozen` rather
//! than watching for a while. Each test reads only its own programs' outputs.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use waos_engine::bindings::wasdk::platform::lifecycle::AppExitResponse;
use waos_engine::bindings::wasdk::platform::views::Metrics;
use waos_engine::{
    AppInstance, Engine, EngineConfig, EngineTime, ExitStatus, ManualTime, Presence, ProgramView,
};
use waos_headless::{Display, HeadlessShell, Refreshes};

use crate::test_shell::engine_with_shell;
use crate::test_shell::{DISPLAY, RecordedOutput, TestShell, config, metrics, printing_to, within};

/// How long a test moves time to see a frozen program do nothing: three ticks.
const A_WHILE: Duration = Duration::from_millis(300);

/// The engine's tick, at which code busy as a freeze takes again steps out.
const TICK: Duration = Duration::from_millis(100);

/// How many steps forever counts between two reports, as `examples/forever-shown` says.
const REPORT_EVERY: u64 = 1 << 20;

const OFF_SCREEN: Presence = Presence {
    on_screen: false,
    occluded: false,
    focused: false,
};
const COVERED: Presence = Presence {
    on_screen: true,
    occluded: true,
    focused: false,
};
const FOCUSED: Presence = Presence {
    on_screen: true,
    occluded: false,
    focused: true,
};

#[test]
fn a_frozen_program_stops_counting_and_goes_on_from_the_same_count_once_shown_or_unfrozen() {
    let (engine, shell, time) = engine();
    let (running, view, output) = run_forever_shown(&engine, &shell, 0);
    first_report(&output, 0);

    view.presence_changed(OFF_SCREEN);
    running.freeze();
    within(running.frozen());
    let last = *reports_since(&output, 0)
        .last()
        .expect("it reported before it stopped");
    let mark = output.lines().len();
    time.elapse(A_WHILE);
    within(running.frozen());
    assert!(
        reports_since(&output, mark).is_empty(),
        "frozen, it counts nothing"
    );

    view.presence_changed(FOCUSED);
    assert_eq!(
        first_report(&output, mark),
        last + REPORT_EVERY,
        "shown, it goes on from where it stopped, and hidden again it runs on"
    );
    view.presence_changed(OFF_SCREEN);
    first_report(&output, output.lines().len());
    running.freeze();
    within(running.frozen());
    running.unfreeze();
    first_report(&output, output.lines().len());
    running.stop();
    assert!(matches!(within(running.wait()), ExitStatus::Stopped));
}

#[test]
fn a_watched_program_covered_is_in_sight_and_a_freeze_takes_once_it_is_minimized() {
    let (engine, shell, time) = engine();
    let (running, view, output) = run_forever_shown(&engine, &shell, 0);
    first_report(&output, 0);

    let watching = running.watch();
    view.presence_changed(COVERED);
    running.freeze();
    time.elapse(A_WHILE);
    first_report(&output, output.lines().len());

    view.presence_changed(OFF_SCREEN);
    running.freeze();
    within(running.frozen());
    drop(watching);
    running.stop();
    assert!(matches!(within(running.wait()), ExitStatus::Stopped));
}

#[test]
fn a_freeze_takes_on_a_covered_program_once_its_watch_ends() {
    let (engine, shell, time) = engine();
    let (running, view, output) = run_forever_shown(&engine, &shell, 0);
    first_report(&output, 0);

    let watching = running.watch();
    view.presence_changed(COVERED);
    running.freeze();
    time.elapse(A_WHILE);
    first_report(&output, output.lines().len());

    drop(watching);
    running.freeze();
    within(running.frozen());
    running.stop();
    assert!(matches!(within(running.wait()), ExitStatus::Stopped));
}

#[test]
fn the_app_suspending_pauses_every_program_and_frozen_they_stop_until_it_resumes() {
    let (engine, shell, time) = engine();
    let (forever, _, forever_output) = run_forever_shown(&engine, &shell, 0);
    let (survey, _, survey_output) = run_survey_shown(&engine, &shell, 1);
    first_report(&forever_output, 0);
    let survey_mark = survey_output.lines().len();

    within(engine.suspend());
    survey_output.wait_until("survey hears it is paused", |lines| {
        lines[survey_mark..]
            .iter()
            .any(|line| line == "program: LifecycleState::Paused")
    });
    forever.freeze();
    survey.freeze();
    within(forever.frozen());
    within(survey.frozen());
    let forever_mark = forever_output.lines().len();
    let survey_frozen_mark = survey_output.lines().len();
    time.elapse(A_WHILE);
    assert!(
        reports_since(&forever_output, forever_mark).is_empty(),
        "suspended and frozen, forever counts nothing"
    );
    assert_eq!(
        &survey_output.lines()[survey_frozen_mark..],
        Vec::<String>::new(),
        "frozen, survey says nothing"
    );

    engine.resume();
    first_report(&forever_output, forever_mark);
    // Survey says its state as it starts too, so the line waited for is one since the mark.
    survey_output.wait_until("survey hears it was resumed", |lines| {
        lines[survey_mark..]
            .iter()
            .any(|line| line == "program: LifecycleState::Resumed")
    });
    assert_eq!(
        &survey_output.lines()[survey_mark..],
        [
            "program: LifecycleState::Paused",
            "program: LifecycleState::Resumed"
        ],
        "a program hears it was paused, and resumed"
    );
    forever.stop();
    survey.stop();
    assert!(matches!(within(forever.wait()), ExitStatus::Stopped));
    assert!(matches!(within(survey.wait()), ExitStatus::Stopped));
}

/// Run frozen while the app is suspended, a program stands at its freeze before its first
/// instruction: `examples/environment`, which says its variables as it starts, says nothing,
/// however long time moves, until it is unfrozen.
#[test]
fn a_program_run_frozen_while_the_app_is_suspended_runs_no_instruction_until_unfrozen() {
    let (engine, _shell, time) = engine();
    within(engine.suspend());
    let environment = engine
        .load(
            Path::new(waos_test_programs::ENVIRONMENT),
            &waos_test_programs::code_of(waos_test_programs::ENVIRONMENT),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let running = engine
        .run_frozen(&environment, printing_to(&output))
        .unwrap();
    within(running.frozen());
    time.elapse(A_WHILE);
    within(running.frozen());
    assert_eq!(
        output.lines(),
        Vec::<String>::new(),
        "frozen before its first instruction, it said nothing"
    );

    running.unfreeze();
    assert!(matches!(
        within(running.wait()),
        ExitStatus::Returned(Ok(()))
    ));
    assert!(
        !output.lines().is_empty(),
        "unfrozen, it says its variables"
    );
}

#[test]
fn a_program_asked_to_exit_while_frozen_answers_and_is_frozen_again_once_it_has() {
    let (engine, shell, time) = engine();
    let (running, view, output) = run_survey_shown(&engine, &shell, 0);

    view.presence_changed(OFF_SCREEN);
    output.wait_for("program: LifecycleState::Hidden");
    let mark = output.lines().len();
    freeze_then_change(&running, &time, &view, metrics(800, 600));
    assert_eq!(
        &output.lines()[mark..],
        Vec::<String>::new(),
        "frozen, it does not hear its view change"
    );

    assert_eq!(
        within(running.request_exit()),
        AppExitResponse::Exit,
        "unfrozen to answer, it answers"
    );
    // Unfrozen, it hears what it missed too, which waited for it while it was frozen.
    output.wait_for("view 1: now 800x600");
    let heard = &output.lines()[mark..];
    assert!(
        heard.contains(&"program: asked whether it may end: yes".to_owned()),
        "unfrozen, it answers: {heard:?}"
    );

    let mark = output.lines().len();
    freeze_then_change(&running, &time, &view, metrics(640, 480));
    assert_eq!(
        &output.lines()[mark..],
        Vec::<String>::new(),
        "answered and still hidden, it is frozen again"
    );
    view.presence_changed(FOCUSED);
    output.wait_for("view 1: now 640x480");
    running.stop();
    assert!(matches!(within(running.wait()), ExitStatus::Stopped));
}

#[test]
fn a_frozen_program_whose_last_view_is_taken_away_hears_it_and_ends() {
    let (engine, shell, _time) = engine();
    let (running, view, output) = run_survey_shown(&engine, &shell, 0);
    within(engine.suspend());
    running.freeze();
    within(running.frozen());

    let mark = output.lines().len();
    running.remove_view(view.id());
    assert!(
        matches!(within(running.wait()), ExitStatus::Returned(Ok(()))),
        "unfrozen to hear its view go, it ends"
    );
    assert!(output.lines()[mark..].contains(&"view 1 removed".to_owned()));
}

#[test]
fn a_frozen_program_asked_to_close_its_view_hears_it_and_is_frozen_again_once_it_has() {
    // Without a window, survey has nothing to close on a close request, so it returns to its
    // event loop and freezes again instead of ending with its view.
    let time = ManualTime::new();
    let mut shell = TestShell::new();
    shell.headless = HeadlessShell::new(
        Display {
            windows: false,
            ..DISPLAY
        },
        Refreshes::WhenAsked,
    );
    let engine = engine_with_shell(
        EngineConfig {
            time: EngineTime::Manual(time),
            ..config()
        },
        shell.shell(),
        shell.device(),
    )
    .unwrap();
    let survey = engine
        .load(
            Path::new(waos_test_programs::SURVEY),
            &waos_test_programs::code_of(waos_test_programs::SURVEY),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let running = engine.run(&survey, printing_to(&output)).unwrap();
    let view = within(shell.headless.view(0))
        .and_then(|shown| shown.view())
        .expect("survey asks for a view");
    output.wait_until("survey describes its view", |lines| {
        lines
            .iter()
            .any(|line| line.starts_with("view 1: 1600x1000"))
    });
    within(engine.suspend());
    running.freeze();
    within(running.frozen());

    view.close_requested();
    output.wait_for("view 1: asked to close");
    // Back in a host call for its next event, it is frozen again, and stops once it runs.
    within(running.frozen());
    running.stop();
    assert!(matches!(within(running.wait()), ExitStatus::Stopped));
}

#[test]
fn stop_ends_a_frozen_program() {
    let (engine, shell, _time) = engine();
    let (running, view, output) = run_forever_shown(&engine, &shell, 0);
    first_report(&output, 0);
    view.presence_changed(OFF_SCREEN);
    running.freeze();
    within(running.frozen());

    running.stop();
    assert!(
        matches!(within(running.wait()), ExitStatus::Stopped),
        "a frozen program ends when stopped, without a unfreeze"
    );
}

/// An engine on time the test moves.
fn engine() -> (Engine, TestShell, ManualTime) {
    let time = ManualTime::new();
    let shell = TestShell::new();
    let engine = engine_with_shell(
        EngineConfig {
            time: EngineTime::Manual(time.clone()),
            ..config()
        },
        shell.shell(),
        shell.device(),
    )
    .unwrap();
    (engine, shell, time)
}

/// Forever-shown, running with the view it asks for, on screen and focused, and its output.
fn run_forever_shown(
    engine: &Engine,
    shell: &TestShell,
    view_index: usize,
) -> (AppInstance, ProgramView, Arc<RecordedOutput>) {
    let forever = engine
        .load(
            Path::new(waos_test_programs::FOREVER_SHOWN),
            &waos_test_programs::code_of(waos_test_programs::FOREVER_SHOWN),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let running = engine.run(&forever, printing_to(&output)).unwrap();
    let view = within(shell.headless.view(view_index))
        .and_then(|shown| shown.view())
        .expect("forever-shown asks for a view");
    (running, view, output)
}

/// Survey, running with the view it asks for, once it has finished its startup lines, and its
/// output.
fn run_survey_shown(
    engine: &Engine,
    shell: &TestShell,
    view_index: usize,
) -> (AppInstance, ProgramView, Arc<RecordedOutput>) {
    let survey = engine
        .load(
            Path::new(waos_test_programs::SURVEY),
            &waos_test_programs::code_of(waos_test_programs::SURVEY),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let running = engine.run(&survey, printing_to(&output)).unwrap();
    let view = within(shell.headless.view(view_index))
        .and_then(|shown| shown.view())
        .expect("survey asks for a view");
    output.wait_until("survey describes its view", |lines| {
        lines
            .iter()
            .any(|line| line.starts_with("view 1: 1600x1000"))
    });
    output.wait_for("view 1: its window keeps between 320x240 and 1920x1200");
    (running, view, output)
}

/// Freezes survey, hidden and waiting for its events; then changes its view's metrics to
/// `changed`, which wakes it, and waits until it stands at its freeze: at the epoch check it
/// reaches before it can hear of the change.
fn freeze_then_change(
    survey: &AppInstance,
    time: &ManualTime,
    view: &ProgramView,
    changed: Metrics,
) {
    survey.freeze();
    view.metrics_changed(changed);
    time.elapse(TICK);
    within(survey.frozen());
}

/// The counts forever reported since line `mark`.
fn reports_since(output: &RecordedOutput, mark: usize) -> Vec<u64> {
    output.lines()[mark..]
        .iter()
        .map(|line| count_of(line))
        .collect()
}

fn count_of(report: &str) -> u64 {
    report
        .strip_prefix("count ")
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("forever reports its count, not {report:?}"))
}

/// Waits for forever's first report since line `mark`.
fn first_report(output: &RecordedOutput, mark: usize) -> u64 {
    output.wait_until("forever reports its count", |lines| {
        lines[mark..].iter().any(|line| line.starts_with("count "))
    });
    output.lines()[mark..]
        .iter()
        .find(|line| line.starts_with("count "))
        .map(|line| count_of(line))
        .expect("a count report")
}
