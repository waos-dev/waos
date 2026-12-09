//! Paths to compiled WASI 0.3 guest components built by `build.rs`.

include!(concat!(env!("OUT_DIR"), "/programs.rs"));
