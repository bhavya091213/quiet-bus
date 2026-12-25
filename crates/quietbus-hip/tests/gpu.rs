//! Compares the GPU with the CPU version. Skipped without a supported GPU.

#![allow(clippy::unwrap_used)] // The helpers here are test code too.

mod common;

use std::time::Duration;

use quietbus_hip::rnnoise::{self, Random};
use quietbus_hip::{
    Activation, Dense, Error, GpuNetwork, Gru, Network, NetworkBuilder, MAX_DEADLINE,
};

/// Loads the network, or returns `None` on a machine without a GPU.
fn load(network: &Network) -> Option<GpuNetwork> {
    common::gpu_present().then(|| GpuNetwork::new(network).unwrap())
}

/// Runs both versions side by side, each with its own memory.
fn assert_identical(network: &Network, hops: usize) {
    let Some(mut gpu) = load(network) else { return };
    let mut random = Random(7);
    let (mut cpu_state, mut gpu_state) = (network.new_state(), network.new_state());
    let mut expected = vec![0.0; network.output_len()];
    let mut output = expected.clone();
    for hop in 0..hops {
        let input: Vec<f32> = (0..network.input_len())
            .map(|_| 4.0 * random.signed())
            .collect();
        network
            .run_cpu(&mut cpu_state, &input, &mut expected)
            .unwrap();
        gpu.run(&mut gpu_state, &input, &mut output, MAX_DEADLINE)
            .unwrap();
        assert!(expected.iter().all(|value| value.is_finite()));
        let bits = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&output), bits(&expected), "hop {hop}");
    }
}

#[test]
fn rnnoise_shape_matches_the_cpu() {
    assert_identical(&rnnoise::random_network(3).unwrap(), 300);
}

/// Every activation, in both layer kinds, at the smallest and largest widths.
#[test]
fn every_layer_kind_matches_the_cpu() {
    let mut random = Random(11);
    let mut weights =
        |len: usize| -> Vec<f32> { (0..len).map(|_| 0.2 * random.signed()).collect() };
    for activation in [Activation::Tanh, Activation::Sigmoid, Activation::Relu] {
        let mut builder = NetworkBuilder::new(5).unwrap();
        let input = builder.input();
        let wide = Dense {
            neurons: 128,
            activation,
            bias: &weights(128),
            weights: &weights(5 * 128),
        };
        let wide = builder.dense(&[input], wide).unwrap();
        let gru = Gru {
            neurons: 128,
            activation,
            bias: &weights(3 * 128),
            weights: &weights(3 * 133 * 128),
            recurrent_weights: &weights(3 * 128 * 128),
        };
        let gru = builder.gru(&[wide, input], gru).unwrap();
        let narrow = Dense {
            neurons: 1,
            activation,
            bias: &weights(1),
            weights: &weights(128),
        };
        let narrow = builder.dense(&[gru], narrow).unwrap();
        assert_identical(&builder.finish(&[narrow, gru, wide]).unwrap(), 20);
    }
}

#[test]
fn a_missed_deadline_changes_nothing_and_recovers() {
    let network = rnnoise::random_network(5).unwrap();
    let Some(mut gpu) = load(&network) else {
        return;
    };
    let (mut state, mut cpu_state) = (network.new_state(), network.new_state());
    let input = [0.5; rnnoise::INPUTS];
    let mut output = [9.0; rnnoise::OUTPUTS];
    let late = gpu.run(&mut state, &input, &mut output, Duration::ZERO);
    assert!(
        matches!(late, Err(Error::DeadlineMissed { .. })),
        "{late:?}"
    );
    assert_eq!(output, [9.0; rnnoise::OUTPUTS]);

    // Once the late hop is done the next must work. Another input shows that its
    // result is not the late one's.
    let input = [-0.25; rnnoise::INPUTS];
    let mut tries = 0;
    while let Err(error) = gpu.run(&mut state, &input, &mut output, MAX_DEADLINE) {
        assert_eq!(error, Error::Busy);
        tries += 1;
        assert!(tries < 1000, "the GPU never recovered");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut expected = [0.0; rnnoise::OUTPUTS];
    network
        .run_cpu(&mut cpu_state, &input, &mut expected)
        .unwrap();
    assert_eq!(output, expected);

    // Dropping with work in flight must neither hang nor crash.
    let _ = gpu.run(&mut state, &input, &mut output, Duration::ZERO);
}

#[test]
fn wrong_lengths_and_deadlines_are_refused() {
    let network = rnnoise::random_network(5).unwrap();
    let Some(mut gpu) = load(&network) else {
        return;
    };
    let mut state = network.new_state();
    let mut output = [0.0; rnnoise::OUTPUTS];
    let input = [0.0; rnnoise::INPUTS];
    let refused = [
        gpu.run(&mut state, &input[1..], &mut output, MAX_DEADLINE),
        gpu.run(&mut state, &input, &mut output[1..], MAX_DEADLINE),
        gpu.run(&mut state, &input, &mut output, 2 * MAX_DEADLINE),
    ];
    for result in refused {
        assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
    }
}

/// A worker thread owns the network in real use.
#[test]
fn a_loaded_network_can_move_to_another_thread() {
    let network = rnnoise::random_network(5).unwrap();
    let Some(mut gpu) = load(&network) else {
        return;
    };
    let input = [0.1; rnnoise::INPUTS];
    let mut expected = [0.0; rnnoise::OUTPUTS];
    network
        .run_cpu(&mut network.new_state(), &input, &mut expected)
        .unwrap();
    let worker = std::thread::spawn(move || {
        let mut output = [0.0; rnnoise::OUTPUTS];
        gpu.run(&mut network.new_state(), &input, &mut output, MAX_DEADLINE)
            .map(|()| output)
    });
    assert_eq!(worker.join().unwrap().unwrap(), expected);
}
