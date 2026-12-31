//! One session per stdio server. Only the owner thread touches native objects.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::ImageEncoder;
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig},
    service::{RequestContext, RoleServer},
    tool, tool_handler, tool_router,
};
use roukaku_headless_protocol::{
    ButtonState, InputMessage, PhysicalInput as Input, PointerButton, USER_INPUT_SEQUENCE_SCHEMA,
};
use shinki_emu_core_host::FamilyProviderRegistry;
use std::{path::Path, sync::mpsc};
use tokio::sync::oneshot;

/// Config snippets for clients launching the installed Manager over stdio.
pub fn client_config(executable: &str) -> (String, String) {
    let command = serde_json::json!(executable);
    let toml = format!("[mcp_servers.shinkiemu]\ncommand = {command}\nargs = [\"mcp\"]");
    let json = serde_json::json!({
        "mcpServers": { "shinkiemu": { "command": command, "args": ["mcp"] } }
    });
    (toml, format!("{json:#}"))
}

pub struct Launch {
    pub directory: PathBuf,
    pub plugin: String,
    pub configuration: Vec<ConfigEntry>,
}
type Resolver = fn(&str, &mut FamilyProviderRegistry) -> std::result::Result<Launch, String>;
pub fn standalone(
    core: PathBuf,
) -> impl Fn(&str, &mut FamilyProviderRegistry, &Path) -> Result<Launch> {
    move |game, registry, temp| {
        let directory = std::fs::canonicalize(game)?;
        let library = files::library(&core, &temp.join("core"))?;
        let p = LoadedFamilyPlugin::load_for_game(library, &directory).map_err(err)?;
        let plugin = p.manager_descriptor().plugin_id.clone();
        registry.register_provider(p).map_err(err)?;
        Ok(Launch {
            directory,
            plugin,
            configuration: vec![],
        })
    }
}
pub fn manager(resolve: Resolver) -> ExitCode {
    serve(move |game, registry, _| resolve(game, registry).map_err(Error::Run))
}
fn err(e: impl std::fmt::Display) -> Error {
    Error::Run(e.to_string())
}
#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Open {
    /// Select nullaudiodevice for clocked silent playback. Omit for normal playback.
    audio_device: Option<String>,
    /// Manager library ID or exact title. For standalone use an absolute game directory.
    game: String,
    /// Opt in to the regular Manager GPU Scene service on an offscreen target.
    #[serde(default)]
    gpu_scene: bool,
    /// Record physical inputs for CLI replay. game_close returns the JSON script.
    #[serde(default)]
    record: bool,
}
#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Computer {
    /// Ordered actions on the current game only. Use screenshot to observe without input.
    actions: Vec<Action>,
    /// Optional checkpoint name for the returned frame in a recorded script.
    checkpoint: Option<String>,
}
#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Screenshot,
    Move {
        x: u32,
        y: u32,
    },
    Click {
        x: u32,
        y: u32,
        button: Option<Mouse>,
    },
    Keypress {
        key: String,
    },
    Scroll {
        delta_x: i32,
        delta_y: i32,
    },
    Wait {
        duration_ms: u32,
    },
}
#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "lowercase")]
enum Mouse {
    Left,
    Right,
    Middle,
}
mod media;
use media::{Clip, Listen};
enum Op {
    Listen(Listen),
    Watch(Clip, bool),
    Open(Open),
    Act(Computer),
    Close,
}
type Reply = oneshot::Sender<CallToolResult>;
type Command = (Op, Reply);
#[derive(Clone)]
struct Bridge {
    tx: mpsc::SyncSender<Command>,
    tool_router: ToolRouter<Self>,
}
impl Bridge {
    async fn request(&self, op: Op) -> CallToolResult {
        let (tx, rx) = oneshot::channel();
        if self.tx.try_send((op, tx)).is_err() {
            return failure("game owner busy or unavailable");
        }
        rx.await.unwrap_or_else(|_| failure("game owner stopped"))
    }
}
fn failure(reason: impl ToString) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(reason.to_string())])
}
#[tool_router]
impl Bridge {
    #[tool(
        description = "Open one game and see the first screen. Saves behave like normal play. Close before switching games."
    )]
    async fn game_open(&self, Parameters(o): Parameters<Open>) -> CallToolResult {
        self.request(Op::Open(o)).await
    }
    #[tool(
        description = "Operate the game with pixel coordinates from the last screenshot (origin top left), then see the new screen. Use physical keys such as Space, Enter, ArrowDown. Wait briefly during transitions."
    )]
    async fn game_computer(
        &self,
        Parameters(a): Parameters<Computer>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        // Drop this request's receiver on cancellation. The owner releases any
        // down event before accepting the next command, without closing the game.
        tokio::select! {
            _ = context.ct.cancelled() => failure("cancelled"),
            response = self.request(Op::Act(a)) => response,
        }
    }
    #[tool(
        description = "Return recent played host audio as 48 kHz stereo PCM WAV, up to 5000 ms."
    )]
    async fn game_listen(&self, Parameters(a): Parameters<Listen>) -> CallToolResult {
        self.request(Op::Listen(a)).await
    }
    #[tool(
        description = "Sample upcoming game screens as ordered PNG thumbnails with timing metadata."
    )]
    async fn game_watch(
        &self,
        Parameters(a): Parameters<Clip>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        tokio::select! { _=context.ct.cancelled()=>failure("cancelled"), r=self.request(Op::Watch(a,false))=>r }
    }
    #[tool(
        description = "Sample upcoming screens, session state and matching played WAV audio when available."
    )]
    async fn game_observe(
        &self,
        Parameters(a): Parameters<Clip>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        tokio::select! { _=context.ct.cancelled()=>failure("cancelled"), r=self.request(Op::Watch(a,true))=>r }
    }
    #[tool(
        description = "Close the game. If recording, returns a JSON array for headless run --script."
    )]
    async fn game_close(&self) -> CallToolResult {
        self.request(Op::Close).await
    }
}
#[tool_handler(router=self.tool_router)]
impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
}

fn play(
    resolve: &impl Fn(&str, &mut FamilyProviderRegistry, &Path) -> Result<Launch>,
    args: Open,
    rx: &mpsc::Receiver<Command>,
    initial: &mut Option<Reply>,
) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut registry = FamilyProviderRegistry::new();
    let mut launch = resolve(&args.game, &mut registry, temp.path())?;
    let path = launch
        .directory
        .canonicalize()?
        .to_str()
        .ok_or_else(|| err("game path must be UTF-8"))?
        .to_owned();
    let chosen = registry
        .descriptor(&launch.plugin)
        .cloned()
        .ok_or_else(|| err("selected core is unavailable"))?;
    let null = args.audio_device.is_some();
    if let Some(device) = args.audio_device {
        if device != "nullaudiodevice" {
            return Err(err("expected nullaudiodevice"));
        }
        if !registry
            .extensions(&launch.plugin)
            .contains(&shinki_emu_probe::family::FamilyExtension::AudioOutput)
        {
            if !registry
                .configuration(&launch.plugin)
                .map_err(err)?
                .iter()
                .any(|f| {
                    f.id == "headless_audio_device"
                        && matches!(&f.kind,ConfigKind::Enum{choices} if choices.contains(&device))
                })
            {
                return Err(err("core does not support nullaudiodevice"));
            }
            launch
                .configuration
                .retain(|f| f.id != "headless_audio_device");
            launch.configuration.push(ConfigEntry {
                id: "headless_audio_device".into(),
                value: ConfigValue::Enum(device),
            });
        }
    }
    let epoch = allocate_session_epoch()?;
    let (mut stage, unavailable_reason) = offscreen(args.gpu_scene, epoch);
    let window = files::HeadlessWindow::new(epoch);
    let mut session = registry
        .open_selected(
            &chosen,
            open_request(&window, epoch, path, launch.configuration, null, stage.as_ref().and_then(OffscreenStage::service)),
        )
        .map_err(err)?;
    let _ = session.capture_audio(0);
    let mut timeline = Timeline::start(&mut session, stage.as_mut(), 30000)?;
    let mut log = args.record.then(Vec::new);
    let mut tick = 1;
    let mut observation = LastScreen {
        frame: timeline.displayed()?,
        gpu_requested: args.gpu_scene,
        gpu_unavailable_reason: unavailable_reason.as_deref(),
    };
    let shown = screen(&timeline, &observation)?;
    if initial.take().unwrap().send(shown).is_err() {
        return Ok(());
    }
    let closing = loop {
        match rx.recv_timeout(timeline.due.saturating_duration_since(Instant::now())) {
            Ok((_, reply)) if reply.is_closed() => continue,
            Ok((Op::Open(_), reply)) => {
                let _ = reply.send(failure("game already open"));
            }
            Ok((Op::Close, reply)) => break Some(reply),
            Ok((Op::Listen(a), reply)) => {
                let _ = reply.send(media::listen(&timeline, a).unwrap_or_else(failure));
            }
            Ok((Op::Watch(a, audio), reply)) => {
                let result = media::watch(&mut timeline, a, audio, &mut tick, &reply);
                let _ = reply.send(result.unwrap_or_else(failure));
            }
            Ok((Op::Act(action), reply)) => {
                let result = perform(&mut timeline, action, &mut log, &mut tick, &reply, &observation);
                let sent_screen = result.is_ok();
                if reply.send(result.unwrap_or_else(failure)).is_ok() && sent_screen {
                    observation.frame = timeline.displayed()?;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                timeline.advance()?;
                tick += 1;
            }
        }
    };
    drop(timeline);
    let result = session.close().map_err(Error::from);
    drop(session);
    drop(stage);
    let shutdown = registry.shutdown().map_err(err);
    if let Some(reply) = closing {
        let response = result.and(shutdown).and_then(|_| match log {
            Some(mut events) => {
                if events.last().is_none_or(|m| m.tick < tick) {
                    push(&mut events, tick, Input::AdvanceTicks { count: 1 })?
                }
                Ok(serde_json::to_string(&events)?)
            }
            None => Ok("closed".into()),
        });
        let _ = reply.send(
            response
                .map(|v| CallToolResult::success(vec![ContentBlock::text(v)]))
                .unwrap_or_else(failure),
        );
    }
    Ok(())
}

pub fn serve(
    resolve: impl Fn(&str, &mut FamilyProviderRegistry, &Path) -> Result<Launch> + Send + 'static,
) -> ExitCode {
    let (tx, rx) = mpsc::sync_channel::<Command>(1);
    let owner = std::thread::Builder::new()
        .name("shinki-mcp-owner".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            while let Ok((op, reply)) = rx.recv() {
                if reply.is_closed() {
                    continue;
                }
                let Op::Open(args) = op else {
                    let _ = reply.send(failure("open a game first"));
                    continue;
                };
                let mut initial = Some(reply);
                let r = play(&resolve, args, &rx, &mut initial);
                if let Err(error) = r {
                    if let Some(reply) = initial {
                        let _ = reply.send(failure(error));
                    } else {
                        eprintln!("{error}");
                    }
                }
            }
        });
    let Ok(owner) = owner else {
        return ExitCode::FAILURE;
    };
    let run = || -> std::result::Result<(), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let service = Bridge {
            tx,
            tool_router: Bridge::tool_router(),
        };
        runtime.block_on(async move {
            service
                .serve(rmcp::transport::stdio())
                .await?
                .waiting()
                .await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        runtime.shutdown_background();
        Ok(())
    };
    let result = run();
    if let Err(e) = &result {
        eprintln!("MCP: {e}");
    }
    if owner.join().is_err() || result.is_err() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

// Geometry belongs to the last successfully returned full-size screenshot,
// not an asynchronously advanced VM/frame or a Watch thumbnail.
struct LastScreen<'a> {
    frame: (FrameIdentity, FrameInfo),
    gpu_requested: bool,
    gpu_unavailable_reason: Option<&'a str>,
}

fn check_pointer_geometry(observed: (FrameIdentity, FrameInfo), current: (FrameIdentity, FrameInfo)) -> Result<()> {
    let (old_id, old) = observed;
    let (new_id, new) = current;
    if old_id.session_epoch != new_id.session_epoch
        || old_id.output_epoch != new_id.output_epoch
        || (old.width, old.height, old.logical_width, old.logical_height)
            != (new.width, new.height, new.logical_width, new.logical_height)
    {
        return Err(err("display geometry changed; observe again"));
    }
    Ok(())
}

impl LastScreen<'_> {
    fn metadata(
        &self,
        (identity, info): (FrameIdentity, FrameInfo),
        offered: bool,
        origin: Option<(u64,u64)>,
        native_scene: bool,
        counts: OutputFrames,
    ) -> Option<serde_json::Value> {
        if !self.gpu_requested { return None; }
        let route = match origin {
            Some(_) if native_scene => "gpu_scene",
            Some(_) => "native_raster",
            None => "cpu_lease",
        };
        Some(serde_json::json!({
            "presentation": "offscreen",
            "gpu_scene_requested": true,
            "gpu_scene_offered": offered,
            "gpu_scene_unavailable_reason": self.gpu_unavailable_reason,
            "route": route, "session_epoch": identity.session_epoch,
            "output_epoch": identity.output_epoch, "generation": identity.generation,
            "target": origin.map(|v|v.0), "sequence": origin.map(|v|v.1),
            "logical_size": [info.logical_width, info.logical_height],
            "output_size": [info.width, info.height], "observed_frames": counts,
        }))
    }
}

fn screen(t: &Timeline<'_>, observation: &LastScreen<'_>) -> Result<CallToolResult> {
    let f = t.frame()?;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(
        &capture::canonical(&f)?,
        f.info.width,
        f.info.height,
        image::ExtendedColorType::Rgba8,
    )?;
    let mut blocks = vec![ContentBlock::image(STANDARD.encode(png), "image/png")];
    let stage = t.stage.as_deref();
    if let Some(metadata) = observation.metadata(
        (f.identity, f.info),
        stage.is_some(),
        stage.and_then(|s| s.accepted_scene_origin(f.identity)),
        stage.is_some_and(OffscreenStage::native_scene),
        t.counts,
    ) {
        blocks.push(ContentBlock::text(metadata.to_string()));
    }
    Ok(CallToolResult::success(blocks))
}
fn push(events: &mut Vec<InputMessage>, tick: u64, event: Input) -> Result<()> {
    let m = InputMessage {
        schema: USER_INPUT_SEQUENCE_SCHEMA.into(),
        session: "game".into(),
        sequence: events.len() as u64 + 1,
        tick,
        event,
    };
    m.validate().map_err(err)?;
    events.push(m);
    Ok(())
}
fn coord(value: u32, limit: u32) -> Result<u16> {
    if value >= limit {
        return Err(err("coordinate outside game frame"));
    }
    Ok((value as f64 * 65535. / limit.saturating_sub(1).max(1) as f64).round() as u16)
}
fn perform(
    t: &mut Timeline<'_>,
    a: Computer,
    log: &mut Option<Vec<InputMessage>>,
    tick: &mut u64,
    reply: &Reply,
    observation: &LastScreen<'_>,
) -> Result<CallToolResult> {
    if a.actions.len() > 64 {
        return Err(err("at most 64 actions"));
    }
    if let Some(id) = &a.checkpoint {
        let events = log
            .as_ref()
            .ok_or_else(|| err("open with record=true for checkpoints"))?;
        if id.is_empty()
            || id.starts_with("frame-")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || events
                .iter()
                .any(|e| matches!(&e.event,Input::Checkpoint{id:v} if v==id))
        {
            return Err(err("invalid or duplicate checkpoint"));
        }
    }
    let (displayed, _) = t.displayed()?;
    for action in a.actions {
        if reply.is_closed() {
            return Err(err("cancelled"));
        }
        let wait =
            |t: &mut Timeline<'_>, tick: &mut u64, ticks: u64, cancellable: bool| -> Result<()> {
                for _ in 0..ticks {
                    if cancellable && reply.is_closed() {
                        return Err(err("cancelled"));
                    }
                    t.advance()?;
                    *tick += 1;
                }
                Ok(())
            };
        let (_, info) = t.displayed()?;
        if t.displayed()?.0.output_epoch != displayed.output_epoch {
            return Err(err("display changed; observe again"));
        }
        let mut send = |t: &mut Timeline<'_>, event: Input, n: u64| -> Result<()> {
            let message = InputMessage {
                schema: USER_INPUT_SEQUENCE_SCHEMA.into(),
                session: "game".into(),
                sequence: log.as_ref().map_or(1, |l| l.len() as u64 + 1),
                tick: n,
                event,
            };
            message.validate().map_err(err)?;
            t.send(&message.event)?;
            if let Some(log) = log.as_mut() {
                log.push(message)
            }
            Ok(())
        };
        let pointer = |x, y| {
            Ok::<_, Error>(Input::PointerMove {
                x: coord(x, info.width)?,
                y: coord(y, info.height)?,
            })
        };
        let pair = match action {
            Action::Screenshot => None,
            Action::Wait { duration_ms } => {
                if duration_ms > 30000 {
                    return Err(err("wait limited to 30 seconds"));
                }
                wait(t, tick, ms_ticks(duration_ms as u64)?, true)?;
                None
            }
            Action::Move { x, y } => {
                check_pointer_geometry(observation.frame, t.displayed()?)?;
                send(t, pointer(x, y)?, *tick)?;
                None
            }
            Action::Scroll { delta_x, delta_y } => {
                send(t, Input::Wheel { delta_x, delta_y }, *tick)?;
                None
            }
            Action::Click { x, y, button } => {
                check_pointer_geometry(observation.frame, t.displayed()?)?;
                send(t, pointer(x, y)?, *tick)?;
                wait(t, tick, 3, true)?;
                check_pointer_geometry(observation.frame, t.displayed()?)?;
                let button = match button.unwrap_or(Mouse::Left) {
                    Mouse::Left => PointerButton::Primary,
                    Mouse::Right => PointerButton::Secondary,
                    Mouse::Middle => PointerButton::Middle,
                };
                Some(
                    [ButtonState::Pressed, ButtonState::Released]
                        .map(|state| Input::PointerButton { button, state }),
                )
            }
            Action::Keypress { key } => Some([ButtonState::Pressed, ButtonState::Released].map(
                |state| Input::Keyboard {
                    physical_key: key.clone(),
                    logical_key: None,
                    state,
                    repeat: false,
                },
            )),
        };
        if let Some([down, up]) = pair {
            send(t, down, *tick)?;
            let r = wait(t, tick, 3, false);
            send(t, up, *tick)?;
            r?;
        }
        wait(t, tick, 2, true)?;
    }
    t.poll()?;
    if let (Some(events), Some(id)) = (log, a.checkpoint) {
        push(events, *tick, Input::Checkpoint { id })?
    }
    screen(t, observation)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn client_configs_preserve_paths_and_stdio_argument() {
        let path = r"C:\Program Files\蜃気楼\Manager.exe";
        let (toml, json) = client_config(path);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let server = &value["mcpServers"]["shinkiemu"];
        assert_eq!(server["command"], path);
        assert_eq!(server["args"], serde_json::json!(["mcp"]));
        assert_eq!(
            toml.lines().collect::<Vec<_>>(),
            vec![
                "[mcp_servers.shinkiemu]",
                r#"command = "C:\\Program Files\\蜃気楼\\Manager.exe""#,
                r#"args = ["mcp"]"#,
            ]
        );
    }

    fn observed_frame() -> (FrameIdentity, FrameInfo) {
        (
            FrameIdentity { session_epoch: 1, output_epoch: 1, generation: 1 },
            FrameInfo {
                width: 1280, height: 720, logical_width: 960, logical_height: 540,
                stride: 5120, rows: FrameRowOrder::TopToBottom,
                format: FrameFormat::Rgba8Srgb { alpha: FrameAlpha::Opaque },
            },
        )
    }

    #[test]
    fn gpu_coordinates_reject_changed_geometry_even_in_same_output_epoch() {
        let observed = observed_frame();
        let mut current = observed;
        current.0.generation += 1;
        assert!(check_pointer_geometry(observed, current).is_ok());
        current.1.width *= 2;
        assert!(check_pointer_geometry(observed, current).is_err());
        current.1 = observed.1;
        current.1.logical_height += 1;
        assert!(check_pointer_geometry(observed, current).is_err());
        current.1 = observed.1;
        current.0.output_epoch += 1;
        assert!(check_pointer_geometry(observed, current).is_err());
        current.0 = observed.0;
        current.0.session_epoch += 1;
        assert!(check_pointer_geometry(observed, current).is_err());
    }

    #[test]
    fn explicit_gpu_request_reports_unavailable_service_and_actual_fallback_route() {
        let frame = observed_frame();
        let mut screen = LastScreen {
            frame, gpu_requested: false, gpu_unavailable_reason: None
        };
        let counts = OutputFrames::default();
        assert!(screen.metadata(frame,false,None,false,counts).is_none());
        screen.gpu_requested = true;
        screen.gpu_unavailable_reason = Some("no adapter");
        let data = screen.metadata(frame,false,None,false,counts).unwrap();
        assert_eq!(data["gpu_scene_requested"], true);
        assert_eq!(data["gpu_scene_offered"], false);
        assert_eq!(data["gpu_scene_unavailable_reason"], "no adapter");
        assert_eq!(data["route"], "cpu_lease");
        screen.gpu_unavailable_reason = None;
        let data = screen.metadata(frame,true,Some((3,9)),false,counts).unwrap();
        assert_eq!(data["route"], "native_raster");
        let data = screen.metadata(frame,true,Some((3,9)),true,counts).unwrap();
        assert_eq!(data["route"], "gpu_scene");
        assert_eq!(data["target"], 3);
        assert_eq!(data["sequence"], 9);
    }

    #[test]
    fn coordinates_reach_both_edges_and_reject_outside() {
        assert_eq!(coord(0, 1).unwrap(), 0);
        assert_eq!(coord(1279, 1280).unwrap(), u16::MAX);
        assert!(coord(1280, 1280).is_err());
    }
    #[test]
    fn recorded_events_are_consumed_by_the_existing_parser() {
        let mut log = Vec::new();
        push(
            &mut log,
            1,
            Input::Checkpoint {
                id: "initial".into(),
            },
        )
        .unwrap();
        push(&mut log, 7, Input::PointerMove { x: 7, y: 8 }).unwrap();
        push(&mut log, 9, Input::AdvanceTicks { count: 1 }).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        std::fs::write(&path, serde_json::to_vec(&log).unwrap()).unwrap();
        assert_eq!(script::load(Some(&path)).unwrap(), log);
    }
}
