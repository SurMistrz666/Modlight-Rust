//! How long a test's own work took, whatever else the computer is doing.

use std::time::Duration;

/// The processor time this thread has used. By the clock on the wall a test that must not
/// take long failed whenever something else (another build, say) took the processors.
pub(crate) fn worked() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is a valid timespec for the call to fill in.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(rc, 0);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}
