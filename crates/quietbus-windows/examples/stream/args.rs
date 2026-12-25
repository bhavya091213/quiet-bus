//! Reads the command line.

use quietbus_core::denoise::ComputeTarget;

pub const HELP: &str = "\
Runs one part of the Windows backend without the app, for docs/WINDOWS.md.
mic, app and cable pass the sound on unchanged, unless mic gets --noise.

cargo run --release -p quietbus-windows --example stream -- COMMAND [options]

  list                  prints devices, cables, apps and the mic permission
  mic                   RECORDS your mic and plays it into the virtual mic
  app NAME...           captures apps that play into the app cable and PLAYS them
  cable                 captures everything in the app cable and PLAYS it
  tone                  PLAYS a quiet 440 Hz tone on the output, to test it.
                        Records nothing. Prints whether it passed

  --input TEXT          mic: the input whose name contains TEXT
  --jack N              mic: which jack of the interface, from 1
  --noise cpu|gpu       mic: removes noise with RNNoise, on the CPU or on an
                        AMD GPU, and applies the default voice settings
  --cable TEXT          app, cable: the app cable whose name contains TEXT
  --output TEXT         app, cable, tone: play here, not on the default output
  --remove-after N      app: removes the first app after N seconds
  --silent              tone: does the same but plays only silence
  --seconds N           stops after N seconds, otherwise at Ctrl+C.
                        tone: 3 if not given, at most 30
  --times N             starts and stops N times; needs --seconds.
                        tone: at most 100, and counts handles and threads
  --help                this text";

/// How long the tone plays unless told otherwise.
pub const TONE_SECONDS: u64 = 3;
const MAX_TONE_SECONDS: u64 = 30;
const MAX_TONE_TIMES: u64 = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Command {
    #[default]
    Help,
    List,
    Mic,
    App,
    Cable,
    Tone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub command: Command,
    pub apps: Vec<String>,
    pub input: Option<String>,
    /// Zero-based.
    pub channel: u16,
    pub noise: Option<ComputeTarget>,
    pub cable: Option<String>,
    pub output: Option<String>,
    pub remove_after: Option<u64>,
    pub seconds: Option<u64>,
    pub times: u64,
    pub silent: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            command: Command::Help,
            apps: Vec::new(),
            input: None,
            channel: 0,
            noise: None,
            cable: None,
            output: None,
            remove_after: None,
            seconds: None,
            times: 1,
            silent: false,
        }
    }
}

/// Turns arguments, without the program name, into options.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mut options = Options {
        command: match args.next().as_deref() {
            None | Some("--help" | "-h") => return Ok(Options::default()),
            Some("list") => Command::List,
            Some("mic") => Command::Mic,
            Some("app") => Command::App,
            Some("cable") => Command::Cable,
            Some("tone") => Command::Tone,
            Some(other) => return Err(format!("unknown command {other:?}; try --help")),
        },
        ..Options::default()
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => return Ok(Options::default()),
            "--input" => options.input = Some(value()?),
            "--jack" => {
                let jack = u16::try_from(number(&arg, &value()?)?);
                options.channel = jack.map_err(|_| "--jack is too large")? - 1;
            }
            "--noise" if options.command == Command::Mic => {
                options.noise = Some(match value()?.as_str() {
                    "cpu" => ComputeTarget::Cpu,
                    "gpu" => ComputeTarget::Accelerator,
                    other => return Err(format!("--noise needs cpu or gpu, not {other:?}")),
                });
            }
            "--cable" => options.cable = Some(value()?),
            "--output" => options.output = Some(value()?),
            "--remove-after" => options.remove_after = Some(number(&arg, &value()?)?),
            "--seconds" => options.seconds = Some(number(&arg, &value()?)?),
            "--times" => options.times = number(&arg, &value()?)?,
            // The other commands would play sound in spite of it.
            "--silent" if options.command == Command::Tone => options.silent = true,
            name if options.command == Command::App && !name.starts_with("--") => {
                options.apps.push(name.into());
            }
            other => return Err(format!("unknown option {other:?}; try --help")),
        }
    }
    if options.command == Command::App && options.apps.is_empty() {
        return Err("app needs a name, as printed by the list command".into());
    }
    if options.command == Command::Tone {
        return limit_tone(options);
    }
    if options.times > 1 && options.seconds.is_none() {
        return Err("--times needs --seconds".into());
    }
    Ok(options)
}

/// The tone always ends by itself.
fn limit_tone(options: Options) -> Result<Options, String> {
    let seconds = options.seconds.unwrap_or(TONE_SECONDS);
    if seconds > MAX_TONE_SECONDS {
        return Err(format!("tone plays for at most {MAX_TONE_SECONDS} seconds"));
    }
    if options.times > MAX_TONE_TIMES {
        return Err(format!("tone starts at most {MAX_TONE_TIMES} times"));
    }
    Ok(Options {
        seconds: Some(seconds),
        ..options
    })
}

/// A whole number from 1.
fn number(flag: &str, text: &str) -> Result<u64, String> {
    match text.parse() {
        Ok(number) if number > 0 => Ok(number),
        _ => Err(format!("{flag} needs a number from 1, not {text:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> Result<Options, String> {
        parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn nothing_starts_without_a_command() {
        assert_eq!(run(""), Ok(Options::default()));
        assert_eq!(run("mic --help"), Ok(Options::default()));
    }

    #[test]
    fn reads_every_option() {
        let mic = Options {
            command: Command::Mic,
            input: Some("Scarlett".into()),
            channel: 1,
            noise: Some(ComputeTarget::Accelerator),
            seconds: Some(2),
            times: 50,
            ..Options::default()
        };
        let line = "mic --input Scarlett --jack 2 --noise gpu --seconds 2 --times 50";
        assert_eq!(run(line), Ok(mic));
        let app = Options {
            command: Command::App,
            apps: vec!["discord".into(), "chrome".into()],
            cable: Some("A".into()),
            output: Some("Speakers".into()),
            remove_after: Some(10),
            ..Options::default()
        };
        let line = "app discord chrome --cable A --output Speakers --remove-after 10";
        assert_eq!(run(line), Ok(app));
    }

    #[test]
    fn a_tone_always_ends() {
        let tone = Options {
            command: Command::Tone,
            seconds: Some(3),
            ..Options::default()
        };
        assert_eq!(run("tone"), Ok(tone.clone()));
        let longest = Options {
            output: Some("Scarlett".into()),
            seconds: Some(30),
            times: 100,
            silent: true,
            ..tone.clone()
        };
        let line = "tone --output Scarlett --seconds 30 --times 100 --silent";
        assert_eq!(run(line), Ok(longest));
        assert_eq!(run("tone --times 5"), Ok(Options { times: 5, ..tone }));
    }

    #[test]
    fn refuses_what_it_cannot_do() {
        for bad in [
            "play",
            "app",
            "mic extra",
            "mic --jack 0",
            "mic --jack 70000",
            "mic --input",
            "mic --seconds soon",
            "mic --times 5",
            "mic --silent",
            "mic --noise",
            "mic --noise rocm",
            "tone --noise cpu",
            "tone 440",
            "tone --level 0",
            "tone --seconds 0",
            "tone --seconds 31",
            "tone --times 0",
            "tone --times 101",
        ] {
            assert!(run(bad).is_err(), "{bad}");
        }
    }
}
