//! Live-revocable capability handles for `Display`, `View`, and `Window`.

use std::any::Any;
use std::sync::Arc;

use waos_kernel::RevokeToken;

use crate::{
    Display, Rect, ScreenId, ScreenInfo, Size, View, ViewConfig, ViewError, ViewEvent, ViewId,
    ViewMetrics, Window,
};

/// Live-revocable capability handle to a `Display`.
/// Revoking its `RevokeToken` cascades to every `ViewHandle` and `WindowHandle` opened from it.
#[derive(Clone)]
pub struct DisplayHandle {
    inner: Arc<dyn Display>,
    revoke: RevokeToken,
}

impl DisplayHandle {
    pub fn new(inner: Arc<dyn Display>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn revoke_token(&self) -> &RevokeToken {
        &self.revoke
    }

    fn check_alive(&self) -> Result<(), ViewError> {
        if self.revoke.is_revoked() {
            Err(ViewError::Revoked)
        } else {
            Ok(())
        }
    }

    pub async fn request_view(&self, config: ViewConfig) -> Result<ViewHandle, ViewError> {
        self.check_alive()?;
        let view = self.inner.request_view(config).await?;
        Ok(ViewHandle::new(view, self.revoke.clone()))
    }

    pub fn screens(&self) -> Result<Vec<ScreenInfo>, ViewError> {
        self.check_alive()?;
        Ok(self.inner.screens())
    }

    pub fn screens_revision(&self) -> Result<u64, ViewError> {
        self.check_alive()?;
        Ok(self.inner.screens_revision())
    }

    pub async fn wait_screens_change(&self, seen: u64) -> Result<u64, ViewError> {
        self.check_alive()?;
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(ViewError::Revoked),
            res = self.inner.wait_screens_change(seen) => res,
        }
    }
}

/// Live-revocable capability handle to a `View`.
#[derive(Clone)]
pub struct ViewHandle {
    inner: Arc<dyn View>,
    revoke: RevokeToken,
}

impl ViewHandle {
    pub fn new(inner: Arc<dyn View>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn revoke_token(&self) -> &RevokeToken {
        &self.revoke
    }

    fn check_alive(&self) -> Result<(), ViewError> {
        if self.revoke.is_revoked() {
            Err(ViewError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn id(&self) -> ViewId {
        self.inner.id()
    }

    pub fn metrics(&self) -> Result<ViewMetrics, ViewError> {
        self.check_alive()?;
        Ok(self.inner.metrics())
    }

    pub fn window(&self) -> Result<Option<WindowHandle>, ViewError> {
        self.check_alive()?;
        Ok(self
            .inner
            .window()
            .map(|w| WindowHandle::new(w, self.revoke.clone())))
    }

    pub fn surface_target(&self) -> Result<Option<Arc<dyn Any + Send + Sync>>, ViewError> {
        self.check_alive()?;
        Ok(self.inner.surface_target())
    }

    pub fn request_frame(&self) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.request_frame();
        Ok(())
    }

    pub fn present(&self) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.present();
        Ok(())
    }

    pub fn set_cursor(&self, cursor: &str) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_cursor(cursor);
        Ok(())
    }

    /// Waits for the next ordered `ViewEvent`; returns `Err(ViewError::Revoked)` immediately if
    /// revoked while waiting, or `Ok(None)` when the view closes.
    pub async fn next_event(&self) -> Result<Option<ViewEvent>, ViewError> {
        self.check_alive()?;
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(ViewError::Revoked),
            ev = self.inner.next_event() => Ok(ev),
        }
    }
}

/// Live-revocable capability handle to a desktop `Window`.
#[derive(Clone)]
pub struct WindowHandle {
    inner: Arc<dyn Window>,
    revoke: RevokeToken,
}

impl WindowHandle {
    pub fn new(inner: Arc<dyn Window>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    fn check_alive(&self) -> Result<(), ViewError> {
        if self.revoke.is_revoked() {
            Err(ViewError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn frame(&self) -> Result<Rect, ViewError> {
        self.check_alive()?;
        Ok(self.inner.frame())
    }

    pub fn set_frame(&self, frame: Rect) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_frame(frame);
        Ok(())
    }

    pub fn set_title(&self, title: &str) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_title(title);
        Ok(())
    }

    pub fn set_min_size(&self, size: Option<Size>) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_min_size(size);
        Ok(())
    }

    pub fn set_max_size(&self, size: Option<Size>) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_max_size(size);
        Ok(())
    }

    pub fn show(&self) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.show();
        Ok(())
    }

    pub fn hide(&self) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.hide();
        Ok(())
    }

    pub fn close(&self) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.close();
        Ok(())
    }

    pub fn drag(&self) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.drag();
        Ok(())
    }

    pub fn is_maximized(&self) -> Result<bool, ViewError> {
        self.check_alive()?;
        Ok(self.inner.is_maximized())
    }

    pub fn set_maximized(&self, maximized: bool) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_maximized(maximized);
        Ok(())
    }

    pub fn set_minimized(&self, minimized: bool) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_minimized(minimized);
        Ok(())
    }

    pub fn is_fullscreen(&self) -> Result<bool, ViewError> {
        self.check_alive()?;
        Ok(self.inner.is_fullscreen())
    }

    pub fn set_fullscreen(
        &self,
        fullscreen: bool,
        screen: Option<ScreenId>,
    ) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.set_fullscreen(fullscreen, screen);
        Ok(())
    }

    pub fn activate(&self) -> Result<(), ViewError> {
        self.check_alive()?;
        self.inner.activate();
        Ok(())
    }
}
