//! The programs' file dialogs on the main thread, over Waft's: each shown as a sheet on the window
//! of the program's view it names, or, where it names none, over the program's own screen, its
//! front window or the window reserved for its first request, never over a screen Waft would pick;
//! and answered with the paths the user chose, which the engine mounts. The dialogs are the
//! engine's shell's only where Waft's platform has them.
//!
//! The invariant: every dialog arriving is answered, with the paths chosen or with why none were,
//! so no program waits for an answer that cannot come.

use std::path::PathBuf;
use std::rc::Rc;

use futures::FutureExt;
use futures::channel::oneshot;
use waft::ui::{self, Platform, ViewId};
use waft::{App, AsyncApp, Center, Directionality, Entity, IntoWidget, Text, TextDirection};
use waos_engine::bindings::wasdk::platform::file_dialogs::DialogError;
use waos_engine::bindings::wasdk::platform::views;
use waos_engine::{
    AppInstance, FileDialogFuture, FolderOptions, OpenOptions, SaveOptions, ShellFileDialogs,
};
use waos_package::ProgramId;
use waos_program_window::{
    PromptWindows, ShownPrompt, picked_file_paths, picked_folder_path, waft_folder_options,
    waft_open_options, waft_save_options,
};

use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use crate::state::ViewWindows;
use waos_program_window::serve_on_main_thread;

/// Waft's file dialogs, served to the engine as its shell's.
pub(crate) struct FileDialogs {
    shell: WaftFileDialogs,
    calls: ThreadBoundCalls<OpenDialogs>,
}

impl FileDialogs {
    /// Waft's file dialogs on `platform`, to serve to the engine; none where it has none.
    pub(crate) fn of(platform: &dyn Platform) -> Option<FileDialogs> {
        platform.file_dialogs()?;
        let (dialogs, calls) = ThreadBound::new();
        let shell = WaftFileDialogs(dialogs);
        Some(FileDialogs { shell, calls })
    }

    /// The dialogs as the engine's shell has them: each is posted to the main thread, where
    /// [`serve`](Self::serve) shows it.
    pub(crate) fn shell(&self) -> Box<dyn ShellFileDialogs> {
        Box::new(self.shell.clone())
    }

    /// From now on, each dialog a program asks for is shown through Waft's, on the window of
    /// the program's view in `view_windows` it names, or over the program's own screen; and, where
    /// `screens_of_their_own` places prompts in windows of their own, a phone's, over a screen
    /// opened for the dialog where the program has none, closed once the dialog is answered. A
    /// pick Android gives without a path is answered by where it is on the phone's storage, shared
    /// at `phone_storage`; none where the system's picks are paths.
    pub(crate) fn serve(
        self,
        app: &mut App,
        view_windows: Entity<ViewWindows>,
        screens_of_their_own: Option<Rc<PromptWindows>>,
        phone_storage: Option<PathBuf>,
    ) {
        let open = OpenDialogs {
            app: app.to_async(),
            view_windows,
            screens_of_their_own,
            phone_storage,
        };
        serve_on_main_thread(app, self.calls, open);
    }
}

/// A dialog of each kind, with what it offers, in Waft's terms.
enum Dialog {
    OpenFile(ui::OpenOptions),
    OpenFiles(ui::OpenOptions),
    OpenFolder(ui::FolderOptions),
    SaveFile(ui::SaveOptions),
}

/// What the dialogs are shown over, on the main thread.
struct OpenDialogs {
    app: AsyncApp,
    view_windows: Entity<ViewWindows>,
    screens_of_their_own: Option<Rc<PromptWindows>>,
    phone_storage: Option<PathBuf>,
}

/// The paths a dialog's user chose; none when the user cancelled.
type DialogAnswer = Result<Vec<PathBuf>, DialogError>;

impl OpenDialogs {
    /// Shows `program`'s `dialog`, a sheet on the window of its view `parent` names or over its
    /// own screen, and tells `chosen` the paths the user chose; the dialog goes unanswered where
    /// the program stops waiting first.
    fn show(
        &self,
        program: AppInstance,
        parent: Option<views::ViewId>,
        dialog: Dialog,
        chosen: oneshot::Sender<DialogAnswer>,
    ) {
        if chosen.is_canceled() {
            return;
        }
        self.app
            .update(|app| self.show_on(app, program, parent, dialog, chosen));
    }

    fn show_on(
        &self,
        app: &mut App,
        program: AppInstance,
        parent: Option<views::ViewId>,
        dialog: Dialog,
        mut chosen: oneshot::Sender<DialogAnswer>,
    ) {
        let over = parent_view(app, &self.view_windows, &program, parent);
        let screen = match (over, &self.screens_of_their_own) {
            (None, Some(prompt_windows)) => Some(screen_of_its_own(app, prompt_windows, &program)),
            _ => None,
        };
        let phone_storage = self.phone_storage.clone();
        // Dropping the task's handle detaches it.
        drop(app.spawn(async move |cx| {
            let (over, screen_of_its_own) = match screen {
                Some((shown, arrived)) => (arrived.await.ok(), Some(shown)),
                None => (over, None),
            };
            let shown = cx.update(|app| show(app, over, dialog, phone_storage));
            let mut shown = std::pin::pin!(shown);
            let outcome = match futures::future::select(shown.as_mut(), chosen.cancellation()).await
            {
                futures::future::Either::Left((picked, _)) => Some(picked),
                futures::future::Either::Right(((), _)) => None,
            };
            // The screen opened for the dialog closes once it is answered.
            drop(screen_of_its_own);
            if let Some(picked) = outcome {
                // A program that ended meanwhile hears nothing.
                let _ = chosen.send(picked);
            }
        }));
    }
}

/// Posts `dialog` of `program`'s to the main thread, a sheet on its view `parent`, and answers the
/// paths chosen in it; failed, at once, where WaOS is quitting.
fn ask(
    dialogs: &ThreadBound<OpenDialogs>,
    program: &AppInstance,
    parent: Option<views::ViewId>,
    dialog: Dialog,
) -> impl Future<Output = DialogAnswer> + Send + use<> {
    let (chosen, answered) = oneshot::channel();
    let program = program.clone();
    let posted = dialogs.post(move |dialogs| dialogs.show(program, parent, dialog, chosen));
    if posted.is_err() {
        tracing::info!("WaOS is quitting: a file dialog is not shown");
    }
    answered.map(|chosen| {
        chosen.unwrap_or_else(|_| Err(DialogError::Failed("WaOS is quitting".to_owned())))
    })
}

/// Waft's dialogs, as the engine reaches them: every one is posted to the main thread.
#[derive(Clone)]
struct WaftFileDialogs(ThreadBound<OpenDialogs>);

impl ShellFileDialogs for WaftFileDialogs {
    fn open_file(
        &self,
        program: &AppInstance,
        parent: Option<views::ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Option<PathBuf>> {
        let dialog = Dialog::OpenFile(waft_open_options(options));
        let asked = ask(&self.0, program, parent, dialog);
        Box::pin(asked.map(|chosen| Ok(chosen?.into_iter().next())))
    }

    fn open_files(
        &self,
        program: &AppInstance,
        parent: Option<views::ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Vec<PathBuf>> {
        let dialog = Dialog::OpenFiles(waft_open_options(options));
        Box::pin(ask(&self.0, program, parent, dialog))
    }

    fn open_folder(
        &self,
        program: &AppInstance,
        parent: Option<views::ViewId>,
        options: FolderOptions,
    ) -> FileDialogFuture<Option<PathBuf>> {
        let dialog = Dialog::OpenFolder(waft_folder_options(options));
        let asked = ask(&self.0, program, parent, dialog);
        Box::pin(asked.map(|chosen| Ok(chosen?.into_iter().next())))
    }

    fn save_file(
        &self,
        program: &AppInstance,
        parent: Option<views::ViewId>,
        options: SaveOptions,
    ) -> FileDialogFuture<Option<PathBuf>> {
        let dialog = Dialog::SaveFile(waft_save_options(options));
        let asked = ask(&self.0, program, parent, dialog);
        Box::pin(asked.map(|chosen| Ok(chosen?.into_iter().next())))
    }
}

/// The Waft view a dialog of `program` is shown over: the window of its view `parent` names, or
/// else its own screen; none where it has neither.
fn parent_view(
    app: &App,
    view_windows: &Entity<ViewWindows>,
    program: &AppInstance,
    parent: Option<views::ViewId>,
) -> Option<ViewId> {
    let windows = view_windows.read(app);
    let named = parent.and_then(|view| {
        let (waft_view, _ratio) = windows.waft_view_of(app, |shown, shown_view| {
            shown == program && shown_view.id() == view
        })?;
        Some(waft_view)
    });
    named.or_else(|| windows.screen_of(program))
}

/// A screen opened for a dialog of `program`, which has none of its own: a window of its own
/// saying whose dialog it is, and what resolves with its view once it arrives; none for a program
/// the engine runs under no app's id, whose window would name no app.
fn screen_of_its_own(
    app: &mut App,
    prompt_windows: &PromptWindows,
    program: &AppInstance,
) -> (ShownPrompt, oneshot::Receiver<ViewId>) {
    let Ok(id) = program.name().parse::<ProgramId>() else {
        let (_none, arrived) = oneshot::channel();
        return (ShownPrompt::new(|| {}), arrived);
    };
    let name = Center::new().child(Text::new(program.name().to_owned()));
    // A window of its own has no app's reading direction; a name reads the same either way.
    let words = Directionality::new(TextDirection::Ltr, name).into_widget();
    prompt_windows.show_on_a_screen_of_its_own(app, &id, words, Rc::new(|_app| {}))
}

/// Shows `dialog` through Waft's, over the view `parent`, and answers the paths chosen, a pick
/// without a path where it is on the phone's storage, shared at `phone_storage`.
fn show(
    app: &mut App,
    parent: Option<ViewId>,
    dialog: Dialog,
    phone_storage: Option<PathBuf>,
) -> impl Future<Output = Result<Vec<PathBuf>, DialogError>> + use<> {
    let platform = app.platform();
    let shown = platform.file_dialogs().map(|dialogs| match dialog {
        Dialog::OpenFile(options) => {
            picked_file_paths(dialogs.open_file(parent, options), phone_storage)
        }
        Dialog::OpenFiles(options) => {
            picked_file_paths(dialogs.open_files(parent, options), phone_storage)
        }
        Dialog::OpenFolder(options) => {
            picked_folder_path(dialogs.open_folder(parent, options), phone_storage)
        }
        Dialog::SaveFile(options) => {
            picked_file_paths(dialogs.save_file(parent, options), phone_storage)
        }
    });
    async move {
        let Some(shown) = shown else {
            return Err(DialogError::Failed("no file dialogs".to_owned()));
        };
        shown.await
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    use futures::FutureExt;
    use futures::channel::oneshot;
    use waft::Shell;
    use waft::ui::{
        EmbedderClient, FileDialogFuture as WaftDialogFuture, FileDialogs as WaftFileDialogs,
        FolderOptions as WaftFolderOptions, OpenOptions as WaftOpenOptions, PickedFile,
        PickedFolder, SaveOptions as WaftSaveOptions,
    };
    use waft_test::TestPlatform;
    use waos::testing::engine;
    use waos_engine::OpenOptions;

    use super::*;
    use crate::logic::placement::WaosWindows;
    use crate::logic::program_faces::ProgramFaces;
    use crate::state::listen_for_windows;

    #[derive(Clone, Default)]
    struct PendingWaftDialogs {
        held: Rc<RefCell<Vec<oneshot::Sender<Option<PickedFile>>>>>,
    }

    impl PendingWaftDialogs {
        fn cancelled(&self, index: usize) -> bool {
            self.held
                .borrow()
                .get(index)
                .is_some_and(oneshot::Sender::is_canceled)
        }
    }

    impl WaftFileDialogs for PendingWaftDialogs {
        fn open_file(
            &self,
            _parent: Option<ViewId>,
            _options: WaftOpenOptions,
        ) -> WaftDialogFuture<Option<PickedFile>> {
            let (tx, rx) = oneshot::channel();
            self.held.borrow_mut().push(tx);
            Box::pin(rx.map(|picked| Ok(picked.unwrap_or(None))))
        }

        fn open_files(
            &self,
            _parent: Option<ViewId>,
            _options: WaftOpenOptions,
        ) -> WaftDialogFuture<Vec<PickedFile>> {
            Box::pin(std::future::ready(Ok(Vec::new())))
        }

        fn open_folder(
            &self,
            _parent: Option<ViewId>,
            _options: WaftFolderOptions,
        ) -> WaftDialogFuture<Option<PickedFolder>> {
            Box::pin(std::future::ready(Ok(None)))
        }

        fn save_file(
            &self,
            _parent: Option<ViewId>,
            _options: WaftSaveOptions,
        ) -> WaftDialogFuture<Option<PickedFile>> {
            Box::pin(std::future::ready(Ok(None)))
        }
    }

    #[test]
    fn dropping_a_file_dialogs_future_drops_wafts_dialog_future() {
        let waft_dialogs = PendingWaftDialogs::default();
        let platform =
            Rc::new(TestPlatform::new().with_file_dialogs(Rc::new(waft_dialogs.clone())));
        let folder = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let waos = crate::logic::placement::tests::nothing_installed(
            folder.path(),
            runtime.handle().clone(),
        );
        let (placement, requests) = WaosWindows::new(ProgramFaces::new(waos.handle(), None));
        let engine = engine::engine(Arc::new(placement));
        let program = engine
            .load(
                Path::new(waos_test_programs::FOREVER),
                &waos::testing::installs::compiled_code_of(waos_test_programs::FOREVER),
            )
            .expect("forever loads");
        let running = engine
            .run(&program, Default::default())
            .expect("forever runs");

        let served = Rc::new(RefCell::new(None));
        let kept = Rc::clone(&served);
        let mut shell = Shell::new(platform, move |app| {
            let dialogs = FileDialogs::of(&*app.platform()).expect("waft file dialogs");
            let windows = listen_for_windows(app, requests);
            *kept.borrow_mut() = Some(dialogs.shell());
            dialogs.serve(app, windows, None, None);
        });
        let dialogs_shell = served.borrow_mut().take().unwrap();
        let future = dialogs_shell.open_file(&running, None, OpenOptions::default());
        wake_until("waft dialog opens", &mut shell, || {
            waft_dialogs.held.borrow().len() == 1
        });
        assert!(!waft_dialogs.cancelled(0));

        drop(future);
        wake_until("waft dialog future is dropped", &mut shell, || {
            waft_dialogs.cancelled(0)
        });
        running.stop();
    }

    fn wake_until(what: &str, shell: &mut Shell, ready: impl Fn() -> bool) {
        for _ in 0..100 {
            if ready() {
                return;
            }
            shell.wake(Duration::ZERO);
        }
        panic!("{what} never happened");
    }
}
