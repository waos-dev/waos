//! Runner-agnostic randomness capability.
//!
//! Provides both `HostRandom` (OS CSPRNG via `getrandom`) and `SeededRandom` (deterministic
//! SplitMix64 generator for reproducible runs and tests).

use std::sync::atomic::{AtomicU64, Ordering};

/// Capability trait for generating random bytes.
pub trait RandomSource: Send + Sync + 'static {
    fn fill_bytes(&self, dest: &mut [u8]);

    fn next_u64(&self) -> u64 {
        let mut buf = [0u8; 8];
        self.fill_bytes(&mut buf);
        u64::from_le_bytes(buf)
    }
}

/// Cryptographically secure randomness backed by the host OS.
pub struct HostRandom;

impl RandomSource for HostRandom {
    fn fill_bytes(&self, dest: &mut [u8]) {
        getrandom::fill(dest).expect("host OS random source failed");
    }
}

/// Deterministic PRNG (SplitMix64) for reproducible execution or testing.
pub struct SeededRandom {
    state: AtomicU64,
}

impl SeededRandom {
    pub fn new(seed: u64) -> Self {
        Self {
            state: AtomicU64::new(seed),
        }
    }

    fn next_word(&self) -> u64 {
        let prev = self
            .state
            .fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
        let mut z = prev.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

impl RandomSource for SeededRandom {
    fn fill_bytes(&self, dest: &mut [u8]) {
        for chunk in dest.chunks_mut(8) {
            let word = self.next_word().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
    }

    fn next_u64(&self) -> u64 {
        self.next_word()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_random_is_deterministic() {
        let a = SeededRandom::new(12345);
        let b = SeededRandom::new(12345);
        let mut ba = [0u8; 19];
        let mut bb = [0u8; 19];
        a.fill_bytes(&mut ba);
        b.fill_bytes(&mut bb);
        assert_eq!(ba, bb);
        assert_eq!(a.next_u64(), b.next_u64());
    }

    #[test]
    fn host_random_fills_bytes() {
        let mut buf = [0u8; 32];
        HostRandom.fill_bytes(&mut buf);
        assert!(buf.iter().any(|&b| b != 0));
    }
}
