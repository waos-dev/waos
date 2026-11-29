//! The programs' notifications on the main thread, over Waft's, where a program has no app of its
//! own (Windows, Linux and Android; on macOS its app posts them, `logic::macos_shell`): each
//! program's posted, scheduled and removed as the system shows it (`logic::system_notifications`),
//! under its id inside the program's; and the system's own permission, WaOS's, asked before the
//! first notification any program posts or schedules. On Windows an installed program's are posted
//! as the program, under its identity (`logic::program_identities`), which its Start menu shortcut
//! makes known to the system, with its name and icon, and a click on one comes back here; every
//! other program's are WaOS's, titled after the program's name as its user knows it, as they are
//! everywhere else. GNOME files a notification by its sender's process, whatever app it names, so
//! on Linux a program's are WaOS's. Whether a program may post at all is its own permission, which
//! the engine keeps. The notifications are the engine's shell's only where Waft's platform has
//! them.
//!
//! The invariant: the system is asked for WaOS's permission once, before anything is shown, since
//! the system's post never asks and is refused until the user allows; every post and schedule
//! arriving is answered; and a notification is removed through the same identity it was posted
//! under.

use std::collections::HashMap;
use std::future::{Future, ready};
use std::pin::Pin;
use std::rc::Rc;
use std::time::SystemTime;

use futures::FutureExt;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use futures::future::{LocalBoxFuture, Shared};
use waft::App;
use waft::ui::{self, NotificationActivation, Platform, PlatformRef};
use waos::WaOSHandle;
use waos_engine::bindings::wasdk::platform::notifications::NotificationError;
use waos_engine::{
    AppInstance, Notification, NotificationFuture, ShellNotificationScheduling, ShellNotifications,
};

use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use crate::logic::program_identities::installed_app_id;
use crate::logic::program_name::program_name;
use crate::logic::system_notifications::{Titled, system_id, system_notification};
use waos_program_window::serve_on_main_thread;

/// Waft's notifications, served to the engine as its shell's.
pub(crate) struct Notifications {
    shell: WaftNotifications,
    calls: ThreadBoundCalls<OpenNotifications>,
}

impl Notifications {
    /// Waft's notifications on `platform`, to serve to the engine; none where it has none.
    /// Whether the system takes replies and schedules is read now: a system's notifications offer
    /// the same for as long as WaOS runs.
    pub(crate) fn of(platform: &dyn Platform) -> Option<Notifications> {
        let notifications = platform.notifications()?;
        let (open, calls) = ThreadBound::new();
        let shell = WaftNotifications {
            open,
            replies: notifications.replies().is_some(),
            scheduling: notifications.scheduling().is_some(),
        };
        Some(Notifications { shell, calls })
    }

    /// The notifications as the engine's shell has them: each call is posted to the main thread,
    /// where [`serve`](Self::serve) carries it out.
    pub(crate) fn shell(&self) -> Box<dyn ShellNotifications> {
        Box::new(self.shell.clone())
    }

    /// From now on, each call of a program's is carried out through Waft's notifications, the
    /// program named as `waos` names it to its user. Answers where the clicks on the
    /// notifications posted as a program arrive, which WaOS's own handler never hears.
    pub(crate) fn serve(
        self,
        app: &mut App,
        waos: WaOSHandle,
    ) -> UnboundedReceiver<NotificationActivation> {
        let (clicks, arriving_clicks) = mpsc::unbounded();
        let open = OpenNotifications {
            platform: app.platform(),
            waos,
            permission: None,
            as_programs: HashMap::new(),
            clicks,
        };
        serve_on_main_thread(app, self.calls, open);
        arriving_clicks
    }
}

/// Waft's notifications, as the engine reaches them from a program's thread: each post, schedule
/// and removal is posted to the main thread, with the program it is of, and a post answered once
/// the system has it; at once, failed, where WaOS is quitting.
#[derive(Clone)]
struct WaftNotifications {
    open: ThreadBound<OpenNotifications>,
    replies: bool,
    scheduling: bool,
}

impl WaftNotifications {
    /// Shows `program`'s `notification` now, or at `at`, and answers whether the system has it.
    fn show(
        &self,
        program: &AppInstance,
        notification: &Notification,
        at: Option<SystemTime>,
    ) -> NotificationFuture {
        let (program, notification) = (program.clone(), notification.clone());
        let shown = (self.open).call_then(move |open| open.show(&program, &notification, at));
        Box::pin(shown.map(|shown| shown.unwrap_or_else(|_| Err(quitting()))))
    }
}

impl ShellNotifications for WaftNotifications {
    fn post(&self, program: &AppInstance, notification: &Notification) -> NotificationFuture {
        self.show(program, notification, None)
    }

    fn remove(&self, program: &AppInstance, id: &str) {
        let (program, id) = (program.clone(), id.to_owned());
        let removed = self.open.post(move |open| open.remove(&program, &id));
        if removed.is_err() {
            tracing::info!("WaOS is quitting: a notification is left as it is");
        }
    }

    fn offers_replies(&self) -> bool {
        self.replies
    }

    fn scheduling(&self) -> Option<&dyn ShellNotificationScheduling> {
        self.scheduling
            .then_some(self as &dyn ShellNotificationScheduling)
    }
}

impl ShellNotificationScheduling for WaftNotifications {
    fn schedule(
        &self,
        program: &AppInstance,
        notification: &Notification,
        at: SystemTime,
    ) -> NotificationFuture {
        self.show(program, notification, Some(at))
    }
}

/// The system's notifications as the programs' are posted to them, on the main thread.
struct OpenNotifications {
    platform: PlatformRef,
    /// Where an installed program's name is read.
    waos: WaOSHandle,
    /// The system's answer to WaOS's permission, asked before the first notification is shown,
    /// which every showing waits for.
    permission: Option<Shared<LocalBoxFuture<'static, ()>>>,
    /// The notifications posted as each program, by its identity, made at its first; none for a
    /// program the system lets WaOS post as no other.
    as_programs: HashMap<String, Option<Rc<dyn ui::Notifications>>>,
    /// Where a click on a notification posted as a program goes.
    clicks: UnboundedSender<NotificationActivation>,
}

/// What showing a notification answers the program.
type Shown = Pin<Box<dyn Future<Output = Result<(), NotificationError>>>>;

/// The notifications a program's goes to: those posted as it, or WaOS's own, titled after it.
enum Target {
    AsProgram(Rc<dyn ui::Notifications>),
    Waos(PlatformRef),
}

impl Target {
    fn notifications(&self) -> Option<&dyn ui::Notifications> {
        match self {
            Target::AsProgram(own) => Some(own.as_ref()),
            Target::Waos(platform) => platform.notifications(),
        }
    }
}

impl OpenNotifications {
    /// Shows `program`'s `notification` through the system's notifications, now or at `at`, once
    /// the system has answered WaOS's permission.
    fn show(
        &mut self,
        program: &AppInstance,
        notification: &Notification,
        at: Option<SystemTime>,
    ) -> Shown {
        let permission = self.permission();
        let (target, titled) = match self.posted_as(program) {
            Some(own) => (Target::AsProgram(own), Titled::Own),
            None => (Target::Waos(self.platform.clone()), Titled::AfterTheProgram),
        };
        let name = program_name(program, |id| self.waos.packages().ok()?.get(id));
        let (id, notification) = (program.name().to_owned(), notification.clone());
        Box::pin(async move {
            permission.await;
            let Some(notifications) = target.notifications() else {
                return failed("the system has no notifications").await;
            };
            let shown =
                system_notification(&id, &name, titled, &notification, notifications.replies());
            let posting = match (at, notifications.scheduling()) {
                (None, _) => notifications.post(&shown),
                (Some(at), Some(scheduling)) => scheduling.schedule(&shown, at),
                (Some(_), None) => return failed("the system schedules no notification").await,
            };
            posting.await.map_err(program_error)
        })
    }

    /// Takes `program`'s notification `id` away, shown or scheduled, through the identity it was
    /// posted under.
    fn remove(&mut self, program: &AppInstance, id: &str) {
        let own = self.posted_as(program);
        let notifications = own.as_deref().or_else(|| self.platform.notifications());
        if let Some(notifications) = notifications {
            notifications.remove(&system_id(program.name(), id));
        }
    }

    /// The system's answer to WaOS's permission to show notifications, asked the first time only,
    /// where the system keeps one.
    fn permission(&mut self) -> Shared<LocalBoxFuture<'static, ()>> {
        let platform = &self.platform;
        let asking = self.permission.get_or_insert_with(|| {
            let asked = platform
                .notifications()
                .and_then(|notifications| notifications.permission())
                .map(|permission| permission.request());
            async move {
                if let Some(asked) = asked {
                    let state = asked.await;
                    tracing::info!(?state, "the system's permission for WaOS's notifications");
                }
            }
            .boxed_local()
            .shared()
        });
        asking.clone()
    }

    /// The notifications `program`'s are posted as it through, where it is installed and the
    /// system lets WaOS post as it; none where they are WaOS's, titled after the program.
    fn posted_as(&mut self, program: &AppInstance) -> Option<Rc<dyn ui::Notifications>> {
        let (_, app_id) =
            installed_app_id(program.name(), |id| self.waos.packages().ok()?.get(id))?;
        self.notifications_as(&app_id)
    }

    /// The notifications posted as the app `app_id`, made the first time and kept, their clicks
    /// sent where WaOS hears them; none where the system will not let WaOS post as it.
    fn notifications_as(&mut self, app_id: &str) -> Option<Rc<dyn ui::Notifications>> {
        let (platform, clicks) = (&self.platform, &self.clicks);
        self.as_programs
            .entry(app_id.to_owned())
            .or_insert_with(|| {
                let clicks = clicks.clone();
                let made = notifications_posted_as(
                    platform.as_ref(),
                    app_id,
                    Rc::new(move |activation| {
                        let _ = clicks.unbounded_send(activation);
                    }),
                );
                if made.is_none() {
                    tracing::info!(
                        app_id,
                        "the system lets WaOS post as no program, so it posts as itself"
                    );
                }
                made
            })
            .clone()
    }
}

/// The notifications of the app `app_id`, which WaOS's process posts as, through what only Windows
/// offers, their clicks going to `clicked`; none where the platform is no Waft desktop host's, or
/// the system knows no app by the id.
#[cfg(windows)]
fn notifications_posted_as(
    platform: &dyn Platform,
    app_id: &str,
    clicked: Rc<dyn Fn(NotificationActivation)>,
) -> Option<Rc<dyn ui::Notifications>> {
    let winit = platform.downcast_ref::<waft_embedder_winit::WinitPlatform>()?;
    winit.windows()?.notifications_of(app_id, clicked)
}

/// None: only Windows lets a process post as another app.
#[cfg(not(windows))]
fn notifications_posted_as(
    _platform: &dyn Platform,
    _app_id: &str,
    _clicked: Rc<dyn Fn(NotificationActivation)>,
) -> Option<Rc<dyn ui::Notifications>> {
    None
}

fn failed(why: &str) -> Shown {
    Box::pin(ready(Err(NotificationError::Failed(why.to_owned()))))
}

fn quitting() -> NotificationError {
    NotificationError::Failed("WaOS is quitting".to_owned())
}

/// Why the system did not show a notification, as the program hears it: the system refusing WaOS
/// is a failure, since `denied` is the program's own permission's.
fn program_error(error: ui::NotificationError) -> NotificationError {
    match error {
        ui::NotificationError::Denied => {
            NotificationError::Failed("the system does not let WaOS show notifications".to_owned())
        }
        ui::NotificationError::Failed(reason) => NotificationError::Failed(reason),
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    use waft::ui::{EmbedderClient, NotificationActivation, PermissionState};
    use waft_test::{MockNotifications, TestPlatform};
    use waos::permissions::Setting;
    use waos_engine::{Answer, Question};
    use waos_package::ProgramId;

    use super::*;
    use crate::state::test_system::{Lines, TestSystem};

    const NOTIFICATIONS: &str = "dev.example.notifications";

    /// The app over a platform whose notifications are `notifications`, with `examples/notifications` installed, named Notifications, its user having
    /// allowed it notifications.
    fn with_notifications_installed(notifications: &MockNotifications) -> TestSystem {
        let platform = TestPlatform::new().with_notifications(Rc::new(notifications.clone()));
        let system = TestSystem::new(platform);
        system.install(
            waos_test_programs::NOTIFICATIONS,
            NOTIFICATIONS,
            "Notifications",
        );
        let id: ProgramId = NOTIFICATIONS.parse().unwrap();
        let granted = system.waos.settings().unwrap().change(&id, |own| {
            own.answers
                .set(Question::Notifications, Setting::Own(Answer::Granted));
        });
        granted.expect("the answer kept");
        system
    }

    /// Runs `examples/notifications`, installed, over a platform whose notifications are
    /// `notifications`, until it listens for activations, done posting; answers it and what it
    /// printed.
    fn run_notifications(
        notifications: &MockNotifications,
    ) -> (TestSystem, AppInstance, Arc<Lines>) {
        let system = with_notifications_installed(notifications);
        let lines = Arc::new(Lines::default());
        let program = system.run_as(waos_test_programs::NOTIFICATIONS, NOTIFICATIONS, &lines);
        system.run_tasks_until("the program done posting", || {
            lines.has("listening for activations")
        });
        (system, program, lines)
    }

    fn click(id: &str, action: Option<&str>, reply: Option<&str>) -> NotificationActivation {
        NotificationActivation {
            id: id.to_owned(),
            action: action.map(str::to_owned),
            reply: reply.map(str::to_owned),
        }
    }

    #[test]
    fn a_programs_notification_is_shown_under_its_id_titled_after_its_name_once_the_system_lets_waos()
     {
        let notifications =
            MockNotifications::new().asking(PermissionState::NotAsked, PermissionState::Granted);
        let (system, program, lines) = run_notifications(&notifications);
        for line in [
            "post greeting: ok",
            "post greeting again: ok",
            "post greeting with a reply: ok",
            "schedule reminder: ok",
        ] {
            assert!(lines.has(line), "{line}");
        }
        assert_eq!(
            notifications.times_asked(),
            1,
            "the system asked once, for WaOS"
        );
        let shown = notifications.shown();
        assert_eq!(shown.len(), 1, "posted again in its place: {shown:?}");
        assert_eq!(shown[0].id, "dev.example.notifications/greeting");
        assert_eq!(shown[0].title, "Notifications: Hello");
        let replies: Vec<_> = shown[0]
            .actions
            .iter()
            .map(|action| (action.id.as_str(), action.reply_placeholder()))
            .collect();
        assert_eq!(
            replies,
            [("later", None), ("answer", Some("Say something"))]
        );
        let scheduled = notifications.scheduled();
        assert_eq!(scheduled[0].0.id, "dev.example.notifications/reminder");
        assert_eq!(
            scheduled[0].1,
            UNIX_EPOCH + Duration::from_secs(4_102_444_800)
        );

        let shell = system
            .notifications
            .as_ref()
            .expect("the app's notifications");
        shell.remove(&program, "greeting");
        system.run_tasks_until("the greeting taken away", || {
            notifications.shown().is_empty()
        });
    }

    #[test]
    fn a_notification_the_system_does_not_let_waos_show_fails() {
        let notifications =
            MockNotifications::new().asking(PermissionState::NotAsked, PermissionState::Denied);
        let (_system, _program, lines) = run_notifications(&notifications);
        assert!(
            lines.has("post greeting: failed (the system does not let WaOS show notifications)")
        );
        assert_eq!(notifications.times_asked(), 1);
        assert!(notifications.shown().is_empty());
    }

    #[test]
    fn replies_and_scheduling_are_offered_where_the_system_has_them() {
        let notifications = MockNotifications::new()
            .without_replies()
            .without_scheduling();
        let (_system, _program, lines) = run_notifications(&notifications);
        assert!(lines.has("replies: none"));
        assert!(lines.has("scheduling: none"));
        assert_eq!(
            notifications.shown()[0].id,
            "dev.example.notifications/greeting"
        );
    }

    #[test]
    fn a_click_on_a_programs_notification_reaches_the_program_running() {
        let notifications = MockNotifications::new();
        let (mut system, _program, lines) = run_notifications(&notifications);
        let reply = click(
            "dev.example.notifications/greeting",
            Some("answer"),
            Some("hi"),
        );
        system.shell.notification_activated(reply);
        system.run_tasks_until("the click heard", || {
            lines.has(r#"activated: greeting Some("answer") Some("hi")"#)
        });
    }

    #[test]
    fn a_click_on_an_installed_programs_notification_starts_it() {
        let notifications = MockNotifications::new();
        let mut system = with_notifications_installed(&notifications);
        let later = click("dev.example.notifications/greeting", Some("later"), None);
        system.shell.notification_activated(later);
        system.run_tasks_until("the program started, posting its greeting", || {
            !notifications.shown().is_empty()
        });
        let running = waos::testing::apps_running(&system.waos);
        assert_eq!(running, [NOTIFICATIONS]);
        assert_eq!(system.problem(), None);
    }

    #[test]
    fn a_click_on_a_notification_of_a_program_no_longer_installed_tells_the_user() {
        let platform = TestPlatform::new().with_notifications(Rc::new(MockNotifications::new()));
        let mut system = TestSystem::new(platform);
        system
            .shell
            .notification_activated(click("dev.example.gone/greeting", None, None));
        system.run_tasks_until("the click's answer", || system.problem().is_some());
        assert_eq!(
            system.problem().as_deref(),
            Some(
                "dev.example.gone is no longer installed, so its notification has nothing to open"
            )
        );
        assert_eq!(system.asked_to_be_seen(), 1, "to say so");
    }
}
