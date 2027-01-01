#[cfg(target_os = "android")]
#[path = "core_download/android.rs"]
mod core_download_android;
mod manager_app;
mod metadata_cache;
mod metadata_runtime;
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
mod patch_cli;
mod platform_secret;
use shinki_emu_session_services as text_service;

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
use clap::Parser;
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
use std::process::ExitCode;

// Native VM boot may hold large temporaries. Reserve once per session owner.
const FAMILY_OWNER_STACK_BYTES: usize = 8 * 1024 * 1024;

// Android and OHOS enter via their native app shells.
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
#[derive(Parser)]
#[command(version = shinki_emu_manager::version())]
struct Arguments {
    #[command(subcommand)]
    command: Option<Command>,
}

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
#[derive(clap::Subcommand)]
enum Command {
    /// Run a core or the live/synthetic Manager without creating a window.
    #[cfg(not(target_os = "ios"))]
    Headless(HeadlessCommand),
    /// Play installed games over MCP stdio, using normal player settings.
    #[cfg(not(target_os = "ios"))]
    Mcp,
    /// Preview, stage or activate a local native core package.
    #[cfg(not(target_os = "ios"))]
    CorePackage {
        #[command(subcommand)]
        command: CorePackageCommand,
    },
    /// List or read resources from a core's read-only VFS.
    #[cfg(not(target_os = "ios"))]
    Vfs(shinki_emu_headless::vfs::Arguments),
    /// Render the Manager UI with synthetic data and no OS window (alias for `headless ui`).
    HeadlessUi(shinki_emu_headless::ui::Arguments),
    /// Apply trusted offline file patches without starting the GUI or a game session.
    Patch {
        #[command(subcommand)]
        command: patch_cli::Command,
    },
    #[command(flatten)]
    Extension(ExtensionCommand),
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
#[derive(clap::Subcommand)]
pub(crate) enum CorePackageCommand {
    /// Inspect a ZIP and the actual install slots; output a JSON preview.
    Preview { archive: std::path::PathBuf },
    /// Stage only the exact archive and slots in the saved preview.
    Stage {
        archive: std::path::PathBuf,
        #[arg(long)]
        preview: std::path::PathBuf,
        /// Explicitly approve the replacement described by the exact preview.
        #[arg(long)]
        confirm_replacement: bool,
    },
    /// Activate only the exact staged receipt, with no active Manager owner.
    Activate {
        #[arg(long)]
        receipt: std::path::PathBuf,
    },
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
#[derive(clap::Args)]
pub(crate) struct HeadlessCommand {
    #[command(subcommand)]
    pub mode: HeadlessMode,
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
#[derive(clap::Subcommand)]
pub(crate) enum HeadlessMode {
    /// Run a single core and capture frames without creating a window (also invoked via `headless --core ...`).
    Core(Box<shinki_emu_headless::Arguments>),
    /// Run the real Manager (library, cores, VFS browser, filters, patches) without an OS window.
    Live(HeadlessLiveArgs),
    /// Render the Manager UI with synthetic data and no OS window.
    Ui(Box<shinki_emu_headless::ui::Arguments>),
    /// Run a live sample translation against the active configured translation provider.
    TestTranslation {
        /// Optional sample line to translate.
        #[arg(long)]
        sample: Option<String>,
    },
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
#[derive(clap::Args)]
pub(crate) struct HeadlessLiveArgs {
    #[arg(long, default_value_t = 1920)]
    pub width: u32,
    #[arg(long, default_value_t = 1080)]
    pub height: u32,
    #[arg(long, default_value_t = 60)]
    pub fps: u32,
    #[arg(long)]
    pub page: Option<String>,
    #[arg(long)]
    pub settings_category: Option<String>,
    #[arg(long, value_parser = ["dark", "light"])]
    pub theme: Option<String>,
    #[arg(long, value_parser = ["zh-CN", "zh-cn", "en", "ja"])]
    pub language: Option<String>,
    #[arg(long, default_value_t = 90)]
    pub settle_frames: u32,
    #[arg(long)]
    pub script: Option<std::path::PathBuf>,
    #[arg(long)]
    pub output: std::path::PathBuf,
    #[arg(long)]
    pub video_out: Option<std::path::PathBuf>,
    #[arg(long)]
    pub save_frames: bool,
    #[arg(long)]
    pub record_all: bool,
    #[arg(long)]
    pub no_gpu: bool,
}

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
#[derive(clap::Subcommand)]
pub(crate) enum ExtensionCommand {
    /// Install or update a local Luau script or extension ZIP. New entries start disabled.
    #[command(name = "extension-install")]
    Install {
        id: String,
        source: std::path::PathBuf,
    },
    /// Install an explicit extension from an HTTPS catalog.
    #[command(name = "extension-fetch")]
    Fetch { id:String, catalog:String },
    /// Import an extension declared in an installed and verified core.
    #[command(name = "extension-from-core")]
    FromCore { id:String, directory:std::path::PathBuf },
    #[command(name = "extension-enable")]
    Enable {
        id: String,
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
    },
    #[command(name = "extension-configure")]
    Configure {
        id: String,
        configuration: std::path::PathBuf,
    },
    #[command(name = "extension-list")]
    List,
}

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
fn main() -> ExitCode {
    #[cfg(target_os = "windows")]
    attach_parent_console();
    let mut raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if raw_args.get(1).and_then(|s| s.to_str()) == Some("headless")
        && let Some(next) = raw_args.get(2).and_then(|s| s.to_str())
        && next.starts_with('-')
        && !matches!(next, "-h" | "--help" | "-V" | "--version")
    {
        raw_args.insert(2, std::ffi::OsString::from("core"));
    }
    let arguments = match Arguments::try_parse_from(raw_args) {
        Ok(arguments) => arguments,
        Err(error) => {
            let success = !error.use_stderr();
            let _ = error.print();
            return ExitCode::from(if success { 0 } else { 1 });
        }
    };
    if let Some(command) = arguments.command {
        return match command {
            Command::Patch { command } => patch_cli::run(command),
            #[cfg(not(target_os = "ios"))]
            Command::Mcp => manager_app::run_mcp(),
            #[cfg(not(target_os = "ios"))]
            Command::CorePackage { command } => manager_app::run_package_command(command),
            #[cfg(not(target_os = "ios"))]
            Command::Headless(command) => match command.mode {
                HeadlessMode::Core(arguments) => shinki_emu_headless::run_manager_cli(*arguments),
                HeadlessMode::Ui(arguments) => shinki_emu_headless::ui::run_cli(*arguments),
                HeadlessMode::Live(arguments) => match manager_app::run_headless_live(arguments) {
                    Ok(report) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report).unwrap_or_default()
                        );
                        ExitCode::SUCCESS
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        ExitCode::FAILURE
                    }
                },
                HeadlessMode::TestTranslation { sample } => {
                    match manager_app::run_test_translation(sample) {
                        Ok(report) => {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&report).unwrap_or_default()
                            );
                            ExitCode::SUCCESS
                        }
                        Err(error) => {
                            eprintln!("{error}");
                            ExitCode::FAILURE
                        }
                    }
                }
            },
            Command::HeadlessUi(arguments) => shinki_emu_headless::ui::run_cli(arguments),
            #[cfg(not(target_os = "ios"))]
            Command::Vfs(arguments) => shinki_emu_headless::vfs::run_cli(arguments),
            Command::Extension(command) => match manager_app::run_extension_command(command) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            },
        };
    }
    shinki_emu_manager_ui_slint::i18n::select_system();
    match manager_app::run_application() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            shinki_emu_manager::platform::report_startup_error(&error.to_string());
            ExitCode::FAILURE
        }
    }
}

/// NativeActivity entry, called on the activity's native thread. Slint's
/// android-activity backend must be installed before `run_application`
/// selects the wgpu-30 renderer; its poll listener forwards lifecycle events.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    use shinki_emu_manager::platform;
    let result = platform::android::initialize(app.clone())
        .map_err(Box::<dyn std::error::Error>::from)
        .and_then(|()| {
            slint::android::init_with_event_listener(app, platform::android::on_poll_event)
                .map_err(Box::<dyn std::error::Error>::from)
        })
        .and_then(|()| manager_app::run_application());
    if let Err(error) = result {
        tracing::error!(
            event = "shinki.emu.android.startup_failed",
            diagnostic_code = "SHINKI_EMU_ANDROID_STARTUP",
            error = %error
        );
        platform::report_startup_error(&error.to_string());
    }
}

/// Target of the ArkTS shell's NAPI `start(filesDir, cacheDir, receipt)`. The Manager
/// runs on its own thread; ArkTS forwards XComponent and ability events.
#[cfg(target_env = "ohos")]
#[unsafe(no_mangle)]
unsafe extern "C" fn shinki_ohos_start(
    files: *const std::ffi::c_char,
    cache: *const std::ffi::c_char,
    receipt: *const u8,
    receipt_len: usize,
) {
    // Slint layouts and Luau extensions recurse deeply; match desktop main threads.
    const UI_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;
    unsafe {
        shinki_emu_manager::platform::ohos::start(
            files,
            cache,
            receipt,
            receipt_len,
            UI_THREAD_STACK_BYTES,
            manager_app::run_application,
        )
    }
}

#[cfg(target_os = "windows")]
fn attach_parent_console() {
    // The release GUI subsystem does not inherit a parent console by default.
    // Attach to the parent console when launched from a terminal (never
    // allocating a new console window when launched from Explorer); redirected
    // standard handles remain intact.
    let _ = unsafe {
        windows::Win32::System::Console::AttachConsole(
            windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
        )
    };
}
