//! Command-line entry point. Run without arguments for help.

mod args;

use std::path::PathBuf;
use std::process::ExitCode;

use args::{Args, Command};
use quietbus_dsp::StripSettings;
use quietbus_eval::{
    choices, compare_table, evaluate, find_choice, read_mono, scene_report, write_mono, Choice,
    EvalError, Evaluation, Row, Scene, SceneOptions, Setup, Subject, LISTEN,
};

fn main() -> ExitCode {
    let done = Args::parse(std::env::args().skip(1)).and_then(|args| match args.command {
        Command::Help => {
            println!("{}", args::HELP);
            Ok(())
        }
        Command::List => {
            choices().iter().for_each(|c| println!("{}", c.id));
            Ok(())
        }
        Command::Run => run(&args),
        Command::Compare => compare(&args),
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("quietbus-eval: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> Result<(), EvalError> {
    let choice = find_choice(&args.choice)
        .ok_or_else(|| EvalError::Input(format!("no choice called {}; try 'list'", args.choice)))?;
    let scenes = scenes(args)?;
    write_before(args, &scenes)?;
    for scene in &scenes {
        println!(
            "{}",
            scene_report(&measure(args, scene, choice, args.strip)?)
        );
    }
    finish(args);
    println!("{LISTEN}");
    Ok(())
}

fn compare(args: &Args) -> Result<(), EvalError> {
    let scenes = scenes(args)?;
    write_before(args, &scenes)?;
    let mut rows: Vec<Row> = Vec::new();
    for choice in choices() {
        for strip in [false, true] {
            let name = if strip {
                format!("{}+strip", choice.id)
            } else {
                choice.id.to_string()
            };
            eprintln!("measuring {name}");
            // One broken choice must not hide the others.
            let found: Result<Vec<_>, _> = scenes
                .iter()
                .map(|scene| measure(args, scene, choice, strip))
                .collect();
            rows.push((name, found.map_err(|e| e.to_string())));
        }
    }
    println!("{}", compare_table(&rows));
    finish(args);
    Ok(())
}

fn finish(args: &Args) {
    println!("Before and after files are in {}.", args.out.display());
    println!("+strip means every strip effect is on: filters, de-esser, compressor, limiter.\n");
}

fn measure(
    args: &Args,
    scene: &Scene,
    choice: Choice,
    strip: bool,
) -> Result<Evaluation, EvalError> {
    let setup = Setup {
        sample_rate: scene.rate,
        max_block: args.block,
    };
    let subject = if strip {
        let every_effect = StripSettings {
            deesser_on: 1.0,
            compressor_on: 1.0,
            ..StripSettings::default()
        };
        Subject::strip(choice, setup, every_effect)?
    } else {
        Subject::denoiser(choice, setup)?
    };
    let result = evaluate(scene, subject);
    let file = args
        .out
        .join(format!("{}-{}.wav", scene.name, result.subject));
    write_mono(&file, &result.output, scene.rate)?;
    Ok(result)
}

fn write_before(args: &Args, scenes: &[Scene]) -> Result<(), EvalError> {
    std::fs::create_dir_all(&args.out).map_err(|e| EvalError::Io(args.out.clone(), e))?;
    scenes.iter().try_for_each(|scene| {
        let file = args.out.join(format!("{}-before.wav", scene.name));
        write_mono(&file, &scene.noisy, scene.rate)
    })
}

fn scenes(args: &Args) -> Result<Vec<Scene>, EvalError> {
    let read = |path: &Option<PathBuf>| path.as_deref().map(read_mono).transpose();
    if let Some((audio, rate)) = read(&args.noisy)? {
        return Ok(vec![Scene::from_recording(audio, rate)?]);
    }
    let (voice, noise) = (read(&args.voice)?, read(&args.noise)?);
    let rate = match (&voice, &noise) {
        (Some((_, a)), Some((_, b))) if a != b => {
            let reason = format!("the voice is at {a} Hz but the noise is at {b} Hz");
            return Err(EvalError::Input(reason));
        }
        (Some((_, rate)), _) | (_, Some((_, rate))) => *rate,
        _ => args.scene.rate,
    };
    let options = SceneOptions { rate, ..args.scene };
    let speech = voice.as_ref().map(|(audio, _)| audio.as_slice());
    if let Some((noise, _)) = &noise {
        return Ok(vec![Scene::with_noise(noise, options, speech)?]);
    }
    args.noises
        .iter()
        .map(|kind| Scene::generate(*kind, options, speech))
        .collect()
}
