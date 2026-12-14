//! EXPERIMENT: a per-thread, direct-mapped cache in front of the shared
//! intern maps, so that interning a value this thread has seen before
//! takes no lock (no shared cache line is written). Only sound while no
//! GC runs.

use std::cell::UnsafeCell;

const N: usize = 1 << 16;

thread_local! {
    static CACHE: UnsafeCell<Vec<(usize, u64, usize)>> = UnsafeCell::new(vec![(0, 0, 0); N]);
}

#[inline]
fn idx(key: usize, hash: u64) -> usize {
    let k = (key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40;
    ((hash ^ (hash >> 29) ^ k) as usize) & (N - 1)
}

#[inline]
pub(crate) fn get(key: usize, hash: u64) -> Option<usize> {
    CACHE.with(|c| {
        // SAFETY: not reentrant, thread-local.
        let e = unsafe { (&*c.get())[idx(key, hash)] };
        (e.0 == key && e.1 == hash).then_some(e.2)
    })
}

#[inline]
pub(crate) fn put(key: usize, hash: u64, bits: usize) {
    CACHE.with(|c| {
        // SAFETY: not reentrant, thread-local.
        unsafe { (&mut *c.get())[idx(key, hash)] = (key, hash, bits) };
    })
}
