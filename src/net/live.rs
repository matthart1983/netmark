//! Readings while a test runs. They go to a screen, never into the result.

use super::proto::Direction;
use std::fmt;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// How often the receiving side reports its byte count.
pub const SAMPLE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Idle,
    Transfer(Direction),
}

impl Step {
    pub fn name(self) -> &'static str {
        match self {
            Step::Idle => "idle delay",
            Step::Transfer(Direction::Download) => "download",
            Step::Transfer(Direction::Upload) => "upload",
        }
    }
}

#[derive(Debug)]
pub enum Reading {
    /// A step is about to start.
    Step { round: u32, step: Step },
    /// The transfer's clock started: warm-up begins now.
    Go(Instant),
    /// Bytes that arrived in the `over` up to `at`.
    Speed {
        at: Instant,
        over: Duration,
        bytes: u64,
    },
    /// Probes are going out from now on.
    Probing(Instant),
    /// Probe `index` of this step came back.
    Delay { at: Instant, index: usize, ms: f64 },
    /// A step ended. These are the figures the result will use.
    Done {
        mbps: Option<f64>,
        delay_ms: Option<f64>,
        sent: usize,
        lost: usize,
    },
}

/// Where readings go. With no listener they cost nothing.
#[derive(Clone, Default)]
pub struct Feed(pub Option<Sender<Reading>>);

impl Feed {
    pub fn send(&self, r: Reading) {
        if let Some(tx) = &self.0 {
            let _ = tx.send(r);
        }
    }
}

/// Why a test could not start or finish, for a screen that offers a way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    NothingListening,
    Unreachable,
    /// The other machine hung up on us: we are not on its private network.
    NotAllowed,
    WrongCode,
    TooSoon,
    Busy,
    Versions,
    SameMachine,
    Lost,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub problem: Problem,
    pub message: String,
}

impl Failure {
    pub fn new(problem: Problem, message: impl Into<String>) -> Self {
        Self {
            problem,
            message: message.into(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failure {}

/// The known problem behind an error. Once a test is running, any failed read
/// or write means the other machine or the network went away.
pub fn problem(e: &anyhow::Error, running: bool) -> Option<Problem> {
    if let Some(f) = e.downcast_ref::<Failure>() {
        return Some(f.problem);
    }
    (running && e.chain().any(|c| c.is::<std::io::Error>())).then_some(Problem::Lost)
}
