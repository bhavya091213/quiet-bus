//! Command-line options.

use std::path::PathBuf;
use std::str::FromStr;

use quietbus_eval::{EvalError, NoiseKind, SceneOptions};

pub(crate) const HELP: &str = "\
Measures noise removal on test sounds and writes before and after WAV files.

  quietbus-eval compare [options]   one table for all choices
  quietbus-eval run [options]       every figure for one choice
  quietbus-eval list                names of the choices

Options
  --choice NAME    what 'run' measures (default: none)
  --strip          'run' adds the full strip after the noise removal
  --scene NAMES    fan, ac, keyboard, echo, pops, separated by commas (default: all)
  --decay SECONDS  how long the room echo takes to fall by 60 dB (default: 0.6)
  --seconds N      length of the speech (default: 12)
  --block FRAMES   block size (default: 128)
  --voice FILE     use this clean recording as the voice; pops go in its pauses
  --noise FILE     use this recording as the only noise
  --noisy FILE     use a finished noisy recording of 8 seconds or more; the room
                   profile learns from the first 5, which are not scored, and the
                   voice's distortion cannot be measured
  --out DIR        where WAV files go (default: eval-audio)

Neural models run at the speed of a sound card or slower, so a table with all of
them takes minutes. Shorten it with --scene.";

const MAX_BLOCK: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Command {
    Help,
    List,
    Run,
    Compare,
}

#[derive(Debug)]
pub(crate) struct Args {
    pub(crate) command: Command,
    pub(crate) choice: String,
    pub(crate) strip: bool,
    pub(crate) noises: Vec<NoiseKind>,
    pub(crate) scene: SceneOptions,
    pub(crate) block: usize,
    pub(crate) voice: Option<PathBuf>,
    pub(crate) noise: Option<PathBuf>,
    pub(crate) noisy: Option<PathBuf>,
    pub(crate) out: PathBuf,
}

impl Args {
    pub(crate) fn parse(mut words: impl Iterator<Item = String>) -> Result<Self, EvalError> {
        let command = match words.next().as_deref() {
            None | Some("help" | "--help" | "-h") => Command::Help,
            Some("list") => Command::List,
            Some("run") => Command::Run,
            Some("compare") => Command::Compare,
            Some(other) => return Err(wrong(format!("unknown command {other}"))),
        };
        let mut args = Self {
            command,
            choice: "none".into(),
            strip: false,
            noises: NoiseKind::ALL.to_vec(),
            scene: SceneOptions::default(),
            block: 128,
            voice: None,
            noise: None,
            noisy: None,
            out: "eval-audio".into(),
        };
        while let Some(option) = words.next() {
            let mut value = || {
                words
                    .next()
                    .ok_or_else(|| wrong(format!("{option} needs a value")))
            };
            match option.as_str() {
                "--help" | "-h" => args.command = Command::Help,
                "--strip" => args.strip = true,
                "--choice" => args.choice = value()?,
                "--scene" => args.noises = noises(&value()?)?,
                "--decay" => args.scene.echo_decay = number(&option, &value()?)?,
                "--seconds" => args.scene.seconds = number(&option, &value()?)?,
                "--block" => args.block = number(&option, &value()?)?,
                "--voice" => args.voice = Some(value()?.into()),
                "--noise" => args.noise = Some(value()?.into()),
                "--noisy" => args.noisy = Some(value()?.into()),
                "--out" => args.out = value()?.into(),
                _ => return Err(wrong(format!("unknown option {option}"))),
            }
        }
        if !(1..=MAX_BLOCK).contains(&args.block) {
            return Err(wrong(format!("--block must be 1 to {MAX_BLOCK}")));
        }
        if args.noisy.is_some() && (args.voice.is_some() || args.noise.is_some()) {
            return Err(wrong("--noisy cannot be combined with --voice or --noise"));
        }
        Ok(args)
    }
}

fn noises(names: &str) -> Result<Vec<NoiseKind>, EvalError> {
    names
        .split(',')
        .map(|name| {
            NoiseKind::ALL
                .into_iter()
                .find(|kind| kind.name() == name)
                .ok_or_else(|| wrong(format!("unknown scene {name}")))
        })
        .collect()
}

fn number<T: FromStr>(option: &str, text: &str) -> Result<T, EvalError> {
    text.parse()
        .map_err(|_| wrong(format!("{option} cannot be {text}")))
}

fn wrong(reason: impl Into<String>) -> EvalError {
    EvalError::Input(reason.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Args, EvalError> {
        Args::parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn reads_options() {
        let args = parse("run --choice room --strip --scene echo,fan --decay 1.2").unwrap();
        assert_eq!(args.command, Command::Run);
        assert_eq!(args.choice, "room");
        assert!(args.strip);
        assert_eq!(args.noises, [NoiseKind::Echo, NoiseKind::Fan]);
        assert_eq!(args.scene.echo_decay, 1.2);
    }

    #[test]
    fn explains_mistakes() {
        for (line, hint) in [
            ("dance", "dance"),
            ("run --scene moon", "moon"),
            ("run --seconds", "--seconds needs a value"),
            ("run --block 0", "--block"),
            ("run --noisy a.wav --voice b.wav", "--noisy"),
        ] {
            let error = parse(line).unwrap_err().to_string();
            assert!(error.contains(hint), "{line}: {error}");
        }
    }
}
