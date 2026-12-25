//! The few system calls std does not wrap. All `unsafe` in the crate is here.

use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// CPU time this thread has used, in nanoseconds.
pub fn thread_cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec for the whole call.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    if rc != 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// CPU time all test threads in this process have used on each CPU, by number.
/// One table per process, because a self-check runs both ends in one.
static USED: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];

pub fn used_per_cpu() -> Vec<u64> {
    USED.iter().map(|c| c.load(Relaxed)).collect()
}

#[cfg(target_os = "linux")]
fn current_cpu() -> Option<usize> {
    // SAFETY: takes no arguments and touches no memory of ours.
    usize::try_from(unsafe { libc::sched_getcpu() }).ok()
}

#[cfg(not(target_os = "linux"))]
fn current_cpu() -> Option<usize> {
    None
}

/// Books one thread's CPU time to the CPU it is on. Call `tick` often: time
/// since the last call all goes to the current CPU.
pub struct ThreadClock(u64);

impl ThreadClock {
    pub fn start() -> Self {
        Self(thread_cpu_ns())
    }

    /// The thread's total CPU time so far, in nanoseconds.
    pub fn tick(&mut self) -> u64 {
        let now = thread_cpu_ns();
        if let Some(c) = current_cpu().and_then(|c| USED.get(c)) {
            c.fetch_add(now.saturating_sub(self.0), Relaxed);
        }
        self.0 = now;
        now
    }
}

/// (segments retransmitted, segments sent, current MSS) for one connection.
#[cfg(target_os = "linux")]
pub fn tcp_counters(s: &TcpStream) -> Option<(u32, u32, u32)> {
    use std::os::fd::AsRawFd;
    // Read struct tcp_info as bytes: the kernel only ever appends to it, and
    // the libc crate's copy differs between glibc and musl.
    let mut buf = [0u8; 256];
    let mut len = buf.len() as libc::socklen_t;
    // SAFETY: the pointer and length describe `buf`; the fd is open.
    let rc = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_INFO,
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    let at = |o: usize| u32::from_ne_bytes(buf[o..o + 4].try_into().unwrap());
    // tcpi_total_retrans is at 100, tcpi_segs_out at 136, tcpi_snd_mss at 16.
    (rc == 0 && len >= 140).then(|| (at(100), at(136), at(16)))
}

#[cfg(not(target_os = "linux"))]
pub fn tcp_counters(_: &TcpStream) -> Option<(u32, u32, u32)> {
    None
}
