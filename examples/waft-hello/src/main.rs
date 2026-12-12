//! Native Waft Cupertino application running inside WaOS4 via `wasdk-adapter-waft`.

#![feature(arbitrary_self_types)]

use waft::{
    App, BuildContext, Center, Column, CrossAxisAlignment, EdgeInsetsGeometry, FontWeight, Handle,
    IntoWidget, MainAxisAlignment, MainAxisSize, Padding, Row, SizedBox, State, StateData,
    StatefulWidget, Text, TextStyle, WidgetRef, run_app,
};
use waft_cupertino::{
    CupertinoApp, CupertinoButton, CupertinoColors, CupertinoDynamicColor, CupertinoPageScaffold,
    CupertinoTextField,
};

#[wasdk::main]
async fn main() {
    wasdk_adapter_waft::run(|app| {
        run_app(
            app,
            CupertinoApp::new()
                .title("Waft on WaOS")
                .home(HomePage.into_widget())
                .into_widget(),
        );
    })
    .await;
}

#[derive(Debug)]
struct HomePage;

struct HomePageState {
    state: StateData<HomePage>,
    count: i32,
}

impl StatefulWidget for HomePage {
    type State = HomePageState;

    fn create_state(&self) -> HomePageState {
        HomePageState {
            state: StateData::new(),
            count: 0,
        }
    }
}

impl State for HomePageState {
    type Widget = HomePage;

    fn state_data(self: Handle<Self>, app: &App) -> &StateData<HomePage> {
        &app.get(self).state
    }

    fn state_data_mut(self: Handle<Self>, app: &mut App) -> &mut StateData<HomePage> {
        &mut app.get_mut(self).state
    }

    fn build(self: Handle<Self>, app: &mut App, ctx: BuildContext) -> WidgetRef {
        let count = app.get(self).count;
        let label_color = CupertinoDynamicColor::resolve(&CupertinoColors::LABEL, app, ctx);
        let secondary_color =
            CupertinoDynamicColor::resolve(&CupertinoColors::SECONDARY_LABEL, app, ctx);

        let dec = waft::Listener::new(move |app| {
            self.set_state(app, |s| s.count -= 1);
        });
        let inc = waft::Listener::new(move |app| {
            self.set_state(app, |s| s.count += 1);
        });

        let content = Center::new().child(
            Padding::new(EdgeInsetsGeometry::all(28.0)).child(
                Column::new()
                    .main_axis_size(MainAxisSize::Min)
                    .main_axis_alignment(MainAxisAlignment::Center)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .children(vec![
                        Text::new("Waft on WaOS")
                            .style(
                                TextStyle::new()
                                    .font_size(24.0)
                                    .font_weight(FontWeight::BOLD)
                                    .color(label_color),
                            )
                            .into_widget(),
                        SizedBox::new().height(8.0).into_widget(),
                        Text::new(format!("Count: {count}"))
                            .style(TextStyle::new().font_size(16.0).color(secondary_color))
                            .into_widget(),
                        SizedBox::new().height(20.0).into_widget(),
                        Row::new()
                            .main_axis_size(MainAxisSize::Min)
                            .children(vec![
                                CupertinoButton::new(Text::new("− 1").into_widget(), Some(dec))
                                    .into_widget(),
                                SizedBox::new().width(12.0).into_widget(),
                                CupertinoButton::filled(Text::new("+ 1").into_widget(), Some(inc))
                                    .into_widget(),
                            ])
                            .into_widget(),
                        SizedBox::new().height(20.0).into_widget(),
                        SizedBox::new()
                            .width(260.0)
                            .child(
                                CupertinoTextField::new()
                                    .placeholder("Type here to test IME…")
                                    .into_widget(),
                            )
                            .into_widget(),
                    ])
                    .into_widget(),
            ),
        );

        CupertinoPageScaffold::new(content.into_widget()).into_widget()
    }
}
