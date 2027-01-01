use crate::{
    metadata_cache, metadata_runtime, platform_secret, text_service::TextReplacementBridge,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use metadata_runtime::{
    MetadataCommand, MetadataCommandKind, MetadataPayload, MetadataRuntime, WorkMetadata,
};
use platform_secret::ManagerSecretStore;
use shinki_emu_core_distribution::core_package;
use shinki_emu_core_host::{FamilyProviderRegistry, NativeOpenRequest, NativeSession};
use shinki_emu_manager::modal_service::ModalBridge;
use shinki_emu_manager::{HostExit, ManagerController, run_manager_with_initial_state};
use shinki_emu_manager_core::model::{
    FamilyEvent, FamilyStatus, KeyCode, KeyModifiers, KeyState, WindowState,
};
use shinki_emu_manager_core::{
    GameRecord, GameRelease, GamepadInput, Library, PlaySessionEndReason, default_vn_preset,
    input_key_code as key_code,
};
use shinki_emu_manager_ui_slint::{AppearanceViewModel, ConfigFieldViewModel, ManagerViewModel};
use shinki_emu_metadata::{
    CoverAsset, MetadataProviderId, MetadataRecord, MetadataRelease, plain_description,
};
use shinki_emu_probe::family::FamilyPluginDescriptor;
use shinki_emu_render::{self as stage_renderer, FrameMailbox, HostWake, ManagerStageRenderer};
use shinki_emu_translation::{SecretResolver, TranslationProfile, TranslationProvider};

mod background;
mod browser;
mod connection_test;
mod controller;
mod core_sources;
mod cores;
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
mod library_lease;
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
mod package_cli;
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
pub(super) use package_cli::run as run_package_command;

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
pub(super) fn run_mcp() -> std::process::ExitCode {
    let lease = match platform_data_dir()
        .and_then(|root| library_lease::LibraryLease::shared(&root))
    {
        Ok(lease) => lease,
        Err(error) => {
            eprintln!("{error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let root = lease.root().to_owned();
    let result = shinki_emu_headless::mcp::manager(move |name, registry| {
        mcp_launch(&root, name, registry)
    });
    drop(lease);
    result
}

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
mod extensions;
mod family_config;
mod file_patch;
mod filters;
mod input;
mod library;
#[cfg(not(any(target_os="android",target_os="ios",target_env="ohos")))]
pub(crate) use library::mcp_launch;
mod metadata;
mod metadata_actions;
mod metadata_auto_link;
mod metadata_sync;
mod model;
mod navigation;
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", not(target_env = "ohos"))
))]
mod optical;
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", not(target_env = "ohos"))
))]
use shinki_emu_manager::platform::{OPTICAL_MEDIA_UNAVAILABLE, OpticalVolume};
mod owner;
mod owner_worker;
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
pub(super) use owner_worker::apply_cli_patch;
mod preferences;
use shinki_emu_probe::cache as probe_cache;
mod probe_worker;
mod recognition;
use recognition::Candidate;
mod render_extent;
mod runtime;
mod self_update;
mod session;
mod snackbar;
mod store;
mod support;
mod translation;
mod view_fields;
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
pub(super) fn run_extension_command(command: crate::ExtensionCommand) -> Result<(), String> {
    extensions::run(command)
}
use session::ActiveFamilySession;
use support::*;

enum MetadataStatus {
    Message(String),
    Error(String),
    ReleaseError(String),
}

impl MetadataStatus {
    fn text(&self) -> &str {
        match self {
            Self::Message(message) | Self::Error(message) | Self::ReleaseError(message) => message,
        }
    }
}

struct PendingMetadata {
    game_id: Option<String>,
    fetching_releases: bool,
}

struct ShinkiEmuManagerController {
    navigation: shinki_emu_manager_domain::LibraryController,
    library: Library,
    registry: owner::FamilyOwner,
    candidates: BTreeMap<String, Candidate>,
    startup_state: background::StartupState,
    native_action: Option<recognition::NativeAction>,
    native_failures: BTreeMap<String, String>,
    configuration_errors: BTreeMap<String, recognition::GameConfigurationError>,
    pending_config_path: Option<family_config::PendingConfigPath>,
    config_path_error: Option<family_config::ConfigPathError>,
    probe_choices: BTreeMap<String, Vec<Candidate>>,
    missing_local_games: BTreeSet<String>,
    diagnostic: String,
    /// The diagnostic text last written by `report_retired_configuration`; new
    /// retired-path notices append while `diagnostic` still equals it.
    retired_diagnostic: Option<String>,
    diagnostic_severity: &'static str,
    plugin_errors: BTreeMap<String, String>,
    data_dir: PathBuf,
    extensions: Option<crate::text_service::ExtensionRuntime>,
    game_roots: Vec<PathBuf>,
    mailbox: FrameMailbox,
    active: Option<owner::ActiveSessionView>,
    active_play_session: Option<String>,
    pending_events: Vec<FamilyEvent>,
    window_state: Option<WindowState>,
    menu_suspended: bool,
    game_viewport: Option<(u32, u32)>,
    #[cfg(target_os = "android")]
    deferred_game_launch: Option<String>,
    host_wake: Option<HostWake>,
    physical_keys: shinki_emu_manager_domain::pad::KeyHolds<input::Source,KeyCode>,
    metadata_catalog: Option<metadata_cache::MetadataCatalog>,
    metadata_sync: metadata_sync::SyncState,
    pinned_releases: BTreeMap<String, GameRelease>,
    filter_settings: shinki_emu_manager_core::FilterSettings,
    last_scan: Option<background::ScanSummary>,
    filter_selected_stage: usize,
    filter_previous: Option<(shinki_emu_manager_core::FilterSettings, usize)>,
    filter_rollback: Option<(shinki_emu_manager_core::FilterSettings, usize)>,
    input_mapping: shinki_emu_manager_core::InputMapping,
    appearance: shinki_emu_manager_core::AppearanceSettings,
    session_mapping: Option<shinki_emu_manager_core::InputMapping>,
    defaults_plugin: Option<String>,
    metadata: MetadataRuntime,
    metadata_sequence: u64,
    metadata_status: BTreeMap<String, MetadataStatus>,
    pending_metadata: BTreeMap<String, PendingMetadata>,
    match_candidates: BTreeMap<String, (String, MetadataRecord)>,
    /// Games waiting for an automatic VNDB search, submitted one at a time.
    auto_link_queue: VecDeque<String>,
    auto_link: Option<metadata_auto_link::AutoLinkRequest>,
    /// Games whose automatic search already ran; persisted, never retried.
    auto_link_attempted: BTreeSet<String>,
    metadata_tokens: BTreeMap<String, String>,
    metadata_tokens_loaded: bool,
    sensitive_covers: bool,
    /// User preference for primary metadata provider: "auto" | "nextmoe" | "vndb".
    primary_metadata_provider: String,
    bangumi_play_status: String,
    bangumi_rating: i32,
    bangumi_note: String,
    releases: BTreeMap<String, Vec<MetadataRelease>>,
    translation_enabled: bool,
    translation_models: Vec<String>,
    translation_status: String,
    /// Card id (empty for an unsaved card) the model list and status belong to.
    translation_test_for: String,
    /// Bumped by every successful card save.
    translation_saved: u32,
    connection_test: Option<connection_test::ConnectionTest>,
    core_downloads: shinki_emu_core_distribution::core_download::CoreDownloads,
    core_sources: core_sources::State,
    core_replacement: Option<cores::PendingReplacement>,
    /// Last download error of each core, by plugin id, until it is retried.
    core_failures: BTreeMap<String, String>,
    core_download_sources: BTreeMap<String, String>,
    core_batch: Option<cores::CoreBatch>,
    held_controls: BTreeSet<String>,
    key_modifiers: KeyModifiers,
    pointer_position: (f32, f32),
    action_message: String,
    contacts: shinki_emu_input::GameContacts,
    back_serial: u32,
    action_serial: u32,
    patch_job: Option<file_patch::PatchJob>,
    patch_import: Option<file_patch::PendingImport>,
    patch_state: shinki_emu_manager_ui_slint::PatchStateViewModel,
    patch_release_mismatch: bool,
    patch_game_id: Option<String>,
    patch_query: String,
    patch_link_filter: String,
    patch_sequence: u64,
    snackbar: snackbar::Snackbar,
    pending_library_refresh: Option<background::LibraryRefresh>,
    pending_scan_roots: BTreeMap<PathBuf, bool>,
    library_scan: Option<background::LibraryScan>,
    prepare_progress: Option<owner::PrepareProgress>,
    scan_cancel: Option<shinki_emu_manager_core::NativeCancellation>,
    #[cfg(any(
        windows,
        target_os = "macos",
        all(target_os = "linux", not(target_env = "ohos"))
    ))]
    optical_games: BTreeMap<String, optical::OpticalGame>,
    #[cfg(any(
        windows,
        target_os = "macos",
        all(target_os = "linux", not(target_env = "ohos"))
    ))]
    opened_optical: BTreeMap<PathBuf, OpticalVolume>,
    #[cfg(target_os = "android")]
    saf_paths: BTreeMap<String, PathBuf>,
    last_excluded: Option<String>,
    key_capture: Option<input::KeyCapture>,
    store: store::StoreRuntime,
    self_update: self_update::State,
    #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
    _library_lease: library_lease::LibraryLease,
}

impl Drop for ShinkiEmuManagerController {
    fn drop(&mut self) {
        // A download task may already be publishing synchronously. Do not
        // release the desktop library lease while that publisher runs.
        #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
        if let Err(error) = self.core_downloads.shutdown_and_wait() {
            tracing::error!(event = "shinki.emu.manager.core_download_shutdown_failed", diagnostic_code = %error);
        }
        if let Some(cancel) = &self.scan_cancel {
            cancel.cancel();
        }
        if let Some(mut job) = self.patch_job.take() {
            job.cancel();
            if let Err(error) = job.join() {
                tracing::error!(event = "shinki.emu.manager.patch_shutdown_failed", diagnostic_code = %error);
            }
        }
        if let Err(error) = self.close_active(PlaySessionEndReason::Shutdown) {
            tracing::error!(event = "shinki.emu.manager.shutdown_failed", diagnostic_code = %error);
        }
        if let Err(error) = self.registry.shutdown() {
            tracing::error!(event = "shinki.emu.manager.owner_shutdown_failed", diagnostic_code = %error);
        }
        if let Err(error) = self.finish_play_session(PlaySessionEndReason::Shutdown) {
            tracing::error!(event = "shinki.emu.manager.play_shutdown_failed", diagnostic_code = %error);
        }
    }
}

fn initialize_network_crypto() {
    static INITIALIZE: std::sync::Once = std::sync::Once::new();
    INITIALIZE.call_once(|| {
        // reqwest 0.13/platform-verifier uses AWS-LC. VNDB's vn-core still
        // enables reqwest 0.12's ring backend, so feature inference is ambiguous.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        }
    });
}

pub(super) fn run_application() -> Result<(), Box<dyn std::error::Error>> {
    initialize_network_crypto();
    shinki_emu_manager::startup::begin();
    let data_dir = platform_data_dir()?;
    fs::create_dir_all(&data_dir)?;
    let filter = match std::env::var("RUST_LOG") {
        Ok(filter) => filter,
        Err(std::env::VarError::NotPresent) => "info".to_owned(),
        Err(error) => return Err(error.into()),
    };
    shinki_emu_manager::diagnostics::install(&data_dir.join("diagnostics"), &filter)?;
    shinki_emu_manager::startup::mark("process_entry");
    let result = (|| {
        let mailbox = FrameMailbox::new();
        let controller = ShinkiEmuManagerController::open(mailbox.clone())?;
        shinki_emu_manager::startup::mark("cached_controller_ready");
        let exit = run_manager_with_initial_state(
            controller,
            ManagerStageRenderer::new(
                mailbox,
                shinki_emu_manager::filter_platform::configured_dxc_path(),
                shinki_emu_manager::filter_platform::options(),
            ),
            false,
        )?;
        if matches!(exit, HostExit::Restart) {
            shinki_emu_manager::platform::restart()?;
        }
        Ok(())
    })();
    if let Err(error) = &result {
        tracing::error!(
            event = "shinki.emu.manager.fatal",
            diagnostic_code = "SHINKI_EMU_MANAGER_STARTUP_FAILED",
            error = %error
        );
    }
    result
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
pub(super) fn run_headless_live(
    args: crate::HeadlessLiveArgs,
) -> Result<shinki_emu_manager::HeadlessLiveReport, Box<dyn std::error::Error>> {
    initialize_network_crypto();
    shinki_emu_manager::startup::begin();
    let data_dir = platform_data_dir()?;
    fs::create_dir_all(&data_dir)?;
    let filter = match std::env::var("RUST_LOG") {
        Ok(filter) => filter,
        Err(std::env::VarError::NotPresent) => "warn".to_owned(),
        Err(error) => return Err(error.into()),
    };
    shinki_emu_manager::diagnostics::install(&data_dir.join("diagnostics"), &filter)?;
    let actions: Vec<shinki_emu_manager::LiveAction> = match &args.script {
        Some(path) => serde_json::from_slice(&fs::read(path)?)?,
        None => Vec::new(),
    };
    let mailbox = FrameMailbox::new();
    let controller = ShinkiEmuManagerController::open(mailbox.clone())?;
    let mut renderer = ManagerStageRenderer::new(
        mailbox,
        shinki_emu_manager::filter_platform::configured_dxc_path(),
        shinki_emu_manager::filter_platform::options(),
    );
    if !args.no_gpu {
        if let Err(error) = renderer.enable_offscreen_wgpu() {
            eprintln!("headless-live offscreen WGPU unavailable, using CPU stage: {error}");
        }
    }
    let config = shinki_emu_manager::HeadlessLiveConfig {
        width: args.width,
        height: args.height,
        fps: args.fps,
        page: args.page,
        settings_category: args.settings_category,
        theme: args.theme,
        language: args.language,
        settle_frames: args.settle_frames,
        output: args.output,
        video_out: args.video_out,
        save_frames: args.save_frames,
        record_all: args.record_all,
        actions,
    };
    Ok(shinki_emu_manager::run_manager_headless(
        controller, renderer, config,
    )?)
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
pub(super) fn run_test_translation(
    sample: Option<String>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    initialize_network_crypto();
    let mailbox = FrameMailbox::new();
    let controller = ShinkiEmuManagerController::open(mailbox)?;
    let profile = controller
        .profile()?
        .ok_or("no active translation provider configured")?;
    let secrets: std::sync::Arc<dyn SecretResolver> =
        std::sync::Arc::new(ManagerSecretStore::open().map_err(|error| error.to_string())?);
    let client = shinki_emu_translation::TranslationClient::new(profile.clone(), secrets)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let input = sample
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("おはよう、今日もいい天気だね。");
    let result = runtime.block_on(client.test_translation(input))?;
    Ok(serde_json::json!({
        "provider": result.provider_identity,
        "base_url": profile.base_url,
        "openai_api": profile.openai_api,
        "model": profile.model,
        "target_language": profile.target_language,
        "latency_ms": result.latency_ms,
        "sample": input,
        "translated": result.translated,
    }))
}
