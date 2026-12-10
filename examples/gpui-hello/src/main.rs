//! Minimal GPUI hello-world app running on WaOS4 (`wasm32-wasip3`).

use gpui::{
    App, AppContext, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, WindowBounds, WindowOptions, div, px,
    rgb, size,
};

struct HelloView {
    clicks: u32,
}

impl Render for HelloView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count_label: SharedString = format!("Clicked {} times", self.clicks).into();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x161922))
            .text_color(rgb(0xf2f4f8))
            .justify_center()
            .items_center()
            .gap_4()
            .child(div().text_2xl().child("Hello from GPUI on WaOS4"))
            .child(
                div()
                    .text_base()
                    .text_color(rgb(0x9aa4b2))
                    .child(count_label),
            )
            .child(
                div()
                    .id("increment-btn")
                    .px_5()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x3b82f6))
                    .hover(|s| s.bg(rgb(0x2563eb)))
                    .active(|s| s.bg(rgb(0x1d4ed8)))
                    .cursor_pointer()
                    .child("Click me")
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.clicks += 1;
                        cx.notify();
                    })),
            )
    }
}

fn launch(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(640.), px(420.)), cx);
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        },
        |_window, cx| cx.new(|_| HelloView { clicks: 0 }),
    );
    cx.activate(true);
}

fn main() {
    wasdk::block_on(wasdk_adapter_gpui::run(launch));
}
