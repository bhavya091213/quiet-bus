//! Command-line arguments.

pub const USAGE: &str = "\
usage: quietbus                                    list devices and apps
       quietbus mic [--input ID] [--channel N]     run the mic until Ctrl-C
       quietbus app NAME                           limit loud pops from one app

  NAME          app name or id from the list; the app must be running
  --input ID    device id from the list (default: the system's input)
  --channel N   jack to use, counting from 1 (default: 1)";

/// What the user asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Report,
    Mic(MicChoice),
    /// Name or id of the app to limit.
    App(String),
    Help,
}

/// Which microphone to run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MicChoice {
    /// Device id. `None` means the system's default input.
    pub input: Option<String>,
    /// Counts from zero, unlike the argument.
    pub channel: u16,
}

pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    match args.next().as_deref() {
        None => Ok(Command::Report),
        Some("help" | "--help" | "-h") => Ok(Command::Help),
        Some("mic") => parse_mic(args).map(Command::Mic),
        Some("app") => match (args.next(), args.next()) {
            (Some(app), None) => Ok(Command::App(app)),
            (None, _) => Err("app needs a name or id".into()),
            (_, Some(extra)) => Err(format!(
                "unexpected '{extra}'; put a name with spaces in quotes"
            )),
        },
        Some(other) => Err(format!("unknown command '{other}'")),
    }
}

fn parse_mic(mut args: impl Iterator<Item = String>) -> Result<MicChoice, String> {
    let mut choice = MicChoice::default();
    while let Some(name) = args.next() {
        let mut value = || args.next().ok_or(format!("{name} needs a value"));
        match name.as_str() {
            "--input" => choice.input = Some(value()?),
            "--channel" => {
                let text = value()?;
                choice.channel = text
                    .parse::<u16>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .ok_or(format!("'{text}' is not a channel; the first one is 1"))?;
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Command, String> {
        parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn reads_the_mic_choice() {
        assert_eq!(parsed(""), Ok(Command::Report));
        assert_eq!(parsed("mic"), Ok(Command::Mic(MicChoice::default())));
        assert_eq!(
            parsed("mic --channel 2 --input usb"),
            Ok(Command::Mic(MicChoice {
                input: Some("usb".into()),
                channel: 1,
            }))
        );
    }

    #[test]
    fn reads_one_app() {
        assert_eq!(parsed("app Music"), Ok(Command::App("Music".into())));
        assert!(parsed("app").is_err());
        assert!(parsed("app Some Name").is_err());
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        for line in ["mix", "mic --channel 0", "mic --channel", "mic --loud 1"] {
            assert!(parsed(line).is_err(), "{line}");
        }
    }
}
