//! Run the tests of one behavior without a window, for CI:
//!
//! `cargo run -p npcs_behavior --example behavior_cases < Guard.behavior`
//!
//! Exits with 1 when a test fails or the behavior cannot run. A behavior that
//! runs another one is not run this way, as only one file is read.

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::io::Read as _;
use std::process::ExitCode;

use npcs_behavior::cases;
use npcs_behavior::document::Behavior;

fn main() -> ExitCode {
    let mut text = String::new();
    if let Err(error) = std::io::stdin().read_to_string(&mut text) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    let behavior = match Behavior::load(&text) {
        Ok(behavior) => behavior,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    match cases::run("behavior", &behavior, &|_| None) {
        Ok(()) => {
            println!("{} tests passed", behavior.cases.len());
            ExitCode::SUCCESS
        }
        Err(failed) => {
            for failure in failed {
                println!("{failure}");
            }
            ExitCode::FAILURE
        }
    }
}
