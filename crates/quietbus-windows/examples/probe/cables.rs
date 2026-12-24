//! Recognises virtual cables by name.

/// What pairing needs to know about an endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub name: String,
    /// The adapter both ends of a cable share.
    pub adapter: String,
    pub plays: bool,
}

/// Indexes of the playback and recording ends of each cable whose adapter name
/// contains `wanted`, or of every VB-Audio cable when nothing is wanted.
pub fn pairs(ends: &[End], wanted: Option<&str>) -> Vec<(usize, usize)> {
    let mut seen: Vec<&str> = Vec::new();
    let mut found = Vec::new();
    for end in ends {
        let adapter = end.adapter.as_str();
        let fits = match wanted {
            Some(text) => contains(adapter, text),
            None => contains(adapter, "vb-audio"),
        };
        if !fits || seen.contains(&adapter) {
            continue;
        }
        seen.push(adapter);
        let side = |plays: bool| {
            let mut matching = ends
                .iter()
                .enumerate()
                .filter(|(_, e)| e.plays == plays && e.adapter == adapter);
            // Newer VB-CABLE versions add a 16-channel playback end.
            matching
                .clone()
                .find(|(_, e)| !contains(&e.name, "16ch"))
                .or_else(|| matching.next())
                .map(|(index, _)| index)
        };
        if let (Some(playback), Some(recording)) = (side(true), side(false)) {
            found.push((playback, recording));
        }
    }
    found
}

pub fn contains(text: &str, part: &str) -> bool {
    text.to_lowercase().contains(&part.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(name: &str, adapter: &str, plays: bool) -> End {
        End {
            name: name.into(),
            adapter: adapter.into(),
            plays,
        }
    }

    fn pc() -> Vec<End> {
        vec![
            end("Speakers (USB Audio)", "USB Audio", true),
            end("CABLE In 16ch", "VB-Audio Virtual Cable", true),
            end("CABLE Input", "VB-Audio Virtual Cable", true),
            end("Mic (USB Audio)", "USB Audio", false),
            end("CABLE Output", "VB-Audio Virtual Cable", false),
            end("CABLE-A Input", "VB-Audio Cable A", true),
            end("CABLE-A Output", "VB-Audio Cable A", false),
        ]
    }

    #[test]
    fn pairs_both_ends_of_each_cable() {
        assert_eq!(pairs(&pc(), None), [(2, 4), (5, 6)]);
        assert_eq!(pairs(&pc(), Some("cable a")), [(5, 6)]);
    }

    #[test]
    fn half_a_cable_is_not_a_cable() {
        assert!(pairs(&pc()[..3], None).is_empty());
    }
}
