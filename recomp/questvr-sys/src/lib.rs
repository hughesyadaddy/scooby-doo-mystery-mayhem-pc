//! Wave 0 stub of the questvr bridge (owned by shard VR-A, see SHARDS.toml).
//!
//! The shared questvr library (Quest VR Core bot, `Documents\questvr`, dist `questvr-0.2.9`) provides the
//! machine-wide FIFO GPU test lock (`qvr_gpu_lock.h`), the mock OpenXR runtime and the test helpers. This
//! crate will wrap those over FFI; in Wave 0 it has no native code and links nothing.

/// questvr dist version this stub is written against.
pub const QUESTVR_VERSION: &str = "0.2.9";

/// Wave 0 stub: true once the FFI bridge is linked (VR-A).
pub const fn linked() -> bool {
    false
}
