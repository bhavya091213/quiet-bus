//! Audio with the time each packet was recorded and read.

/// Most packets per second that room is kept for.
const PACKETS_PER_SECOND: f64 = 4_000.0;

/// One buffer as WASAPI delivered it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Packet {
    first: usize,
    /// When the device recorded the first frame, on the system's counter.
    recorded_ms: f64,
    /// When this program received it, on the program's own clock.
    arrived_ms: f64,
}

/// A mono recording. Each frame keeps the loudest of its channels.
#[derive(Clone, Debug)]
pub struct Recording {
    pub rate: f64,
    pub samples: Vec<f32>,
    packets: Vec<Packet>,
    /// Times WASAPI said audio was lost.
    pub gaps: u32,
}

impl Recording {
    /// Reserves everything, so that [`Recording::push`] never allocates.
    pub fn with_room(rate: f64, seconds: f64) -> Self {
        Self {
            rate,
            samples: Vec::with_capacity((rate * seconds) as usize),
            packets: Vec::with_capacity((PACKETS_PER_SECOND * seconds) as usize),
            gaps: 0,
        }
    }

    /// Adds a packet. Returns false, and adds nothing, once the room is used.
    ///
    /// `recorded_ms` is `None` when the device gave no valid time; the time is
    /// then continued from the packet before.
    pub fn push(
        &mut self,
        recorded_ms: Option<f64>,
        arrived_ms: f64,
        frames: impl ExactSizeIterator<Item = f32>,
    ) -> bool {
        let first = self.samples.len();
        let full = self.samples.capacity() - first < frames.len()
            || self.packets.len() == self.packets.capacity();
        if full {
            return false;
        }
        let recorded_ms = recorded_ms
            .or_else(|| self.recorded_at_ms(first))
            .unwrap_or(0.0);
        self.packets.push(Packet {
            first,
            recorded_ms,
            arrived_ms,
        });
        self.samples.extend(frames);
        true
    }

    fn packet_of(&self, frame: usize) -> Option<&Packet> {
        let after = self.packets.partition_point(|p| p.first <= frame);
        self.packets.get(after.checked_sub(1)?)
    }

    /// When the device recorded a frame.
    pub fn recorded_at_ms(&self, frame: usize) -> Option<f64> {
        let packet = self.packet_of(frame)?;
        Some(packet.recorded_ms + (frame - packet.first) as f64 * 1_000.0 / self.rate)
    }

    /// When this program could first use a frame.
    pub fn arrived_at_ms(&self, frame: usize) -> Option<f64> {
        self.packet_of(frame).map(|p| p.arrived_ms)
    }

    /// The signal at a moment on the system's counter, or silence outside it.
    pub fn at(&self, time_ms: f64) -> f32 {
        let after = self.packets.partition_point(|p| p.recorded_ms <= time_ms);
        let Some(packet) = after.checked_sub(1).and_then(|i| self.packets.get(i)) else {
            return 0.0;
        };
        let end = self
            .packets
            .get(after)
            .map_or(self.samples.len(), |next| next.first);
        let position = (time_ms - packet.recorded_ms) * self.rate / 1_000.0;
        let index = packet.first + position as usize;
        if index >= end {
            return 0.0;
        }
        let here = self.samples[index];
        let next = self.samples.get(index + 1).copied().unwrap_or(here);
        here + (next - here) * position.fract() as f32
    }

    /// Audio after the first moments, which can hold start-up silence.
    pub fn after_ms(&self, skip_ms: f64) -> &[f32] {
        let skip = (skip_ms * self.rate / 1_000.0) as usize;
        self.samples.get(skip..).unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_packets() -> Recording {
        let mut recording = Recording::with_room(1_000.0, 1.0);
        assert!(recording.push(Some(100.0), 5.0, [0.0, 1.0, 2.0].into_iter()));
        assert!(recording.push(Some(110.0), 15.0, [3.0, 4.0].into_iter()));
        recording
    }

    #[test]
    fn keeps_both_clocks_per_packet() {
        let recording = two_packets();
        assert_eq!(recording.recorded_at_ms(2), Some(102.0));
        assert_eq!(recording.recorded_at_ms(4), Some(111.0));
        assert_eq!(recording.arrived_at_ms(4), Some(15.0));
    }

    #[test]
    fn reads_by_time_and_is_silent_in_gaps() {
        let recording = two_packets();
        assert_eq!(recording.at(99.0), 0.0);
        assert_eq!(recording.at(100.5), 0.5);
        assert_eq!(recording.at(105.0), 0.0);
        assert_eq!(recording.at(110.0), 3.0);
        assert_eq!(recording.at(500.0), 0.0);
    }

    #[test]
    fn continues_time_when_the_device_gives_none() {
        let mut recording = two_packets();
        assert!(recording.push(None, 20.0, [5.0].into_iter()));
        assert_eq!(recording.recorded_at_ms(5), Some(112.0));
    }

    #[test]
    fn stops_instead_of_growing() {
        let mut recording = Recording::with_room(10.0, 1.0);
        let room = recording.samples.capacity();
        assert!(recording.push(None, 0.0, vec![0.0; room].into_iter()));
        assert!(!recording.push(None, 0.0, [0.0].into_iter()));
        assert_eq!(recording.samples.capacity(), room);
    }
}
