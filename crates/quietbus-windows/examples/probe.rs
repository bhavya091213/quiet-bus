//! Measures what docs/WINDOWS.md asks for and prints it as Markdown.
//!
//! Run `cargo run --release -p quietbus-windows --example probe -- --help`.
//! Tests: `cargo test -p quietbus-windows --example probe`.

// Elsewhere only the tests use most of the code.
#![cfg_attr(not(windows), allow(dead_code))]

#[path = "probe/args.rs"]
mod args;
// The rules Quietbus itself uses, so both always mean the same cable.
#[allow(dead_code)]
#[path = "../src/cables.rs"]
mod cables;
#[path = "probe/pick.rs"]
mod pick;
#[path = "probe/recording.rs"]
mod recording;
#[path = "probe/report.rs"]
mod report;
#[path = "probe/signal.rs"]
mod signal;
#[path = "probe/system.rs"]
mod system;
#[path = "probe/verdict.rs"]
mod verdict;
#[cfg(windows)]
#[path = "probe/win/mod.rs"]
mod win;

use std::process::ExitCode;

fn main() -> ExitCode {
    let options = match args::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::FAILURE;
        }
    };
    if options.help {
        println!("{}", args::HELP);
        return ExitCode::SUCCESS;
    }
    start(&options)
}

#[cfg(windows)]
fn start(options: &args::Options) -> ExitCode {
    match win::run(options) {
        Ok(report) => {
            println!("{}", report.to_markdown());
            eprintln!("Check the block for personal device names before you commit it.");
            if report.problems.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn start(_options: &args::Options) -> ExitCode {
    eprintln!("This probe needs Windows.");
    ExitCode::FAILURE
}
