//! Waft `TextInputClient` bridging a guest view's `TextInputCmd` stream to the OS IME.
//!
//! Attached to a mounted `ProgramCanvas` for the duration of that mount. Translates caret and
//! composing rectangles into the canvas's logical coordinates via `BuildContext` so OS IME
//! candidate windows appear at the guest caret, routes IME edits through [`InputRouter`], and
//! returns the command receiver to the view slot on dispose so remounts reconnect seamlessly.

use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot};
use waft::ui::{Matrix4, Rect};
use waft::{App, BuildContext, Handle, OptionRetained, Ref, Size, View, ViewId};
use waft_services::{
    TextEditingValue as WaftEditingValue, TextInput, TextInputAction as WaftAction,
    TextInputClient, TextInputConnection,
};
use waos_cap_views::{PixelRect, TextEditingValue, TextInputConfiguration, ViewMetrics};

use crate::host::{
    InputRouter, TextInputCmd, from_waft_action, from_waft_editing_value, logical_rect,
    to_waft_configuration, to_waft_editing_value,
};

pub(crate) struct ProgramTextInput {
    view_id: ViewId,
    input: Arc<InputRouter>,
    metrics: Arc<Mutex<ViewMetrics>>,
    canvas: BuildContext,
    connection: Option<Ref<TextInputConnection>>,
    editing_value: Option<WaftEditingValue>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl ProgramTextInput {
    /// Opens a `ProgramTextInput` bound to `canvas`, taking the view's command receiver for this
    /// mount and returning it to `commands_slot` when [`close`](Self::close) runs on dispose.
    pub(crate) fn open(
        app: &mut App,
        view_id: ViewId,
        input: Arc<InputRouter>,
        metrics: Arc<Mutex<ViewMetrics>>,
        commands_slot: Arc<Mutex<Option<mpsc::UnboundedReceiver<TextInputCmd>>>>,
        canvas: BuildContext,
    ) -> Option<Ref<ProgramTextInput>> {
        let mut commands = commands_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()?;
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let text_input = app.create(ProgramTextInput {
            view_id,
            input,
            metrics,
            canvas,
            connection: None,
            editing_value: None,
            stop_tx: Some(stop_tx),
        });
        let receiver = text_input.handle();
        app.spawn(async move |cx| {
            let mut stopped = false;
            loop {
                tokio::select! {
                    biased;
                    _ = &mut stop_rx => {
                        stopped = true;
                        break;
                    }
                    cmd = commands.recv() => match cmd {
                        Some(cmd) => {
                            cx.update(|app| receiver.apply(app, cmd));
                        }
                        None => break,
                    }
                }
            }
            if stopped {
                *commands_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(commands);
            }
        });
        Some(text_input)
    }

    /// Ends any active IME connection and hands the command receiver back to the logical view.
    pub(crate) fn close(self: Handle<Self>, app: &mut App) {
        if let Some(tx) = app.get_mut(self).stop_tx.take() {
            let _ = tx.send(());
        }
        self.clear_client(app);
    }

    fn apply(self: Handle<Self>, app: &mut App, cmd: TextInputCmd) {
        match cmd {
            TextInputCmd::SetClient(config) => self.set_client(app, &config),
            TextInputCmd::UpdateConfig(config) => self.update_config(app, &config),
            TextInputCmd::SetEditingState(value) => self.set_editing_state(app, &value),
            TextInputCmd::SetCaretRect(rect) => self.set_caret_rect(app, rect),
            TextInputCmd::SetComposingRect(rect) => self.set_composing_rect(app, rect),
            TextInputCmd::Show => self.show(app),
            TextInputCmd::Hide => self.hide(app),
            TextInputCmd::ClearClient => self.clear_client(app),
        }
    }

    /// Resolves the real enclosing Waft host `ViewId` (for embedded mobile Deck tabs, the guest
    /// handle carries a synthetic ID that does not exist in `Platform::view`, whereas OS IME /
    /// soft-keyboard calls must target the enclosing host `WaftView`).
    fn host_view_id(self: Handle<Self>, app: &mut App) -> ViewId {
        let canvas = app.get(self).canvas;
        View::maybe_of(app, canvas)
            .map(|view| view.id())
            .unwrap_or_else(|| app.get(self).view_id)
    }

    fn set_client(self: Handle<Self>, app: &mut App, config: &TextInputConfiguration) {
        let view_id = self.host_view_id(app);
        let waft_cfg = to_waft_configuration(config, view_id);
        let connection = TextInput::attach(app, self.as_text_input_client(), waft_cfg);
        app.get_mut(self).connection = Some(connection);
    }

    fn update_config(self: Handle<Self>, app: &mut App, config: &TextInputConfiguration) {
        let view_id = self.host_view_id(app);
        let waft_cfg = to_waft_configuration(config, view_id);
        if let Some(connection) = self.attached_connection(app) {
            connection.update_config(app, waft_cfg);
        }
    }

    fn set_editing_state(self: Handle<Self>, app: &mut App, value: &TextEditingValue) {
        let waft_val = to_waft_editing_value(value);
        app.get_mut(self).editing_value = Some(waft_val.clone());
        if let Some(connection) = self.attached_connection(app) {
            connection.set_editing_state(app, waft_val);
        }
    }

    fn set_caret_rect(self: Handle<Self>, app: &mut App, rect: PixelRect) {
        let Some(connection) = self.attached_connection(app) else {
            return;
        };
        if let Some(logical) = self.canvas_rect(app, connection, rect) {
            connection.set_caret_rect(app, logical);
        }
    }

    fn set_composing_rect(self: Handle<Self>, app: &mut App, rect: PixelRect) {
        let Some(connection) = self.attached_connection(app) else {
            return;
        };
        if let Some(logical) = self.canvas_rect(app, connection, rect) {
            connection.set_composing_rect(app, logical);
        }
    }

    fn show(self: Handle<Self>, app: &mut App) {
        if let Some(connection) = self.attached_connection(app) {
            connection.show(app);
        }
    }

    fn hide(self: Handle<Self>, app: &mut App) {
        let view_id = self.host_view_id(app);
        if let Some(view) = app.platform().view(view_id)
            && let Some(text_input) = view.host().text_input()
        {
            text_input.hide();
        }
    }

    fn clear_client(self: Handle<Self>, app: &mut App) {
        if let Some(connection) = app.get_mut(self).connection.take() {
            connection.close(app);
        }
    }

    fn attached_connection(
        self: Handle<Self>,
        app: &mut App,
    ) -> Option<Handle<TextInputConnection>> {
        let connection = app.get(self).connection.handle()?;
        connection.attached(app).then_some(connection)
    }

    fn canvas_rect(
        self: Handle<Self>,
        app: &mut App,
        connection: Handle<TextInputConnection>,
        rect: PixelRect,
    ) -> Option<Rect> {
        let ratio = app
            .get(self)
            .metrics
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .scale;
        let (size, transform) = self.canvas_place(app)?;
        connection.set_editable_size_and_transform(app, size, transform);
        Some(logical_rect(rect, ratio))
    }

    fn canvas_place(self: Handle<Self>, app: &App) -> Option<(Size, Matrix4)> {
        let canvas = app.get(self).canvas;
        let size = canvas.size(app)?;
        let transform = canvas.find_render_object(app)?.get_transform_to(app, None);
        Some((size, transform))
    }
}

impl TextInputClient for ProgramTextInput {
    fn current_text_editing_value(self: Handle<Self>, app: &App) -> Option<WaftEditingValue> {
        app.get(self).editing_value.clone()
    }

    fn update_editing_value(self: Handle<Self>, app: &mut App, value: WaftEditingValue) {
        app.get_mut(self).editing_value = Some(value.clone());
        app.get(self)
            .input
            .text_input_editing_value(from_waft_editing_value(&value));
    }

    fn perform_action(self: Handle<Self>, app: &mut App, action: WaftAction) {
        app.get(self)
            .input
            .text_input_action(from_waft_action(action));
    }

    fn connection_closed(self: Handle<Self>, app: &mut App) {
        if let Some(connection) = app.get_mut(self).connection.take() {
            connection.connection_closed_received(app);
        }
        app.get(self).input.text_input_closed();
    }
}
