---
title: Headless execution
description: Windowless core acceptance, input replay, baseline comparisons, and Manager UI screenshots.
---

# Headless execution and Manager screenshots

`shinki-emu-headless` drives automated core acceptance and documentation/portal UI screenshots using Manager's C ABI v4 loader, native session owner, and immutable CPU frame leases or an opt-in hardware GPU Scene target. Input scripts directly use `roukaku.user_input_sequence.v1` from `roukaku-headless-protocol` at the workspace's pinned RoukakuEngine revision without introducing a second input protocol.

| Use case | Standalone runner | Manager subcommand |
|---|---|---|
| Core frame acceptance & input replay | `shinki-emu-headless run ...` | `shinki-emu-manager headless ...` |
| PNG pixel baseline comparison | `shinki-emu-headless compare ...` | — |
| Capture Manager light/dark trilingual UI shots | `shinki-emu-headless ui ...` | `shinki-emu-manager headless-ui ...` |

> [!NOTE]
> The historical [Manager `0.1.0-beta.8` packages](https://github.com/Project-Shinkirou/ShinkiEMU/releases/tag/manager-v0.1.0-beta.8) did not include the standalone executable. Build the runner from source using the commands below.

## Hardware Scene output

CPU leases remain the default. Request a hardware offscreen stage with
`--gpu-scene` on either batch runner, or `"gpu_scene": true` in `game_open`
on either MCP server. If there is no eligible hardware device, the host logs
the reason and retains CPU output. A core may also choose CPU transport.
No window is created; gameplay, audio and input clocks are unchanged. Add `--gpu-interop` or `gpu_interop: true` alongside GPU Scene to negotiate GPU Interop and Shared Texture on compatible D3D12 devices. These submissions count as `native_texture`.

A rendered Scene, a core-provided native Raster submitted through the service,
and a CPU lease are counted separately. In MCP the usual PNG is accompanied
by identity, whether the GPU Scene service was offered, and actual route metadata
when requested, including the initialization failure reason if unavailable.
Pointer actions use the last returned screenshot's raster/logical geometry;
changes require observing again, not suppressing already-pressed button releases.
A receipt means
the offscreen target finished on the device, not that a monitor scanned it out.
Pixels are read back for screenshots, sampled observation and pixel assertions,
not ordinary polling or input. Use the same core, save, Skip settings and story
interval to measure pages per wall-clock second; frame count alone does not
establish a speedup. Presentation wakes on new mailbox output; the native observation
schedule remains 60 Hz. For performance diagnosis, set
`SHINKI_EMU_HEADLESS_GPU_TIMING=1` before launching the runner or MCP server.
The optional stderr summaries report the count of completed render fences and
new displayed identities, total render and queue-fence wall times in microseconds,
and per-interval maxima (every 120 completions or on close). They do not add
texture readbacks or modify game timing. MCP stdout remains the protocol stream.

## Native services and Luau extensions

Both batch runners and standalone MCP accept `--extension-data <root>` for trusted, enabled Manager records in `<root>/extensions/*.json`. Standalone MCP fixes this root at server startup. For online translation, pass `--translation-profile <TranslationProfile.json>` at startup and provide `SHINKI_HEADLESS_TRANSLATION_KEY` in the process environment. Only use a trusted endpoint. Manager MCP follows the local extension switches, translation setting, active provider card and platform secret store. Enabling translation can send game text to that provider.

The shared worker supports synchronous and asynchronous replacement, native callbacks and caption v1/v2. Inspect `services` in `run.json` or MCP screenshot metadata for enabled extensions, actions with one provider, core extensions, session menu controls and offered GPU tables. Inspect `output_frames` or MCP `route` for actual output. `caption` contains the latest observed text, including any completed translation. Watch samples include captions too. Treat reports as private game data.

Use `--initial-render-extent 1280x720` at open and `--core-render-extent 960x540` for a dynamic change. MCP `game_open` accepts `initial_render_extent`, `core_render_extent`, `core_fps_limit` and `ack_single_button_modals`. Unsupported render and pacing requests fail before open.

Repeat `--service-action '10:{"type":"pause","paused":true}'` and `--service-action '20:{"type":"pause","paused":false}'` to schedule commands before physical inputs at those ticks. In MCP send `{"type":"service","command":{"type":"pause","paused":true}}` in `game_computer.actions`. Other commands include `{"type":"menu","control":N}` with an advertised numeric ID, `{"type":"extension","name":"action.example@1"}` and `{"type":"gamepad","control":0,"value":1}` (controls 0–19, values −1 to 1). Release held controls with value 0. Service commands are rejected during MCP recording because the physical input script cannot replay them.

## Play over MCP

Under **Settings → System → MCP server**, choose Codex TOML or JSON and copy the entry into your client configuration. Access defaults to enabled. The client launches the server on demand. Turning access off blocks new Manager game sessions. Active games and standalone Headless continue to work.

Start `shinki-emu-manager mcp` with an existing library selection and supply the library ID or exact title. Use an ID for duplicate titles. Or start `shinki-emu-headless mcp --core <path>` with a trusted local core and supply an absolute game directory. Both serve MCP over stdio. For a UI-free build use `--no-default-features --features mcp`.

One game runs per server. MCP uses the real game location and may update player saves. Use the in-game menus for history and saves. Exiting the server closes the game. The isolation and null audio flags below apply to batch runs.

Call these tools in order. Coordinates are pixels from the top left of the returned PNG. The game keeps running between calls. During a transition, wait or request another screenshot.

Optional `game_status` reports the last native state sampled by the ordinary owner, its output epoch and sample age, counts of host-observed frames and the last host-accepted frame identity, size and known delivery route. It does not enqueue an owner command, wake the owner, query the native core or deliver callbacks. Missing state or native failure returns a fixed error category without native error text. The frame can be absent or from a different output epoch; even a matching epoch does not guarantee the native UI is unchanged. This passive query neither captures pixels nor establishes new click coordinates. It does not report gameplay choices, input readiness, or action consumption. All `game_computer` and screenshot responses remain unchanged.

| Tool | Arguments |
| --- | --- |
| `game_open` | `{"game":"C:/Games/MyGame","record":true,"audio_device":"nullaudiodevice"}` |
| `game_computer` | `{"actions":[{"type":"screenshot"}],"checkpoint":"initial"}` |
| `game_computer` | `{"actions":[{"type":"keypress","key":"Space"},{"type":"wait","duration_ms":350}],"checkpoint":"after-space"}` |
| `game_status` | `{}` (optional passive metadata) |
| `game_listen` | `{"duration_ms":2000}` |
| `game_watch` | `{"duration_ms":1000,"frames":4}` |
| `game_observe` | `{"duration_ms":2000,"frames":4}` |
| `game_close` | `{}` |

For silent tests, set `audio_device` to `nullaudiodevice` in `game_open`. Omit it for normal playback. Use a separate test copy.

`game_listen` returns up to 5000 ms of recently played host PCM as stereo 48 kHz WAV. `game_watch` and `game_observe` sample the next 100–5000 ms as 2–8 PNGs up to 640 × 360. Use `game_computer` screenshots for input coordinates. JSON lists elapsed milliseconds and audio frame offsets. Only `game_observe` includes synchronized audio. Check `audio` for missing PCM or resets. The client must support MCP audio.

Recording is opt-in. With `record: true`, save the text returned by `game_close` as JSON for `run --script`. Replay from the same starting state. Use unique checkpoint names. Review key events before sharing.

## Build

```powershell
cargo build --locked -p shinki-emu-headless
cargo test --locked -p shinki-emu-headless
cargo clippy --locked -p shinki-emu-headless --all-targets -- -D warnings
```

Both the standalone runner and desktop `shinki-emu-manager headless` accept a core ZIP, unpacked core directory, or dynamic library path in `--core`. ZIP dependencies stay beside the extracted native library, matching Manager's layout. Build the standalone runner with `--no-default-features` to omit the Manager UI; Manager exposes UI screenshots through `headless-ui`.

Both commands and standalone MCP use Manager’s built-in game recognition and candidate ranking within the supplied package. They do not consult a saved library selection. An unrecognized directory returns `SHINKI_EMU_GAME_ENGINE_UNRECOGNIZED`. A recognized game with no matching implementation returns `SHINKI_EMU_FAMILY_BINDING_MISMATCH`.

## Core acceptance and captures

```powershell
shinki-emu-headless run --core core-package.zip --game-dir C:/Games/MyGame --frames 180 --capture-frame 1,60,180 --output artifacts/run
shinki-emu-headless run --core core-package.zip --game-dir C:/Games/MyGame --frames 180 --script replay.json --output artifacts/compare --baseline artifacts/run
shinki-emu-headless compare --actual artifacts/compare/frame-000180.png --baseline artifacts/run/frame-000180.png --max-channel-delta 4 --changed-pixel-ratio 0.001
```

The runner copies the entire source game into a unique temporary directory **before passing its path to the core**. Relative save and configuration writes therefore affect only the disposable copy, and original save directories are never handed to the core as writable paths. Large games require sufficient temporary disk space; symbolic links and special files are rejected. Because native cores are executable code, this protects ordinary storage rather than serving as an OS sandbox for untrusted binaries; adjust any configuration entries pointing outside the game directory to temporary locations.

Core runs launch in a separate child process whose `HOME`, `AppData`, `XDG`, cache, and `TEMP` variables point to temporary paths, and process environment variables are not mutated after native threads start. Whenever a core declares a string `save_root` field, the runner binds it to a dedicated temporary save directory, overriding any supplied value. Output directories inside the source game or identical to the baseline directory are rejected.

The owner thread and default Rust native-worker stack budget are 8 MiB. If a debug core build requires more boot stack space, set a larger `RUST_MIN_STACK` explicitly and the runner preserves it. Cores that specify their own thread stack sizes remain responsible for those choices.

Native size, position, mode, visibility, and minimize requests operate on a coherent virtual display state without creating an OS window, and state queries return that virtual state. Native modal prompts requiring user answers fail explicitly; the host never invents dialog responses.

Headless stops on modal dialogs and reports their caption and message by default. Pass `--ack-single-button-modals` in isolated runs to press the only button, including on error notices. Choices and text input still require interaction. Keep logs private because they may include game text.

`--configuration` reads Manager's `ConfigEntry` JSON array—for example `[{"id":"profile_path","value":{"String":"key.toml"}}]`—using the field IDs declared by the selected core. `--startup-timeout-ms` defaults to `30000` and begins waiting for the first completed output frame after native `open` returns. The runner does not silently disable rendering, scripts, audio, or video to pass acceptance; any GPU or audio device required by the core must remain available.

### Runtime control and artifact export flags

`run` (and `shinki-emu-manager headless`) supports these runtime verification and export options:

- `--core-fps-limit <1..=240>`: Verifies a core's optional render frame-rate cap without a display clock. Before opening, the runner checks that the core negotiates `shinki.emu.frame_pacing` v1 (exiting with an error if unsupported), converts the FPS limit into a minimum frame interval once `open` succeeds, and calls `FramePacingV1::update`.
- `--core-render-extent <WxH>`: Dynamically requests a render resolution change after `open` succeeds (for example `960x540`, with both width and height greater than 0). The core must support `shinki.emu.dynamic_render_extent` v1 and the target dimensions must fall within `Descriptor.render` bounds; otherwise the runner exits with an error before opening a session.
- `--copy-out <REL_DIR>`: After the session closes cleanly, exports the specified relative subdirectory from the isolated temporary game directory to `<output>/game-copy-out` so saves or state files generated during the run can be retained and inspected. `<REL_DIR>` must be a plain relative path inside the game directory (no `.`, `..`, colons, or symlinks), and the runner refuses to overwrite an existing `<output>/game-copy-out`.

### Null audio output and CrySirror timed fast-forward

For headless logic or frame verification, pass `--audio-device nullaudiodevice` to select a clocked null sink that consumes PCM on schedule. Before probing, the runner verifies that the core declares `nullaudiodevice` under `headless_audio_device`; otherwise it exits with code `1` and reports `core does not support the requested headless audio device`. The flag overrides the matching field from `--configuration` and is recorded in `run.json`.

- Desktop Siglus exposes this option only inside the isolated headless child process, using RoukakuEngine's paced null audio device while decoding and mixing remain active.
- The Windows Lucifen core and ADV32 also support this option through the SDK's clocked null audio output.

Null audio mode does not validate real physical sound. Manager and headless runs without this flag default to the real audio device, and audio device failures never fall back to null output.

```powershell
shinki-emu-headless run --core siglus-core.zip --game-dir C:/Games/MyGame --audio-device nullaudiodevice --frames 180 --output artifacts/siglus-null
```

CrySirror supports timed replay fast-forward at up to eight simulation steps per presented frame (`1..=8`). Combine `--audio-device nullaudiodevice` with the integer `headless_steps_per_frame` setting in `--configuration`: `1` uses the normal host clock, while higher values (such as `4`) run consecutive 60 Hz simulation steps and render one frame per batch while replay input stays on the host timeline.

```json
[{"id":"headless_steps_per_frame","value":{"Integer":4}}]
```

### CrySirror QLIE

QLIE runs the original DVD check by default. Without a disc, enable `skip_disc_check` in core settings (applies to recognized QLIE DVD verification script modules). For headless runs, save the JSON below and pass it via `--configuration`:

```json
[{"id":"skip_disc_check","value":{"Bool":true}}]
```

Use the repository's `Source/Tools/shinki-emu-patch/examples/qlie-overlay/qlie-overlay-local.luau` recipe to install localized resources into a new game directory. The patch input directory must contain `release.json`, with resources supplied either by `translation.pack` or by a Silvana Chinese launcher specified in the manifest's `launcher` field.

In `release.json`, set `directory` to the `GameData` folder name containing the original archive (or an empty string when archives sit at the game root), `source_name` to the original archive filename identifying the edition, `source_sha256` to that archive's SHA-256 digest, and `executable` to the original launcher filename when preserving it.

```sh
shinki-emu-manager patch apply \
  --script Source/Tools/shinki-emu-patch/examples/qlie-overlay/qlie-overlay-local.luau \
  --source original-game --patch translation-input --output translated-game
```

Manager applies Chinese font settings automatically when reading the patch output. When passing the patched directory to the standalone headless runner, add these settings to `--configuration` (Silvana imports require `mixed_resource_names` to resolve CP932 Japanese resource names preserved in GBK scripts):

```json
[
  {"id":"font_locale","value":{"Enum":"zh-Hans"}},
  {"id":"mixed_resource_names","value":{"Bool":true}}
]
```

## Timing, replay, and baselines

Under C ABI v4, the core owns its game clock and producer thread without exposing a deterministic single-step API. After the first complete CPU frame, the runner samples presented frames on a `16,666,667 ns` (60 Hz) host timeline: `--frames N` specifies N host presentation samples rather than exactly N native VM ticks, and `--duration-ms` specifies a minimum timeline duration (the greater of the two governs run length). `acquired_frames` in the report counts distinct completed frame leases actually obtained; a static title screen may validly repeat across multiple sample points. Exact cross-run reproducibility depends on the core's timing and deterministic state, so PNG tolerance comparison is available when needed.

`--capture-frame 1,60,180` captures 1-based sample numbers; `--capture-ms 2500` rounds upward to the next host sample. The final sample is always exported. `--baseline <dir>` compares same-named PNGs, and `--baseline-hash sha256:<64 hex>` asserts the final frame's canonical pixel hash.

`--script replay.json` loads a JSON array of `roukaku.user_input_sequence.v1` `InputMessage` objects, each containing `schema`, a constant `session`, strictly increasing `sequence`, monotonically non-decreasing `tick`, and `event`. Pointer coordinates use the protocol's normalized `0..65535` range, mapped to the displayed frame's raster pixels before the core maps raster to logical coordinates; when logical and raster dimensions differ, the runner does not scale twice. A click consists of move, press, and release messages:

```json
[
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":1,"tick":0,"event":{"type":"advance_ticks","count":30}},
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":2,"tick":30,"event":{"type":"pointer_move","x":32768,"y":32768}},
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":3,"tick":30,"event":{"type":"pointer_button","button":"primary","state":"pressed"}},
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":4,"tick":31,"event":{"type":"pointer_button","button":"primary","state":"released"}},
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":5,"tick":40,"event":{"type":"keyboard","physical_key":"Enter","logical_key":"Enter","state":"pressed","repeat":false}},
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":6,"tick":41,"event":{"type":"keyboard","physical_key":"Enter","logical_key":"Enter","state":"released","repeat":false}},
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":7,"tick":60,"event":{"type":"await","observation":{"kind":"exists","key":"frame"},"timeout_ticks":60}},
  {"schema":"roukaku.user_input_sequence.v1","session":"game","sequence":8,"tick":60,"event":{"type":"checkpoint","id":"after-confirm"}}
]
```

Supported event types are `resume`, `focus`, `keyboard`, `ime_commit`, `pointer_move`, `pointer_button`, `wheel`, `advance_ticks`, `await`, and `checkpoint`; unsupported protocol events fail explicitly. Keyboard events use Manager's physical key names (`KeyA`, `Enter`, `ControlLeft`, `ArrowDown`, `F1`, etc.) with explicit press and release messages. `advance_ticks` delays subsequent messages without interrupting scheduled captures.

A `checkpoint`'s `id` is used both as the exported `<id>.png` filename and as the comparison filename under `--baseline`; it must be a unique flat filename and cannot start with the reserved prefix `frame-`. `await` supports `exists` (`key: "frame"`) and `equals` (`key: "frame.sha256"` with `value_hash: "sha256:<64 hex>"`), failing if unmet within `timeout_ticks`. `continue_at_match` must be `false` because native clocks cannot rewind. Scheduled captures continue during awaits, so ensure the total timeline covers both loading and assertion windows.

## Output and exit codes

Core frames and Manager UI screenshots share `<id>.png` and `<id>.json`. Each sidecar records dimensions, sample number, canonical pixel hash (`pixel_hash`), PNG file hash (`png_hash`), and optional comparison metrics. Successful core runs also write `run.json`, while command failures write `failure.json` with diagnostics and exit code. Baseline mismatches keep both the actual PNG and comparison sidecar.

Canonical pixels are normalized to top-down, tightly packed RGBA8 sRGB with alpha=255—converting BGRA, padded stride, bottom-up rows, and linear-sRGB inputs before computing `sha256:`-prefixed SHA-256—so PNG encoder differences never alter `pixel_hash`. Comparison is exact by default; with tolerance enabled, a pixel counts as changed when any RGBA channel delta exceeds `--max-channel-delta`, and the changed pixel fraction must not exceed `--changed-pixel-ratio`. Dimensions must always match.

Exit codes:

- `0`: Success
- `1`: Input, file, ABI, runtime, or no-frame failure
- `2`: Standalone CLI syntax error (Clap entrypoint)
- `3`: Baseline comparison or replay script assertion failure

Manager's built-in entrypoints preserve their existing syntax-error exit behavior.

## Manager UI without a display

```powershell
shinki-emu-headless ui --page library --language zh-CN --theme dark --width 1600 --height 1000 --output artifacts/ui/dark
shinki-emu-headless ui --page cores --language en --theme light --output artifacts/ui/light
shinki-emu-headless ui --page patches --language ja --theme dark --output artifacts/ui/dark
shinki-emu-headless ui --page settings --settings-category library-roots --language en --output artifacts/ui/dark
```

Supported pages are `library`, `cores`, `tools`, `browser`, `patches`, `translation`, `filters`, `assembly`, and `settings`; languages are `zh-CN` (also accepts `zh-cn`), `en`, and `ja`; themes are `dark` and `light`. Width and height accept `360..=8192` at fixed DPR 1. Manager's equivalent subcommand is `headless-ui`.

This mode renders the real `ManagerWindow` and `SlintManagerAdapter` offscreen through `MinimalSoftwareWindow` without creating an OS window or starting the library scanner, database, account, store, or network services. Default content uses self-authored synthetic strings with no commercial covers or screenshots. Pass display-only JSON via `--demo-data`, for example:

```json
{"games":[{"title":"My open demo","description":"Self-authored example"}],"roots":["C:/ShinkiEMU/Demo"]}
```

These strings are display-only; no directories are scanned and no external images are loaded. Outputs are `<page>-<language>.png`, matching hash sidecars, and a `.source.json` recording the renderer and data source. Use separate output directories for light and dark themes.

`--settings-category` supports the following values (`translation` redirects to Tools): `appearance`, `system`, `library-roots`, `network`, `translation`, `input`, `updates`, and `about`.
