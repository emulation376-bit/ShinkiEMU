// The desktop binary root. Android and OHOS load their entrypoints from the cdylib.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
include!("main.rs");

#[cfg(any(target_os = "android", target_env = "ohos"))]
fn main() {
    eprintln!("Launch ShinkiEMU through the installed app.");
    std::process::exit(1);
}
