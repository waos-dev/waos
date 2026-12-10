//! `wasdk:views/screens::Screen` mapped to `gpui::PlatformDisplay`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use anyhow::Result;
use gpui::{Bounds, DisplayId, Pixels, PlatformDisplay, point, px, size};
use uuid::Uuid;
use wasdk::screens::Screen;
use wasdk::windows::Rect;

#[derive(Debug)]
pub(crate) struct WasdkDisplay {
    id: DisplayId,
    uuid: Uuid,
    bounds: Bounds<Pixels>,
    visible_bounds: Bounds<Pixels>,
    refresh_rate_mhz: u32,
}

impl WasdkDisplay {
    pub(crate) fn from_screen(screen: &Screen) -> Self {
        let id = screen.id();
        let name = screen.name();
        Self {
            id: DisplayId::new(id),
            uuid: uuid_of(id, &name),
            bounds: bounds_of(screen.frame()),
            visible_bounds: bounds_of(screen.visible_frame()),
            refresh_rate_mhz: screen.refresh_rate(),
        }
    }

    pub(crate) fn assumed() -> Self {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.)));
        Self {
            id: DisplayId::new(0),
            uuid: Uuid::nil(),
            bounds,
            visible_bounds: bounds,
            refresh_rate_mhz: 60_000,
        }
    }
}

impl PlatformDisplay for WasdkDisplay {
    fn id(&self) -> DisplayId {
        self.id
    }

    fn uuid(&self) -> Result<Uuid> {
        Ok(self.uuid)
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    fn visible_bounds(&self) -> Bounds<Pixels> {
        self.visible_bounds
    }

    fn refresh_interval(&self) -> Option<Duration> {
        (self.refresh_rate_mhz > 0)
            .then(|| Duration::from_secs_f64(1000.0 / f64::from(self.refresh_rate_mhz)))
    }
}

pub(crate) fn bounds_of(rect: Rect) -> Bounds<Pixels> {
    Bounds::new(
        point(px(rect.origin.x as f32), px(rect.origin.y as f32)),
        size(px(rect.size.width as f32), px(rect.size.height as f32)),
    )
}

fn uuid_of(id: u64, name: &str) -> Uuid {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    Uuid::from_u64_pair(id, hasher.finish())
}
