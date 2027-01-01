//! Times each step of a run.

use std::time::{Duration, Instant, SystemTime};

pub struct Timing {
    pub started_at: SystemTime,
    pub steps: Vec<(&'static str, Duration)>,
    step_start: Instant,
}

impl Timing {
    pub fn start() -> Timing {
        Timing {
            started_at: SystemTime::now(),
            steps: Vec::new(),
            step_start: Instant::now(),
        }
    }

    /// Everything since the last step ended counts as this step. A step that
    /// happens several times, such as once for each log, is added up.
    pub fn end_step(&mut self, name: &'static str) {
        let now = Instant::now();
        let duration = now - self.step_start;
        self.step_start = now;
        match self.steps.iter_mut().find(|(step, _)| *step == name) {
            Some((_, total)) => *total += duration,
            None => self.steps.push((name, duration)),
        }
    }

    pub fn total(&self) -> Duration {
        self.steps.iter().map(|(_, duration)| *duration).sum()
    }
}
