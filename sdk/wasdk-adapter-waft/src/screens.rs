//! `waft_embedder::Screens` backed by `wasdk::screens`.

use std::cell::RefCell;

use waft_embedder::{Offset, Rect, Screen, ScreenId, Screens};
use wasdk::screens;

pub(crate) struct WasdkScreens {
    cached: RefCell<Vec<Screen>>,
}

impl WasdkScreens {
    pub(crate) fn new() -> Self {
        let this = Self {
            cached: RefCell::new(Vec::new()),
        };
        this.refresh();
        this
    }

    pub(crate) fn refresh(&self) {
        let list = screens::screens()
            .into_iter()
            .map(|s| {
                let frame = s.frame();
                let visible = s.visible_frame();
                let rate_mhz = s.refresh_rate();
                Screen {
                    id: ScreenId(s.id()),
                    name: s.name(),
                    frame: Rect::from_ltwh(
                        frame.origin.x,
                        frame.origin.y,
                        frame.size.width,
                        frame.size.height,
                    ),
                    visible_frame: Rect::from_ltwh(
                        visible.origin.x,
                        visible.origin.y,
                        visible.size.width,
                        visible.size.height,
                    ),
                    scale: s.scale(),
                    refresh_rate: (rate_mhz > 0).then(|| f64::from(rate_mhz) / 1000.0),
                }
            })
            .collect();
        *self.cached.borrow_mut() = list;
    }

    pub(crate) fn primary_id(&self) -> Option<ScreenId> {
        self.cached.borrow().first().map(|s| s.id)
    }
}

impl Screens for WasdkScreens {
    fn screens(&self) -> Vec<Screen> {
        self.cached.borrow().clone()
    }

    fn pointer_location(&self) -> Option<Offset> {
        None
    }
}
