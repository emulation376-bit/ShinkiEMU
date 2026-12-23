---
title: Core ABI and SDK
description: C ABI v3 lifecycle, capability bits, negotiated extensions, GPU scene services, directory recognition, and core packages.
---

# Core ABI and SDK

This page specifies ShinkiEMU's native core boundary contract, C ABI v3 lifecycle, directory recognition rules, and core package format. See [Architecture](architecture.md) for overall module layering and the [Core Development Guide](core-development.md) for adapting an existing engine or writing a new core.

## Architecture & Lifecycle Overview

```mermaid
sequenceDiagram
  participant Host as Manager / Headless (Host Owner Thread)
  participant Core as Native Core (Core Owner Thread)
  Host->>Core: query() → CoreApi v3 table
  Host->>Core: initialize() / describe()
  Host->>Core: open(config, host_services) → session handle
  loop Active Session
    Host->>Core: input() / control() (owned events queued)
    Core-->>Host: state() / frame() (published state & immutable CPU frame lease)
    Host->>Core: release_frame(lease) (returned once after upload)
  end
  Host->>Core: cancel() (concurrent wakeup of blocking native calls)
  Host->>Core: close() (joins workers & consumes handle)
```

Manager maps the following nine capability bits from `Descriptor.capabilities` when loading a core descriptor:

| Capability (`Descriptor.capabilities`) | Bit | Meaning |
|---|---|---|
| `CAP_CPU_SURFACE` | `1` | Required capability; publishes frames through immutable CPU frame leases |
| `CAP_TEXT_HOOK` | `4` | Supports host text replacement; alone selects the synchronous replacement path |
| `CAP_RENDER_EXTENT` | `16` | Supports custom render dimensions; requires valid bounds (`1..=16384`) in `Descriptor.render` |
| `CAP_ASYNC_TEXT` | `32` | Non-blocking asynchronous text replacement (`async-v1`); requires `CAP_TEXT_HOOK` and never falls back to synchronous callbacks |
| `CAP_NATIVE_SCRIPT_IDENTITY` | `64` | Validates converted script hash and isolates saves and read state |
| `CAP_CONFIGURED_FONT_PRIORITY` | `128` | Prefers configured font over script or restored primary font choices, including ruby and UI text |
| `CAP_NATIVE_EMBEDDED_TEXT` | `256` | Native SC display operands decode offline-embedded Unicode text (Musica recipes) |
| `CAP_NATIVE_NAME_RESOURCES` | `512` | Reads name constants from native SC under original live/history rules with read-only EXE fallback |
| `CAP_AUTHORED_GALLERY_CLIP` | `1024` | Clips authored gallery layout layers to their logical `clip` rectangles |

## Protocol and entry point

The native protocol is `shinki.emu.native.c.v3`, with numeric ABI version **3**. Dynamic cores export `shinki_emu_query`; static integration registers the same query function signature. The public [ShinkiEMU CoreKit](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit) repository owns the Rust contract in `Source/FamilyApi/shinki-emu-abi` and its generated C/C++ header [`shinki_emu.h`](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/main/Source/FamilyApi/shinki-emu-abi/include/shinki_emu.h). Use the header from the CoreKit revision pinned by your consumer. After changing Rust types, install cbindgen 0.29.2 and regenerate the header from the CoreKit repository root:

```sh
cargo install --locked cbindgen@0.29.2
mkdir -p .work
abi=Source/FamilyApi/shinki-emu-abi
cargo metadata --locked --format-version 1 > .work/metadata.json
cbindgen --config "$abi/cbindgen.toml" --crate shinki-emu-abi --metadata .work/metadata.json --output "$abi/include/shinki_emu.h" "$abi"
```

Commit the regenerated header alongside the Rust changes in CoreKit. [CoreKit CI (`abi.yml`)](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/main/.github/workflows/abi.yml) verifies regeneration parity and C syntax. Passing `--metadata` prevents cbindgen's internal `cargo metadata` call from rewriting `Cargo.lock`.

Only C-layout values cross the boundary: versioned headers, bounded borrowed spans, opaque handles, status codes, and function pointers. Rust-owned containers and unwinding never cross the ABI. Libraries and immutable descriptor storage remain resident. `query` accepts a version and an output table pointer, leaving the output null for unsupported versions. `query` performs no I/O, starts no workers, and installs no logger.

Manager negotiates `shinki.emu.input_pointer_cancel` v1 (returning an ABI v3 `Header`) before sending `INPUT_POINTER_CANCEL`. This event withdraws a held button without triggering a click, reusing the last accepted pointer position when no frame is current, with both `pressed` and `repeat` set to `0`. A normal click release still sends `INPUT_POINTER_BUTTON`; older cores without the extension continue receiving legacy release events.

## Directory recognition

Read-only directory recognition lives in the standalone `shinki-emu-probe` crate (`Source/Manager/shinki-emu-probe/src/detection/`). `shinki_emu_probe::detection::detect_game_directory(&Path, &NativeCancellation)` returns `Result<Vec<EngineDetection>, DetectionError>`. The same module also exposes `detect_game_tree` over the read-only `DetectionTree` trait so platform file providers such as Android SAF reuse the exact same format rules and read budgets. Results carry only `family_id` and `format` (plus optional declarative match metadata); they are independent of installed plugins and native `FamilyProbeCandidate` reports. At most one entry per family is returned, sorted by `family_id`. Multiple matches require caller selection, and an empty vector means unrecognized. Family recognition, implementation compatibility, and successful execution are evaluated separately.

Recognition scans the game root and `Data`, `GameData`, `Data/pack`, `StartData`, `game`, and `USRDIR`, matching directory names case-insensitively. It skips links and special files, limits enumeration to **4,096** entries and **1,024** files, and caps physical reads at **32 MiB** total and **16 MiB** cumulative per opened file handle; reopened parsing stages share the total budget. Cancellation is checked between read and parse stages; blocked filesystem calls cannot be interrupted. True I/O, cancellation, and read-limit failures return errors—never partial candidates or cacheable no-match entries. Malformed or truncated candidates fail to match while other files remain eligible. Increment `detection::CACHE_VERSION` (currently **`14`**) when recognition rules change; caches also track directory-content changes.

Recognition also resolves `Select.ini`'s first valid tab-separated append entry while rejecting out-of-root and symlink paths. Validated Musica keys enable bounded archive-alias discovery, including nested aliases; patch receipts supply confined profile, archive, and loose-script paths. Consecutive PAZ `A`–`Z` volumes are read as one logical stream under the same budget. Format rules target specific structural layouts rather than exhaustively identifying every input an engine could accept without execution.

Manager maintains **85** recognized engine families in [`build/engine-families.toml`](../../build/engine-families.toml). Selected family checks are listed below:

| Family ID | Resource checks | Coverage limits |
| --- | --- | --- |
| `fvp` | HCB/BCH system-descriptor offset, entry point, title boundary, and syscall records | Magic-less; filename suffix routes structural parsing and never establishes a match alone |
| `siglus` | `Scene.pck`/`Scene.chs`, Steam `sceneen.pck`/`scenezh.pck` structure, optional `pack_scn`, and the first valid UTF-8/CP932 `Select.ini` append | Missing or unsafe active append directories do not fall through to later entries; keys are validated at launch |
| `artemis` | PF2/6/8 complete bounded index, `system.ini` entry, and resource ranges | PF archives without a project entry are not admitted |
| `musica` | Bounded check of a `keys.v2` marker, script and system archive directory layout, and contiguous volume names; patch receipts can declare safe aliases | Candidate only. No key is read or archive decrypted; an installed core's native probe is authoritative |
| `softpal` | Direct Sv20 or Sv20/entry point inside a validated PAC index; resolves initial `archive.dat` profile paths, including manifests inside `data.pac`/`csv.pac` | Follows native bootstrap profile 0 without substituting later profiles or using EXE/appid whitelists; out-of-root paths and non-PAC wrappers remain unknown |
| `krkr` | XP3 index, or a literal `Scripts.execStorage` bootstrap whose actual target contains KiriKiri builtin calls outside comments and strings | Dynamically computed loose TJS, ambiguous scripts, embedded-EXE XP3, and custom archives remain unknown |
| `ethornell` | Direct candidate-directory BURIKO ARC20 index, or PackFile index containing `ipl._bp`, plus resource ranges | Does not decompress bootstrap scripts or guarantee VM compatibility |
| `cmvs` | CPZ3/5/6/7 fixed headers and index ranges, or PS2A segment ranges | CPZ1/2 remain unknown; encrypted indexes, checksums, and profile compatibility are checked at launch |
| `lucifen` | Root `SCRIPT.LPK` (case-insensitive), LPK1 header, and index range | The selected core validates the encrypted index, `gameinit.sob`, and startup resources at launch |
| `adv32` | Root `AdvData/MES/start.mes` (case-insensitive), supported MES version marker, and valid entry-offset table | The selected core validates instructions and entrypoint instruction boundaries at launch |
| `leaf` | Direct candidate-directory KCAP or LAC archive with a valid index and a nonempty same-stem BNR/TXT scenario pair | Independent of EXE or title; archive contents and startup resources are validated by the selected core |
| `mages` | MPK v2 complete bounded index and resource ranges; when `game.exe` exists in the root for Steam/PC editions, validates paired `USRDIR/script.mpk` + `USRDIR/system.mpk` or `data/script.cpk` + `data/mes00.cpk` (CRI CPK) | Archive structure identifies the family, not whether Impacto's selected runtime profile works |
| `stcm2` | Extracted root with `control.nacp` and `romfs`; plain CPK/TOC indexes and two independent STCM2L v2 headers from the first eight members of a story bank | Candidate for the export root only. Raw headers or verbatim CRILAYLA prefixes; no decompression or release matching. The selected core validates the release at launch |
| `renpy` | RPA2/3, RPC2, or bounded legacy zlib-RPYC with a complete pickle opcode stream declaring a serialized `renpy.ast` object | Inspects raw bytes without importing, constructing, or executing pickle; generic zlib/pickle, RPA1, and source-only layouts remain unknown |
| `onscripter` | Checks the root in priority order for `0.txt`, `00.txt`, `nscr_sec.dat`, or `nscript.dat` (reading numbered script volumes as needed to verify `*define` → `game` → `*start`), plus optional `arc.nsa`/`arc.sar` archive index checks; runnable via `crysirror-onscripter` | `nscript.___` requiring an external key table remains unknown; script compatibility is verified by the core |

Manager also identifies classic formats such as YU-RIS YPF, Yuka System YKC, Shiina Rio WARC, LiveMaker VF, EntisGLS CSX, and LC-Script Engine companion archives and indexes, covering all 85 families in `build/engine-families.toml`. Checks verify signatures, index bounds, or companion files independently of installed cores; display names follow the [VNDB engine table](https://dl.vndb.org/dump/). Format references include [GARbro](https://github.com/morkt/GARbro/tree/b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0/ArcFormats), [FuckGalEngine](https://github.com/Inori/FuckGalEngine/tree/c966c2bf82975d078beb3b9c0b53f7390d3618d9), and [VNTranslationTools](https://github.com/arcusmaximus/VNTranslationTools/tree/36fbe909d02f2e9bb187443e03e2df595f56bfec/VNTextPatch.Shared/Scripts).

CrySirror's 33 logical cores share one dynamic library. Beyond families such as `qlie` and `onscripter` covered in the table above, Manager identifies the remaining titles using the installation layouts below, sharing the same directory scan budget:

| Families | Resource checks |
| --- | --- |
| AVG32, RealLive | `Gameexe.ini` with PDT resources or `Seen.txt` |
| CatSystem2, System4, CVNS, ExHibit | Startup configuration and its declared KIF, AIN, PSS, or RLD resources |
| Majiro, SugarPot, codeX RScript, N-System, N2System, WillPlus | Archive index bounds, startup banks, and engine markers |
| System-NNN, Malie | Installed boot files, or engine configuration and encrypted banks; callback ABI and archive profiles are verified by the selected core |
| CM3D2, COM3D2, AmanatsuLocation, Unity | Player data directory, serialized settings, script banks, and Mono or IL2CPP layout |
| Cocos2d-x, TyranoScript, Flash, Naughty Dog | Lua or JavaScript bootstrap, KAG scripts, standalone SWF, or PS3 game archives and manifest |

Scans rely only on bounded file signatures, structural checks, and declared paths—never engine format libraries or title matching. Library scans and core lists use the detector, the metadata-only `core_catalog`, and validated `core.json` manifests without querying native cores. Tentative evidence never binds a core automatically.

The owner activates a selected plugin asynchronously only when the user explicitly prepares advanced configuration, runs diagnosis, or launches a game; diagnosis does not open the game. Launch runs a fresh probe on the selected core and keeps the pre-open recheck. Resident cores and staged updates still require a restart, with no automatic fallback to alternate implementations. Unknown plugins and bare libraries remain visible with diagnostics rather than filling metadata via automatic queries.

For file patches, `ctx.transform(operation, bytes, parameters)` invokes the selected core's optional `shinki.emu.patch_transform` v1 extension on the native owner thread. The core receives resource bytes and JSON, never a game path or writable file handle. The patch worker still owns file authorization, staging, and rollback; legacy engine-specific Lua interfaces are unsupported.

Advanced-configuration failure reasons stay bound to the current game and selected plugin (and default-configuration failures to the selected default plugin), separate from global notifications. Dismissing a notice or viewing another game preserves the entry's failure reason until retry, success, or changing implementation clears or updates it.

Existing schema-7 game IDs, paths, families, and nullable `GameSettings.emulator_id` stay intact. Per-game family/format results and deferred receipt strings are stored in existing `app_state` without inventing fake plugin IDs or duplicate library entries. Cache format 2 stores detector results keyed by `detection::CACHE_VERSION` and bounded before/after resource stamps, independent of installed core manifests. Old caches miss; cancellation, I/O, and read-limit errors never become `NoMatch` or negative cache entries.

When a scan fails while the owner remains healthy, recognition can be retried in the same application session without losing existing records or initializing cores. Owner or inventory startup failures still require a restart.

## Lifecycle

1. **query** retrieves the immutable `CoreApi` table and validates its version, size, and required function pointers.
2. **initialize** attaches diagnostics before ordinary core activity.
3. **describe** returns family/plugin identity, version, formats, typed configuration, and capabilities. CPU surfaces are required; a nonzero render extent is legal only when declared and bounded by the descriptor.
4. **probe** inspects a game directory; `NO_MATCH` is normal. Returned strings borrow module storage until the next ordinary call, so the host copies required metadata first.
5. **open** validates configuration and creates a native session. Failed opens clean up and return a null handle; successful opens return session/context/output identities and surface metadata.
6. **input** copies and enqueues owned, ordered events; **control** requests pause, resume, or retained retry-safe operations. Pointer coordinates refer to the displayed frame's raster pixels and identity.
7. **state** and **frame** read published state and surfaces without advancing the VM. Failed sessions carry typed errors; the host offers retry only when the core declares it safe.
8. **cancel** may run concurrently and must wake blocked native services without queuing behind the operation being cancelled.
9. **close** consumes the handle on every outcome and joins workers and callbacks before returning. The host blocks new cancellations and waits for in-flight cancellations to finish before calling `close`.
10. **extension** negotiates named, versioned C tables. Unsupported extensions return `UNSUPPORTED` with a null output pointer.

### Optional negotiated extensions (`CoreApi.extension`)

The host negotiates the following 10 ABI v3 extensions on demand through `CoreApi.extension(name, version, &out)`. Every extension table remains immutable for the lifetime of the loaded library:

| Extension name | Version | C table / primary callbacks | Purpose |
| --- | --- | --- | --- |
| `shinki.emu.multi_core` | `1` | `MultiCoreV1` (`size`, `select_game`, `select_plugin`) | Selects a logical core's `CoreApi` inside a shared dynamic library by game directory or logical `plugin_id` |
| `shinki.emu.android_context` | `1` | `AndroidContextV1` (`initialize`) | Binds a process-scoped `JavaVM*` and Application JNI global reference before `initialize` on Android dynamic cores |
| `shinki.emu.config_paths` | `1` | `ConfigPathsV1` (`fields`, `count`) | Supplies file-extension filters and read-only native path validation for path configuration fields |
| `shinki.emu.input_pointer_cancel` | `1` | `Header` (ABI v3) | Declares support for `INPUT_POINTER_CANCEL` to withdraw a held pointer without triggering a click |
| `shinki.module_owner` | `1` | `ModuleOwnerApi` (`create`, `destroy`) | Manages explicit owner lifecycle for genuine cross-session module resources (such as a shared graphics instance) |
| `shinki.emu.patch_transform` | `1` | `PatchTransformV1` (`transform`) | Runs pure in-memory resource transformations on the native owner thread for patch `ctx.transform(...)` without file handles |
| `shinki.emu.session_menu` | `1` | `SessionMenuApi` (`items`, `count`, max 16 items) | Declares core-specific in-game menu items invoked via `control >= CONTROL_CORE_BASE` (`0x1000`) |
| `shinki.emu.audio_output` | `1` | `OpenRequestAudioV1` / `AudioOutputV1` | The host plays mixed 48 kHz stereo f32 PCM. SDK `HostAudioSink` provides write, flush, progress and cancellation. Without negotiation the core keeps its original backend. |
| `shinki.emu.session_pause` | `1` | `SessionPauseV1` (`set_paused`) | Explicitly requests session pause (`1`) or resume (`0`) on the owner thread, independent of window lifecycle notifications |
| `shinki.emu.frame_pacing` | `1` | `FramePacingV1` (`update`) | Delivers `FramePacingHint` (refresh period, next refresh offset, minimum frame interval) for frame-rate limiting and display pacing |
| `shinki.emu.dynamic_render_extent` | `1` | `DynamicRenderExtentV1` (`request`) | Dynamically requests render resolution changes at runtime within the range declared by `Descriptor.render` |

The module owner thread creates `shinki.module_owner` after diagnostic initialization and destroys it after all sessions end. Cores without genuine cross-session resources should return `UNSUPPORTED` instead of creating a no-op owner.

`shinki.emu.config_paths` v1 adds file-type filters and read-only validation to existing path fields. The host copies bounded metadata during activation and passes absolute native paths returned by the platform picker to the core for validation on the owner thread; rejected selections leave the saved setting unchanged. Cores without this extension keep an unfiltered picker and validate at session open. ABI v3 descriptor and configuration field layouts are unchanged.

When explicitly activating an Android dynamic core, the host negotiates `shinki.emu.android_context` v1 (`AndroidContextV1`, ABI v3 header) before `initialize`, supplying `JavaVM*` and a process-lifetime Application JNI global reference. Never pass an Activity or thread-local `JNIEnv*`. Rebinding with the same arguments is safe. Discovery and core installation never call this extension.

The OpenHarmony host passes the Ability's `cacheDir` and `filesDir` in `OpenRequestDirectoriesV1`. The structure preserves the `OpenRequestGpuV1` prefix; cores check the request size before reading directory fields, and an empty byte span indicates an omitted path. Paths are absolute UTF-8 strings valid only during the `open` call, so cores copy any path they retain. Place temporary files such as movie decoding buffers in `cacheDir` and remove them on close; place persistent data in `filesDir`, scoped by core and game subdirectories.

Ordinary ABI calls execute serially on the host owner thread. Each core's native owner drives VM progression, rendering and audio scheduling, and resource lifetimes. Manager supplies input, control, and host services without an advance callback. Cancellation and epoch checks reject late results from obsolete sessions or output generations.

The shared Rust diagnostic bridge forwards each original event once. Nested tracing events emitted by a host callback into the same statically linked subscriber are not forwarded back across the ABI. A thread-local guard covers formatting and callback execution, resetting on return or unwind without affecting other threads or subsequent events. Every core using `shinki-emu-abi/diagnostic-bridge` shares this behavior without altering log levels or worker stack budgets.

## Multiple logical cores in one library

The optional `shinki.emu.multi_core` v1 extension returns a library-lifetime immutable C table containing `uint32_t size` followed by two callbacks with signature `Status(Bytes selector, const CoreApi **out, Error *error)`: `select_game` accepts an installed game directory, and `select_plugin` accepts a logical `plugin_id`.

Both callbacks return an ordinary ABI v3 `CoreApi` table for the chosen logical core, or return `NO_MATCH` with a null output pointer when the selector is unrecognized. Selection may inspect game resources read-only, runs before `initialize`, and creates no session.

The returned `CoreApi` table owns its own descriptor, extension negotiation, initialization, and session operations. The headless runner selects a logical core by game directory via `select_game`; Manager selects by catalog logical `plugin_id` via `select_plugin` during activation and verifies that the returned descriptor matches both `plugin_id` and `family_id`. Libraries without this extension use the normal ABI v3 entry point.

## Optional GPU scene service

`OpenRequestGpuV1` preserves the full `OpenRequestTextV1` prefix and appends a pointer to `GpuSceneServiceV1`. A core checks the request size first, then validates the service table's version, size, and callbacks. When the host omits the service or `create` returns `UNSUPPORTED`, the core selects standard CPU frame leases at open. Cores must continue supporting older hosts and headless execution. ABI v3 and the core entry point remain unchanged.

Manager owns the WGPU device and queue. The core receives an opaque session-scoped target ID and submits ordered C-layout draw commands. The SDK borrows commands during the call and lets the host retain and release immutable textures and glyphs. Manager renders into its own texture and either samples it directly or passes it through active filters. Ordinary frame presentation transfers no GPU device, Rust object, or framebuffer pixels across the ABI. The host assigns frame generations, preserves the sequence across target replacement, and rejects submissions after close.

`shinki_emu_sdk::gpu_scene::SceneOutput` picks the output path at open, owns the draw target, and rebuilds targets without renegotiating. Cores whose full draw stream fits v1 open with `SceneRequirements::Sprites` and call `submit(&frame, logical)`. Only pixels returned by the offscreen branch use CPU frame leases; the hosted GPU branch calls `capture()` only when pixels are explicitly needed. Musica uses this path and captures frames for save thumbnails.

`GpuSceneServiceV2` appends `present_raster` after the unchanged v1 table, advertising support through table size while keeping the prefix version at `1`. Effects already rendered on CPU can submit through this callback without falling back to base CPU frame leases; both submission callbacks share the same target sequence and host frame generation. The host retains the immutable raster and uploads it only when displayed. ADV32 requests `SpritesWithNativeRaster` when hardware compositing is enabled: normal scenes stay on the host GPU, screen-break effects capture the frozen frame once on entry as needed, and CPU save composition remains unchanged.

`GpuSceneServiceV3` appends `register_filtered_asset` after the unchanged v2 table (advertised through `base.base.size`, keeping the service version at `1`), taking `GpuAssetScaleRequestV3` for load-time per-asset GPU scaling and filtering:

- **Filter mode flags**: `GPU_ASSET_FILTER_OPAQUE = 1` applies to opaque CGs and backgrounds, running the full GPU filter chain (including Anime4K, Real-ESRGAN, FSR, and others; `flags = 0` defaults to opaque). `GPU_ASSET_FILTER_ALPHA_SAFE = 2` marks transparent sprites and UI.
- For Anime4K or Real-ESRGAN chains the host extends edge colors up to four pixels into fully transparent regions and filters opaque RGB. It restores original alpha by bilinear sampling at the final size. Other chains process RGBA directly only if every stage is alpha-safe. Otherwise the host uses Lanczos3 as needed.
- **VRAM cache and fallback**: The host maintains a per-asset VRAM LRU cache defaulting to **192 MiB** on mobile and **512 MiB** on desktop, while retaining host-side source pixels to fall back to original textures or re-filter after eviction, filter changes, or device recreation. When a scene frame references resident filtered assets, whole-frame presentation skips redundant filtering. When no filter is active or no upscaling is required, `register_filtered_asset` returns `UNSUPPORTED` and the core uploads the original asset through the normal path.
- **Deferred same-thread `GpuStage` on Android and OpenHarmony**: Android and OpenHarmony hosts run in deferred same-thread `GpuStage` mode, queuing submitted scene commands and `register_filtered_asset` assets so the Slint render thread executes zero-readback filtering and compositing on the same GPU thread.

Older hosts, headless runs, and environments without an available GPU stage (such as OpenHarmony's software rendering fallback) use offscreen rendering and CPU frame leases for the entire session. The first-party CMVS core stays on the SDK offscreen path: in addition to camera, mesh, projective mesh, and crossfade commands outside the wire protocol, parent-child layer masks require compositing an intermediate surface, applying a byte-exact alpha LUT, and reinserting the result at its original draw position. Any hosted GPU path must perform those steps on the same device and reuse the intermediate texture directly in subsequent draws. Lucifen continues publishing immutable snapshots of its mutable CPU canvas through `native::lease_cpu` without emitting host scene commands.

## Converted-game compatibility

`Descriptor.capabilities` carries optional semantic bits without changing ABI version 3, C layout, or fingerprint:

- `CAP_NATIVE_SCRIPT_IDENTITY` (64): validates an explicit converted-script hash and isolates saves and read state for that script; markerless games retain their original namespace.
- `CAP_CONFIGURED_FONT_PRIORITY` (128): configured font takes priority over script or restored primary font hints, including ruby and UI text.
- `CAP_NATIVE_EMBEDDED_TEXT` (256): native SC display operands decode Unicode scalar literal escapes for offline-embedded translations without runtime translation tables. Musica recipes require 256; RFVP native GBK/unified-font recipes require 192, sharing the same descriptor and receipt check.
- `CAP_NATIVE_NAME_RESOURCES` (512): reads name constants from native SC, reproduces original live and history naming rules, and falls back read-only to the EXE when resources are absent. Yorino requires `256|512=768` without modifying the EXE.
- `CAP_AUTHORED_GALLERY_CLIP` (1024): supports logical `clip` rectangles on authored gallery layers. Perseus recipes that generate gallery layouts require this bit.

A Luau recipe can declare `required_capabilities = 192` alongside `plugin_id` and `configuration` in its output profile, and the receipt preserves that requirement. Native-free import saves the recognized game and receipt strings; explicit advanced configuration or launch then validates typed settings and required capabilities against the selected core's real descriptor before opening the game. Automatic import still rejects receipts altered after conversion. Missing capabilities fail closed with a core-update prompt, and unknown requirements invalidate the profile rather than being ignored. Feature support is never inferred from version strings or filenames. Legacy profiles omitting the field require zero bits, and new receipts omit zero values.

## Text replacement levels

Descriptor capability bits are the single source of truth: no `CAP_TEXT_HOOK` means **none**; `CAP_TEXT_HOOK` alone means **synchronous**; `CAP_TEXT_HOOK | CAP_ASYNC_TEXT` means **async-v1**. Declaring `CAP_ASYNC_TEXT` alone is invalid. Third-party cores may choose synchronous replacement and keep their own scheduling model. Musica and the first-party CMVS core are maintained in independent repositories; Artemis uses SDK audio and remains a third-party core.

ABI version stays **3**. `OpenRequestTextV1` embeds the full base `OpenRequest` and appends an `AsyncTextServiceV1` pointer whose service table carries version `1` and an explicit size. The host sets the base header size to cover the extended structure. Cores check whether that size covers the extension before validating service version, size, and callbacks; a null pointer disables replacement. Existing external binaries keep using the unchanged synchronous `HostServices.text` callbacks. An async-v1 core never falls back to the synchronous path.

`submit` copies bounded text items before returning; `poll` returns `PENDING` immediately until completion. Only text advancement waits—rendering, animations, input, and audio keep running. Results preserve replacement semantics, item IDs, and `(session_epoch, context_epoch, request_id)` identity, with strictly increasing request IDs within a context. Resubmitting an unacknowledged request is idempotent. `CAPACITY` reports required caller buffer sizes without rerunning the provider or extensions; completed output stays available until `acknowledge`. `cancel` retires only the specified request, whereas `invalidate` advances the context and discards stale requests, source context, and provider cache. Callbacks must never wait for network or script execution.

Both Manager paths share the provider's `AsyncTranslationService`; the synchronous compatibility callback waits on the same result. Musica submits once and polls with retained buffers in its own pump without suspending audio. Enter, Space, primary click, or Ctrl skips a pending translation and displays the original replacement input; that input is consumed so it does not also advance the line. Skip mode also skips pending translations. Skipping, loading saves, rolling back, and closing discard late results; retrying a failure preserves the text event and identity without re-executing the VM.

## CPU surface leases

A Ready `FrameSurface` carries actual dimensions, stride, pixel/color/row metadata, frame identity, and one immutable CPU lease. Validate metadata and epoch before adopting it. Pending and Unchanged frames carry no pixel ownership. Display honors declared raster/logical geometry and color interpretation.

Every `frame` result carries the session's real identity, including Pending and Unchanged: `identity.session_epoch` equals the `OpenRequest.session_epoch` passed to `open`, `identity.output_epoch` equals the nonzero output epoch returned by `open` and reported by `state`, and `reserved` is `0`. Before the first published frame, Pending may use generation `0` with an empty lease (null pixels and owner, length `0`, no release callback). Unchanged repeats the caller's nonzero generation. Ready requires a nonzero generation and a lease length of exactly `stride × raster height`. The host adopts every result through `FrameSurface::validate_cpu(session_epoch)`, so an all-zero Pending identity fails with `STALE_CONTEXT` and a zero output epoch fails with `INVALID_ARGUMENT`. `shinki_emu_sdk::native::lease_cpu` creates only the lease and returns `None` when three leases are already outstanding; the core populates the identity itself and returns Pending in that case. Core tests should validate every returned surface with `validate_cpu`.

Return each lease exactly once, only after the real upload API stops reading its pixels. The owner and release callback must remain valid after session close and callable from other threads; release must never touch the VM, device, window, session, or host services. Holding a frame neither extends a gameplay session nor lets a core overwrite leased pixels. The ABI's `CpuFrame` wrapper releases an adopted lease even when validation fails.

## SDK ownership

CoreKit's [SDK](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/tree/main/Source/SDK/shinki-emu-sdk) supplies shared mechanisms rather than a second game runtime. `runtime` values stay process-internal; `native` shares configuration validation, epochs, cancellation, stale window-result rejection, and independent CPU leases; `native_input` performs bounded input copies without calling the VM. `NativeAudioOutput` and `NativeAudioConverter` serve core-owned device threads: `NativeAudioOutput::progress()` reports accepted and audible frames on the 48 kHz source timeline net of device and resampler latency so cores can drive media clocks, and `progress_reader()` returns a cloneable `NativeAudioProgressReader` readable from other threads while the device thread is blocked or idle. `write` accepts arbitrary lengths and carries any partial device block into the next write; call `flush()` before the device thread idles so all accepted frames play out (padding silence counts as accepted frames). Mixing, media clocks, native save formats, and game rules remain each core's responsibility.

## Core package

Standalone ZIPs produced by core repositories place `core.json` and the native library at the archive root. Manager installs the package into a directory named after the library stem:

```text
core.json
source-commit.txt          # first-party producer builds
shinki_emu_<core>.dll      # or libshinki_emu_<core>.so/.dylib
Resources/                 # included when required by the native core
licenses/
<native dependency files>
```

`core.json` uses `shinki.emu.core_package.v2` and records the package `plugin_id`, `library`, `version`, `abi`, and per-file paths and SHA-256 digests. `runtime` declares `display_name`, the exact Rust `target`, `android_context` (`required` or `optional`), and a sorted list of `implementations` (`plugin_id` and `family_id`). Loading still uses ABI v3 and `shinki_emu_query`. A package ID identifies an installation and is selectable only when explicitly listed in `implementations`.

Manager reads manifests without executing core code. Only implementations belonging to [known engine families](../../build/engine-families.toml) are exposed; packages with none are rejected. Local ZIP import requires no catalog entry. Catalog downloads additionally verify archive size, SHA-256, and release metadata against the chosen source. A local ZIP cannot claim official provenance merely by using an official ID. Legacy v1 packages require a v2 release to run in current Manager builds.

Official first-party builds include a manifest-hashed `source-commit.txt` containing the core repository's 40 lowercase hexadecimal Git commit characters with no trailing newline. Official forks keep typed `identity` metadata with `version` derived from it; community producers may use SemVer alone. See the [CoreKit producer contract](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/3b1d6e97dcfae94a6fa7b2991014cf89ea9059e9/tools/core-ci/README.md#self-describing-core-packages).
