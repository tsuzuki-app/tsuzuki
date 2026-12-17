#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    std::process::exit(tsuzuki_windows::run(std::env::args().skip(1).collect()));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("tsuzuki is the Windows shell and runs only on Windows.");
    std::process::exit(1);
}
