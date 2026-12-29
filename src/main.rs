#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! The program with the window. With `-cli` it runs commands instead.

use miex::options::AppOptions;
use miex::util::log;
use std::process::ExitCode;

fn main() -> ExitCode {
    let options = match AppOptions::from_process() {
        Ok(options) => options,
        Err(e) => {
            log::error(e);
            return ExitCode::from(2);
        }
    };
    if options.cli {
        miex::commands::run(options);
    } else if let Err(e) = miex::gui::run(options) {
        log::error(e);
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
