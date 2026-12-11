#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

fn main() -> std::process::ExitCode {
    switchenvvar::desktop::run_candidate()
}
