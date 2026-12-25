//! Turns measurements into text.

use std::fmt::Write;

use crate::sounds::SHORTEST_PAUSE;
use crate::Evaluation;

/// Printed with every result.
pub const LISTEN: &str = "\
These scores come from synthetic or short test sounds. They do not replace
listening: play the before and after files before you prefer one choice.
Neural models learned from real speech and may remove the generated voice as if
it were noise. Judge them with a recording of a person: --voice FILE.";

const HELP: &str = "\
Cut: noise removed while nobody speaks, in dB relative to the voice. Higher is better.
Pops: highest level left of the loud pops, in dBFS. Lower is better. They sit in
  the pauses of the voice.
Voice: change of the voice's level, where it changed most. Distort: how unevenly
  the voice changed (RMS dB, worst scene). 0 is untouched.
Delay: found in the audio / promised by the code, from the worst scene. '!' marks
  a gap over 1 ms, '?' a delay that could not be found. It may be over 0.3 s, or
  the output has too little to do with the input. Scores marked '?' assume the
  promised delay and may be wrong.
*: the denoiser did not do its job. The reason is below the table.
CPU: share of one core for the whole process, including any model thread. It
  shifts with clock speed and load; compare M instr/s (million instructions
  retired per second of audio) instead. Both include copying and checking the
  audio, as the 'none' row shows, but not the tool's waiting between blocks,
  which is measured on its own and taken off.
Failed: blocks where the raw mic was used. They pull the scores towards 0, so run
  again if there are many. This is not a stress test: blocks never arrive early.";

/// A gap between measured and promised delay that someone should look at.
const DELAY_GAP_MS: f64 = 1.0;

const NO_DELAY: &str = "  \
  ! No delay was found, so the scores assume the promised one and may be wrong.
";

/// One choice in the table: its name and its result on each scene, or why it
/// could not run.
pub type Row = (String, Result<Vec<Evaluation>, String>);

/// One table with a row for every choice.
#[must_use]
pub fn compare_table(rows: &[Row]) -> String {
    let scenes: Vec<&Evaluation> = rows
        .iter()
        .find_map(|(_, result)| result.as_ref().ok())
        .map(|found| found.iter().collect())
        .unwrap_or_default();
    let mut header = vec!["Choice".to_string()];
    header.extend(scenes.iter().map(|e| match e.scene.as_str() {
        "pops" => "Pops dBFS".into(),
        name => format!("{name} cut"),
    }));
    header.extend(
        [
            "Voice",
            "Distort",
            "Delay ms",
            "CPU %",
            "M instr/s",
            "Failed",
        ]
        .map(String::from),
    );
    let mut lines = vec![header];
    let mut problems = String::new();
    if scenes.iter().any(|e| e.peak_db.is_none()) {
        let _ = writeln!(problems, "{}", no_pops());
    }
    for (name, result) in rows {
        match result {
            Ok(found) => {
                lines.push(cells(name, found));
                for (e, note) in found.iter().filter_map(|e| Some((e, e.note.as_ref()?))) {
                    let _ = writeln!(problems, "* {name} on {}: {note}", e.scene);
                }
            }
            Err(reason) => {
                let _ = writeln!(problems, "{name}: not measured, {reason}");
            }
        }
    }
    let mut text = align(&lines);
    let pops = scenes.iter().find(|e| e.scene == "pops");
    if let Some((before, _)) = pops.and_then(|e| e.peak_db) {
        let _ = writeln!(text, "Pops went in at {before:.1} dBFS.");
    }
    format!("{text}{problems}\n{HELP}\n\n{LISTEN}\n")
}

fn cells(name: &str, found: &[Evaluation]) -> Vec<String> {
    let mut row = vec![name.to_string()];
    row.extend(found.iter().map(|e| match e.scene.as_str() {
        "pops" => marked(e.peak_db.map(|(_, after)| after), e),
        _ => marked(e.scores.cut_in_pauses_db, e),
    }));
    let largest = |value: fn(&Evaluation) -> Option<f64>| {
        found
            .iter()
            .filter_map(|e| Some((value(e)?, e)))
            .max_by(|(a, _), (b, _)| a.abs().total_cmp(&b.abs()))
            .map_or("n/a".into(), |(v, e)| marked(Some(v), e))
    };
    row.push(largest(|e| e.scores.voice_change_db));
    row.push(largest(|e| e.scores.distortion_db));
    let furthest = found.iter().max_by(|a, b| gap(a).total_cmp(&gap(b)));
    row.push(furthest.map_or_else(String::new, delay));
    let mean = |value: fn(&Evaluation) -> Option<f64>| {
        let all: Option<Vec<f64>> = found.iter().map(value).collect();
        all.map(|v| v.iter().sum::<f64>() / v.len().max(1) as f64)
    };
    row.push(mean(cpu_share).map_or("n/a".into(), |v| format!("{v:.2}")));
    row.push(number(mean(instruction_rate)));
    row.push(found.iter().map(|e| e.failures).sum::<u32>().to_string());
    row
}

/// Every measurement of one run.
#[must_use]
pub fn scene_report(e: &Evaluation) -> String {
    let s = &e.scores;
    let mut lines = vec![
        (
            "noise cut in pauses",
            format!("{} dB", number(s.cut_in_pauses_db)),
        ),
        (
            "noise cut under the voice",
            format!("{} dB", number(s.cut_under_voice_db)),
        ),
        (
            "voice level change",
            format!("{} dB", number(s.voice_change_db)),
        ),
        (
            "voice distortion",
            format!("{} dB", number(s.distortion_db)),
        ),
        ("delay, found / promised", format!("{} ms", delay(e))),
        (
            if e.scene == "pops" {
                "highest pop"
            } else {
                "highest peak"
            },
            e.peak_db.map_or("n/a".into(), |(before, after)| {
                format!("{before:.1} -> {after:.1} dBFS")
            }),
        ),
    ];
    let share = cpu_share(e).map_or("n/a".into(), |v| format!("{v:.2}%"));
    let instructions = number(instruction_rate(e));
    lines.push((
        "CPU",
        format!("{share} of one core, {instructions} M instructions per second of audio"),
    ));
    lines.push(("blocks that used the raw mic", e.failures.to_string()));
    let mut text = format!("{} on {}\n", e.subject, e.scene);
    for (label, value) in lines {
        let _ = writeln!(text, "  {label:<30}{value}");
    }
    if e.measured_delay.is_none() {
        text.push_str(NO_DELAY);
    }
    if e.peak_db.is_none() {
        let _ = writeln!(text, "  ! {}", no_pops());
    }
    if let Some(note) = &e.note {
        let _ = writeln!(text, "  ! These scores show no real noise removal: {note}");
    }
    text
}

fn number(value: Option<f64>) -> String {
    // Adding zero turns -0.0 into 0.0.
    value.map_or("n/a".into(), |v| {
        format!("{:.1}", (v * 10.0).round() / 10.0 + 0.0)
    })
}

/// A score with a mark for every reason to doubt it.
fn marked(value: Option<f64>, e: &Evaluation) -> String {
    let doubt = if e.measured_delay.is_none() { "?" } else { "" };
    let note = if e.note.is_some() { "*" } else { "" };
    match value {
        Some(_) => format!("{}{doubt}{note}", number(value)),
        None => number(value),
    }
}

fn no_pops() -> String {
    format!("The voice never pauses for {SHORTEST_PAUSE} s, so there was no room for pops.")
}

fn milliseconds(frames: usize, rate: u32) -> f64 {
    frames as f64 * 1_000.0 / f64::from(rate)
}

/// Between the promised and the real delay. Not knowing is the worst case.
fn gap(e: &Evaluation) -> f64 {
    e.measured_delay.map_or(f64::INFINITY, |d| {
        milliseconds(d.abs_diff(e.reported_delay), e.rate)
    })
}

fn delay(e: &Evaluation) -> String {
    let found = e
        .measured_delay
        .map_or("?".into(), |d| format!("{:.1}", milliseconds(d, e.rate)));
    let warning = if gap(e) > DELAY_GAP_MS { " !" } else { "" };
    let promised = milliseconds(e.reported_delay, e.rate);
    format!("{found} / {promised:.1}{warning}")
}

fn cpu_share(e: &Evaluation) -> Option<f64> {
    e.cost.cpu_seconds.map(|s| s / e.seconds * 100.0)
}

fn instruction_rate(e: &Evaluation) -> Option<f64> {
    e.cost
        .instructions
        .map(|count| count as f64 / e.seconds / 1.0e6)
}

/// First column to the left, the others to the right.
fn align(lines: &[Vec<String>]) -> String {
    let columns = lines.first().map_or(0, Vec::len);
    let widths: Vec<usize> = (0..columns)
        .map(|c| lines.iter().map(|l| l[c].len()).max().unwrap_or(0))
        .collect();
    let mut text = String::new();
    for line in lines {
        let _ = write!(text, "{:<width$}", line[0], width = widths[0]);
        for (cell, width) in line.iter().zip(&widths).skip(1) {
            let _ = write!(text, "  {cell:>width$}");
        }
        text.push('\n');
    }
    text
}
