//! Alone in its file, like `cost.rs`: the counters cover the whole process.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used)]

mod common;

use quietbus_eval::{
    evaluate, find_choice, Choice, NoiseKind, Pace, Scene, SceneOptions, Setup, Subject,
};

fn million_instructions_per_second(scene: &Scene, pace: Pace) -> f64 {
    let choice = Choice {
        pace,
        ..find_choice("none").unwrap()
    };
    let setup = Setup {
        sample_rate: 48_000,
        max_block: 128,
    };
    let result = evaluate(scene, Subject::denoiser(choice, setup).unwrap());
    result.cost.instructions.unwrap() as f64 / result.seconds / 1.0e6
}

#[test]
fn waiting_between_blocks_is_not_charged_to_the_denoiser() {
    if common::has_no_counter() {
        return;
    }
    let options = SceneOptions {
        seconds: 3.0,
        ..SceneOptions::default()
    };
    let scene = Scene::generate(NoiseKind::Fan, options, None).unwrap();
    let fast = million_instructions_per_second(&scene, Pace::Fast);
    let paced = million_instructions_per_second(&scene, Pace::RealTime);
    // Sleeping and waking alone costs several million a second.
    assert!((paced - fast).abs() < 2.0, "{paced} and {fast}");
    println!("{fast} fast, {paced} paced");
}
