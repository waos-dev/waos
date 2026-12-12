//! Reusable WaOS shell design-system primitives shared across Desktop, Tablet, and Phone.

pub mod alert;
pub mod app_grid;
pub mod app_icon;
pub mod scroll_view;
pub mod theme;

pub use alert::{AlertAction, AlertPresentation, WaosAlert, error_alert, modal_scrim};
pub use app_grid::{AppGrid, AppTile, show_app_actions};
pub use app_icon::{app_icon_squircle, app_icon_squircle_with_status};
pub use scroll_view::WaosScrollView;
pub use theme::{RADIUS_BUTTON, RADIUS_CARD, RADIUS_PILL, RADIUS_TILE, WaosTheme};
