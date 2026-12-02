//! The app store in the desktop's panel, in Fluent's controls: Back and the page's title, a
//! selector bar of its three places, and the place it is on. Discover: a field that searches the
//! apps, with a token before what is typed for the source shown alone and for the category chosen,
//! a chip a category while none is chosen, the apps the sources put forward as cards, and every app
//! as a row, its icon, name and line, and Get or Update as a button, filling with how far its
//! install is while it installs ([`InstallProgressButton`]), or Installed as a caption. Updates:
//! the apps with a newer version, and Update all. Sources: the field that adds a source with Add
//! and, where the system has a file picker, Install from file… beside it, then each source with its
//! logo, its name and how many apps it lists, or what it says while it is read or could not be, and
//! Show apps; a row opens on the source's address and Remove.
//!
//! What the page keeps of its own is the text being typed, a search or a source to add; what it
//! shows is what it is handed (`StorePlaces`), and what its controls do its callbacks
//! (`StoreCallbacks`).

use std::rc::Rc;
use std::sync::Arc;

use waft::ui::TargetPlatform;
use waft::{
    Alignment, AnyModalRoute, App, Border, BorderRadiusGeometry, BorderSide, BorderStyle,
    BoxDecoration, BuildContext, Center, ClipRRect, Color, Column, CrossAxisAlignment,
    DecoratedBox, EdgeInsetsGeometry, Expanded, Focus, FocusNode, FocusNodeLeaf, FrameCallback,
    Handle, IntoWidget, KeyEventResult, LayoutBuilder, ListView, Listenable, Listener,
    MainAxisSize, Padding, Positioned, Ref, Row, SchedulerBinding, SizedBox, Stack, State,
    StateData, StatefulWidget, StatelessWidget, Text, TextEditingController,
    TextEditingControllerLeaf, TextOverflow, Visibility, WidgetRef,
};
use waft_winui::{
    Button, ButtonStyle, Expander, FluentSymbol, FontIcon, InfoBadge, ProgressBar, SelectorBar,
    SelectorBarItem, TextBlockStyle, TextBox, ThemeResources,
};

use super::{Discover, RowAction, SourceRow, StoreApp, StoreCallbacks, StorePlaces};
use crate::logic::app_store::AppStorePlace;
use crate::state::library::LibraryPage;
use crate::ui::library::category_chips::category_chips;
use crate::ui::library::home::fluent::MARGIN;
use crate::ui::library::install_progress::Progress;
use crate::ui::library::program_icon::ProgramIcon;
use crate::ui::library::search_field::{search_token, takes_back_a_token, with_no_box};
use crate::ui::library::words;
use waos::sources::Source;

const GAP: f64 = 8.0;

/// The size of the search row's text and of its magnifier.
const SEARCH_FONT_SIZE: f64 = 14.0;
const SEARCH_ICON_SIZE: f64 = 16.0;

/// The side of an app's icon in a row, and in a card of the apps put forward.
const ICON_SIDE: f64 = 40.0;
const CARD_ICON_SIDE: f64 = 48.0;

/// How many cards of the apps put forward stand side by side.
const CARDS_ACROSS: usize = 2;

/// The side of a source's logo in its row.
const SOURCE_LOGO_SIDE: f64 = 32.0;

/// How round a card's corners are: WinUI's overlay corners.
const CARD_CORNER_RADIUS: f64 = 8.0;

/// The store's places, in the order the selector bar shows them.
const PLACES: [AppStorePlace; 3] = [
    AppStorePlace::Discover,
    AppStorePlace::Updates,
    AppStorePlace::Sources,
];

/// The app store, in Fluent's controls: what its `places` show, its controls telling
/// `callbacks`.
#[derive(Debug)]
pub(crate) struct FluentAppStore {
    pub(crate) places: StorePlaces,
    pub(crate) callbacks: StoreCallbacks,
}

impl StatefulWidget for FluentAppStore {
    type State = FluentAppStoreState;

    fn create_state(&self) -> FluentAppStoreState {
        FluentAppStoreState {
            state: StateData::new(),
            typed: None,
            discover_in_sight: false,
            opened_source: None,
        }
    }
}

pub(crate) struct FluentAppStoreState {
    state: StateData<FluentAppStore>,
    typed: Option<Typed>,
    /// Whether Discover was in sight at the last build: the store the page on top, on that
    /// place.
    discover_in_sight: bool,
    /// The source whose row is opened on its address, on Sources; none while every row is shut.
    opened_source: Option<Source>,
}

/// What is being typed on the page.
#[derive(Clone)]
struct Typed {
    /// What the apps are searched for.
    search: Ref<TextEditingController>,
    /// What gives the search field the keyboard.
    search_focus: Ref<FocusNode>,
    /// A source to add.
    source: Ref<TextEditingController>,
}

impl State for FluentAppStoreState {
    type Widget = FluentAppStore;
    waft_widgets::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let search = TextEditingController::new(app);
        search.set_text(app, self.widget(app).places.search.clone());
        let typed_in = search.handle();
        search.add_listener(
            app,
            Listener::new(move |app| {
                let typed = typed_in.text_value(app).to_owned();
                let widget = self.widget(app);
                if typed != widget.places.search {
                    let on_search = Rc::clone(&widget.callbacks.on_search);
                    on_search(app, typed);
                }
            }),
        );
        let typed = Typed {
            search,
            search_focus: FocusNode::new(app),
            source: TextEditingController::new(app),
        };
        app.get_mut(self).typed = Some(typed);
    }

    /// A search handed from elsewhere is put in the field.
    fn did_update_widget(self: Handle<Self>, app: &mut App, _old: &FluentAppStore) {
        let searched = self.widget(app).places.search.clone();
        let Some(typed) = app.get(self).typed.clone() else {
            return;
        };
        if typed.search.text_value(app) != searched {
            typed.search.set_text(app, searched);
        }
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(typed) = app.get_mut(self).typed.take() {
            typed.search.dispose(app);
            typed.search_focus.dispose(app);
            typed.source.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let widget = self.widget(app);
        let page = Page {
            page: self,
            opened_source: app.get(self).opened_source.clone(),
            places: widget.places.clone(),
            callbacks: widget.callbacks.clone(),
            typed: app.get(self).typed.clone().expect("an initialized page"),
            resources: ThemeResources::of(app, context),
        };
        let place = page.places.shown;
        self.follow_discover_into_sight(app, context, place);
        let shown = match place {
            AppStorePlace::Discover => page.discover(),
            AppStorePlace::Updates => page.updates(),
            AppStorePlace::Sources => page.sources(),
        };
        Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children([
                page.title_bar(),
                page.places(place),
                Expanded::new(shown).into_widget(),
            ])
            .into_widget()
    }
}

impl FluentAppStoreState {
    /// Where Discover came into sight, the store's page back on top or the place chosen, the
    /// search field takes the keyboard on a desktop, so typing searches at once, as the
    /// launcher's does (`search_takes_the_keyboard_on`). Whether the page is on top is its
    /// route's, which builds the page again when that changes.
    fn follow_discover_into_sight(
        self: Handle<Self>,
        app: &mut App,
        context: BuildContext,
        place: AppStorePlace,
    ) {
        let on_top = AnyModalRoute::is_current_of(app, context).unwrap_or(true);
        let in_sight = on_top && place == AppStorePlace::Discover;
        let was_in_sight = std::mem::replace(&mut app.get_mut(self).discover_in_sight, in_sight);
        let system = app.platform().target_platform();
        if in_sight && !was_in_sight && search_takes_the_keyboard_on(system) {
            self.give_search_the_keyboard_after_this_frame(app);
        }
    }

    /// The search field takes the keyboard once this frame is drawn, the place built.
    fn give_search_the_keyboard_after_this_frame(self: Handle<Self>, app: &mut App) {
        let callback = FrameCallback::new(move |app, _| {
            if !self.mounted(app) {
                return;
            }
            if let Some(typed) = &app.get(self).typed {
                typed.search_focus.handle().request_focus(app, None);
            }
        });
        SchedulerBinding::add_post_frame_callback(app, callback, None);
    }
}

/// Whether Discover's search field takes the keyboard as it comes into sight on `system`: on a
/// desktop, whose user types on a keyboard; not on a phone or a tablet, where it would bring up
/// the on-screen keyboard over the page, as iOS's own App Store leaves its field until it is
/// tapped.
fn search_takes_the_keyboard_on(system: TargetPlatform) -> bool {
    matches!(
        system,
        TargetPlatform::MacOS | TargetPlatform::Windows | TargetPlatform::Linux
    )
}

/// What one build of the page reads and writes.
struct Page {
    /// The page's own state, which a source's row opens and shuts.
    page: Handle<FluentAppStoreState>,
    opened_source: Option<Source>,
    places: StorePlaces,
    callbacks: StoreCallbacks,
    typed: Typed,
    resources: Rc<ThemeResources>,
}

impl Page {
    /// Back to the home, and the page's title.
    fn title_bar(&self) -> WidgetRef {
        let back = self.callbacks.on_back.clone();
        Padding::new(EdgeInsetsGeometry::from_ltrb(
            MARGIN - 8.0,
            16.0,
            MARGIN,
            4.0,
        ))
        .child(
            Row::new().spacing(4.0).children([
                Button::new(FontIcon::symbol(FluentSymbol::Back).font_size(16.0), back)
                    .style(ButtonStyle::Subtle)
                    .padding([8.0, 8.0, 8.0, 8.0])
                    .into_widget(),
                self.text(words::GET_PROGRAMS, TextBlockStyle::Subtitle),
            ]),
        )
        .into_widget()
    }

    /// The selector bar of the store's places, `place` the one shown; Updates says how many
    /// there are, where there are any.
    fn places(&self, place: AppStorePlace) -> WidgetRef {
        let waiting = self.places.updates.len();
        let items = PLACES
            .iter()
            .map(|place| match place {
                AppStorePlace::Discover => SelectorBarItem::new("discover", words::DISCOVER),
                AppStorePlace::Sources => SelectorBarItem::new("sources", words::SOURCES),
                AppStorePlace::Updates if waiting == 0 => {
                    SelectorBarItem::new("updates", words::UPDATES)
                }
                AppStorePlace::Updates => SelectorBarItem::with_child(
                    "updates",
                    Row::new()
                        .main_axis_size(MainAxisSize::Min)
                        .spacing(6.0)
                        .children([
                            Text::new(words::UPDATES).into_widget(),
                            InfoBadge::new().value(waiting as i32).into_widget(),
                        ]),
                ),
            })
            .collect();
        let selected = PLACES.iter().position(|shown| *shown == place);
        let on_place = Rc::clone(&self.callbacks.on_place);
        let bar = SelectorBar::new(items, selected, move |app, chosen| {
            if let Some(place) = chosen.and_then(|index| PLACES.get(index)) {
                on_place(app, *place);
            }
        });
        Padding::new(EdgeInsetsGeometry::from_ltrb(
            MARGIN - 12.0,
            0.0,
            MARGIN,
            8.0,
        ))
        .child(Row::new().children([bar.into_widget()]))
        .into_widget()
    }

    /// The first place: the search field, the categories' chips while none is chosen, then the
    /// apps put forward and every app.
    fn discover(&self) -> WidgetRef {
        let Discover {
            featured,
            categories,
            apps,
        } = self.places.discover.clone();
        let mut over = vec![self.search_row()];
        // A category chosen is a token in the search field; the chips are what chooses one.
        if !categories.is_empty() && self.places.category.is_none() {
            let on_category = Rc::clone(&self.callbacks.on_category);
            over.push(category_chips(&categories, MARGIN, move |app, category| {
                on_category(app, Some(category));
            }));
        }
        let mut rows = Vec::new();
        if !featured.is_empty() {
            rows.push(self.heading(words::FEATURED));
            rows.extend(self.cards(featured));
            rows.push(self.heading(words::ALL_APPS));
        }
        if apps.is_empty() {
            let nothing = if !self.places.lists_apps {
                words::NO_APPS_LISTED
            } else {
                words::NO_PROGRAMS_FOUND
            };
            rows.push(self.caption(nothing));
        }
        rows.extend(apps.into_iter().map(|app| self.app_row(app)));
        self.under(over, rows)
    }

    /// The second place: the apps with a newer version, under Update all; one line where every
    /// app is up to date.
    fn updates(&self) -> WidgetRef {
        let waiting = self.places.updates.clone();
        if waiting.is_empty() {
            return self.under(Vec::new(), vec![self.caption(words::UP_TO_DATE)]);
        }
        let update_all = self.callbacks.on_update_all.clone();
        let over = Padding::new(EdgeInsetsGeometry::from_ltrb(MARGIN, 0.0, MARGIN, 8.0)).child(
            Row::new().children([
                Expanded::new(SizedBox::shrink()).into_widget(),
                Button::text(words::UPDATE_ALL, update_all)
                    .style(ButtonStyle::Accent)
                    .into_widget(),
            ]),
        );
        let rows = waiting.into_iter().map(|app| self.app_row(app)).collect();
        self.under(vec![over.into_widget()], rows)
    }

    /// The third place: what adds a source or installs from a file, then each source.
    fn sources(&self) -> WidgetRef {
        let mut rows: Vec<WidgetRef> = (self.places.sources.iter().cloned())
            .map(|source| self.source(source))
            .collect();
        if rows.is_empty() {
            rows.push(self.caption(words::NO_SOURCES));
        }
        self.under(vec![self.add_row()], rows)
    }

    /// `over`, which stays, above `rows`, which scroll.
    fn under(&self, over: Vec<WidgetRef>, rows: Vec<WidgetRef>) -> WidgetRef {
        let list = ListView::new()
            .padding(EdgeInsetsGeometry::from_ltrb(MARGIN, 0.0, MARGIN, MARGIN))
            .children(rows);
        let mut children = over;
        children.push(Expanded::new(list).into_widget());
        Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children(children)
            .into_widget()
    }

    /// The magnifier, a token for the source shown alone and one for the category chosen, and
    /// the field the apps are searched in.
    fn search_row(&self) -> WidgetRef {
        let magnifier = FontIcon::symbol(FluentSymbol::Search)
            .font_size(SEARCH_ICON_SIZE)
            .foreground(self.resources.text_fill_color_secondary);
        let narrowed_to = self.places.narrowed_to();
        let tokens = narrowed_to
            .iter()
            .map(|name| search_token(name, SEARCH_FONT_SIZE, &self.resources));
        // A token says what is searched already, as macOS's Apps has it: no placeholder after it.
        let placeholder = if narrowed_to.is_empty() {
            words::SEARCH_STORE
        } else {
            ""
        };
        let row = [magnifier.into_widget()]
            .into_iter()
            .chain(tokens)
            .chain([Expanded::new(self.search_field(placeholder)).into_widget()]);
        Padding::new(EdgeInsetsGeometry::from_ltrb(MARGIN, 0.0, MARGIN, 12.0))
            .child(Row::new().spacing(GAP).children(row))
            .into_widget()
    }

    /// The field the apps are searched in, with no box, saying `placeholder` while nothing is
    /// typed, where Backspace with nothing typed takes back the last token.
    fn search_field(&self, placeholder: &str) -> WidgetRef {
        let field = TextBox::new(self.typed.search.erase())
            .focus_node(self.typed.search_focus.erase())
            .placeholder_text(placeholder)
            .font_size(SEARCH_FONT_SIZE);
        let typed = self.typed.search.handle();
        let (on_widen, narrowed) = (
            self.callbacks.on_widen.clone(),
            !self.places.narrowed_to().is_empty(),
        );
        Focus::new(with_no_box(field))
            .skip_traversal(true)
            .can_request_focus(false)
            .on_key_event(Rc::new(move |app, _, event| {
                let typed = typed.text_value(app).to_owned();
                if !narrowed || !takes_back_a_token(event, &typed) {
                    return KeyEventResult::Ignored;
                }
                on_widen.call(app);
                KeyEventResult::Handled
            }))
            .into_widget()
    }

    /// The apps put forward as cards, [`CARDS_ACROSS`] side by side.
    fn cards(&self, featured: Vec<StoreApp>) -> Vec<WidgetRef> {
        featured
            .chunks(CARDS_ACROSS)
            .map(|side_by_side| {
                let mut cards: Vec<WidgetRef> = side_by_side
                    .iter()
                    .map(|app| Expanded::new(self.card(app.clone())).into_widget())
                    .collect();
                // A row short of a card keeps its cards the width of the others.
                cards.resize_with(CARDS_ACROSS, || {
                    Expanded::new(SizedBox::shrink()).into_widget()
                });
                Padding::new(EdgeInsetsGeometry::only(0.0, 0.0, 0.0, GAP))
                    .child(Row::new().spacing(GAP).children(cards))
                    .into_widget()
            })
            .collect()
    }

    /// An app put forward: its icon, name and line, and what can be done with it, on a card.
    fn card(&self, app: StoreApp) -> WidgetRef {
        let resources = &self.resources;
        let surface = BoxDecoration {
            color: Some(resources.card_background_fill_color_default.into()),
            border: Some(
                waft::Border::all(
                    resources.card_stroke_color_default,
                    1.0,
                    waft::BorderStyle::Solid,
                    waft::BorderSide::STROKE_ALIGN_INSIDE,
                )
                .into(),
            ),
            border_radius: Some(BorderRadiusGeometry::circular(CARD_CORNER_RADIUS)),
            ..BoxDecoration::default()
        };
        DecoratedBox::new(surface)
            .child(
                Padding::new(EdgeInsetsGeometry::all(12.0))
                    .child(self.app_line(app, CARD_ICON_SIDE)),
            )
            .into_widget()
    }

    /// An app of the store: its icon, name and line, and what can be done with it.
    fn app_row(&self, app: StoreApp) -> WidgetRef {
        Padding::new(EdgeInsetsGeometry::symmetric(6.0, 0.0))
            .child(self.app_line(app, ICON_SIDE))
            .into_widget()
    }

    /// `app`'s icon, `side` across, and its name over its line, a press on which opens the
    /// app's page; and its action.
    fn app_line(&self, app: StoreApp, side: f64) -> WidgetRef {
        let icon = ProgramIcon {
            png: app.icon.clone(),
            side,
        };
        let text = Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children([
                self.text(&app.app.listed.name, TextBlockStyle::Body),
                self.caption(&app.line),
            ]);
        let (on_show_page, id) = (
            Rc::clone(&self.callbacks.on_show_page),
            app.app.listed.id.clone(),
        );
        let open_page = Listener::new(move |ui| on_show_page(ui, LibraryPage::App(id.clone())));
        // A button for what it does, pressed or reached by the keyboard, drawn as the row it is.
        let named = Button::new(
            Row::new()
                .spacing(12.0)
                .children([icon.into_widget(), Expanded::new(text).into_widget()]),
            open_page,
        )
        .template(|_, _, _, row| row);
        Row::new()
            .spacing(12.0)
            .children([Expanded::new(named).into_widget(), self.action(&app)])
            .into_widget()
    }

    /// What can be done with `app`: Get or Update as a button, how far its install is in the
    /// button's place; Installed as a
    /// caption.
    fn action(&self, app: &StoreApp) -> WidgetRef {
        let label = match &app.action {
            RowAction::Installing { progress, status } => {
                return InstallProgressButton {
                    progress: *progress,
                    status: status.clone(),
                }
                .into_widget();
            }
            RowAction::Installed => return self.caption(words::INSTALLED),
            RowAction::Get => words::GET,
            RowAction::Update => words::UPDATE,
        };
        let (on_install, app) = (Rc::clone(&self.callbacks.on_install), app.app.clone());
        let install = Listener::new(move |ui| on_install(ui, app.clone()));
        Button::text(label, install)
            .style(ButtonStyle::Accent)
            .into_widget()
    }

    /// The field a source is typed in, Add, and Install from file… where the system has a file
    /// picker.
    fn add_row(&self) -> WidgetRef {
        let (on_add_source, text) = (
            Rc::clone(&self.callbacks.on_add_source),
            self.typed.source.clone(),
        );
        let add = Listener::new(move |app| {
            let typed = text.text_value(app).to_owned();
            if on_add_source(app, typed) {
                text.clear(app);
            }
        });
        let field =
            TextBox::new(self.typed.source.erase()).placeholder_text(words::SOURCE_PLACEHOLDER);
        let mut controls = vec![
            Expanded::new(field).into_widget(),
            Button::text(words::ADD, add).into_widget(),
        ];
        controls.extend(self.install_from_file());
        Padding::new(EdgeInsetsGeometry::from_ltrb(MARGIN, 0.0, MARGIN, 12.0))
            .child(Row::new().spacing(GAP).children(controls))
            .into_widget()
    }

    /// Install from file…, which shows the system's file picker for a package; none where the
    /// system has no file picker.
    fn install_from_file(&self) -> Option<WidgetRef> {
        let pick = self.callbacks.on_install_from_file.clone()?;
        Some(Button::text(words::INSTALL_FROM_FILE, pick).into_widget())
    }

    /// A source, as Windows's Settings shows a thing with more to say: its logo, what it calls
    /// itself and how many apps it lists, or what it says, with Show apps where it lists any;
    /// and, opened, its address and Remove.
    fn source(&self, row: SourceRow) -> WidgetRef {
        let said = match &row.lists {
            Ok(apps) => words::apps_listed(*apps),
            Err(said) => said.clone(),
        };
        let text = Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children([
                self.text(&row.name, TextBlockStyle::BodyStrong),
                self.caption(&said),
            ]);
        let mut header = vec![
            self.source_logo(row.logo.clone()),
            Expanded::new(text).into_widget(),
        ];
        if row.lists.as_ref().is_ok_and(|apps| *apps > 0) {
            let (on_source, shown) = (Rc::clone(&self.callbacks.on_source), row.source.clone());
            let show = Listener::new(move |app| on_source(app, Some(shown.clone())));
            header.push(Button::text(words::SHOW_APPS, show).into_widget());
        }
        let opened = self.opened_source.as_ref() == Some(&row.source);
        let (page, source) = (self.page, row.source.clone());
        let expander = Expander::new(opened, move |app, opened| {
            let source = opened.then(|| source.clone());
            page.set_state(app, |state| state.opened_source = source);
        })
        .header(
            Padding::new(EdgeInsetsGeometry::symmetric(8.0, 0.0))
                .child(Row::new().spacing(12.0).children(header)),
        )
        .content(self.source_details(&row));
        Padding::new(EdgeInsetsGeometry::only(0.0, 0.0, 0.0, GAP))
            .child(expander)
            .into_widget()
    }

    /// A source's logo, or a globe on a faint square for a source that has none.
    fn source_logo(&self, logo: Option<Arc<[u8]>>) -> WidgetRef {
        if logo.is_some() {
            return ProgramIcon {
                png: logo,
                side: SOURCE_LOGO_SIDE,
            }
            .into_widget();
        }
        let resources = &self.resources;
        let square = BoxDecoration {
            color: Some(resources.subtle_fill_color_secondary.into()),
            border_radius: Some(BorderRadiusGeometry::circular(CARD_CORNER_RADIUS)),
            ..BoxDecoration::default()
        };
        let globe = FontIcon::symbol(FluentSymbol::Globe)
            .font_size(SOURCE_LOGO_SIDE / 2.0)
            .foreground(resources.text_fill_color_secondary);
        SizedBox::new()
            .width(SOURCE_LOGO_SIDE)
            .height(SOURCE_LOGO_SIDE)
            .child(DecoratedBox::new(square).child(Center::new().child(globe)))
            .into_widget()
    }

    /// What a source's row says once opened: its address, and Remove.
    fn source_details(&self, row: &SourceRow) -> WidgetRef {
        let (on_remove_source, removed) = (
            Rc::clone(&self.callbacks.on_remove_source),
            row.source.clone(),
        );
        let remove = Listener::new(move |app| on_remove_source(app, removed.clone()));
        let address = Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children([
                self.caption(words::SOURCE_ADDRESS),
                self.text(&row.address, TextBlockStyle::Body),
            ]);
        Row::new()
            .spacing(GAP)
            .children([
                Expanded::new(address).into_widget(),
                Button::text(words::REMOVE_SOURCE, remove).into_widget(),
            ])
            .into_widget()
    }

    /// A heading over a group of rows.
    fn heading(&self, text: &str) -> WidgetRef {
        Padding::new(EdgeInsetsGeometry::only(0.0, 4.0, 0.0, 8.0))
            .child(self.text(text, TextBlockStyle::BodyStrong))
            .into_widget()
    }

    /// `text` on one line, in `style` and the primary colour.
    fn text(&self, text: &str, style: TextBlockStyle) -> WidgetRef {
        let resources = &self.resources;
        Text::new(text)
            .max_lines(1)
            .overflow(TextOverflow::Ellipsis)
            .style(style.text_style(resources, resources.text_fill_color_primary))
            .into_widget()
    }

    fn caption(&self, text: &str) -> WidgetRef {
        let resources = &self.resources;
        Text::new(text)
            .max_lines(1)
            .overflow(TextOverflow::Ellipsis)
            .style(
                TextBlockStyle::Caption.text_style(resources, resources.text_fill_color_secondary),
            )
            .into_widget()
    }
}

/// How round the button's corners are, and how strong the fill of its progress is over its face,
/// faint enough for its words to read on it.
const BUTTON_CORNER_RADIUS: f64 = 4.0;
const PROGRESS_FILL_ALPHA: i32 = 0x55;

/// What stands in an app's button while it installs: the button's face, which fills from its
/// leading edge with what is downloaded, as WinUI's progress bar fills, and shows the bar's
/// indeterminate motion while how long it takes is not known, installing above all; with
/// Downloading… and how far, or Installing…, on it, as wide as the widest of them throughout. It does nothing at a click: WaOS has no way to
/// stop an install.
#[derive(Clone, Debug)]
pub(crate) struct InstallProgressButton {
    pub(crate) progress: Progress,
    /// Downloading… and how far, or Installing… (`words::status`).
    pub(crate) status: String,
}

impl StatelessWidget for InstallProgressButton {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let resources = ThemeResources::of(app, context);
        let fill = resources
            .accent_fill_color_default_brush
            .with_alpha(PROGRESS_FILL_ALPHA);
        let progress = self.progress;
        let bar = LayoutBuilder::new(move |_app, _context, constraints| {
            let bar = match progress {
                Progress::Determinate(share) => ProgressBar::new().value(share * 100.0),
                Progress::Indeterminate => ProgressBar::new().is_indeterminate(true),
            };
            bar.min_height(constraints.max_height)
                .border_thickness([0.0; 4])
                .corner_radius(0.0)
                .foreground(fill)
                .background(Color::new(0))
                .into_widget()
        });
        let [left, top, right, bottom] = resources.button_padding;
        let style = TextBlockStyle::Body.text_style(&resources, resources.text_fill_color_primary);
        let widest = Text::new(words::widest_install_status())
            .max_lines(1)
            .style(style.clone());
        let widest = Visibility::maintain(widest)
            .visible(false)
            .maintain_semantics(false)
            .maintain_interactivity(false);
        let shown = Text::new(self.status.as_str()).max_lines(1).style(style);
        let label = Stack::new()
            .alignment(Alignment::CENTER.into())
            .children([widest.into_widget(), shown.into_widget()]);
        let corners = BorderRadiusGeometry::circular(BUTTON_CORNER_RADIUS);
        let face = BoxDecoration {
            color: Some(resources.control_fill_color_default.into()),
            border: Some(
                Border::all(
                    resources.control_stroke_color_default,
                    1.0,
                    BorderStyle::Solid,
                    BorderSide::STROKE_ALIGN_INSIDE,
                )
                .into(),
            ),
            border_radius: Some(corners),
            ..BoxDecoration::default()
        };
        DecoratedBox::new(face)
            .child(
                ClipRRect::new().border_radius(corners).child(
                    Stack::new().children([
                        Positioned::fill(bar).into_widget(),
                        Padding::new(EdgeInsetsGeometry::from_ltrb(left, top, right, bottom))
                            .child(label)
                            .into_widget(),
                    ]),
                ),
            )
            .into_widget()
    }
}
