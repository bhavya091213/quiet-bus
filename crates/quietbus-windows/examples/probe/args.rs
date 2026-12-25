//! Reads the command line.

pub const HELP: &str = "\
Measures the Windows audio facts that docs/WINDOWS.md asks for and prints a
Markdown block to paste there. Progress goes to stderr, the block to stdout.

cargo run --release -p quietbus-windows --example probe -- [options]

With no options it only reads: Windows build, devices, cables, driver signer.

  --click               PLAYS quiet clicks into the cable and RECORDS them back
  --mic-delay           RECORDS your mic and the cable for 12 s while you clap;
                        start Quietbus first
  --loopback PID|NAME   RECORDS one app, and everything on its output device
  --loopback-tone       PLAYS a quiet tone on the default output and RECORDS it
                        as if this probe were the app
  --change-volume       with either loopback option: LOWERS and MUTES that app
                        for a few seconds, then restores its volume
  --cpu PID             reads the CPU use of one process for 30 s
  --cable TEXT          use the cable whose adapter name contains TEXT
  --mic TEXT            use the only mic whose name contains TEXT
  --help                this text

No recording is saved. Press Ctrl+C to stop; volumes are still restored.";

/// Which app the process loopback test listens to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A process id or part of an executable name.
    App(String),
    /// This probe itself, playing a steady tone.
    Tone,
}

/// Everything the user asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub help: bool,
    pub click: bool,
    pub mic_delay: bool,
    pub loopback: Option<Target>,
    pub change_volume: bool,
    pub cpu: Option<u32>,
    pub cable: Option<String>,
    pub mic: Option<String>,
}

/// Turns arguments, without the program name, into options.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mut options = Options::default();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--help" | "-h" => options.help = true,
            "--click" => options.click = true,
            "--mic-delay" => options.mic_delay = true,
            "--change-volume" => options.change_volume = true,
            "--loopback" => {
                let app = Target::App(value(&mut args, &flag)?);
                set_target(&mut options, app)?;
            }
            "--loopback-tone" => set_target(&mut options, Target::Tone)?,
            "--cpu" => {
                let text = value(&mut args, &flag)?;
                let pid = text
                    .parse()
                    .map_err(|_| format!("--cpu needs a process id, not {text:?}"))?;
                options.cpu = Some(pid);
            }
            "--cable" => options.cable = Some(value(&mut args, &flag)?),
            "--mic" => options.mic = Some(value(&mut args, &flag)?),
            other => return Err(format!("unknown option {other:?}; try --help")),
        }
    }
    if options.change_volume && options.loopback.is_none() {
        return Err("--change-volume needs --loopback or --loopback-tone".into());
    }
    Ok(options)
}

fn value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .filter(|text| !text.trim().is_empty() && !text.starts_with("--"))
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn set_target(options: &mut Options, target: Target) -> Result<(), String> {
    if options.loopback.replace(target).is_some() {
        return Err("choose one loopback target".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(ToString::to_string))
    }

    #[test]
    fn no_arguments_touch_nothing() {
        assert_eq!(run(&[]), Ok(Options::default()));
    }

    #[test]
    fn reads_every_option() {
        let all =
            "--click --mic-delay --loopback discord --change-volume --cpu 42 --cable A --mic B";
        let expected = Options {
            help: false,
            click: true,
            mic_delay: true,
            loopback: Some(Target::App("discord".into())),
            change_volume: true,
            cpu: Some(42),
            cable: Some("A".into()),
            mic: Some("B".into()),
        };
        assert_eq!(run(&all.split(' ').collect::<Vec<_>>()), Ok(expected));
    }

    #[test]
    fn refuses_what_it_cannot_do() {
        for bad in [
            &["--volume"][..],
            &["--loopback"],
            &["--loopback", "--click"],
            &["--loopback", "a", "--loopback-tone"],
            &["--cpu", "discord"],
            &["--change-volume"],
        ] {
            assert!(run(bad).is_err(), "{bad:?}");
        }
    }
}
