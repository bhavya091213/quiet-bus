//! Adds app strips together on the output's audio thread.
//!
//! The control side sends boxed parts through a queue and marks parts to remove
//! with a flag. Removed parts come back through a second queue, so the audio
//! thread never frees memory. No OS calls, so it is tested anywhere.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use quietbus_core::bridge::BridgeReader;
use quietbus_core::processor::BlockProcessor;
use rtrb::{Consumer, Producer, RingBuffer};

pub(crate) const MAX_STRIPS: usize = 32;
/// Captures one strip can mix: an app whose processes share no parent has several.
pub(crate) const MAX_FEEDS: usize = 8;
/// Captures that are fading out still take a place for a moment.
const FEED_ROOM: usize = 2 * MAX_FEEDS;
const CHANNELS: usize = 2;
const CHUNK: usize = 1_024 * CHANNELS;
const QUEUE: usize = 64;
/// One more than can be wanted, so a full mix still takes in new captures.
const STRIP_ROOM: usize = MAX_STRIPS + 1;

/// Removes its part from the mix when dropped.
#[derive(Debug)]
pub(crate) struct Ticket(Arc<AtomicBool>);

impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Fades a part out over one block once its ticket is gone.
struct Exit {
    leaving: Arc<AtomicBool>,
    done: bool,
}

impl Exit {
    fn new() -> (Self, Ticket) {
        let leaving = Arc::new(AtomicBool::new(false));
        let ticket = Ticket(Arc::clone(&leaving));
        let done = false;
        (Self { leaving, done }, ticket)
    }

    fn apply(&mut self, block: &mut [f32]) {
        if self.done {
            block.fill(0.0);
        } else if self.leaving.load(Ordering::Acquire) {
            let frames = (block.len() / CHANNELS) as f32;
            for (index, frame) in block.chunks_exact_mut(CHANNELS).enumerate() {
                let gain = 1.0 - (index + 1) as f32 / frames;
                frame.iter_mut().for_each(|sample| *sample *= gain);
            }
            self.done = true;
        }
    }
}

struct Feed {
    reader: BridgeReader,
    exit: Exit,
}

struct Strip {
    id: u64,
    processor: Box<dyn BlockProcessor>,
    #[expect(
        clippy::vec_box,
        reason = "unboxing would free the box on the audio thread"
    )]
    feeds: Vec<Box<Feed>>,
    exit: Exit,
}

enum Part {
    Strip(Box<Strip>),
    Feed(u64, Box<Feed>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MixFull;

struct Ends {
    parts: Producer<Part>,
    removed: Consumer<Part>,
    next_id: u64,
    /// The flag of every strip that is still wanted.
    live: Vec<Arc<AtomicBool>>,
}

/// The control side. Never used by an audio thread, so it may lock.
pub(crate) struct Desk(Mutex<Ends>);

impl Desk {
    /// Adds an app without any audio yet. Returns its number for [`Desk::feed`].
    pub(crate) fn strip(
        &self,
        processor: Box<dyn BlockProcessor>,
    ) -> Result<(u64, Ticket), MixFull> {
        let mut ends = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        ends.live.retain(|leaving| !leaving.load(Ordering::Acquire));
        if ends.live.len() >= MAX_STRIPS {
            return Err(MixFull);
        }
        ends.next_id += 1;
        let id = ends.next_id;
        let (exit, ticket) = Exit::new();
        let feeds = Vec::with_capacity(FEED_ROOM);
        let strip = Box::new(Strip {
            id,
            processor,
            feeds,
            exit,
        });
        ends.send(Part::Strip(strip))?;
        ends.live.push(Arc::clone(&ticket.0));
        Ok((id, ticket))
    }

    /// Adds one capture to a strip.
    pub(crate) fn feed(&self, strip: u64, reader: BridgeReader) -> Result<Ticket, MixFull> {
        let (exit, ticket) = Exit::new();
        let feed = Box::new(Feed { reader, exit });
        let mut ends = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        ends.send(Part::Feed(strip, feed))?;
        Ok(ticket)
    }

    /// Frees what the audio thread has let go of.
    pub(crate) fn tidy(&self) {
        let mut ends = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        while ends.removed.pop().is_ok() {}
    }
}

impl Ends {
    fn send(&mut self, part: Part) -> Result<(), MixFull> {
        self.parts.push(part).map_err(|_| MixFull)
    }
}

/// The audio side.
pub(crate) struct Mixer {
    parts: Consumer<Part>,
    removed: Producer<Part>,
    #[expect(
        clippy::vec_box,
        reason = "unboxing would free the box on the audio thread"
    )]
    strips: Vec<Box<Strip>>,
    master: Box<dyn BlockProcessor>,
    strip_block: Box<[f32]>,
    feed_block: Box<[f32]>,
}

pub(crate) fn mixer(master: Box<dyn BlockProcessor>) -> (Desk, Mixer) {
    let (parts, incoming) = RingBuffer::new(QUEUE);
    let (outgoing, removed) = RingBuffer::new(QUEUE);
    let desk = Desk(Mutex::new(Ends {
        parts,
        removed,
        next_id: 0,
        live: Vec::new(),
    }));
    let mixer = Mixer {
        parts: incoming,
        removed: outgoing,
        strips: Vec::with_capacity(STRIP_ROOM),
        master,
        strip_block: vec![0.0; CHUNK].into(),
        feed_block: vec![0.0; CHUNK].into(),
    };
    (desk, mixer)
}

impl Mixer {
    /// Fills interleaved stereo. Safe on an audio thread.
    pub(crate) fn fill(&mut self, stereo: &mut [f32]) {
        self.update();
        for block in stereo.chunks_mut(CHUNK) {
            block.fill(0.0);
            for strip in &mut self.strips {
                let sum = &mut self.strip_block[..block.len()];
                sum.fill(0.0);
                for feed in &mut strip.feeds {
                    let heard = &mut self.feed_block[..block.len()];
                    feed.reader.read(heard);
                    feed.exit.apply(heard);
                    add(sum, heard);
                }
                strip.processor.process(sum);
                strip.exit.apply(sum);
                add(block, sum);
            }
            self.master.process(block);
        }
    }

    /// Hands back what has faded out, then takes in what is new. A part waits in
    /// its queue when there is no room, so nothing is ever freed here.
    fn update(&mut self) {
        self.let_go();
        while self.removed.slots() > 0 && self.strips.len() < STRIP_ROOM {
            match self.parts.pop() {
                Ok(Part::Strip(strip)) => self.strips.push(strip),
                Ok(Part::Feed(id, feed)) => {
                    let strip = self.strips.iter_mut().find(|strip| strip.id == id);
                    match strip {
                        Some(strip) if strip.feeds.len() < FEED_ROOM => strip.feeds.push(feed),
                        // Its strip is gone. There is room: checked above.
                        _ => drop_later(&mut self.removed, Part::Feed(id, feed)),
                    }
                }
                Err(_) => return,
            }
        }
    }

    fn let_go(&mut self) {
        let mut index = 0;
        while index < self.strips.len() {
            let strip = &mut self.strips[index];
            let mut fed = 0;
            while fed < strip.feeds.len() {
                if strip.feeds[fed].exit.done && self.removed.slots() > 0 {
                    let feed = strip.feeds.swap_remove(fed);
                    drop_later(&mut self.removed, Part::Feed(strip.id, feed));
                } else {
                    fed += 1;
                }
            }
            if strip.exit.done && self.removed.slots() > 0 {
                let strip = self.strips.swap_remove(index);
                drop_later(&mut self.removed, Part::Strip(strip));
            } else {
                index += 1;
            }
        }
    }
}

/// Callers check for room first. If that were ever wrong, leaking is the only
/// choice that does not free memory on the audio thread.
fn drop_later(removed: &mut Producer<Part>, part: Part) {
    if let Err(rtrb::PushError::Full(part)) = removed.push(part) {
        std::mem::forget(part);
    }
}

fn add(sum: &mut [f32], more: &[f32]) {
    for (total, sample) in sum.iter_mut().zip(more) {
        *total += sample;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quietbus_core::bridge::{clock_bridge, BridgeConfig, BridgeWriter};

    /// Multiplies, and counts how many are alive.
    struct Gain(f32, #[expect(dead_code, reason = "only counted")] Arc<()>);

    impl BlockProcessor for Gain {
        fn process(&mut self, interleaved: &mut [f32]) {
            interleaved.iter_mut().for_each(|sample| *sample *= self.0);
        }

        fn latency_frames(&self) -> usize {
            0
        }
    }

    fn gain(by: f32, alive: &Arc<()>) -> Box<dyn BlockProcessor> {
        Box::new(Gain(by, Arc::clone(alive)))
    }

    fn bridge() -> (BridgeWriter, BridgeReader) {
        clock_bridge(BridgeConfig {
            input_rate: 48_000.0,
            output_rate: 48_000.0,
            channels: 2,
            target_ms: 5.0,
            input_block: 480,
            max_block: 480,
        })
        .unwrap()
    }

    /// Plays `blocks` periods of a constant level and returns the last sample.
    fn play(mixer: &mut Mixer, writers: &mut [(BridgeWriter, f32)], blocks: usize) -> f32 {
        let mut output = [0.0; 960];
        for _ in 0..blocks {
            for (writer, level) in writers.iter_mut() {
                writer.write(&[*level; 960]);
            }
            mixer.fill(&mut output);
        }
        output[959]
    }

    #[test]
    fn strips_are_processed_alone_and_the_master_hears_the_sum() {
        let alive = Arc::new(());
        let (desk, mut mixer) = mixer(gain(0.5, &alive));
        let mut writers = Vec::new();
        let mut tickets = Vec::new();
        for (level, by) in [(0.1, 2.0), (0.2, 3.0)] {
            let (id, strip) = desk.strip(gain(by, &alive)).unwrap();
            let (writer, reader) = bridge();
            tickets.push((desk.feed(id, reader).unwrap(), strip));
            writers.push((writer, level));
        }
        let level = play(&mut mixer, &mut writers, 20);
        assert!((level - 0.5 * (0.2 + 0.6)).abs() < 0.01, "{level}");
    }

    #[test]
    fn two_captures_of_one_app_share_its_strip() {
        let alive = Arc::new(());
        let (desk, mut mixer) = mixer(gain(1.0, &alive));
        let (id, _strip) = desk.strip(gain(2.0, &alive)).unwrap();
        let ((first, a), (second, b)) = (bridge(), bridge());
        let _kept = desk.feed(id, a).unwrap();
        let removed = desk.feed(id, b).unwrap();
        let mut writers = [(first, 0.1), (second, 0.2)];
        let both = play(&mut mixer, &mut writers, 20);
        assert!((both - 0.6).abs() < 0.01, "{both}");
        drop(removed);
        let one = play(&mut mixer, &mut writers, 2);
        assert!((one - 0.2).abs() < 0.01, "{one}");
    }

    #[test]
    fn a_removed_strip_fades_and_is_freed_by_the_control_side() {
        let alive = Arc::new(());
        let (desk, mut mixer) = mixer(gain(1.0, &alive));
        let (id, strip) = desk.strip(gain(1.0, &alive)).unwrap();
        let (writer, reader) = bridge();
        let _feed = desk.feed(id, reader).unwrap();
        let mut writers = [(writer, 0.5)];
        assert!(play(&mut mixer, &mut writers, 20) > 0.4);

        drop(strip);
        let mut fading = [0.0; 960];
        writers[0].0.write(&[0.5; 960]);
        mixer.fill(&mut fading);
        assert!(fading[0] > 0.4 && fading[959] == 0.0);
        assert_eq!(play(&mut mixer, &mut writers, 1), 0.0);
        // Still alive in the queue: the audio thread did not free it.
        assert_eq!(Arc::strong_count(&alive), 3);
        desk.tidy();
        assert_eq!(Arc::strong_count(&alive), 2);
    }

    #[test]
    fn nothing_is_lost_or_freed_when_the_queues_are_full() {
        let alive = Arc::new(());
        let (desk, mut mixer) = mixer(gain(1.0, &alive));
        for _ in 0..QUEUE {
            drop(desk.strip(gain(1.0, &alive)).unwrap());
        }
        assert!(matches!(desk.strip(gain(1.0, &alive)), Err(MixFull)));
        let mut output = [0.0; 960];
        for _ in 0..10 {
            mixer.fill(&mut output);
        }
        assert_eq!(Arc::strong_count(&alive), 2 + QUEUE);
        for _ in 0..10 {
            desk.tidy();
            mixer.fill(&mut output);
        }
        desk.tidy();
        assert_eq!(Arc::strong_count(&alive), 2);
    }

    #[test]
    fn a_full_mix_refuses_another_strip_but_still_takes_audio() {
        let alive = Arc::new(());
        let (desk, mut mixer) = mixer(gain(1.0, &alive));
        let kept: Vec<_> = (0..MAX_STRIPS)
            .map(|_| desk.strip(gain(1.0, &alive)).unwrap())
            .collect();
        assert!(desk.strip(gain(1.0, &alive)).is_err());
        let (writer, reader) = bridge();
        let _feed = desk.feed(kept[MAX_STRIPS - 1].0, reader).unwrap();
        assert!(play(&mut mixer, &mut [(writer, 0.5)], 20) > 0.4);
    }

    #[test]
    fn a_feed_for_a_removed_strip_comes_back() {
        let alive = Arc::new(());
        let (desk, mut mixer) = mixer(gain(1.0, &alive));
        let (_writer, reader) = bridge();
        let _ticket = desk.feed(99, reader).unwrap();
        mixer.fill(&mut [0.0; 64]);
        assert_eq!(desk.0.lock().unwrap().removed.slots(), 1);
    }
}
