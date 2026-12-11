#![windows_subsystem = "windows"]

#[cfg(not(all(windows, target_arch = "x86_64")))]
compile_error!("The SwitchEnvVar desktop preview targets Windows x64.");

fn main() -> std::process::ExitCode {
    switchenvvar::desktop::run_preview()
}
