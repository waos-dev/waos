//! Guest WebAssembly view embedding (`ProgramCanvas`) and IME bridge (`ProgramTextInput`).

pub mod canvas;
mod overlay;
mod text_input;

pub use canvas::ProgramCanvas;
pub use overlay::InputLockOverlay;
