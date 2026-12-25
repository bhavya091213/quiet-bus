//! Recognises VB-Audio cables and decides which one is the virtual mic.
//!
//! No OS calls here, so the rules are tested on every system.

use quietbus_core::platform::{
    Device, DeviceId, Direction, OutputTarget, PlatformError, VirtualCable,
};

/// A device plus the facts that decide whether it belongs to a cable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub(crate) device: Device,
    /// Name of the adapter behind the endpoint. Unlike the endpoint's own name,
    /// the Sound settings page does not let the user edit it.
    pub(crate) adapter: String,
}

/// The adapter part of an endpoint name such as "CABLE Input (VB-Audio Virtual
/// Cable)", for devices that do not report it separately.
pub(crate) fn adapter_from_name(name: &str) -> &str {
    name.strip_suffix(')')
        .and_then(|rest| rest.split_once('('))
        .map_or("", |(_, adapter)| adapter)
}

/// Whether a device exists only in software. `enumerator` is the bus that
/// reported it: "ROOT" means a driver with no hardware behind it.
pub(crate) fn is_virtual(enumerator: &str, adapter: &str) -> bool {
    enumerator.eq_ignore_ascii_case("ROOT") || normalized(adapter).starts_with("vb-audio")
}

/// Pairs both ends of every VB-Audio cable, best mic candidate first.
///
/// The order never depends on what else is installed, so adding a cable for apps
/// does not move the mic away from the plain VB-CABLE.
pub(crate) fn pair(endpoints: &[Endpoint]) -> Vec<VirtualCable> {
    let mut adapters: Vec<(u8, &str)> = endpoints
        .iter()
        .filter_map(|end| Some((cable_rank(&end.adapter)?, end.adapter.as_str())))
        .collect();
    adapters.sort_unstable();
    adapters.dedup();

    adapters
        .into_iter()
        .filter_map(|(_, adapter)| {
            let ends = |direction| {
                endpoints
                    .iter()
                    .filter(move |end| end.adapter == adapter)
                    .map(|end| &end.device)
                    .filter(move |device| device.direction == direction)
            };
            Some(VirtualCable {
                playback: ends(Direction::Output)
                    .min_by_key(|d| end_order(d))?
                    .clone(),
                recording: ends(Direction::Input).min_by_key(|d| end_order(d))?.clone(),
            })
        })
        .collect()
}

/// The cable reserved for the mic. A single cable always goes to the mic.
pub(crate) fn mic_cable(endpoints: &[Endpoint]) -> Option<VirtualCable> {
    pair(endpoints).into_iter().next()
}

/// Every other cable.
pub(crate) fn app_cables(endpoints: &[Endpoint]) -> Vec<VirtualCable> {
    pair(endpoints).into_iter().skip(1).collect()
}

/// Finds the cable that brings app audio in, by either end. `cables` comes from
/// [`pair`], so the first one is the mic's and is refused.
pub(crate) fn app_source<'a>(
    cables: &'a [VirtualCable],
    source: &DeviceId,
) -> Result<&'a VirtualCable, PlatformError> {
    let missing = || PlatformError::DeviceNotFound(source.clone());
    let (mic, apps) = cables.split_first().ok_or_else(missing)?;
    mic.reject_as_source(source)?;
    apps.iter()
        .find(|cable| has_end(cable, source))
        .ok_or_else(missing)
}

/// Refuses a mic route that would record its own output. The route may name
/// another cable than the one reserved for the mic, so both are checked.
pub(crate) fn reject_mic_feedback(
    endpoints: &[Endpoint],
    input: &DeviceId,
    virtual_mic: &DeviceId,
) -> Result<(), PlatformError> {
    let Some(recorded) = cable_adapter(endpoints, input) else {
        return Ok(());
    };
    let reserved = mic_cable(endpoints).map(|cable| cable.playback.id);
    let is_feedback = reserved
        .iter()
        .chain([virtual_mic])
        .any(|played| cable_adapter(endpoints, played) == Some(recorded));
    if is_feedback {
        return Err(PlatformError::Unsupported(
            "the virtual mic cannot also be a source".into(),
        ));
    }
    Ok(())
}

/// Where the mix plays, and the cable that it plays into, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Output {
    pub(crate) id: DeviceId,
    /// Name of the cable's adapter, which all of its ends share.
    pub(crate) cable: Option<String>,
}

impl Output {
    /// Refuses to feed the mix from the cable that it plays into. `source` is
    /// that cable's adapter, from [`cable_adapter`].
    pub(crate) fn reject_source(&self, source: Option<&str>) -> Result<(), PlatformError> {
        if self.cable.is_some() && self.cable.as_deref() == source {
            return Err(PlatformError::Unsupported(
                "the output is the cable that this app plays into".into(),
            ));
        }
        Ok(())
    }
}

/// Finds the device that `target` means right now.
pub(crate) fn output(
    endpoints: &[Endpoint],
    target: &OutputTarget,
) -> Result<Output, PlatformError> {
    let mut outputs = endpoints
        .iter()
        .map(|end| &end.device)
        .filter(|device| device.direction == Direction::Output);
    let device = match target {
        OutputTarget::Device { id, .. } => outputs
            .find(|device| device.id == *id)
            .ok_or_else(|| PlatformError::DeviceNotFound(id.clone()))?,
        OutputTarget::SystemDefault => outputs
            .find(|device| device.is_default)
            .ok_or_else(|| PlatformError::Os("Windows has no default output".into()))?,
    };
    Ok(Output {
        id: device.id.clone(),
        cable: cable_adapter(endpoints, &device.id).map(str::to_owned),
    })
}

/// The adapter of the cable that a device belongs to. Unlike [`pair`], it knows
/// every end, because sound played into any of them comes out of the cable.
pub(crate) fn cable_adapter<'a>(endpoints: &'a [Endpoint], id: &DeviceId) -> Option<&'a str> {
    endpoints
        .iter()
        .find(|end| end.device.id == *id)
        .map(|end| end.adapter.as_str())
        .filter(|adapter| cable_rank(adapter).is_some())
}

fn has_end(cable: &VirtualCable, id: &DeviceId) -> bool {
    cable.playback.id == *id || cable.recording.id == *id
}

/// Newer VB-CABLE versions add a second, 16-channel playback end. The ordinary
/// stereo one is the right partner.
fn end_order(device: &Device) -> (bool, u16, &str) {
    let is_16_channel = device.name.to_lowercase().contains("16ch");
    (is_16_channel, device.channels, &device.id.0)
}

/// Lower is a better mic. `None` when the adapter is not a cable, such as
/// VoiceMeeter, whose ends are not joined to each other.
fn cable_rank(adapter: &str) -> Option<u8> {
    let name = normalized(adapter);
    if !name.starts_with("vb-audio") || !name.contains("cable") {
        return None;
    }
    Some(match name.as_str() {
        "vb-audio virtual cable" => 0,
        "vb-audio cable a" => 1,
        "vb-audio cable b" => 2,
        "vb-audio cable c" => 3,
        "vb-audio cable d" => 4,
        _ => 5,
    })
}

/// Lower case, without the "2- " Windows puts before a reinstalled adapter.
fn normalized(adapter: &str) -> String {
    let adapter = adapter.trim();
    let bare = match adapter.split_once("- ") {
        Some((number, rest))
            if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) =>
        {
            rest
        }
        _ => adapter,
    };
    bare.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(name: &str, adapter: &str, direction: Direction, channels: u16) -> Endpoint {
        Endpoint {
            device: Device {
                id: DeviceId(format!("{direction:?}/{name}/{adapter}")),
                name: format!("{name} ({adapter})"),
                direction,
                channels,
                is_virtual: true,
                is_default: false,
            },
            adapter: adapter.into(),
        }
    }

    fn cable(name: &str, adapter: &str) -> [Endpoint; 2] {
        [
            end(&format!("{name} Output"), adapter, Direction::Input, 2),
            end(&format!("{name} Input"), adapter, Direction::Output, 2),
        ]
    }

    #[test]
    fn one_cable_goes_to_the_mic() {
        let ends = cable("CABLE", "VB-Audio Virtual Cable");
        let mic = mic_cable(&ends).unwrap();
        assert_eq!(mic.playback, ends[1].device);
        assert_eq!(mic.recording, ends[0].device);
        assert!(app_cables(&ends).is_empty());
    }

    #[test]
    fn extra_cables_are_left_for_apps_in_any_listing_order() {
        let mut ends = [
            cable("CABLE-B", "VB-Audio Cable B"),
            cable("CABLE-A", "VB-Audio Cable A"),
            cable("CABLE", "VB-Audio Virtual Cable"),
        ]
        .concat();
        for _ in 0..2 {
            let mic = mic_cable(&ends).unwrap();
            assert!(mic.recording.name.starts_with("CABLE Output"));
            let apps: Vec<_> = app_cables(&ends)
                .into_iter()
                .map(|c| c.playback.name)
                .collect();
            assert!(apps[0].starts_with("CABLE-A") && apps[1].starts_with("CABLE-B"));
            assert_eq!(apps.len(), 2);
            ends.reverse();
        }
    }

    #[test]
    fn two_cables_without_the_plain_one_still_leave_one_free() {
        let ends = [
            cable("CABLE-B", "VB-Audio Cable B"),
            cable("CABLE-A", "VB-Audio Cable A"),
        ]
        .concat();
        assert!(mic_cable(&ends)
            .unwrap()
            .playback
            .name
            .starts_with("CABLE-A"));
        assert_eq!(app_cables(&ends).len(), 1);
    }

    #[test]
    fn app_audio_comes_in_by_either_end_but_never_through_the_mic_cable() {
        let ends = [
            cable("CABLE", "VB-Audio Virtual Cable"),
            cable("CABLE-A", "VB-Audio Cable A"),
        ]
        .concat();
        let cables = pair(&ends);
        let [mic, app] = &cables[..] else {
            panic!("expected two cables")
        };
        for end in [&app.playback.id, &app.recording.id] {
            assert_eq!(app_source(&cables, end), Ok(app));
        }
        for end in [&mic.playback.id, &mic.recording.id] {
            assert!(matches!(
                app_source(&cables, end),
                Err(PlatformError::Unsupported(_))
            ));
        }
        let unknown = DeviceId("speakers".into());
        let missing = Err(PlatformError::DeviceNotFound(unknown.clone()));
        assert_eq!(app_source(&cables, &unknown), missing);
        assert_eq!(app_source(&[], &unknown), missing);
    }

    #[test]
    fn a_mic_route_cannot_record_the_cable_it_plays_into() {
        let ends = [
            cable("CABLE", "VB-Audio Virtual Cable"),
            cable("CABLE-A", "VB-Audio Cable A"),
        ]
        .concat();
        let cables = pair(&ends);
        let [mic, app] = &cables[..] else {
            panic!("expected two cables")
        };
        let check = |input, output| reject_mic_feedback(&ends, input, output).is_ok();
        let usb = DeviceId("usb".into());
        assert!(check(&usb, &mic.playback.id));
        assert!(!check(&mic.recording.id, &mic.playback.id));
        assert!(!check(&app.recording.id, &app.playback.id));
        assert!(!check(&mic.recording.id, &app.playback.id));
        assert!(check(&app.recording.id, &mic.playback.id));
        assert!(reject_mic_feedback(&[], &usb, &mic.playback.id).is_ok());
    }

    #[test]
    fn a_mic_route_cannot_record_what_it_plays_into_the_16_channel_end() {
        let mut ends = [
            cable("CABLE", "VB-Audio Virtual Cable"),
            cable("CABLE-A", "VB-Audio Cable A"),
        ]
        .concat();
        let wide = |name, adapter| end(name, adapter, Direction::Output, 16);
        ends.push(wide("CABLE In 16ch", "VB-Audio Virtual Cable"));
        ends.push(wide("CABLE-A In 16ch", "VB-Audio Cable A"));
        let id = |index: usize| &ends[index].device.id;
        let check = |input, output| reject_mic_feedback(&ends, input, output).is_ok();
        let (mic_recording, app_recording) = (id(0), id(2));
        let (mic_wide, app_wide) = (id(4), id(5));
        assert!(!check(mic_recording, mic_wide));
        assert!(!check(app_recording, app_wide));
        assert!(check(app_recording, mic_wide));
        assert!(check(&DeviceId("usb".into()), app_wide));
    }

    #[test]
    fn renamed_ends_still_pair() {
        let ends = [
            end("My mic", "2- VB-Audio Virtual Cable", Direction::Input, 2),
            end(
                "Whatever",
                "2- VB-Audio Virtual Cable",
                Direction::Output,
                2,
            ),
        ];
        assert!(mic_cable(&ends).is_some());
    }

    #[test]
    fn the_stereo_end_beats_the_16_channel_one() {
        let adapter = "VB-Audio Virtual Cable";
        let mut ends = cable("CABLE", adapter).to_vec();
        ends.insert(0, end("CABLE In 16ch", adapter, Direction::Output, 2));
        ends.insert(0, end("Renamed", adapter, Direction::Output, 16));
        let mic = mic_cable(&ends).unwrap();
        assert!(mic.playback.name.starts_with("CABLE Input"));
    }

    fn device_target(end: &Endpoint) -> OutputTarget {
        OutputTarget::Device {
            id: end.device.id.clone(),
            first_channel: None,
        }
    }

    #[test]
    fn every_playback_end_counts_as_its_cable() {
        let adapter = "VB-Audio Cable A";
        let [recording, stereo] = cable("CABLE-A", adapter);
        let wide = end("CABLE-A In 16ch", adapter, Direction::Output, 16);
        let mut ends = cable("CABLE", "VB-Audio Virtual Cable").to_vec();
        ends.extend([recording.clone(), stereo.clone(), wide.clone()]);
        let source = cable_adapter(&ends, &recording.device.id);
        for played_into in [&stereo, &wide] {
            let output = output(&ends, &device_target(played_into)).unwrap();
            assert_eq!(output.id, played_into.device.id);
            assert!(output.reject_source(source).is_err());
            let other = cable_adapter(&ends, &ends[0].device.id);
            assert!(other.is_some() && output.reject_source(other).is_ok());
        }
    }

    #[test]
    fn an_output_that_is_no_cable_takes_every_source() {
        let mut speakers = end("Speakers", "Realtek Audio", Direction::Output, 2);
        speakers.device.is_default = true;
        let ends = [speakers.clone()];
        let found = output(&ends, &OutputTarget::SystemDefault).unwrap();
        assert_eq!(found, output(&ends, &device_target(&speakers)).unwrap());
        assert_eq!(found.cable, None);
        assert!(found.reject_source(Some("VB-Audio Cable A")).is_ok());
        assert!(found.reject_source(None).is_ok());
    }

    #[test]
    fn a_missing_output_is_an_error() {
        let mut mic = end("Mic", "USB Audio", Direction::Input, 1);
        mic.device.is_default = true;
        let ends = [mic.clone()];
        let missing = Err(PlatformError::DeviceNotFound(mic.device.id.clone()));
        assert_eq!(output(&ends, &device_target(&mic)), missing);
        assert!(output(&ends, &OutputTarget::SystemDefault).is_err());
    }

    #[test]
    fn half_a_cable_and_other_devices_are_not_cables() {
        let ends = [
            end(
                "CABLE Input",
                "VB-Audio Virtual Cable",
                Direction::Output,
                2,
            ),
            end(
                "VoiceMeeter Input",
                "VB-Audio VoiceMeeter VAIO",
                Direction::Output,
                8,
            ),
            end(
                "VoiceMeeter Output",
                "VB-Audio VoiceMeeter VAIO",
                Direction::Input,
                8,
            ),
            end("Speakers", "Realtek Audio", Direction::Output, 2),
        ];
        assert!(pair(&ends).is_empty());
    }

    #[test]
    fn software_devices_are_virtual() {
        assert!(is_virtual("ROOT", "Steam Streaming Speakers"));
        assert!(is_virtual("", "VB-Audio VoiceMeeter VAIO"));
        assert!(is_virtual("", "3- VB-Audio Virtual Cable"));
        assert!(!is_virtual("USB", "Scarlett Solo USB"));
        assert!(!is_virtual("HDAUDIO", "Realtek Audio"));
        assert!(!is_virtual("", ""));
    }

    #[test]
    fn adapter_comes_from_the_name_when_missing() {
        let name = "CABLE Input (VB-Audio Virtual Cable)";
        assert_eq!(adapter_from_name(name), "VB-Audio Virtual Cable");
        assert_eq!(
            adapter_from_name("Headphones (Realtek(R) Audio)"),
            "Realtek(R) Audio"
        );
        assert_eq!(adapter_from_name("Speakers"), "");
        assert_eq!(adapter_from_name(""), "");
    }
}
