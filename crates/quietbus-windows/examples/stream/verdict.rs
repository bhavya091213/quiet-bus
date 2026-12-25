//! Decides whether the output worked.

use std::time::Duration;

use quietbus_core::platform::MIC_SAMPLE_RATE;

/// How far the number of frames may be from what the clock says. Blocks are up
/// to a few percent of the shortest run.
const TOLERANCE: f64 = 0.05;

/// What one run saw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// Time since the state was first `Running`. `None` if it never was.
    pub running: Option<Duration>,
    /// Frames made in that time.
    pub frames: u64,
    /// The whole tone was made.
    pub finished: bool,
    pub dropouts: u64,
    /// When the count last grew, from the opening of the output.
    pub last_dropout: Duration,
    /// Why the stream ended by itself.
    pub ended: Option<String>,
}

impl Seen {
    /// A line about what worked, or why it failed.
    pub fn verdict(&self) -> Result<String, String> {
        if let Some(why) = &self.ended {
            return Err(format!("the output ended: {why}"));
        }
        let Some(running) = self.running else {
            return Err("the output never reached Running".into());
        };
        let expected = running.as_secs_f64() * f64::from(MIC_SAMPLE_RATE);
        let counted = format!("{} frames, about {expected:.0} expected", self.frames);
        if self.dropouts > 0 {
            return Err(format!(
                "{} dropouts, the last {:.2} s after opening; {counted}",
                self.dropouts,
                self.last_dropout.as_secs_f64()
            ));
        }
        if (self.frames as f64 - expected).abs() > expected * TOLERANCE {
            return Err(format!("wrong number of frames: {counted}"));
        }
        if !self.finished {
            return Err(format!("the tone did not finish in time; {counted}"));
        }
        Ok(format!("Running, 0 dropouts, {counted}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Seen {
        Seen {
            running: Some(Duration::from_secs(3)),
            frames: 144_000,
            finished: true,
            ..Seen::default()
        }
    }

    #[test]
    fn a_good_run_passes() {
        assert!(good().verdict().is_ok());
        for frames in [140_000, 148_000] {
            assert!(Seen { frames, ..good() }.verdict().is_ok(), "{frames}");
        }
    }

    #[test]
    fn anything_else_fails() {
        let bad = [
            Seen::default(),
            Seen {
                running: None,
                ..good()
            },
            Seen {
                frames: 0,
                ..good()
            },
            Seen {
                frames: 130_000,
                ..good()
            },
            Seen {
                frames: 158_000,
                ..good()
            },
            Seen {
                finished: false,
                ..good()
            },
            Seen {
                dropouts: 1,
                ..good()
            },
            Seen {
                ended: Some("unplugged".into()),
                ..good()
            },
        ];
        for seen in bad {
            assert!(seen.verdict().is_err(), "{seen:?}");
        }
    }
}
