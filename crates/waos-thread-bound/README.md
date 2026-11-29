# waos-thread-bound

A value that lives on one thread, reached from any thread by posting closures to it, as Chromium's `base::SequenceBound` is. WaOS's shell keeps each part's Waft objects in one, on the main thread, and a headless WaOS on a thread of its own.
