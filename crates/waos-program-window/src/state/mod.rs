//! What ties the windows to Waft's application: each view a program asks for in a window of its
//! own (`view_windows`), each view shown, which knows nothing of a window (`shown_view`), WaOS's
//! prompts placed in its own windows (`prompt_windows`), a value that lives on the main thread
//! for the calls posted to it (`main_thread`), and the app brought forward with its window where
//! the system activates an application apart from it (`activation`).
//!
//! The invariant: nothing here is touched off the main thread. What reaches it from the program
//! comes as calls posted to the main thread: the window requests, and each view's calls.

pub(crate) mod activation;
pub(crate) mod main_thread;
pub(crate) mod prompt_windows;
pub(crate) mod shown_view;
pub(crate) mod view_windows;
