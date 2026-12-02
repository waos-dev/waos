//! Installing a package from a file the user picks: the system's file picker, through Waft's,
//! offering WaOS's packages where the system filters by type (`logic::opened_package`), on the
//! window of the view the library shows in. The file picked goes where a file opened with WaOS
//! goes: a path is opened as it is, and a document without one, as Android's picker hands it,
//! copied first (`Library::open_documents`); then the library asks whether to install it.
//!
//! While the picker is open the library is picking, which keeps the launcher from going as the
//! picker takes its focus (`logic::launcher_rules`).
//!
//! The invariant: a pick reaches the library exactly as a file opened with WaOS does, so nothing
//! here opens, verifies or installs a package; a cancelled pick changes nothing but ending the
//! picking, which every answer of the picker ends.

use waft::ui::{FileDialogError, OpenOptions, PickedFile, ViewId};
use waft::{App, Context};

use super::{Library, OpenedFiles};
use crate::logic::opened_package::package_file_type;

/// Whether the system has a file picker to install a package from.
pub(crate) fn picks_packages(app: &App) -> bool {
    app.platform().file_dialogs().is_some()
}

impl Library {
    /// Whether the system's file picker the library opened for a package is open, until it
    /// answers.
    pub(crate) fn is_picking(&self) -> bool {
        self.picking
    }

    /// Shows the system's file picker for a package to install, on the window of `parent`; the
    /// package picked is asked about as one opened with WaOS. A picker the system does not show is
    /// the library's problem.
    pub(crate) fn pick_package(&mut self, parent: Option<ViewId>, cx: &mut Context<Library>) {
        let options = OpenOptions {
            types: vec![package_file_type()],
            ..OpenOptions::default()
        };
        let platform = cx.platform();
        let Some(picked) = platform
            .file_dialogs()
            .map(|dialogs| dialogs.open_file(parent, options))
        else {
            return self.failed("this system has no file picker".to_owned(), cx);
        };
        self.picking = true;
        let library = cx.weak_entity();
        // The task runs to its end whether or not its handle is kept.
        let _picking = cx.spawn(async move |cx| {
            let picked = picked.await;
            cx.update(|app: &mut App| {
                if let Some(library) = library.upgrade() {
                    library.update(app, |library, cx| library.package_picked(picked, cx));
                }
            });
        });
    }

    /// What the picker answered, which ends the picking: the file picked, taken as one opened
    /// with WaOS; nothing more for a cancelled pick; why not, for a picker that failed.
    fn package_picked(
        &mut self,
        picked: Result<Option<PickedFile>, FileDialogError>,
        cx: &mut Context<Library>,
    ) {
        self.picking = false;
        let file = match picked {
            Ok(Some(file)) => file,
            Ok(None) => return,
            Err(error) => return self.failed(error.to_string(), cx),
        };
        tracing::info!(?file, "the user picked a package to install");
        let OpenedFiles { paths, documents } = OpenedFiles::of(vec![file]);
        if !paths.is_empty() {
            self.open_files(paths, cx);
        }
        self.open_documents(documents, cx);
    }
}

/// The picking rules on a desktop's shell of the tests' own (`state::test_shell`), drawing
/// nothing, its file dialogs answering each in turn what the test gives.
#[cfg(test)]
mod tests {
    use waft::ui::View as _;
    use waft_test::AskedDialog;

    use super::*;
    use crate::logic::command_line::LibraryPlace;
    use crate::state::library::Question;
    use crate::state::test_shell::{Environment, TestShell};

    const TRIANGLE: &str = "dev.example.triangle";

    /// macOS's desktop, the library in the launcher, summoned at launch.
    fn desktop() -> TestShell {
        TestShell::start(Environment::launcher(LibraryPlace::Launcher))
    }

    /// The user asks to install from a file, in the launcher's window.
    fn pick_package(desktop: &mut TestShell) -> ViewId {
        let view = desktop.windows()[0].test_view().id();
        desktop.update_library(|library, cx| library.pick_package(Some(view), cx));
        view
    }

    #[test]
    fn a_package_picked_is_asked_about_as_one_opened_with_waos() {
        let mut desktop = desktop();
        let package = desktop.package(
            TRIANGLE,
            "Triangle",
            "1.0.0",
            waos::testing::installs::EMPTY_COMPONENT,
        );
        desktop
            .platform
            .dialog_answers
            .borrow_mut()
            .push_back(package);

        let view = pick_package(&mut desktop);

        let options = OpenOptions {
            types: vec![package_file_type()],
            ..OpenOptions::default()
        };
        assert_eq!(
            desktop.platform.file_dialogs.asked(),
            [AskedDialog::OpenFile(Some(view), options)],
            "one file of WaOS's packages, over the library's window"
        );
        desktop.run_until("the question", |desktop| {
            desktop
                .read_library(|library, _| matches!(library.question(), Some(Question::Install(_))))
        });
    }

    #[test]
    fn a_cancelled_pick_asks_nothing_and_says_nothing() {
        let mut desktop = desktop();

        pick_package(&mut desktop);

        desktop.read_library(|library, _| {
            assert!(!library.is_picking(), "the picker answered");
            assert!(library.question().is_none());
            assert_eq!(library.problem(), None);
        });
    }

    #[test]
    fn the_library_is_picking_until_the_picker_answers_a_cancel_too() {
        let mut desktop = desktop();
        let library = desktop.library.clone();

        library.update(&mut desktop.shell.app(), |library, cx| {
            library.pick_package(None, cx);
        });

        assert!(
            desktop.read_library(|library, _| library.is_picking()),
            "until it answers"
        );
        desktop.turn();
        assert!(
            !desktop.read_library(|library, _| library.is_picking()),
            "cancelled"
        );
    }
}
