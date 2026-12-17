// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `kybl ls ...` and the other command words: the command line, not the app
    if let Some(code) = kybl_lib::cli_main() {
        std::process::exit(code);
    }
    kybl_lib::run()
}
