//! The same as `miex -cli`. On Windows, a program with a window cannot write to the console that it
//! is started from, so this one is for use by hand.

use miex::options::AppOptions;
use miex::util::log;
use std::process::ExitCode;

fn main() -> ExitCode {
    match AppOptions::from_process() {
        Ok(options) => {
            miex::commands::run(options);
            ExitCode::SUCCESS
        }
        Err(e) => {
            log::error(e);
            ExitCode::from(2)
        }
    }
}
