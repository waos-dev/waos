//! Live-revocable capability handles for `Display`, `View`, and `Window`.

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::Stream;
use waos_kernel::{Object, RevocableReceiver, RevocableStream, RevokeToken, WatchStream};

use crate::{
    Display, PixelRect, Rect, RequestId, ScreenId, ScreenInfo, Size, TextEditingValue, TextInput,
    TextInputConfiguration, View, ViewChange, ViewConfig, ViewError, ViewEventReceiver, ViewId,
    ViewMetrics, Window,
};

/// Capability handle to a `Display`, bound at `/svc/views.display`.
#[derive(Clone)]
pub struct DisplayHandle {
    inner: Arc<dyn Display>,
    revoke: RevokeToken,
}

impl DisplayHandle {
    pub fn new(inner: Arc<dyn Display>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    fn check_live(&self) -> Result<(), ViewError> {
        if self.revoke.is_revoked() {
            Err(ViewError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn request_view(&self, config: ViewConfig) -> Result<RequestId, ViewError> {
        self.check_live()?;
        self.inner.request_view(config)
    }

    pub fn views(&self) -> Result<Vec<ViewHandle>, ViewError> {
        self.check_live()?;
        Ok(self
            .inner
            .views()
            .into_iter()
            .map(|v| ViewHandle::new(v, self.revoke.clone()))
            .collect())
    }

    pub fn subscribe_view_changes(&self) -> Result<ViewChangesStream, ViewError> {
        self.check_live()?;
        Ok(ViewChangesStream {
            rx: self.revoke.channel(self.inner.subscribe_view_changes()),
            revoke: self.revoke.clone(),
        })
    }

    pub fn screens(&self) -> Result<Vec<ScreenInfo>, ViewError> {
        self.check_live()?;
        Ok(self.inner.screens())
    }

    pub fn subscribe_screen_changes(&self) -> Result<ScreenChangesStream, ViewError> {
        self.check_live()?;
        Ok(self.revoke.watch(self.inner.subscribe_screen_changes()))
    }
}

/// Live-revocable coalescing change stream for `Display` screen layout updates.
pub type ScreenChangesStream = WatchStream;

/// Live-revocable receiver for a `View`'s ordered events.
pub type ViewEventsStream = RevocableStream<ViewEventReceiver>;

/// View lifecycle change carrying a revocable `ViewHandle`.
pub enum ViewChangeHandle {
    Added(ViewHandle),
    Removed(ViewId),
    RequestFailed {
        request_id: RequestId,
        error: ViewError,
    },
}

/// Live-revocable receiver for `Display` view lifecycle changes.
pub struct ViewChangesStream {
    rx: RevocableReceiver<ViewChange>,
    revoke: RevokeToken,
}

impl ViewChangesStream {
    pub async fn next(&mut self) -> Option<ViewChangeHandle> {
        poll_fn(|cx| Pin::new(&mut *self).poll_next(cx)).await
    }
}

impl Stream for ViewChangesStream {
    type Item = ViewChangeHandle;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        Pin::new(&mut this.rx).poll_next(cx).map(|opt| {
            opt.map(|change| match change {
                ViewChange::Added(v) => {
                    ViewChangeHandle::Added(ViewHandle::new(v, this.revoke.clone()))
                }
                ViewChange::Removed(id) => ViewChangeHandle::Removed(id),
                ViewChange::RequestFailed { request_id, error } => {
                    ViewChangeHandle::RequestFailed { request_id, error }
                }
            })
        })
    }
}

/// Capability handle to a single `View` (can be delegated between processes via `HandleTable`).
#[derive(Clone)]
pub struct ViewHandle {
    inner: Arc<dyn View>,
    revoke: RevokeToken,
}

impl ViewHandle {
    pub fn new(inner: Arc<dyn View>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn id(&self) -> ViewId {
        self.inner.id()
    }

    pub fn request_id(&self) -> RequestId {
        self.inner.request_id()
    }

    pub fn initial_data(&self) -> Option<String> {
        self.inner.initial_data()
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    fn check_live(&self) -> Result<(), ViewError> {
        if self.revoke.is_revoked() {
            Err(ViewError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn metrics(&self) -> Result<ViewMetrics, ViewError> {
        self.check_live()?;
        Ok(self.inner.metrics())
    }

    pub fn window(&self) -> Result<Option<WindowHandle>, ViewError> {
        self.check_live()?;
        Ok(self
            .inner
            .window()
            .map(|w| WindowHandle::new(w, self.revoke.clone())))
    }

    pub fn surface_target(&self) -> Result<Option<Object>, ViewError> {
        self.check_live()?;
        Ok(self.inner.surface_target())
    }

    pub fn request_frame(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.request_frame();
        Ok(())
    }

    pub fn present(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.present();
        Ok(())
    }

    pub fn set_cursor(&self, cursor: &str) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_cursor(cursor);
        Ok(())
    }

    pub fn set_handles_back(&self, handles: bool) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_handles_back(handles);
        Ok(())
    }

    pub fn text_input(&self) -> Result<Option<TextInputHandle>, ViewError> {
        self.check_live()?;
        Ok(self
            .inner
            .text_input()
            .map(|ti| TextInputHandle::new(ti, self.revoke.clone())))
    }

    pub fn take_events(&self) -> Result<Option<ViewEventsStream>, ViewError> {
        self.check_live()?;
        Ok(self.inner.take_events().map(|rx| self.revoke.stream(rx)))
    }
}

/// Capability handle to the desktop `Window` wrapping a `View`.
#[derive(Clone)]
pub struct WindowHandle {
    inner: Arc<dyn Window>,
    revoke: RevokeToken,
}

impl WindowHandle {
    pub fn new(inner: Arc<dyn Window>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    fn check_live(&self) -> Result<(), ViewError> {
        if self.revoke.is_revoked() {
            Err(ViewError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn frame(&self) -> Result<Rect, ViewError> {
        self.check_live()?;
        Ok(self.inner.frame())
    }

    pub fn set_frame(&self, frame: Rect) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_frame(frame);
        Ok(())
    }

    pub fn set_title(&self, title: &str) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_title(title);
        Ok(())
    }

    pub fn set_min_size(&self, size: Option<Size>) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_min_size(size);
        Ok(())
    }

    pub fn set_max_size(&self, size: Option<Size>) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_max_size(size);
        Ok(())
    }

    pub fn show(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.show();
        Ok(())
    }

    pub fn hide(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.hide();
        Ok(())
    }

    pub fn close(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.close();
        Ok(())
    }

    pub fn drag(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.drag();
        Ok(())
    }

    pub fn is_maximized(&self) -> Result<bool, ViewError> {
        self.check_live()?;
        Ok(self.inner.is_maximized())
    }

    pub fn set_maximized(&self, maximized: bool) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_maximized(maximized);
        Ok(())
    }

    pub fn set_minimized(&self, minimized: bool) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_minimized(minimized);
        Ok(())
    }

    pub fn is_fullscreen(&self) -> Result<bool, ViewError> {
        self.check_live()?;
        Ok(self.inner.is_fullscreen())
    }

    pub fn set_fullscreen(
        &self,
        fullscreen: bool,
        screen: Option<ScreenId>,
    ) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_fullscreen(fullscreen, screen);
        Ok(())
    }

    pub fn activate(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.activate();
        Ok(())
    }
}

/// Live-revocable capability handle to a `View`'s [`TextInput`] / IME connection.
#[derive(Clone)]
pub struct TextInputHandle {
    inner: Arc<dyn TextInput>,
    revoke: RevokeToken,
}

impl TextInputHandle {
    pub fn new(inner: Arc<dyn TextInput>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    fn check_live(&self) -> Result<(), ViewError> {
        if self.revoke.is_revoked() {
            Err(ViewError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn set_client(&self, config: TextInputConfiguration) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_client(config);
        Ok(())
    }

    pub fn update_config(&self, config: TextInputConfiguration) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.update_config(config);
        Ok(())
    }

    pub fn set_editing_state(&self, value: TextEditingValue) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_editing_state(value);
        Ok(())
    }

    pub fn set_caret_rect(&self, rect: PixelRect) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_caret_rect(rect);
        Ok(())
    }

    pub fn set_composing_rect(&self, rect: PixelRect) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.set_composing_rect(rect);
        Ok(())
    }

    pub fn show(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.show();
        Ok(())
    }

    pub fn hide(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.hide();
        Ok(())
    }

    pub fn clear_client(&self) -> Result<(), ViewError> {
        self.check_live()?;
        self.inner.clear_client();
        Ok(())
    }
}
