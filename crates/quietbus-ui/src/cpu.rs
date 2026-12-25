//! How much of the computer Quietbus uses.

use std::time::Instant;

use cpu_time::ProcessTime;

/// Measures this whole process, audio threads included.
#[derive(Debug)]
pub struct CpuMeter {
    last: Option<(Instant, ProcessTime)>,
    cores: f64,
}

impl Default for CpuMeter {
    fn default() -> Self {
        Self {
            last: None,
            cores: std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64),
        }
    }
}

impl CpuMeter {
    /// Percent of all cores together since the last call. `None` on the first
    /// call, or when the system cannot say.
    pub fn sample(&mut self) -> Option<f32> {
        let now = (Instant::now(), ProcessTime::try_now().ok()?);
        let (then, used_then) = self.last.replace(now)?;
        let wall = now.0.duration_since(then).as_secs_f64();
        let used = now.1.duration_since(used_then).as_secs_f64();
        (wall > 0.0).then_some((100.0 * used / wall / self.cores) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_a_share_of_the_whole_machine() {
        let mut meter = CpuMeter::default();
        assert_eq!(meter.sample(), None);
        let start = Instant::now();
        while start.elapsed().as_millis() < 30 {
            std::hint::spin_loop();
        }
        let share = meter.sample().unwrap();
        assert!(share > 0.0 && share <= 101.0, "{share}");
    }
}
