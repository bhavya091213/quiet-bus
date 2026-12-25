//! Preparing the worker thread. These tests use real threads and wait for
//! messages, not for time to pass.

use std::sync::mpsc::{channel, Sender};
use std::thread::ThreadId;

use super::rig::{Fake, DELAY};
use super::*;
use crate::backend::BackendError;

/// Sends its name and thread when it is dropped.
struct Witness(&'static str, Sender<(&'static str, ThreadId)>);

impl Witness {
    fn say(&self, what: &'static str) {
        let _ = self.1.send((what, thread::current().id()));
    }
}

impl Drop for Witness {
    fn drop(&mut self) {
        self.say(self.0);
    }
}

struct Watched(Witness);

impl HopModel for Watched {
    fn process_hop(
        &mut self,
        input: &[f32; HOP],
        output: &mut [f32; HOP],
    ) -> Result<(), BackendError> {
        *output = *input;
        Ok(())
    }
    fn skip_hop(&mut self, _: &[f32; HOP]) {}
    fn delay_frames(&self) -> usize {
        DELAY
    }
    fn reset(&mut self) {
        self.0.say("model used");
    }
}

#[test]
fn the_guard_lives_on_the_worker_thread_around_the_models() {
    let (say, heard) = channel();
    let accelerator = Watched(Witness("model dropped", say.clone()));
    let (cpu, _cpu_log) = Fake::boxed(1.0, DELAY, &[]);
    let start: WorkerStart = Arc::new(move || {
        let guard = Witness("guard dropped", say.clone());
        guard.say("start");
        Box::new(guard)
    });
    let mut denoiser = WorkerDenoiser::with_start(Box::new(accelerator), cpu, Some(start)).unwrap();
    let _ = denoiser.process(&[0.5; HOP], &mut [0.0; HOP]);
    let wait = Duration::from_secs(20);
    let (first, worker) = heard.recv_timeout(wait).unwrap();
    assert_eq!(first, "start");
    assert_ne!(worker, thread::current().id());
    assert_eq!(heard.recv_timeout(wait).unwrap(), ("model used", worker));
    drop(denoiser);
    let rest: Vec<_> = heard.try_iter().collect();
    assert_eq!(rest, [("model dropped", worker), ("guard dropped", worker)]);
}

#[test]
fn a_start_that_panics_does_not_stop_the_worker() {
    let (accelerator, log) = Fake::boxed(1.0, DELAY, &[]);
    let (cpu, _cpu_log) = Fake::boxed(1.0, DELAY, &[]);
    let start: WorkerStart = Arc::new(|| panic!("a panic on purpose"));
    let mut denoiser = WorkerDenoiser::with_start(accelerator, cpu, Some(start)).unwrap();
    let _ = denoiser.process(&[0.5; HOP], &mut [0.0; HOP]);
    assert!(log.recv_timeout(Duration::from_secs(20)).is_ok());
    assert_eq!(denoiser.status().active(), ActiveCompute::Accelerator);
}

/// Hangs in its first hop until the other end of the channel is gone.
struct Hanging(Sender<()>, std::sync::mpsc::Receiver<()>);

impl HopModel for Hanging {
    fn process_hop(&mut self, _: &[f32; HOP], _: &mut [f32; HOP]) -> Result<(), BackendError> {
        let _ = self.0.send(());
        let _ = self.1.recv();
        Ok(())
    }
    fn skip_hop(&mut self, _: &[f32; HOP]) {}
    fn delay_frames(&self) -> usize {
        DELAY
    }
    fn reset(&mut self) {}
}

#[test]
fn dropping_gives_up_on_a_model_that_hangs() {
    let (entered, hanging) = channel();
    let (release, released) = channel();
    let (cpu, _cpu_log) = Fake::boxed(1.0, DELAY, &[]);
    let mut denoiser = WorkerDenoiser::new(Box::new(Hanging(entered, released)), cpu).unwrap();
    let _ = denoiser.process(&[0.5; HOP], &mut [0.0; HOP]);
    let wait = Duration::from_secs(20);
    hanging.recv_timeout(wait).unwrap();
    let (say, dropped) = channel();
    thread::spawn(move || {
        drop(denoiser);
        let _ = say.send(());
    });
    assert!(dropped.recv_timeout(wait).is_ok(), "the drop hangs too");
    drop(release);
}
