//! How far an app's install is, as the library shows it wherever the app shows: over its icon on
//! the home (`program_icon::ProgressOverIcon`) and in place of its button in the store, read from
//! what the library does to the app ([`Progress::of`]) so the icon and the button agree. A download
//! whose size is known shows its share; anything else under way, installing above all, which takes
//! a time nobody can tell, shows that it goes on. In Cupertino's way that is iOS's ring
//! ([`ProgressRing`]); Fluent's controls show it on a progress bar of their own.

use std::any::Any;
use std::f64::consts::PI;

use waft::ui::valo::{FillRule, PathBuilder};
use waft::ui::{Canvas, Paint, PaintStyle, Stroke};
use waft::{
    App, BuildContext, Center, Color, CustomPaint, CustomPainter, IntoWidget, Offset, Size,
    SizedBox, StatelessWidget, WidgetRef,
};
use waft_cupertino::CupertinoActivityIndicator;

use crate::state::library::PackageOperation;

/// How far an install under way is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Progress {
    /// So much of its package is downloaded, from 0 to 1.
    Determinate(f64),
    /// Under way for a time nobody can tell: installing, or downloading a package of no known
    /// length.
    Indeterminate,
}

impl Progress {
    /// How far `operation` is; none for one that installs nothing, as a removal.
    pub(crate) fn of(operation: PackageOperation) -> Option<Progress> {
        match operation {
            PackageOperation::Downloading {
                received,
                total: Some(total),
            } if total > 0 => Some(Progress::Determinate(received as f64 / total as f64)),
            PackageOperation::Downloading { .. } | PackageOperation::Installing => {
                Some(Progress::Indeterminate)
            }
            PackageOperation::Removing => None,
        }
    }
}

/// The width of the ring's line, and the room between the line and the pie inside it, as shares
/// of the ring's width.
const LINE_SHARE: f64 = 0.07;
const PIE_INSET_SHARE: f64 = 0.1;
/// How large the spinner is beside the ring, as a share of the ring's width.
const SPINNER_RADIUS_SHARE: f64 = 0.4;

/// iOS's ring for an app it downloads, `across` wide in `color`: a ring whose pie fills clockwise
/// from the top with what is downloaded, or iOS's activity indicator while how long it takes is
/// not known. It takes `across` by `across` points either way, so what is around it stays put.
#[derive(Clone, Debug)]
pub(crate) struct ProgressRing {
    pub(crate) progress: Progress,
    pub(crate) across: f64,
    pub(crate) color: Color,
}

impl StatelessWidget for ProgressRing {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let shown = match self.progress {
            Progress::Determinate(share) => CustomPaint::new()
                .painter(RingPainter {
                    share: share.clamp(0.0, 1.0),
                    line: self.across * LINE_SHARE,
                    inset: self.across * PIE_INSET_SHARE,
                    color: self.color,
                })
                .size(Size::new(self.across, self.across))
                .into_widget(),
            Progress::Indeterminate => CupertinoActivityIndicator::new()
                .radius(self.across * SPINNER_RADIUS_SHARE)
                .color(self.color)
                .into_widget(),
        };
        SizedBox::new()
            .width(self.across)
            .height(self.across)
            .child(Center::new().child(shown))
            .into_widget()
    }
}

/// A ring with a pie inside it, `share` of a turn clockwise from the top.
struct RingPainter {
    share: f64,
    /// How wide the ring's line is.
    line: f64,
    /// The room between the ring's line and the pie.
    inset: f64,
    color: Color,
}

impl CustomPainter for RingPainter {
    fn paint(&self, _app: &mut App, canvas: &mut Canvas, size: Size) {
        let center = Offset::new(size.width() / 2.0, size.height() / 2.0);
        let outer = size.width().min(size.height()) / 2.0;
        let mut ring = Paint::from_color(self.color.into());
        ring.style = PaintStyle::Stroke(Stroke::new(self.line as f32));
        canvas.draw_circle(center, (outer - self.line / 2.0) as f32, &ring);
        if self.share <= 0.0 {
            return;
        }
        let radius = (outer - self.line - self.inset) as f32;
        let mut pie = PathBuilder::new();
        pie.move_to(center);
        pie.ellipse(
            center,
            [radius, radius],
            0.0,
            (-PI / 2.0) as f32,
            (self.share * 2.0 * PI) as f32,
        );
        pie.close();
        canvas.draw_path(
            &pie.build(),
            FillRule::NonZero,
            &Paint::from_color(self.color.into()),
        );
    }

    fn should_repaint(&self, _app: &App, old: &dyn CustomPainter) -> bool {
        let old = old.as_any().downcast_ref::<RingPainter>();
        old.is_none_or(|old| {
            old.share != self.share || old.line != self.line || old.color != self.color
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_of_known_size_shows_its_share_and_anything_else_that_it_goes_on() {
        let downloading = |received, total| PackageOperation::Downloading { received, total };
        assert_eq!(
            Progress::of(downloading(45, Some(100))),
            Some(Progress::Determinate(0.45))
        );
        for operation in [
            downloading(45, None),
            downloading(0, Some(0)),
            PackageOperation::Installing,
        ] {
            assert_eq!(
                Progress::of(operation),
                Some(Progress::Indeterminate),
                "{operation:?}"
            );
        }
        assert_eq!(Progress::of(PackageOperation::Removing), None);
    }
}
