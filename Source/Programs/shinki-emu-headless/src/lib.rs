//! Windowless native ABI host. Input messages reuse the pinned Roukaku protocol.
pub mod capture;
mod files;
#[cfg(feature = "mcp")]
pub mod mcp;
mod script;
#[cfg(feature = "manager-ui")]
pub mod ui;

use clap::Args;
use roukaku_headless_protocol::TICK_DURATION_NS;
use serde::Serialize;
use shinki_emu_abi as abi;
use shinki_emu_render::OffscreenStage;
use shinki_emu_core_host::{
    LoadedFamilyPlugin, NativeOpenRequest, NativeSession, no_host_services,
};
use shinki_emu_manager_core::{NativeCancellation, model::*};
use std::{
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

pub type Result<T, E = Error> = std::result::Result<T, E>;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Run(String),
    #[error("assertion failed: {0}")]
    Assertion(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Image(#[from] image::ImageError),
    #[error(transparent)]
    Core(#[from] FamilyError),
}
impl Error {
    pub fn exit_code(&self) -> u8 {
        if matches!(self, Self::Assertion(_)) {
            3
        } else {
            1
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct Arguments {
    /// Path to a core ZIP, unpacked core directory, or shared library.
    #[arg(long)]
    pub core: String,
    /// Source game. Copied into an isolated temporary directory before open.
    #[arg(long)]
    pub game_dir: PathBuf,
    #[arg(long, default_value_t = 60)]
    pub frames: u64,
    /// Minimum presentation timeline length in milliseconds (60 Hz host samples).
    #[arg(long)]
    pub duration_ms: Option<u64>,
    #[arg(long)]
    pub output: PathBuf,
    /// Offer the regular Manager GPU Scene service on a hardware offscreen target.
    #[arg(long)]
    pub gpu_scene: bool,
    /// Exercise a core's optional render FPS limit without a display clock.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=240))]
    pub core_fps_limit: Option<u32>,
    /// Request a new render extent after opening the core (for example 960x540).
    #[arg(long, value_parser = parse_render_extent)]
    pub core_render_extent: Option<(u32, u32)>,
    /// Export a relative directory from the isolated game after successful close.
    #[arg(long, value_parser = files::relative_game_directory)]
    pub copy_out: Option<PathBuf>,
    /// Capture host presentation sample numbers, starting at 1.
    #[arg(long, value_delimiter = ',')]
    pub capture_frame: Vec<u64>,
    #[arg(long, value_delimiter = ',')]
    pub capture_ms: Vec<u64>,
    /// Directory containing identically named checkpoint PNG files.
    #[arg(long)]
    pub baseline: Option<PathBuf>,
    /// Exact canonical pixel SHA-256 required for the final frame.
    #[arg(long)]
    pub baseline_hash: Option<String>,
    #[arg(long, default_value_t = 0)]
    pub max_channel_delta: u8,
    /// Fraction of pixels allowed to exceed max-channel-delta.
    #[arg(long, default_value_t = 0.0)]
    pub changed_pixel_ratio: f64,
    /// JSON array of roukaku.user_input_sequence.v1 InputMessage values.
    #[arg(long)]
    pub script: Option<PathBuf>,
    /// JSON array of Manager ConfigEntry values.
    #[arg(long)]
    pub configuration: Option<PathBuf>,
    #[arg(long, default_value_t = 30000)]
    pub startup_timeout_ms: u64,
    /// Acknowledge single-button notices without text input in this isolated run.
    #[arg(long)]
    pub ack_single_button_modals: bool,
    /// Explicit test endpoint; requires core support and never falls back to native audio.
    #[arg(long, value_parser = ["nullaudiodevice"])]
    pub audio_device: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RunReport {
    pub schema: &'static str,
    pub core: String,
    pub abi: &'static str,
    pub clock: &'static str,
    pub audio_device: String,
    pub presented_samples: u64,
    pub acquired_frames: u64,
    /// Distinct observed outputs, not VM ticks or physical presentations.
    pub output_frames: OutputFrames,
    pub gpu_scene_requested: bool,
    pub gpu_scene_offered: bool,
    pub gpu_scene_unavailable_reason: Option<String>,
    pub consumed_input_messages: usize,
    pub final_pixel_hash: String,
    pub captures: Vec<capture::Capture>,
}

#[derive(Clone, Copy, Default, Debug, Serialize)]
pub struct OutputFrames {
    pub cpu_lease: u64,
    pub native_raster: u64,
    pub gpu_scene: u64,
}

// Keep this owner alive until AFTER NativeSession is closed, including early returns.
fn offscreen(requested: bool, epoch: u64) -> (Option<OffscreenStage>, Option<String>) {
    if !requested {
        return (None, None);
    }
    match OffscreenStage::new(epoch) {
        Ok(stage) => (Some(stage), None),
        Err(reason) => {
            eprintln!("Headless GPU unavailable; retaining CPU transport: {reason}");
            (None, Some(reason))
        }
    }
}

pub use run_cli as run_manager_cli;

pub fn run_cli(arguments: Arguments) -> ExitCode {
    if let Err(error) = files::prepare_output(
        &arguments.game_dir,
        &arguments.output,
        arguments.baseline.as_deref(),
    ) {
        eprintln!("{error}");
        return ExitCode::from(error.exit_code());
    }
    if std::env::var_os("SHINKI_HEADLESS_ISOLATED_CHILD").is_none() {
        return match isolated_process(arguments.audio_device.as_deref()) {
            Ok(status) => {
                let code = status
                    .code()
                    .and_then(|code| u8::try_from(code).ok())
                    .unwrap_or(1);
                let failure = arguments.output.join("failure.json");
                if !status.success() && !failure.exists() {
                    let diagnostic = serde_json::json!({"error":format!("native child terminated: {status}"),"exit_code":code});
                    if let Err(error) = std::fs::write(
                        failure,
                        serde_json::to_vec_pretty(&diagnostic).expect("serializable failure"),
                    ) {
                        eprintln!("cannot write failure report: {error}");
                    }
                }
                ExitCode::from(code)
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    // Match Manager's native owner stack without starting Slint or an event loop.
    let output = arguments.output.clone();
    let result = std::thread::Builder::new()
        .name("shinki-headless-owner".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || run(arguments));
    match result {
        Ok(thread) => match thread.join() {
            Ok(Ok(report)) => {
                println!(
                    "{}",
                    serde_json::to_string(&report).expect("serializable report")
                );
                ExitCode::SUCCESS
            }
            Ok(Err(error)) => {
                eprintln!("{error}");
                if let Err(write_error) = std::fs::create_dir_all(&output).and_then(|()| std::fs::write(output.join("failure.json"),
                    serde_json::to_vec_pretty(&serde_json::json!({"error":error.to_string(),"exit_code":error.exit_code()})).expect("serializable failure"))) {
                    eprintln!("cannot write failure report: {write_error}");
                }
                ExitCode::from(error.exit_code())
            }
            Err(_) => {
                eprintln!("headless owner panicked");
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn isolated_process(audio_device: Option<&str>) -> Result<std::process::ExitStatus> {
    let root = tempfile::Builder::new()
        .prefix("shinki-headless-process-")
        .tempdir()?;
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.args(std::env::args_os().skip(1));
    command.env("SHINKI_HEADLESS_ISOLATED_CHILD", "1");
    command.env_remove("SHINKI_HEADLESS_AUDIO_DEVICE");
    if let Some(device) = audio_device {
        command.env("SHINKI_HEADLESS_AUDIO_DEVICE", device);
    }
    // Native producers often hold large VM boot temporaries too. Set their
    // default stack before std caches RUST_MIN_STACK in the isolated process.
    let native_stack = std::env::var("RUST_MIN_STACK")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(8 * 1024 * 1024)
        .max(8 * 1024 * 1024);
    command.env("RUST_MIN_STACK", native_stack.to_string());
    for variable in [
        "APPDATA",
        "LOCALAPPDATA",
        "USERPROFILE",
        "HOME",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "TEMP",
        "TMP",
    ] {
        let path = root.path().join(variable);
        std::fs::create_dir(&path)?;
        command.env(variable, path);
    }
    // Environment is set on the child before any core thread starts. No process-global
    // environment mutation races with native workers, and all managed storage is temporary.
    Ok(command.status()?)
}

fn run(arguments: Arguments) -> Result<RunReport> {
    if arguments.frames == 0
        || arguments.startup_timeout_ms == 0
        || !(0.0..=1.0).contains(&arguments.changed_pixel_ratio)
    {
        return Err(Error::Run(
            "frames/timeout must be positive; changed-pixel-ratio must be in 0..=1".into(),
        ));
    }
    let messages = script::load(arguments.script.as_deref())?;
    let ticks = arguments
        .frames
        .max(ms_ticks(arguments.duration_ms.unwrap_or(0))?)
        .max(script::end_tick(&messages)?)
        .max(1);
    let mut captures = std::collections::BTreeSet::new();
    for frame in &arguments.capture_frame {
        if *frame == 0 || *frame > ticks {
            return Err(Error::Run("capture-frame outside run timeline".into()));
        }
        captures.insert(*frame);
    }
    for ms in &arguments.capture_ms {
        let frame = ms_ticks(*ms)?.max(1);
        if frame > ticks {
            return Err(Error::Run("capture-ms outside run timeline".into()));
        }
        captures.insert(frame);
    }
    captures.insert(ticks);
    files::prepare_output(
        &arguments.game_dir,
        &arguments.output,
        arguments.baseline.as_deref(),
    )?;
    // Never copy a game into its own descendant, and never expose the source to a core.
    let private = tempfile::Builder::new()
        .prefix("shinki-headless-")
        .tempdir()?;
    let game = private.path().join("game");
    files::copy_game(&arguments.game_dir, &game)?;
    let extracted = private.path().join("core");
    let library = files::library(&PathBuf::from(&arguments.core), &extracted)?;
    let mut plugin = LoadedFamilyPlugin::load_for_game(library, &game)
        .map_err(|error| Error::Run(error.to_string()))?;
    let legacy_audio = arguments
        .audio_device
        .as_ref()
        .filter(|_| !plugin.extensions().contains(&FamilyExtension::AudioOutput));
    if let Some(device) = legacy_audio
        && !plugin.configuration().iter().any(|field| {
            field.id == "headless_audio_device"
                && matches!(&field.kind, ConfigKind::Enum { choices } if choices.contains(device))
        })
    {
        return Err(Error::Run(
            "core does not support the requested headless audio device".into(),
        ));
    }
    let game_path = game
        .to_str()
        .ok_or_else(|| Error::Run("game path must be UTF-8".into()))?
        .to_owned();
    let mut configuration = arguments
        .configuration
        .as_ref()
        .map(|path| -> Result<Vec<ConfigEntry>> {
            Ok(serde_json::from_slice(&std::fs::read(path)?)?)
        })
        .transpose()?
        .unwrap_or_default();
    if let Some(device) = legacy_audio {
        configuration.retain(|entry| entry.id != "headless_audio_device");
        configuration.push(ConfigEntry {
            id: "headless_audio_device".into(),
            value: ConfigValue::Enum(device.clone()),
        });
    }
    if plugin
        .configuration()
        .iter()
        .any(|field| field.id == "save_root" && matches!(field.kind, ConfigKind::String { .. }))
    {
        let saves = private.path().join("saves");
        std::fs::create_dir(&saves)?;
        configuration.retain(|entry| entry.id != "save_root");
        configuration.push(ConfigEntry {
            id: "save_root".into(),
            value: ConfigValue::String(
                saves
                    .to_str()
                    .ok_or_else(|| Error::Run("save path must be UTF-8".into()))?
                    .into(),
            ),
        });
    }
    use shinki_emu_probe::family::FamilyExtension;
    if arguments.core_fps_limit.is_some()
        && !plugin.extensions().contains(&FamilyExtension::FramePacing)
    {
        return Err(Error::Run("core does not support frame pacing".into()));
    }
    if arguments.core_render_extent.is_some_and(|extent| {
        !plugin
            .extensions()
            .contains(&FamilyExtension::DynamicRenderExtent)
            || plugin
                .manager_descriptor()
                .render
                .as_ref()
                .is_none_or(|support| !support.contains(extent))
    }) {
        return Err(Error::Run(
            "core does not support the requested dynamic render extent".into(),
        ));
    }
    let epoch = allocate_session_epoch()?;
    let (mut stage, unavailable_reason) = offscreen(arguments.gpu_scene, epoch);
    let mut window = files::HeadlessWindow::new(epoch);
    window.ack_single_button_modals = arguments.ack_single_button_modals;
    let mut session = plugin.open(open_request(
        &window,
        epoch,
        game_path,
        configuration,
        arguments.audio_device.is_some(),
        stage.as_ref().and_then(OffscreenStage::service),
    ))?;
    let result = (|| {
        if let Some(fps) = arguments.core_fps_limit {
            session.update_frame_pacing(abi::FramePacingHint {
                minimum_interval_ns: 1_000_000_000u64.div_ceil(u64::from(fps)),
                ..abi::FramePacingHint::default()
            })?;
        }
        if let Some((width, height)) = arguments.core_render_extent {
            session.request_render_extent(width, height)?;
        }
        execute(&mut session, stage.as_mut(), unavailable_reason, &arguments, ticks, &captures, &messages)
    })();
    let closed = session.close();
    drop(session);
    drop(stage); // Release retained frames/assets before shutting down module resources.
    let shutdown = plugin.shutdown();
    let report = result?;
    closed?;
    shutdown?;
    if let Some(directory) = &arguments.copy_out {
        files::export_game_directory(&game, directory, &arguments.output)?;
    }
    std::fs::write(
        arguments.output.join("run.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(report)
}

fn open_request(
    window: &files::HeadlessWindow,
    epoch: u64,
    game_path: String,
    configuration: Vec<ConfigEntry>,
    null_audio: bool,
    gpu_scene: Option<GpuServices>,
) -> NativeOpenRequest {
    let cancellation = NativeCancellation::new(epoch);
    let mut host = no_host_services(&cancellation);
    host.window = window.service();
    NativeOpenRequest {
        null_audio,
        game_path,
        session_epoch: epoch,
        configuration,
        initial_window: WindowState {
            width: 1280,
            height: 720,
            scale_factor: 1.0,
            focused: true,
            visible: true,
            suspended: false,
        },
        host,
        text_async: None,
        caption: None,
        view: None,
        gpu_scene,
        cancellation,
        render_extent: None,
    }
}

fn parse_render_extent(value: &str) -> std::result::Result<(u32, u32), String> {
    value
        .split_once('x')
        .and_then(|(width, height)| Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?)))
        .filter(|(width, height)| *width > 0 && *height > 0)
        .ok_or_else(|| "expected a nonzero WIDTHxHEIGHT".into())
}

pub(crate) fn ms_ticks(ms: u64) -> Result<u64> {
    ms.checked_mul(1_000_000)
        .map(|ns| ns.div_ceil(TICK_DURATION_NS))
        .ok_or_else(|| Error::Run("timeline overflows".into()))
}

fn next_sample_due(due: Instant, now: Instant) -> Result<Instant> {
    let period = Duration::from_nanos(TICK_DURATION_NS);
    // Keep the 60 Hz phase through normal jitter. After a missed interval,
    // resume from now so we never replay a backlog of inputs after suspend.
    let base = if now.saturating_duration_since(due) >= period {
        now
    } else {
        due
    };
    base.checked_add(period)
        .ok_or_else(|| Error::Run("timeline overflows".into()))
}

#[test]
fn sample_clock_preserves_phase_and_discards_suspend_backlog() {
    let due = Instant::now();
    let period = Duration::from_nanos(TICK_DURATION_NS);
    let jitter = Duration::from_millis(2);
    assert_eq!(next_sample_due(due, due + jitter).unwrap(), due + period);
    let resumed = due + Duration::from_secs(3600);
    let next = next_sample_due(due, resumed).unwrap();
    assert_eq!(next, resumed + period);
    assert_eq!(next_sample_due(next, next + jitter).unwrap(), next + period);
}

struct Timeline<'a> {
    session: &'a mut NativeSession,
    due: Instant,
    latest: Option<FrameLease>,
    displayed: Option<(FrameIdentity, FrameInfo)>,
    stage: Option<&'a mut OffscreenStage>,
    counts: OutputFrames,
    acquired: u64,
}
impl<'a> Timeline<'a> {
    fn start(session: &'a mut NativeSession, stage: Option<&'a mut OffscreenStage>, timeout: u64) -> Result<Self> {
        if let Some(s) = &stage { s.commit_open().map_err(Error::Run)?; }
        let mut timeline = Timeline {
            session,
            due: Instant::now(),
            latest: None,
            displayed: None,
            stage,
            counts: OutputFrames::default(),
            acquired: 0,
        };
        let startup = Instant::now();
        while timeline.displayed.is_none() {
            timeline.poll()?;
            if startup.elapsed() >= Duration::from_millis(timeout) {
                return Err(Error::Run(
                    "timed out waiting for the first completed output frame".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        timeline.due = Instant::now();
        Ok(timeline)
    }
    fn send(&mut self, event: &roukaku_headless_protocol::PhysicalInput) -> Result<()> {
        let (identity, info) = self.displayed()?;
        let events = script::events(event, identity, info)?;
        self.session.input(&events, Some(identity))?;
        Ok(())
    }
    fn poll(&mut self) -> Result<()> {
        let state = self.session.state()?;
        if state.state == abi::SESSION_FAILED {
            return Err(Error::Run(format!(
                "core failed: {}: {}",
                String::from_utf8_lossy(&state.error.code[..state.error.code_len as usize]),
                String::from_utf8_lossy(&state.error.message[..state.error.message_len as usize])
            )));
        }
        if let Some(stage) = self.stage.as_mut()
            && stage.has_scene_output().map_err(Error::Run)?
        {
            if let Some((identity, info)) = stage.poll().map_err(Error::Run)?
                && self.displayed.map(|f| f.0) != Some(identity)
            {
                self.latest = None;
                self.displayed = Some((identity, info));
                self.acquired += 1;
                if stage.native_scene() { self.counts.gpu_scene += 1; }
                else { self.counts.native_raster += 1; }
            }
            return Ok(());
        }
        if let FramePoll::Ready(frame) = self.session.acquire_frame(self.latest.as_ref().map(|f| f.identity))? {
            if let Some(stage) = &self.stage { stage.publish_cpu_lease(frame.clone()).map_err(Error::Run)?; }
            self.displayed = Some((frame.identity, frame.info));
            self.counts.cpu_lease += 1;
            self.latest = Some(frame);
            self.acquired += 1;
        }
        Ok(())
    }
    fn displayed(&self) -> Result<(FrameIdentity, FrameInfo)> {
        self.displayed.ok_or_else(|| Error::Run("core produced no displayed frame".into()))
    }

    fn frame(&self) -> Result<FrameLease> {
        if let Some(frame) = &self.latest { return Ok(frame.clone()); }
        let (identity, _) = self.displayed()?;
        self.stage.as_ref().ok_or_else(|| Error::Run("no output texture".into()))?
            .capture(identity).map_err(Error::Run)
    }
    fn advance(&mut self) -> Result<()> {
        while Instant::now() < self.due {
            self.poll()?;
            std::thread::sleep(
                self.due
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(2)),
            );
        }
        self.poll()?;
        self.due = next_sample_due(self.due, Instant::now())?;
        Ok(())
    }
}

fn execute(
    session: &mut NativeSession,
    stage: Option<&mut OffscreenStage>,
    unavailable_reason: Option<String>,
    args: &Arguments,
    ticks: u64,
    captures: &std::collections::BTreeSet<u64>,
    messages: &[roukaku_headless_protocol::InputMessage],
) -> Result<RunReport> {
    let mut timeline = Timeline::start(session, stage, args.startup_timeout_ms)?;
    let mut report = RunReport {
        schema: "shinki.emu.headless_run.v1",
        core: args.core.clone(),
        abi: "shinki.emu.native.c.v4",
        clock: "60hz_host_observation_native_owned_game_time",
        audio_device: args.audio_device.clone().unwrap_or_else(|| "native".into()),
        presented_samples: ticks,
        acquired_frames: 0,
        output_frames: OutputFrames::default(),
        gpu_scene_requested: args.gpu_scene,
        gpu_scene_offered: timeline.stage.is_some(),
        gpu_scene_unavailable_reason: unavailable_reason,
        consumed_input_messages: 0,
        final_pixel_hash: String::new(),
        captures: vec![],
    };
    let mut index = 0;
    let mut wait_until = 0;
    for tick in 0..=ticks {
        timeline.advance()?;
        while index < messages.len() && messages[index].tick <= tick && tick >= wait_until {
            let event = &messages[index].event;
            match event {
                roukaku_headless_protocol::PhysicalInput::AdvanceTicks { count } => {
                    wait_until = tick + u64::from(*count)
                }
                roukaku_headless_protocol::PhysicalInput::Checkpoint { id } => {
                    report
                        .captures
                        .push(capture::save(&timeline.frame()?, id, tick, args)?);
                }
                roukaku_headless_protocol::PhysicalInput::Await {
                    observation,
                    timeout_ticks,
                    ..
                } => {
                    // Await consumes host samples but leaves capture-frame scheduling intact.
                    if !script::matches(&timeline, observation)? {
                        let deadline = messages[index].tick + u64::from(*timeout_ticks);
                        if tick >= deadline {
                            return Err(Error::Assertion(format!(
                                "await timed out at sample {tick}"
                            )));
                        }
                        break;
                    }
                }
                _ => {
                    timeline.send(event)?;
                }
            }
            index += 1;
        }
        if captures.contains(&tick) {
            report.captures.push(capture::save(
                &timeline.frame()?,
                &format!("frame-{tick:06}"),
                tick,
                args,
            )?);
        }
    }
    if index != messages.len() {
        return Err(Error::Assertion(
            "script did not finish within the requested timeline; increase --frames/--duration-ms"
                .into(),
        ));
    }
    report.acquired_frames = timeline.acquired;
    report.output_frames = timeline.counts;
    report.consumed_input_messages = index;
    report.final_pixel_hash = capture::pixel_hash(&timeline.frame()?)?;
    if let Some(expected) = &args.baseline_hash
        && *expected != report.final_pixel_hash
    {
        return Err(Error::Assertion(format!(
            "final hash {} != {expected}",
            report.final_pixel_hash
        )));
    }
    Ok(report)
}
