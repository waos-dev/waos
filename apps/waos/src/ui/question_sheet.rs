//! What a program asks its user, in the design of the system's own prompts: on a phone's systems,
//! an alert as an iOS app presents one ([`QuestionAlert`]), as WaOS's phone pages are Cupertino's;
//! on a desktop, a plain sheet in Fluent's controls ([`QuestionSheet`]): the question on Fluent's
//! solid background, as tall as its content within what its placement gives it, as a macOS
//! dialog's view lays out at its content's height, and scrolling past it, with its replies: a question's two
//! answers, Allow and Don't allow; or the outputs its sound may play on, or the machines it may act
//! on as the user, a button each, scrolling when there are many, and Cancel; or that WaOS still
//! may not reach the phone's files, which something the user gave the program needs, and OK
//! (`logic::phone_files`). It is the program's
//! prompt, one widget wherever its placement shows it (`state::questions`), which dims what it is
//! shown over, if anything. The sheet shows what it is handed ([`SheetQuestion`]), which
//! [`QuestionSheetReader`] reads from the questions, nothing while the program asks nothing.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BoxConstraints, BuildContext, ColoredBox, Column, ConstrainedBox, CrossAxisAlignment,
    DefaultWidgetsLocalizations, Directionality, EdgeInsetsGeometry, Entity, IntoWidget, Listener,
    Locale, Localizations, MainAxisAlignment, MainAxisSize, Padding, PopScope, Row,
    SingleChildScrollView, SizedBox, StatelessWidget, Text, TextDirection, ValueChanged, WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction, DefaultCupertinoLocalizations};
use waft_winui::{Button, ButtonStyle, TextBlockStyle, ThemeResources};
use waos_engine::{Answer, AudioOutput, MachineChoice, Question, Role};
use waos_package::ProgramId;

use crate::logic::prompts::{Asking, ProgramQuestion, Reply};
use crate::state::questions::Questions;

/// The question's margins.
const MARGIN: f64 = 20.0;
const GAP: f64 = 8.0;

/// How tall the list of outputs or machines grows before it scrolls.
const CHOICES_HEIGHT: f64 = 200.0;

/// What the sheet puts to its user: a question, which output or machine to pick, or that WaOS
/// still may not reach the phone's files.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SheetQuestion {
    Question(ProgramQuestion),
    Output(Vec<AudioOutput>),
    Machine(Vec<MachineChoice>),
    PhoneFilesOff,
}

impl SheetQuestion {
    /// What `asking` puts to the user, without where the reply goes.
    pub(crate) fn of(asking: &Asking) -> SheetQuestion {
        match asking {
            Asking::Question { question, .. } => SheetQuestion::Question(question.clone()),
            Asking::Output { outputs, .. } => SheetQuestion::Output(outputs.clone()),
            Asking::Machine { machines, .. } => SheetQuestion::Machine(machines.clone()),
            Asking::PhoneFilesOff { .. } => SheetQuestion::PhoneFilesOff,
        }
    }
}

/// The sheet of what `app` asks its user now, as `questions` has it: the reader of the questions,
/// which hands the sheet what is asked and replies through them; nothing while `app` asks
/// nothing.
pub(crate) struct QuestionSheetReader {
    pub(crate) questions: Entity<Questions>,
    pub(crate) app: ProgramId,
}

impl fmt::Debug for QuestionSheetReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuestionSheetReader")
            .field("app", &self.app)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for QuestionSheetReader {
    fn build(&self, app: &mut App, _context: BuildContext) -> WidgetRef {
        let Some(pending) = self.questions.read(app).asked_of(&self.app) else {
            return SizedBox::shrink().into_widget();
        };
        let (questions, asking_app) = (self.questions.clone(), self.app.clone());
        let on_reply: ValueChanged<Option<Reply>> = Rc::new(move |app, reply| {
            questions.update(app, |questions, cx| questions.reply(&asking_app, reply, cx));
        });
        let question = SheetQuestion::of(&pending.asking);
        if cfg!(mobile) {
            let words = question.words(&pending.name);
            QuestionAlert { words, on_reply }.into_widget()
        } else {
            let name = pending.name.clone();
            QuestionSheet {
                name,
                question,
                on_reply,
            }
            .into_widget()
        }
    }
}

/// What an app asks its user as an iOS alert: its title is what is asked, which names the app,
/// its message says the rest, and each reply is an action, the one offered first in bold; the
/// system's Back does not dismiss it, since a question is answered. It brings the localizations
/// and the direction it reads, as the Fluent sheet brings its direction: it shows over an app's
/// view as well as in WaOS's own, and an app's view has no app of WaOS's above it.
pub(crate) struct QuestionAlert {
    pub(crate) words: QuestionWords,
    pub(crate) on_reply: ValueChanged<Option<Reply>>,
}

impl fmt::Debug for QuestionAlert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuestionAlert")
            .field("words", &self.words)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for QuestionAlert {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let actions = (self.words.choices.iter())
            .chain(&self.words.answers)
            .map(|choice| {
                let (on_reply, reply) = (Rc::clone(&self.on_reply), choice.reply.clone());
                CupertinoDialogAction::new(Text::new(choice.label.clone()))
                    .on_pressed(Listener::new(move |app| on_reply(app, reply.clone())))
                    .is_default_action(choice.preferred)
                    .into_widget()
            })
            .collect::<Vec<_>>();
        let alert = CupertinoAlertDialog::new()
            .title(Text::new(self.words.title.clone()))
            .content(Text::new(self.words.detail))
            .actions(actions);
        let alert = PopScope::new(alert).can_pop(false);
        Localizations::new(
            Locale::new("en"),
            vec![
                DefaultWidgetsLocalizations::delegate(),
                DefaultCupertinoLocalizations::delegate(),
            ],
        )
        .child(Directionality::new(TextDirection::Ltr, alert))
        .into_widget()
    }
}

/// What the app named `name` asks its user, `question`, with its replies, each telling
/// `on_reply`: none for Cancel, and for OK, which only reads.
pub(crate) struct QuestionSheet {
    pub(crate) name: String,
    pub(crate) question: SheetQuestion,
    pub(crate) on_reply: ValueChanged<Option<Reply>>,
}

impl fmt::Debug for QuestionSheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuestionSheet")
            .field("name", &self.name)
            .field("question", &self.question)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for QuestionSheet {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let words = self.question.words(&self.name);
        let resources = ThemeResources::of(app, context);
        let mut children = vec![
            Text::new(words.title)
                .style(
                    TextBlockStyle::Subtitle
                        .text_style(&resources, resources.text_fill_color_primary),
                )
                .into_widget(),
            Text::new(words.detail)
                .style(
                    TextBlockStyle::Body
                        .text_style(&resources, resources.text_fill_color_secondary),
                )
                .into_widget(),
        ];
        if !words.choices.is_empty() {
            let buttons = (words.choices.iter())
                .map(|choice| self.button(choice))
                .collect();
            children.push(choices(buttons));
        }
        children.push(
            Row::new()
                .main_axis_alignment(MainAxisAlignment::End)
                .spacing(GAP)
                .children(words.answers.iter().map(|answer| self.button(answer)))
                .into_widget(),
        );
        let sheet = Column::new()
            .main_axis_size(MainAxisSize::Min)
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .spacing(GAP * 2.0)
            .children(children);
        let content = Padding::new(EdgeInsetsGeometry::all(MARGIN)).child(sheet);
        let card = ColoredBox::new(resources.solid_background_fill_color_base)
            .child(SingleChildScrollView::new().child(content));
        Directionality::new(TextDirection::Ltr, card).into_widget()
    }
}

impl QuestionSheet {
    /// The button of `choice`, Fluent's accent where it is the reply preferred.
    fn button(&self, choice: &ReplyChoice) -> WidgetRef {
        let (on_reply, reply) = (Rc::clone(&self.on_reply), choice.reply.clone());
        let pressed = Listener::new(move |app| on_reply(app, reply.clone()));
        let style = if choice.preferred {
            ButtonStyle::Accent
        } else {
            ButtonStyle::Default
        };
        Button::text(choice.label.clone(), pressed)
            .style(style)
            .into_widget()
    }
}

/// What a question says to its user and the replies it offers, as the sheet shows them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QuestionWords {
    pub(crate) title: String,
    pub(crate) detail: &'static str,
    /// What to pick from, a reply each: the outputs or the machines.
    pub(crate) choices: Vec<ReplyChoice>,
    /// The replies it ends with: Allow and Don't allow, Cancel or OK.
    pub(crate) answers: Vec<ReplyChoice>,
}

/// One reply a question offers, under its label: none for Cancel, and for OK, which only reads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReplyChoice {
    pub(crate) label: String,
    pub(crate) reply: Option<Reply>,
    /// Whether it is the reply offered first, shown as such.
    pub(crate) preferred: bool,
}

impl ReplyChoice {
    fn new(label: impl Into<String>, reply: Option<Reply>) -> ReplyChoice {
        ReplyChoice {
            label: label.into(),
            reply,
            preferred: false,
        }
    }

    fn preferred(self) -> ReplyChoice {
        ReplyChoice {
            preferred: true,
            ..self
        }
    }
}

impl SheetQuestion {
    /// What it says to its user, the app named `name` asking, and its replies.
    pub(crate) fn words(&self, name: &str) -> QuestionWords {
        let cancel = || vec![ReplyChoice::new(CANCEL, None)];
        match self {
            SheetQuestion::Question(question) => QuestionWords {
                title: asked(name, question),
                detail: detail(question),
                choices: Vec::new(),
                answers: vec![
                    ReplyChoice::new(DONT_ALLOW, Some(Reply::Answer(Answer::Denied))),
                    ReplyChoice::new(ALLOW, Some(Reply::Answer(Answer::Granted))).preferred(),
                ],
            },
            SheetQuestion::Output(outputs) => QuestionWords {
                title: picking(name),
                detail: PICKED_DETAIL,
                choices: (outputs.iter())
                    .map(|output| {
                        let reply = Reply::Output(output.id.clone());
                        ReplyChoice::new(output.label.clone(), Some(reply))
                    })
                    .collect(),
                answers: cancel(),
            },
            SheetQuestion::Machine(machines) => QuestionWords {
                title: format!("Pick a machine for {name}"),
                detail: MACHINE_DETAIL,
                choices: (machines.iter())
                    .map(|machine| {
                        let reply = Reply::Machine(machine.id.clone());
                        ReplyChoice::new(machine.name.clone(), Some(reply))
                    })
                    .collect(),
                answers: cancel(),
            },
            SheetQuestion::PhoneFilesOff => QuestionWords {
                title: PHONE_FILES_OFF_TITLE.to_owned(),
                detail: PHONE_FILES_OFF_DETAIL,
                choices: Vec::new(),
                answers: vec![ReplyChoice::new(OK, None).preferred()],
            },
        }
    }
}

/// `buttons`, one above the other, scrolling past the sheet's height for them.
fn choices(buttons: Vec<WidgetRef>) -> WidgetRef {
    let list = Column::new()
        .main_axis_size(MainAxisSize::Min)
        .cross_axis_alignment(CrossAxisAlignment::Stretch)
        .spacing(GAP)
        .children(buttons);
    ConstrainedBox::new(BoxConstraints::new().max_height(CHOICES_HEIGHT))
        .child(SingleChildScrollView::new().child(list))
        .into_widget()
}

const ALLOW: &str = "Allow";
const DONT_ALLOW: &str = "Don't allow";
const CANCEL: &str = "Cancel";
const OK: &str = "OK";
const PHONE_FILES_OFF_TITLE: &str = "All files access is off";
const PHONE_FILES_OFF_DETAIL: &str =
    "WaOS can't read the files on this phone until you turn it on for WaOS in Android's settings.";
const PICKED_DETAIL: &str = "It may play there until it quits.";
const INSPECTOR_DETAIL: &str = "It sees the sites they reach, the files they open and change, when they use the camera and the microphone, and what they run, and it can start and end them. You can change this in its settings in WaOS's library.";
const MACHINE_DETAIL: &str = "It acts on the machine you pick as you: it can run any command there and read and change any file you can, until you remove the machine in its settings in WaOS's library.";

/// What the user is asked, `name` being the program's.
fn asked(name: &str, question: &ProgramQuestion) -> String {
    let what = match question {
        ProgramQuestion::Permission(Question::Notifications) => "show notifications".to_owned(),
        ProgramQuestion::Permission(Question::Camera) => "use the camera".to_owned(),
        ProgramQuestion::Permission(Question::Microphone) => "use the microphone".to_owned(),
        ProgramQuestion::LinkScheme(scheme) => format!("open {scheme} links"),
        ProgramQuestion::Role(Role::Inspector) => "see what your other programs do".to_owned(),
    };
    format!("Allow {name} to {what}?")
}

/// What the user is told beneath the question.
fn detail(question: &ProgramQuestion) -> &'static str {
    match question {
        ProgramQuestion::Permission(_) => "You can change this in its settings in WaOS's library.",
        ProgramQuestion::LinkScheme(_) => "They open in another app. WaOS keeps your answer.",
        ProgramQuestion::Role(Role::Inspector) => INSPECTOR_DETAIL,
    }
}

/// What the picker of outputs asks, `name` being the program's.
fn picking(name: &str) -> String {
    format!("Where should {name} play its sound?")
}

#[cfg(test)]
mod tests {
    use waft::testing::{WidgetTester, find};
    use waft::ui::ViewConstraints;
    use waft::{Column, IntoWidget, Offset, SingleChildScrollView};
    use waos_engine::{Answer, AudioOutput, MachineChoice, Role};

    use super::{
        ALLOW, CANCEL, DONT_ALLOW, INSPECTOR_DETAIL, MARGIN, OK, QuestionAlert, QuestionSheet,
        SheetQuestion, asked,
    };
    use crate::logic::prompts::{ProgramQuestion, Reply};
    use crate::ui::test_pages::{Calls, desktop_tester, ignored, in_fluent};

    /// The width a view lays the sheet out at, and the most it lets it be tall, in logical
    /// points, as a prompt's dialog on macOS does.
    const ROOM: [f64; 2] = [440.0, 600.0];

    /// The sheet of what `name` asks, `question`, alone in a view that lays it out at
    /// `ROOM`'s width and at any height up to `ROOM`'s, as a prompt's dialog does.
    fn with_room(name: &str, question: SheetQuestion) -> WidgetTester {
        let mut tester = desktop_tester();
        let ratio = tester.device_pixel_ratio();
        let [width, height] = ROOM.map(|side| side * ratio);
        let constraints = ViewConstraints::new(width, width, 0.0, height);
        tester.view().set_physical_constraints(constraints);
        let sheet = QuestionSheet {
            name: name.to_owned(),
            question,
            on_reply: ignored(),
        };
        tester.pump_widget(sheet.into_widget());
        tester
    }

    /// How tall the frame the view drew last is, in logical points.
    fn frame_height(tester: &WidgetTester) -> f64 {
        let frame = tester.view().last_frame_size().expect("a frame drawn");
        frame.height() / tester.device_pixel_ratio()
    }

    /// The sheet of what Forever asks, `question`, its replies kept in `replies`.
    fn asking(question: SheetQuestion, replies: &Calls<Option<Reply>>) -> WidgetTester {
        let mut tester = desktop_tester();
        let sheet = QuestionSheet {
            name: "Forever".to_owned(),
            question,
            on_reply: replies.callback(),
        };
        tester.pump_widget(in_fluent(sheet.into_widget()));
        tester
    }

    fn shown(tester: &WidgetTester, text: &str) -> usize {
        find::text(text).evaluate(tester).len()
    }

    /// Given room to spare, the sheet is its content's height, its question with its margins.
    #[test]
    fn a_sheet_given_room_to_spare_is_as_tall_as_its_content() {
        let question = ProgramQuestion::LinkScheme("zoommtg".to_owned());
        let tester = with_room("Forever", SheetQuestion::Question(question));
        let question_height = tester.get_size(find::by_type::<Column>().first()).height();
        let content = question_height + 2.0 * MARGIN;
        assert!(content < ROOM[1], "room to spare");
        assert!((frame_height(&tester) - content).abs() < 1.0);
    }

    /// Taller than the room it is given, the sheet takes all of it, and scrolls.
    #[test]
    fn a_sheet_taller_than_its_room_takes_it_all_and_scrolls() {
        let name = ["Forever"; 150].join(" ");
        let question = ProgramQuestion::LinkScheme("zoommtg".to_owned());
        let title = asked(&name, &question);
        let mut tester = with_room(&name, SheetQuestion::Question(question));
        assert!((frame_height(&tester) - ROOM[1]).abs() < 1.0);
        let before = tester.get_rect(find::text(&title)).top;
        tester.drag(
            find::by_type::<SingleChildScrollView>().first(),
            Offset::new(0.0, -200.0),
        );
        tester.pump_and_settle();
        assert!(tester.get_rect(find::text(&title)).top < before);
    }

    /// A question to open links of a scheme names it, and Allow answers it.
    #[test]
    fn a_question_about_a_link_scheme_is_answered_allow() {
        let replies = Calls::new();
        let question = ProgramQuestion::LinkScheme("zoommtg".to_owned());
        let mut tester = asking(SheetQuestion::Question(question), &replies);
        assert_eq!(shown(&tester, "Allow Forever to open zoommtg links?"), 1);
        tester.tap(find::text(ALLOW));
        assert_eq!(replies.made(), [Some(Reply::Answer(Answer::Granted))]);
    }

    /// A question to hold a role says what the role sees, and Don't allow answers it.
    #[test]
    fn a_question_about_a_role_says_what_the_role_sees() {
        let replies = Calls::new();
        let question = ProgramQuestion::Role(Role::Inspector);
        let mut tester = asking(SheetQuestion::Question(question), &replies);
        assert_eq!(
            shown(&tester, "Allow Forever to see what your other programs do?"),
            1
        );
        assert_eq!(shown(&tester, INSPECTOR_DETAIL), 1);
        tester.tap(find::text(DONT_ALLOW));
        assert_eq!(replies.made(), [Some(Reply::Answer(Answer::Denied))]);
    }

    /// A picker of outputs offers each, and answers the one tapped, or none at Cancel.
    #[test]
    fn a_picker_of_outputs_answers_the_output_tapped_or_none_when_cancelled() {
        let output = |id: &str, label: &str| AudioOutput {
            id: id.to_owned(),
            group_id: None,
            label: label.to_owned(),
        };
        let replies = Calls::new();
        let outputs = vec![
            output("speakers", "Speakers"),
            output("headphones", "Headphones"),
        ];
        let mut tester = asking(SheetQuestion::Output(outputs), &replies);
        assert_eq!(shown(&tester, "Where should Forever play its sound?"), 1);
        assert_eq!(shown(&tester, "Speakers"), 1);
        tester.tap(find::text("Headphones"));
        tester.tap(find::text(CANCEL));
        assert_eq!(
            replies.made(),
            [Some(Reply::Output("headphones".to_owned())), None]
        );
    }

    /// A picker of machines answers the machine tapped, or none at Cancel.
    #[test]
    fn a_picker_of_machines_answers_the_machine_tapped_or_none_when_cancelled() {
        let replies = Calls::new();
        let machines = vec![MachineChoice {
            id: "this-computer".to_owned(),
            name: "This computer".to_owned(),
        }];
        let mut tester = asking(SheetQuestion::Machine(machines), &replies);
        assert_eq!(shown(&tester, "Pick a machine for Forever"), 1);
        tester.tap(find::text("This computer"));
        tester.tap(find::text(CANCEL));
        assert_eq!(
            replies.made(),
            [Some(Reply::Machine("this-computer".to_owned())), None]
        );
    }

    /// The alert of a phone's systems shows over an app's view, which has no app of WaOS's above
    /// it, and answers the reply tapped.
    #[test]
    fn an_alert_over_an_app_s_view_answers_the_reply_tapped() {
        let replies = Calls::new();
        let machines = vec![MachineChoice {
            id: "this-computer".to_owned(),
            name: "This computer".to_owned(),
        }];
        let words = SheetQuestion::Machine(machines).words("Forever");
        let mut tester = desktop_tester();
        let alert = QuestionAlert {
            words,
            on_reply: replies.callback(),
        };
        tester.pump_widget(alert.into_widget());
        assert_eq!(shown(&tester, "Pick a machine for Forever"), 1);
        tester.tap(find::text("This computer"));
        assert_eq!(
            replies.made(),
            [Some(Reply::Machine("this-computer".to_owned()))]
        );
    }

    /// That WaOS still may not reach the phone's files is said, and OK reads it.
    #[test]
    fn the_phone_s_files_still_out_of_reach_is_said_and_read() {
        let replies = Calls::new();
        let mut tester = asking(SheetQuestion::PhoneFilesOff, &replies);
        tester.tap(find::text(OK));
        assert_eq!(replies.made(), [None]);
    }
}
