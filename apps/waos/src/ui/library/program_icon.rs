//! A program's icon as the library shows it: its PNG, a full square as its package draws it,
//! given the shape, the shadow and the edge every icon has here, as iOS, Android and macOS draw
//! an app's artwork in the system's own shape rather than each app drawing its own; where there is no picture to show, as for a program whose
//! package has none or one a source lists before it is installed, WaOS's default icon, Apple's
//! icon-template lines on blueprint blue (`assets/program-default.png`, drawn by
//! `assets/draw_icons.py`), as a Mac shows its generic app icon. Plain Waft widgets. While its
//! program installs, an icon shows how far it is over itself ([`ProgressOverIcon`]), as iOS's home
//! screen shows an app it downloads.
//!
//! The invariant: the icon takes exactly `side` by `side` points whatever it shows, so a grid of
//! icons lines up whether or not a picture decoded.

use std::any::Any;
use std::f64::consts::PI;
use std::sync::Arc;

use waft::ui::valo::{FillRule, PathBuilder};
use waft::ui::{Brightness, Canvas, Paint, PaintStyle, Stroke};
use waft::{
    App, BlurStyle, BorderRadiusGeometry, BorderSide, BorderStyle, BoxFit, BoxShadow, BuildContext,
    Center, ClipRSuperellipse, Color, ColoredBox, CustomPaint, CustomPainter, DecoratedBox,
    DecorationPosition, Image, IntoWidget, MediaQuery, Offset, RoundedSuperellipseBorder,
    ShapeDecoration, Size, SizedBox, StatelessWidget, WidgetRef,
};
use waft_cupertino::CupertinoActivityIndicator;

/// How round an icon's corners are, as a share of its side: iOS's home screen's, 13.5 points on
/// a 60-point icon, in the continuous curve Apple's icons have.
const CORNER_SHARE: f64 = 0.225;

/// The shadow an icon casts, as shares of its side: soft and close under it, as macOS's Apps
/// shows its icons.
const SHADOW_COLOR: Color = Color::from_argb(46, 0, 0, 0);
const SHADOW_DROP_SHARE: f64 = 0.03;
const SHADOW_BLUR_SHARE: f64 = 0.09;

/// The hairline along an icon's edge, which keeps a light icon apart from a light background and
/// a dark one from a dark one.
const RIM_WIDTH: f64 = 0.5;
const RIM_ON_LIGHT: Color = Color::from_argb(26, 0, 0, 0);
const RIM_ON_DARK: Color = Color::from_argb(46, 255, 255, 255);

/// What darkens an icon while its program installs: black at half strength, as iOS's home screen
/// darkens an app it downloads.
const INSTALLING_SHADE: Color = Color::from_argb(128, 0, 0, 0);

/// The ring an install's progress fills, as shares of the icon's side: its width across, the
/// width of its line, and the room between the line and the pie inside it.
const RING_SHARE: f64 = 0.42;
const RING_LINE_SHARE: f64 = 0.03;
const PIE_INSET_SHARE: f64 = 0.04;
const RING_COLOR: Color = Color::from_argb(255, 255, 255, 255);

/// The icon a program with no picture of its own shows, one image in the process's image cache
/// however often an icon is built: the cache knows static bytes by their address.
const DEFAULT_PNG: &[u8] = include_bytes!("../../../assets/program-default.png");

/// A program's icon.
#[derive(Clone, Debug)]
pub(crate) struct ProgramIcon {
    /// Its picture, a PNG; none to show the default icon.
    pub(crate) png: Option<Arc<[u8]>>,
    pub(crate) side: f64,
}

impl StatelessWidget for ProgramIcon {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let rim = match MediaQuery::platform_brightness_of(app, context) {
            Brightness::Dark => RIM_ON_DARK,
            Brightness::Light => RIM_ON_LIGHT,
        };
        self.rounded_square(rim)
    }
}

impl ProgramIcon {
    /// The picture, or the default icon, in the icon's shape: clipped to it, over a soft shadow,
    /// under a hairline along its edge.
    fn rounded_square(&self, rim: Color) -> WidgetRef {
        let picture = match &self.png {
            Some(png) => Image::memory(Arc::clone(png)),
            None => Image::memory_static(DEFAULT_PNG),
        }
        .width(self.side)
        .height(self.side)
        .fit(BoxFit::Cover);
        let corners = BorderRadiusGeometry::circular(self.side * CORNER_SHARE);
        let shape = |edge: BorderSide| RoundedSuperellipseBorder::new(edge, Some(corners));
        let shadow = BoxShadow::new(
            SHADOW_COLOR,
            Offset::new(0.0, self.side * SHADOW_DROP_SHARE),
            self.side * SHADOW_BLUR_SHARE,
            0.0,
            BlurStyle::Normal,
        );
        let edge = BorderSide::new(
            rim,
            RIM_WIDTH,
            BorderStyle::Solid,
            BorderSide::STROKE_ALIGN_INSIDE,
        );
        let clipped = ClipRSuperellipse::new()
            .border_radius(corners)
            .child(picture);
        let rimmed = DecoratedBox::new(ShapeDecoration::new(shape(edge)))
            .position(DecorationPosition::Foreground)
            .child(clipped);
        let shadowed =
            DecoratedBox::new(ShapeDecoration::new(shape(BorderSide::NONE)).shadows(vec![shadow]))
                .child(rimmed);
        SizedBox::new()
            .width(self.side)
            .height(self.side)
            .child(shadowed)
            .into_widget()
    }
}

/// How far an install under way is, as its program's icon shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum IconProgress {
    /// So much of its package is downloaded, from 0 to 1.
    Determinate(f64),
    /// Under way for a time nobody can tell: installing, or downloading a package of no known
    /// length.
    Indeterminate,
}

/// What an icon `side` points large shows over itself while its program installs, as iOS's home
/// screen shows an app it downloads: the icon darkened in its own shape, and in its middle a ring
/// whose pie fills clockwise from the top with what is downloaded, or a spinner while how long it
/// takes is not known.
#[derive(Clone, Debug)]
pub(crate) struct ProgressOverIcon {
    pub(crate) progress: IconProgress,
    pub(crate) side: f64,
}

impl StatelessWidget for ProgressOverIcon {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let indicator = match self.progress {
            IconProgress::Determinate(share) => {
                let across = self.side * RING_SHARE;
                CustomPaint::new()
                    .painter(RingPainter {
                        share: share.clamp(0.0, 1.0),
                        line: self.side * RING_LINE_SHARE,
                        inset: self.side * PIE_INSET_SHARE,
                    })
                    .size(Size::new(across, across))
                    .into_widget()
            }
            IconProgress::Indeterminate => CupertinoActivityIndicator::new()
                .color(RING_COLOR)
                .into_widget(),
        };
        let shade = ColoredBox::new(INSTALLING_SHADE).child(Center::new().child(indicator));
        let clipped = ClipRSuperellipse::new()
            .border_radius(BorderRadiusGeometry::circular(self.side * CORNER_SHARE))
            .child(shade);
        SizedBox::new()
            .width(self.side)
            .height(self.side)
            .child(clipped)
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
}

impl CustomPainter for RingPainter {
    fn paint(&self, _app: &mut App, canvas: &mut Canvas, size: Size) {
        let center = Offset::new(size.width() / 2.0, size.height() / 2.0);
        let outer = size.width().min(size.height()) / 2.0;
        let mut ring = Paint::from_color(RING_COLOR.into());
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
            &Paint::from_color(RING_COLOR.into()),
        );
    }

    fn should_repaint(&self, _app: &App, old: &dyn CustomPainter) -> bool {
        let old = old.as_any().downcast_ref::<RingPainter>();
        old.is_none_or(|old| old.share != self.share || old.line != self.line)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use waft_test::TestPlatform;
    use waft_widgets::testing::WidgetTester;

    use super::ProgramIcon;

    #[test]
    fn the_default_icon_is_decoded_once_however_often_icons_are_built() {
        let opened = Rc::new(Cell::new(0));
        // A decode that never ends: the image cache keeps it pending under its key.
        let platform = TestPlatform::new().with_image_codec({
            let opened = Rc::clone(&opened);
            move |_| {
                opened.set(opened.get() + 1);
                Box::pin(std::future::pending())
            }
        });
        let mut tester = WidgetTester::with_platform(platform);
        for side in [60.0, 64.0, 72.0] {
            tester.pump_widget(ProgramIcon { png: None, side });
        }
        assert_eq!(opened.get(), 1);
    }
}
