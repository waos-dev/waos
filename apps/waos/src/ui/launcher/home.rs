//! The launcher's home: a search row as its top, over the home's body (`FluentHomeBody`), the
//! grid of the programs installed with who records above it. The row is a magnifier, the field
//! the user types in, which has the keyboard whenever the launcher's window has the focus, and
//! "…", whose menu opens the rest of the library in the same card, getting programs and every
//! program's settings, and quits WaOS where its own menus do (`state::quitting`). What is typed is what the library searches its programs for, so the grid
//! filters as the user types, as the phone's home filters by its search pill; Enter opens the
//! first program shown. A category chosen shows in the field as a token before what is typed,
//! which Backspace takes back (`ui::library::search_field`). The arrow keys move a highlight over
//! the icons, which goes once the window has the focus again.
//!
//! The home is handed what it shows and its callbacks by [`LauncherHomeReader`], which reads the
//! library.
//!
//! The invariant: the field holds what the home is handed as searched for. What the user types
//! goes to `on_search`, and a search handed from elsewhere, as the launcher goes and the library
//! empties it, is put in the field.

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use waft::ui::{ViewFocusEvent, ViewFocusState};
use waft::{
    App, BuildContext, Builder, Column, CrossAxisAlignment, Curves, EdgeInsetsGeometry, Entity,
    Expanded, Focus, FocusNode, FocusNodeLeaf, FrameCallback, GlobalKey, Handle, IntoWidget,
    KeyEventResult, Listenable, Listener, MediaQuery, OptionRetained, Padding, Ref, Row,
    SchedulerBinding, ScrollPositionAlignmentPolicy, Scrollable, State, StateData, StatefulWidget,
    StatelessWidget, TextEditingController, TextEditingControllerLeaf, ValueChanged, View,
    WidgetRef, WidgetsBinding, WidgetsBindingObserverObject, WidgetsBindingObserverRef,
};
use waft_services::{KeyEvent, LogicalKeyboardKey};
use waft_winui::{
    Button, ButtonStyle, FluentSymbol, FlyoutTarget, FontIcon, MenuFlyout, MenuFlyoutItem, TextBox,
    ThemeResources,
};
use waos_package::ProgramId;

use crate::logic::icon_rows::{IconPlace, IconRows, Step, first_row};
use crate::state::library::{Library, LibraryPage, SettingsPage};
use crate::state::quitting::{ask_to_quit, offers_quit};
use crate::state::recordings::Recordings;
use crate::ui::library::home::HomeEntry;
use crate::ui::library::home::fluent::{FluentHomeBody, MARGIN, columns_in};
use crate::ui::library::home::icon_grid::Highlighted;
use crate::ui::library::search_field::{search_token, takes_back_a_token, with_no_box};
use crate::ui::library::{fluent_home_body, library_call, words};

/// The size of the search row's text and icons.
const SEARCH_FONT_SIZE: f64 = 18.0;
const ICON_SIZE: f64 = 18.0;

/// The launcher's home as the library has it: the reader of the library and its recordings, which
/// hands the home what it shows and its callbacks, the library's calls.
#[derive(Debug)]
pub(crate) struct LauncherHomeReader {
    pub(crate) library: Entity<Library>,
    pub(crate) recordings: Entity<Recordings>,
}

impl StatelessWidget for LauncherHomeReader {
    fn build(&self, app: &mut App, _context: BuildContext) -> WidgetRef {
        let quits = offers_quit(app.platform().target_platform());
        LauncherHome {
            body: fluent_home_body(&self.library, &self.recordings, app),
            on_search: library_call(&self.library, |library, typed: String, cx| {
                library.search_for(&typed, cx);
            }),
            on_quit: quits.then(|| Listener::new(ask_to_quit)),
        }
        .into_widget()
    }
}

/// The launcher's home: the search row over `body`, whose highlight is the home's own. What is
/// typed goes to `on_search`; Enter, the highlight, Backspace and "…" reach `body`'s callbacks,
/// and "…"'s Quit WaOS `on_quit`, where it is given.
pub(crate) struct LauncherHome {
    pub(crate) body: FluentHomeBody,
    pub(crate) on_search: ValueChanged<String>,
    pub(crate) on_quit: Option<Listener>,
}

impl fmt::Debug for LauncherHome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LauncherHome")
            .field("body", &self.body)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for LauncherHome {
    type State = LauncherHomeState;

    fn create_state(&self) -> LauncherHomeState {
        LauncherHomeState {
            state: StateData::new(),
            field: None,
            menu: None,
            view_focus: None,
            highlighted: None,
            highlight_key: GlobalKey::new(),
        }
    }
}

pub(crate) struct LauncherHomeState {
    state: StateData<LauncherHome>,
    field: Option<SearchField>,
    /// The menu of "…".
    menu: Option<Ref<MenuFlyout>>,
    /// What hears the window's focus, while the home shows.
    view_focus: Option<WidgetsBindingObserverRef>,
    /// The icon the arrow keys are on; none while the keys are the search field's.
    highlighted: Option<IconPlace>,
    /// What the highlight is built under, by which it is scrolled into sight.
    highlight_key: GlobalKey,
}

/// What is typed in the search field, and what gives it the keyboard.
struct SearchField {
    text: Ref<TextEditingController>,
    focus: Ref<FocusNode>,
}

impl State for LauncherHomeState {
    type Widget = LauncherHome;
    waft_widgets::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let text = TextEditingController::new(app);
        let searched = self.widget(app).body.apps.search.clone();
        text.set_text(app, searched);
        text.add_listener(app, Listener::new(move |app| self.typed(app)));
        let field = SearchField {
            text,
            focus: FocusNode::new(app),
        };
        let menu = MenuFlyout::new(app, self.menu_items(app));
        let view_focus: WidgetsBindingObserverRef = Rc::new(self);
        WidgetsBinding::instance(app).add_observer(app, Rc::clone(&view_focus));
        let state = app.get_mut(self);
        state.field = Some(field);
        state.menu = Some(menu);
        state.view_focus = Some(view_focus);
        self.give_the_keyboard_after_this_frame(app);
    }

    /// A search handed from elsewhere is put in the field.
    fn did_update_widget(self: Handle<Self>, app: &mut App, _old: &LauncherHome) {
        let searched = self.widget(app).body.apps.search.clone();
        let text = self.text(app);
        if text.text_value(app) != searched {
            text.set_text(app, searched);
        }
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(view_focus) = app.get_mut(self).view_focus.take() {
            WidgetsBinding::instance(app).remove_observer(app, &view_focus);
        }
        if let Some(menu) = app.get_mut(self).menu.take() {
            menu.dispose(app);
        }
        if let Some(field) = app.get_mut(self).field.take() {
            field.text.dispose(app);
            field.focus.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let resources = ThemeResources::of(app, context);
        let state = app.get(self);
        let highlighted = state.highlighted.map(|place| Highlighted {
            place,
            key: state.highlight_key.clone(),
        });
        let body = FluentHomeBody {
            highlighted,
            ..self.widget(app).body.clone()
        };
        Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children([
                self.search_row(app, &resources),
                Expanded::new(body).into_widget(),
            ])
            .into_widget()
    }
}

impl WidgetsBindingObserverObject for LauncherHomeState {
    /// The home's window has the focus again, as the launcher shows: the field takes the
    /// keyboard, and no icon is highlighted.
    fn did_change_view_focus(self: Handle<Self>, app: &mut App, event: ViewFocusEvent) {
        if !self.mounted(app)
            || event.state != ViewFocusState::Focused
            || View::maybe_id_of(app, self.context(app)) != Some(event.view_id)
        {
            return;
        }
        self.clear_highlight(app);
        self.give_the_keyboard_after_this_frame(app);
    }
}

impl LauncherHomeState {
    fn field(self: Handle<Self>, app: &App) -> &SearchField {
        app.get(self).field.as_ref().expect("made in init_state")
    }

    /// What is typed in the search field.
    fn text(self: Handle<Self>, app: &App) -> Handle<TextEditingController> {
        self.field(app).text.handle()
    }

    /// What gives the search field the keyboard.
    fn focus(self: Handle<Self>, app: &App) -> Handle<FocusNode> {
        self.field(app).focus.handle()
    }

    /// The magnifier, the category chosen as a token, the field and "…".
    fn search_row(self: Handle<Self>, app: &App, resources: &ThemeResources) -> WidgetRef {
        let field = self.field(app);
        let category = self.widget(app).body.apps.category;
        let magnifier = FontIcon::symbol(FluentSymbol::Search)
            .font_size(ICON_SIZE)
            .foreground(resources.text_fill_color_secondary);
        // No caret blinks in the empty field: it shows once something is typed, or after a
        // token, which it can take back. The field has the keyboard all along, so the first
        // key, an input method's among them, is its.
        let something_typed = !field.text.text_value(app).is_empty();
        // A token says what is searched already, as macOS's Apps has it: no placeholder after it.
        let placeholder = if category.is_some() {
            ""
        } else {
            words::SEARCH_PROGRAMS
        };
        let text_box = TextBox::new(field.text.erase())
            .focus_node(field.focus.erase())
            .placeholder_text(placeholder)
            .font_size(SEARCH_FONT_SIZE)
            .show_cursor(something_typed || category.is_some());
        let opening_the_first = Focus::new(with_no_box(text_box))
            .skip_traversal(true)
            .can_request_focus(false)
            .on_key_event(Rc::new(move |app, _, event| self.key_pressed(app, event)));
        Padding::new(EdgeInsetsGeometry::from_ltrb(
            MARGIN,
            16.0,
            MARGIN - 8.0,
            16.0,
        ))
        .child(
            Row::new().spacing(12.0).children(
                [magnifier.into_widget()]
                    .into_iter()
                    .chain(category.map(|category| {
                        search_token(words::category(category), SEARCH_FONT_SIZE, resources)
                    }))
                    .chain([
                        Expanded::new(opening_the_first).into_widget(),
                        self.more_button(),
                    ]),
            ),
        )
        .into_widget()
    }

    /// "…", which opens its menu under it.
    fn more_button(self: Handle<Self>) -> WidgetRef {
        FlyoutTarget::new(Builder::new(move |_app, target| {
            let open = Listener::new(move |app| {
                if let Some(menu) = app.get(self).menu.handle() {
                    menu.show_at(app, target);
                }
            });
            Button::new(
                FontIcon::symbol(FluentSymbol::More).font_size(ICON_SIZE),
                open,
            )
            .style(ButtonStyle::Subtle)
            .padding([8.0, 8.0, 8.0, 8.0])
            .into_widget()
        }))
        .into_widget()
    }

    /// The menu of "…": getting programs, every program's settings, and Quit WaOS where the
    /// home is given it.
    fn menu_items(self: Handle<Self>, app: &App) -> Vec<MenuFlyoutItem> {
        let mut items = vec![
            MenuFlyoutItem::new(words::GET_PROGRAMS, self.show(LibraryPage::AppStore)),
            MenuFlyoutItem::new(
                words::SETTINGS,
                self.show(LibraryPage::Settings(SettingsPage::Root)),
            ),
        ];
        if let Some(quit) = self.widget(app).on_quit.clone() {
            items.push(MenuFlyoutItem::new(words::QUIT_WAOS, quit));
        }
        items
    }

    /// A click that tells the body's `on_show_page` of `page`, as the home is handed it then.
    fn show(self: Handle<Self>, page: LibraryPage) -> Listener {
        Listener::new(move |app| {
            let on_show_page = Rc::clone(&self.widget(app).body.on_show_page);
            on_show_page(app, page.clone());
        })
    }

    /// A key pressed in the field: Backspace in an empty field takes back the category chosen,
    /// as it takes back a character; an arrow moves the highlight over the icons, as Spotlight's
    /// and GNOME's app grid's do, Down entering them and Up from the top row leaving them for
    /// the field; Enter opens the icon highlighted, or the first shown; every other key goes on,
    /// Left and Right among them while no icon is highlighted, where they are the field's.
    fn key_pressed(self: Handle<Self>, app: &mut App, event: &KeyEvent) -> KeyEventResult {
        if !matches!(event, KeyEvent::Down(_) | KeyEvent::Repeat(_)) {
            return KeyEventResult::Ignored;
        }
        let typed = self.text(app).text_value(app).to_owned();
        if takes_back_a_token(event, &typed) && self.takes_back_the_category(app) {
            return KeyEventResult::Handled;
        }
        let key = event.logical_key();
        if [LogicalKeyboardKey::ENTER, LogicalKeyboardKey::NUMPAD_ENTER].contains(&key) {
            self.open_highlighted_or_first(app);
            return KeyEventResult::Handled;
        }
        let step = match key {
            LogicalKeyboardKey::ARROW_UP => Step::Up,
            LogicalKeyboardKey::ARROW_DOWN => Step::Down,
            LogicalKeyboardKey::ARROW_LEFT => Step::Left,
            LogicalKeyboardKey::ARROW_RIGHT => Step::Right,
            _ => return KeyEventResult::Ignored,
        };
        let highlighted = app.get(self).highlighted;
        if highlighted.is_none() && step != Step::Down {
            return KeyEventResult::Ignored;
        }
        let moved = self.icon_rows(app).after(highlighted, step);
        self.set_state(app, |state| state.highlighted = moved);
        self.bring_highlight_into_sight_after_this_frame(app, step);
        KeyEventResult::Handled
    }

    /// Shows every category's apps again where one category's show alone; says whether one's
    /// did.
    fn takes_back_the_category(self: Handle<Self>, app: &mut App) -> bool {
        let body = &self.widget(app).body;
        if body.apps.category.is_none() {
            return false;
        }
        let on_category = Rc::clone(&body.on_category);
        on_category(app, None);
        self.clear_highlight(app);
        true
    }

    /// The home's rows of icons as it shows them now, each icon by its app's id.
    fn icon_rows(self: Handle<Self>, app: &mut App) -> IconRows<ProgramId> {
        let width = MediaQuery::size_of(app, self.context(app)).width();
        let columns = columns_in(width);
        let shown = &self.widget(app).body.apps;
        let ids = |entries: Vec<HomeEntry>| -> Vec<ProgramId> {
            entries.into_iter().map(|entry| entry.id).collect()
        };
        let apps = ids(shown.shown());
        let often_used = ids(shown.often_used_shown());
        IconRows::new(first_row(&often_used, apps.len(), columns), &apps, columns)
    }

    /// Opens the app whose icon is highlighted, or the first shown where none is.
    fn open_highlighted_or_first(self: Handle<Self>, app: &mut App) {
        let rows = self.icon_rows(app);
        let place = app
            .get(self)
            .highlighted
            .unwrap_or(IconPlace { row: 0, column: 0 });
        let Some(id) = rows.at(place).cloned() else {
            return;
        };
        let on_open = Rc::clone(&self.widget(app).body.on_open);
        on_open(app, id);
    }

    /// Scrolls the icon highlighted into sight once this frame has built its highlight: to the
    /// grid's end for a step down the icons, to its start for one up them.
    fn bring_highlight_into_sight_after_this_frame(self: Handle<Self>, app: &mut App, step: Step) {
        let policy = match step {
            Step::Down | Step::Right => ScrollPositionAlignmentPolicy::KeepVisibleAtEnd,
            Step::Up | Step::Left => ScrollPositionAlignmentPolicy::KeepVisibleAtStart,
        };
        let callback = FrameCallback::new(move |app, _| {
            if !self.mounted(app) {
                return;
            }
            let Some(highlight) = app.get(self).highlight_key.current_context(app) else {
                return;
            };
            drop(Scrollable::ensure_visible(
                app,
                highlight,
                0.0,
                Duration::ZERO,
                Curves::linear(),
                policy,
            ));
        });
        SchedulerBinding::add_post_frame_callback(app, callback, None);
    }

    /// No icon is highlighted: the keys are the search field's again.
    fn clear_highlight(self: Handle<Self>, app: &mut App) {
        if app.get(self).highlighted.is_some() {
            self.set_state(app, |state| state.highlighted = None);
        }
    }

    /// What the field holds now is searched for, and the field is built again for it.
    fn typed(self: Handle<Self>, app: &mut App) {
        if !self.mounted(app) {
            return;
        }
        let typed = self.text(app).text_value(app).to_owned();
        let widget = self.widget(app);
        let searched_before = widget.body.apps.search.clone();
        if typed != searched_before {
            let on_search = Rc::clone(&widget.on_search);
            on_search(app, typed.clone());
        }
        // The field shows its caret only while it holds something; and what is searched for
        // changing changes the icons, so none of them is highlighted any more.
        self.set_state(app, |state| {
            if typed != searched_before {
                state.highlighted = None;
            }
        });
    }

    /// The field takes the keyboard once this frame is drawn, the page around it built.
    fn give_the_keyboard_after_this_frame(self: Handle<Self>, app: &mut App) {
        let callback = FrameCallback::new(move |app, _| {
            if self.mounted(app) {
                self.focus(app).request_focus(app, None);
            }
        });
        SchedulerBinding::add_post_frame_callback(app, callback, None);
    }
}
