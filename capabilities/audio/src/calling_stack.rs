//! Android-safe thread trampoline for cpal audio backend calls.
//!
//! On Android, cpal calls into Java's AudioManager which requires running on an OS thread's own
//! stack rather than a Wasmtime fiber stack. On all other platforms calls execute inline.

#[cfg(target_os = "android")]
pub(crate) fn on_a_threads_own<T: Send>(call: impl FnOnce() -> T + Send) -> T {
    on_a_thread_of_its_own(call)
}

#[cfg(not(target_os = "android"))]
pub(crate) fn on_a_threads_own<T: Send>(call: impl FnOnce() -> T + Send) -> T {
    call()
}

#[cfg(any(target_os = "android", test))]
fn on_a_thread_of_its_own<T: Send>(call: impl FnOnce() -> T + Send) -> T {
    let answered = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("waos-audio-call".into())
            .spawn_scoped(scope, call)
            .expect("failed to spawn audio call thread")
            .join()
    });
    answered.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
