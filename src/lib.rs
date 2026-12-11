pub mod domain;
pub mod engine;

#[cfg(all(windows, target_arch = "x86_64"))]
pub mod desktop;

#[cfg(all(windows, target_arch = "x86_64"))]
pub mod store;
