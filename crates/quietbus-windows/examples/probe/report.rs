//! Writes the Markdown block for docs/WINDOWS.md.

use std::fmt::Write;

use crate::signal::Spread;
use crate::verdict::{self, Step};

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub command: String,
    pub system: Vec<(String, String)>,
    pub devices: Vec<DeviceRow>,
    /// Playback and recording names.
    pub cables: Vec<(String, String)>,
    pub drivers: Vec<String>,
    pub click: Option<ClickResult>,
    pub mic_delay: Option<Spread>,
    pub loopback: Option<LoopbackResult>,
    pub cpu: Option<CpuUse>,
    /// Steps that failed, and why.
    pub problems: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DeviceRow {
    pub name: String,
    pub direction: &'static str,
    pub is_default: bool,
    /// Format and periods, or why they could not be read.
    pub details: Result<Details, String>,
}

#[derive(Clone, Debug)]
pub struct Details {
    pub rate: u32,
    pub channels: u16,
    pub sample: String,
    pub periods: Periods,
}

/// Shared-mode periods in frames.
#[derive(Clone, Copy, Debug)]
pub struct Periods {
    pub default: u32,
    pub fundamental: u32,
    pub min: u32,
    pub max: u32,
}

#[derive(Clone, Debug)]
pub struct ClickResult {
    pub played: usize,
    pub device: Option<Spread>,
    pub write_to_read: Option<Spread>,
    pub setup: String,
    pub gaps: u32,
}

#[derive(Clone, Debug)]
pub struct LoopbackResult {
    pub app: String,
    pub steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug)]
pub struct CpuUse {
    pub pid: u32,
    pub seconds: f64,
    pub busy_seconds: f64,
    pub processors: usize,
}

const NOT_YET: &str = "not measured, run with";

impl Report {
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("### Probe result\n\n");
        line(&mut out, &format!("Command: `{}`", self.command));
        for (name, value) in &self.system {
            line(&mut out, &format!("- {name}: {}", cell(value)));
        }
        out.push_str("\n| Question | Result |\n|---|---|\n");
        for (question, result) in self.answers() {
            line(&mut out, &format!("| {question} | {} |", cell(&result)));
        }
        self.write_devices(&mut out);
        self.write_list(&mut out, "Cables", &self.cable_lines());
        self.write_list(&mut out, "Cable drivers", &self.drivers);
        self.write_loopback(&mut out);
        self.write_list(&mut out, "Problems", &self.problems);
        out
    }

    fn answers(&self) -> [(&'static str, String); 8] {
        let loopback = self.loopback.as_ref();
        let steps = loopback.map_or(&[][..], |l| &l.steps);
        let discord = loopback.filter(|l| l.app.to_lowercase().contains("discord"));
        let order = verdict::volume_order(steps);
        [
            (
                "Smallest shared-mode period the audio interface reports",
                "see the device table".into(),
            ),
            (
                "Delay from mic to cable, from a click recorded through both paths",
                self.mic_delay
                    .map_or(format!("{NOT_YET} --mic-delay"), |s| milliseconds(&s)),
            ),
            (
                "Delay VB-CABLE adds at 48 kHz",
                self.click
                    .as_ref()
                    .map_or(format!("{NOT_YET} --click"), ClickResult::summary),
            ),
            (
                "CPU use of the mic path, idle and during a game",
                self.cpu.map_or(
                    format!("{NOT_YET} --cpu PID, once idle and once in a game"),
                    |c| c.summary(),
                ),
            ),
            (
                "Does process loopback hear Discord voice?",
                discord.map_or(
                    format!("{NOT_YET} --loopback discord while someone else talks in a call"),
                    |l| verdict::hears(&l.steps).into(),
                ),
            ),
            (
                "Is loopback taken before or after the app's volume and mute?",
                if order == "not measured" {
                    format!("{NOT_YET} --loopback-tone --change-volume")
                } else {
                    format!("{order}; {}", verdict::mute(steps))
                },
            ),
            (
                "Who signed the VB-CABLE driver, and does Windows 11 load it?",
                if self.drivers.is_empty() {
                    "no cable driver found".into()
                } else {
                    self.drivers.join("; ")
                },
            ),
            (
                "Do your anti-cheat games accept VB-CABLE?",
                "this tool cannot tell; try each game".into(),
            ),
        ]
    }

    fn write_devices(&self, out: &mut String) {
        out.push_str(
            "\n| Device | Direction | Mix format | Default period | Smallest | Step | Largest |\n\
             |---|---|---|---|---|---|---|\n",
        );
        for row in &self.devices {
            let direction = if row.is_default {
                format!("{}, default", row.direction)
            } else {
                row.direction.into()
            };
            let rest = match &row.details {
                Ok(d) => {
                    let time = |frames| frames_text(frames, d.rate);
                    let p = d.periods;
                    format!(
                        "{} Hz, {} ch, {} | {} | {} | {} | {}",
                        d.rate,
                        d.channels,
                        d.sample,
                        time(p.default),
                        time(p.min),
                        time(p.fundamental),
                        time(p.max)
                    )
                }
                Err(why) => format!("{} | | | |", cell(why)),
            };
            line(
                out,
                &format!("| {} | {direction} | {rest} |", cell(&row.name)),
            );
        }
    }

    fn write_loopback(&self, out: &mut String) {
        let Some(result) = &self.loopback else {
            return;
        };
        line(
            out,
            &format!("\nProcess loopback of {}:\n", cell(&result.app)),
        );
        out.push_str("| App volume | Process loopback | Whole device |\n|---|---|---|\n");
        for step in &result.steps {
            line(
                out,
                &format!(
                    "| {} | {} | {} |",
                    step.label,
                    decibels(step.process_db),
                    decibels(step.device_db)
                ),
            );
        }
    }

    fn cable_lines(&self) -> Vec<String> {
        self.cables
            .iter()
            .map(|(playback, recording)| format!("play into {playback}, record from {recording}"))
            .collect()
    }

    fn write_list(&self, out: &mut String, title: &str, items: &[String]) {
        if items.is_empty() {
            return;
        }
        line(out, &format!("\n{title}:\n"));
        for item in items {
            line(out, &format!("- {}", cell(item)));
        }
    }
}

impl ClickResult {
    fn summary(&self) -> String {
        let device = self
            .device
            .map_or("no valid device times".into(), |s| milliseconds(&s));
        let whole = self
            .write_to_read
            .map_or("nothing came back".into(), |s| milliseconds(&s));
        format!(
            "{device} between device times; {whole} from write to read, buffers included \
             ({} clicks played, {} gaps, {})",
            self.played, self.gaps, self.setup
        )
    }
}

impl CpuUse {
    fn summary(&self) -> String {
        let core = self.busy_seconds / self.seconds * 100.0;
        format!(
            "{:.2}% of the machine, {core:.1}% of one of {} logical processors, process {} over {:.0} s",
            core / self.processors as f64,
            self.processors,
            self.pid,
            self.seconds
        )
    }
}

fn milliseconds(s: &Spread) -> String {
    format!(
        "{:.2} ms median, {:.2} to {:.2}, from {}",
        s.median, s.min, s.max, s.count
    )
}

fn frames_text(frames: u32, rate: u32) -> String {
    let ms = f64::from(frames) * 1_000.0 / f64::from(rate.max(1));
    format!("{frames} ({ms:.2} ms)")
}

fn decibels(level: Option<f64>) -> String {
    level.map_or("silence".into(), |db| format!("{db:.1} dBFS"))
}

/// Keeps names from breaking the table.
fn cell(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.replace('|', "\\|")
}

fn line(out: &mut String, text: &str) {
    // Writing to a String cannot fail.
    let _ = writeln!(out, "{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_report_says_how_to_fill_it() {
        let text = Report::default().to_markdown();
        for flag in ["--click", "--mic-delay", "--cpu PID", "--loopback discord"] {
            assert!(text.contains(&format!("{NOT_YET} {flag}")), "{flag}");
        }
    }

    #[test]
    fn device_names_cannot_break_the_table() {
        let report = Report {
            devices: vec![
                DeviceRow {
                    name: "Line | 1\nBack".into(),
                    direction: "input",
                    is_default: true,
                    details: Ok(Details {
                        rate: 48_000,
                        channels: 2,
                        sample: "32-bit float".into(),
                        periods: Periods {
                            default: 480,
                            fundamental: 16,
                            min: 128,
                            max: 480,
                        },
                    }),
                },
                DeviceRow {
                    name: "Gone".into(),
                    direction: "output",
                    is_default: false,
                    details: Err("unplugged".into()),
                },
            ],
            ..Report::default()
        };
        let text = report.to_markdown();
        assert!(text.contains("| Line \\| 1 Back | input, default | 48000 Hz, 2 ch"));
        assert!(text.contains("| 480 (10.00 ms) | 128 (2.67 ms) | 16 (0.33 ms) |"));
        assert!(text.contains("| Gone | output | unplugged | | | | |"));
    }

    #[test]
    fn cpu_use_is_given_for_core_and_machine() {
        let cpu = CpuUse {
            pid: 7,
            seconds: 30.0,
            busy_seconds: 3.0,
            processors: 10,
        };
        assert!(cpu
            .summary()
            .starts_with("1.00% of the machine, 10.0% of one"));
    }

    #[test]
    fn only_discord_answers_the_discord_question() {
        let answer = |app: &str| {
            let report = Report {
                loopback: Some(LoopbackResult {
                    app: app.into(),
                    steps: vec![Step {
                        label: "as it was".into(),
                        volume: None,
                        process_db: Some(-30.0),
                        device_db: Some(-30.0),
                    }],
                }),
                ..Report::default()
            };
            report.answers()[4].1.clone()
        };
        assert_eq!(answer("Discord.exe"), "yes");
        assert!(answer("game.exe").starts_with(NOT_YET));
    }
}
