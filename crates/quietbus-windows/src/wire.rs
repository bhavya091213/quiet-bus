//! Converts between device bytes and `f32`. No OS calls, so it is tested anywhere.

/// How a device stores one sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    F32,
    I16,
    /// Three bytes per sample.
    I24,
    /// Also covers 24 valid bits stored in the top of 32.
    I32,
}

const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
const TAG_EXTENSIBLE: u16 = 0xFFFE;

impl Encoding {
    /// Reads the fields of a `WAVEFORMATEX`. `sub_tag` is the first field of the
    /// extensible sub-format, which repeats the old format tags.
    pub(crate) fn from_tags(tag: u16, sub_tag: Option<u32>, bits: u16) -> Option<Self> {
        let tag = match (tag, sub_tag) {
            (TAG_EXTENSIBLE, Some(sub)) => u16::try_from(sub).ok()?,
            (tag, _) => tag,
        };
        match (tag, bits) {
            (TAG_FLOAT, 32) => Some(Self::F32),
            (TAG_PCM, 16) => Some(Self::I16),
            (TAG_PCM, 24) => Some(Self::I24),
            (TAG_PCM, 32) => Some(Self::I32),
            _ => None,
        }
    }

    const fn bytes(self) -> usize {
        match self {
            Self::F32 | Self::I32 => 4,
            Self::I16 => 2,
            Self::I24 => 3,
        }
    }

    fn decode(self, bytes: &[u8]) -> f32 {
        match (self, bytes) {
            (Self::F32, &[a, b, c, d]) => f32::from_le_bytes([a, b, c, d]),
            (Self::I16, &[a, b]) => f32::from(i16::from_le_bytes([a, b])) / 32_768.0,
            (Self::I24, &[a, b, c]) => (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0,
            (Self::I32, &[a, b, c, d]) => i32::from_le_bytes([a, b, c, d]) as f32 / 2_147_483_648.0,
            _ => 0.0,
        }
    }

    fn encode(self, sample: f32, bytes: &mut [u8]) {
        // `as` saturates at the integer limits, so loud audio clips and never wraps.
        match (self, bytes) {
            (Self::F32, [a, b, c, d]) => [*a, *b, *c, *d] = sample.to_le_bytes(),
            (Self::I16, [a, b]) => [*a, *b] = ((sample * 32_768.0).round() as i16).to_le_bytes(),
            (Self::I24, [a, b, c]) => {
                let scaled = (sample * 8_388_608.0).round() as i32;
                [*a, *b, *c, _] = scaled.clamp(-8_388_608, 8_388_607).to_le_bytes();
            }
            (Self::I32, [a, b, c, d]) => {
                [*a, *b, *c, *d] = ((sample * 2_147_483_648.0) as i32).to_le_bytes();
            }
            _ => {}
        }
    }
}

/// The layout of a device's buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WireFormat {
    pub(crate) encoding: Encoding,
    pub(crate) channels: usize,
    pub(crate) sample_rate: u32,
}

impl WireFormat {
    /// Checks a device's description. `None` means Quietbus cannot read it.
    pub(crate) fn new(
        encoding: Encoding,
        channels: u16,
        sample_rate: u32,
        block_align: u16,
    ) -> Option<Self> {
        let format = Self {
            encoding,
            channels: usize::from(channels),
            sample_rate,
        };
        let valid =
            channels > 0 && sample_rate > 0 && format.bytes_per_frame() == usize::from(block_align);
        valid.then_some(format)
    }

    pub(crate) const fn bytes_per_frame(self) -> usize {
        self.channels * self.encoding.bytes()
    }

    /// Copies one channel out of a device buffer.
    pub(crate) fn read_channel(self, data: &[u8], channel: usize, mono: &mut [f32]) {
        let size = self.encoding.bytes();
        let start = channel * size;
        for (sample, frame) in mono
            .iter_mut()
            .zip(data.chunks_exact(self.bytes_per_frame()))
        {
            *sample = frame
                .get(start..start + size)
                .map_or(0.0, |bytes| self.encoding.decode(bytes));
        }
    }

    /// Mixes a device buffer down to interleaved stereo. Four, six and eight
    /// channels are taken as quad, 5.1 and 7.1 in Windows' usual order. Other
    /// layouts give their first two channels.
    pub(crate) fn read_stereo(self, data: &[u8], stereo: &mut [f32]) {
        let size = self.encoding.bytes();
        for (output, frame) in stereo
            .chunks_exact_mut(2)
            .zip(data.chunks_exact(self.bytes_per_frame()))
        {
            let at = |channel: usize| {
                frame
                    .get(channel * size..(channel + 1) * size)
                    .map_or(0.0, |bytes| self.encoding.decode(bytes))
            };
            let (centre, left, right) = match self.channels {
                4 => (0.0, at(2), at(3)),
                6 => (at(2), at(4), at(5)),
                8 => (at(2), at(4) + at(6), at(5) + at(7)),
                _ => (0.0, 0.0, 0.0),
            };
            let second = if self.channels == 1 { at(0) } else { at(1) };
            let half_power = std::f32::consts::FRAC_1_SQRT_2;
            output[0] = at(0) + half_power * (centre + left);
            output[1] = second + half_power * (centre + right);
        }
    }

    /// Fills a device buffer from mono or stereo audio. Mono plays on both sides
    /// of the pair, a mono device gets the average, and other channels are silent.
    pub(crate) fn write_pair(
        self,
        source: &[f32],
        source_channels: usize,
        first_channel: usize,
        data: &mut [u8],
    ) {
        let size = self.encoding.bytes();
        for (frame, output) in source
            .chunks_exact(source_channels.max(1))
            .zip(data.chunks_exact_mut(self.bytes_per_frame()))
        {
            let left = frame.first().copied().unwrap_or(0.0);
            let right = frame.get(1).copied().unwrap_or(left);
            for (channel, bytes) in output.chunks_exact_mut(size).enumerate() {
                let sample = if self.channels == 1 {
                    0.5 * (left + right)
                } else if channel == first_channel {
                    left
                } else if channel == first_channel + 1 {
                    right
                } else {
                    0.0
                };
                self.encoding.encode(sample, bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Encoding; 4] = [Encoding::F32, Encoding::I16, Encoding::I24, Encoding::I32];

    fn format(encoding: Encoding, channels: u16) -> WireFormat {
        let align = channels * encoding.bytes() as u16;
        WireFormat::new(encoding, channels, 48_000, align).unwrap()
    }

    #[test]
    fn reads_the_tags_windows_uses() {
        let float = Some(Encoding::F32);
        assert_eq!(Encoding::from_tags(3, None, 32), float);
        assert_eq!(Encoding::from_tags(0xFFFE, Some(3), 32), float);
        assert_eq!(
            Encoding::from_tags(0xFFFE, Some(1), 24),
            Some(Encoding::I24)
        );
        assert_eq!(Encoding::from_tags(1, None, 16), Some(Encoding::I16));
        assert_eq!(Encoding::from_tags(1, None, 32), Some(Encoding::I32));
        assert_eq!(Encoding::from_tags(0xFFFE, None, 32), None);
        assert_eq!(Encoding::from_tags(0xFFFE, Some(0x1_0003), 32), None);
        assert_eq!(Encoding::from_tags(3, None, 64), None);
    }

    #[test]
    fn refuses_layouts_that_do_not_add_up() {
        assert!(WireFormat::new(Encoding::F32, 0, 48_000, 0).is_none());
        assert!(WireFormat::new(Encoding::F32, 2, 0, 8).is_none());
        assert!(WireFormat::new(Encoding::I24, 2, 48_000, 8).is_none());
    }

    #[test]
    fn every_encoding_survives_a_round_trip_on_the_second_jack() {
        for encoding in ALL {
            let format = format(encoding, 4);
            let voice = [0.0, 0.5, -0.5, -1.0, 0.25];
            let mut data = vec![0xAA; voice.len() * format.bytes_per_frame()];
            format.write_pair(&voice, 1, 1, &mut data);
            for (channel, expected) in [(0, [0.0; 5]), (1, voice), (2, voice), (3, [0.0; 5])] {
                let mut heard = [9.0; 5];
                format.read_channel(&data, channel, &mut heard);
                for (heard, expected) in heard.iter().zip(expected) {
                    assert!((heard - expected).abs() < 1e-4, "{encoding:?} {channel}");
                }
            }
        }
    }

    #[test]
    fn loud_and_broken_samples_never_wrap() {
        for encoding in ALL.into_iter().filter(|e| *e != Encoding::F32) {
            let format = format(encoding, 1);
            let mut data = vec![0; 3 * format.bytes_per_frame()];
            format.write_pair(&[4.0, -4.0, f32::NAN], 1, 0, &mut data);
            let mut heard = [0.0; 3];
            format.read_channel(&data, 0, &mut heard);
            assert!(heard[0] > 0.999 && heard[1] <= -0.999, "{encoding:?}");
            assert_eq!(heard[2], 0.0);
        }
    }

    #[test]
    fn stereo_keeps_its_sides_and_folds_down_for_mono() {
        let mut data = vec![0; 8];
        format(Encoding::F32, 2).write_pair(&[0.25, 0.75], 2, 0, &mut data);
        assert_eq!(data[..4], 0.25_f32.to_le_bytes());
        assert_eq!(data[4..], 0.75_f32.to_le_bytes());
        format(Encoding::F32, 1).write_pair(&[0.25, 0.75], 2, 0, &mut data);
        assert_eq!(data[..4], 0.5_f32.to_le_bytes());
    }

    #[test]
    fn a_missing_channel_is_silent() {
        let mut heard = [9.0; 2];
        format(Encoding::I16, 1).read_channel(&[1, 2, 3, 4], 1, &mut heard);
        assert_eq!(heard, [0.0; 2]);
    }

    #[test]
    fn surround_and_mono_become_stereo() {
        let mix = |channels: u16, frame: &[f32]| {
            let format = WireFormat::new(Encoding::F32, channels, 48_000, channels * 4).unwrap();
            let bytes: Vec<u8> = frame.iter().flat_map(|s| s.to_le_bytes()).collect();
            let mut stereo = [0.0; 2];
            format.read_stereo(&bytes, &mut stereo);
            stereo
        };
        assert_eq!(mix(1, &[0.5]), [0.5, 0.5]);
        assert_eq!(mix(2, &[0.5, -0.5]), [0.5, -0.5]);
        assert_eq!(mix(3, &[0.1, 0.2, 0.9]), [0.1, 0.2]);
        // The low-frequency channel, the fourth, is left out.
        let [left, right] = mix(6, &[0.1, 0.2, 1.0, 9.0, 1.0, 0.0]);
        assert!((left - 1.514_2).abs() < 1e-3 && (right - 0.907_1).abs() < 1e-3);
    }
}
