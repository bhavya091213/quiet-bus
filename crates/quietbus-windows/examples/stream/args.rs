//! Reads the command line and picks devices by name.

pub const HELP: &str = "\
Runs one part of the Windows backend without the app, for docs/WINDOWS.md.
The sound is passed on unchanged.

cargo run --release -p quietbus-windows --example stream -- COMMAND [options]

  list                  prints devices, cables, apps and the mic permission
  mic                   RECORDS your mic and plays it into the virtual mic
  app NAME...           captures apps that play into the app cable and PLAYS them
  cable                 captures everything in the app cable and PLAYS it

  --input TEXT          mic: the input whose name contains TEXT
  --jack N              mic: which jack of the interface, from 1
  --cable TEXT          app, cable: the app cable whose name contains TEXT
  --output TEXT         app, cable: play here, not on the default output
  --remove-after N      app: removes the first app after N seconds
  --seconds N           stops after N seconds, otherwise at Ctrl+C
  --times N             starts and stops N times; needs --seconds
  --help                this text";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Command {
    #[default]
    Help,
    List,
    Mic,
    App,
    Cable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub command: Command,
    pub apps: Vec<String>,
    pub input: Option<String>,
    /// Zero-based.
    pub channel: u16,
    pub cable: Option<String>,
    pub output: Option<String>,
    pub remove_after: Option<u64>,
    pub seconds: Option<u64>,
    pub times: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            command: Command::Help,
            apps: Vec::new(),
            input: None,
            channel: 0,
            cable: None,
            output: None,
            remove_after: None,
            seconds: None,
            times: 1,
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
            "--cable" => options.cable = Some(value()?),
            "--output" => options.output = Some(value()?),
            "--remove-after" => options.remove_after = Some(number(&arg, &value()?)?),
            "--seconds" => options.seconds = Some(number(&arg, &value()?)?),
            "--times" => options.times = number(&arg, &value()?)?,
            name if options.command == Command::App && !name.starts_with("--") => {
                options.apps.push(name.into());
            }
            other => return Err(format!("unknown option {other:?}; try --help")),
        }
    }
    if options.command == Command::App && options.apps.is_empty() {
        return Err("app needs a name, as printed by the list command".into());
    }
    if options.times > 1 && options.seconds.is_none() {
        return Err("--times needs --seconds".into());
    }
    Ok(options)
}

/// A whole number from 1.
fn number(flag: &str, text: &str) -> Result<u64, String> {
    match text.parse() {
        Ok(number) if number > 0 => Ok(number),
        _ => Err(format!("{flag} needs a number from 1, not {text:?}")),
    }
}

/// Finds the only entry whose name contains `text`, in any case.
pub fn pick<T>(
    what: &str,
    entries: Vec<T>,
    text: &str,
    name: impl Fn(&T) -> &str,
) -> Result<T, String> {
    let wanted = text.to_lowercase();
    let mut found: Vec<T> = entries
        .into_iter()
        .filter(|entry| name(entry).to_lowercase().contains(&wanted))
        .collect();
    match (found.pop(), found.is_empty()) {
        (Some(only), true) => Ok(only),
        (None, _) => Err(format!("no {what} matches {text:?}; try the list command")),
        (Some(_), false) => Err(format!("more than one {what} matches {text:?}")),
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
            seconds: Some(2),
            times: 50,
            ..Options::default()
        };
        let line = "mic --input Scarlett --jack 2 --seconds 2 --times 50";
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
        ] {
            assert!(run(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_name_must_match_exactly_one() {
        let names = || vec!["Discord", "Google Chrome", "Chromium"];
        let find = |text| pick("app", names(), text, |name| name);
        assert_eq!(find("DISC"), Ok("Discord"));
        assert!(find("chrom").is_err());
        assert!(find("steam").is_err());
    }
}
