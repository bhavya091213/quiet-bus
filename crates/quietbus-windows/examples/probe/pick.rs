//! Picks a device or app by name. The `stream` example uses it as well.

/// Finds the only entry whose name contains `text`, in any case. A name that is
/// exactly `text` wins, so "Discord" works next to "Discord PTB".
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
    let is_exact = |entry: &T| name(entry).to_lowercase() == wanted;
    if found.iter().any(is_exact) {
        found.retain(is_exact);
    }
    match (found.pop(), found.is_empty()) {
        (Some(only), true) => Ok(only),
        (None, _) => Err(format!(
            "no {what} matches {text:?}; --help says how to list them"
        )),
        (Some(_), false) => Err(format!("more than one {what} matches {text:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(names: &[&'static str], text: &str) -> Result<&'static str, String> {
        pick("app", names.to_vec(), text, |name| name)
    }

    #[test]
    fn a_name_must_match_exactly_one() {
        let names = ["Discord", "Google Chrome", "Chromium"];
        assert_eq!(find(&names, "DISC"), Ok("Discord"));
        assert!(find(&names, "chrom").is_err());
        assert!(find(&names, "steam").is_err());
    }

    #[test]
    fn an_exact_name_wins() {
        let names = ["Discord PTB", "Discord", "Discord Canary"];
        assert_eq!(find(&names, "discord"), Ok("Discord"));
        assert!(find(&names, "disc").is_err());
        assert!(find(&["Mic", "mic", "Mic 2"], "mic").is_err());
    }
}
