---
title: CLI & Environment Reference
description: Complete command flags, exit codes, environment variables, and six-platform data directory layouts for shinki-emu-manager, shinki-emu-headless, shinki-pack, and cargo xtask.
---

# CLI & Environment Reference

This reference covers every subcommand and flag of ShinkiEMU's four command-line entry points (`shinki-emu-manager`, `shinki-emu-headless`, `shinki-pack`, and `cargo xtask`), all runtime and build environment variables, and default data directory paths across all six supported platforms.

---

## 1. `shinki-emu-manager`

The desktop binary launches the GUI when invoked with no subcommand and also provides built-in subcommands for headless core acceptance, offscreen UI snapshots, offline patching, and runtime Luau text extensions (Android and OpenHarmony launch exclusively through their native platform shells).

### Basic Usage & Windows Console Output Note

```sh
shinki-emu-manager              # Launch the GUI
shinki-emu-manager --version    # Print the product version (short: -V)
shinki-emu-manager --help       # Display CLI help (short: -h)
```

> [!TIP]
> **Windows Release console output**: Windows Release builds use `windows_subsystem = "windows"` and call `AttachConsole(ATTACH_PARENT_PROCESS)` on startup. When invoking CLI subcommands (`--version`, `patch list`, `headless`, etc.) from PowerShell, pipe or redirect output (for example `.\shinki-emu-manager.exe --version | Out-String`) so PowerShell waits synchronously for process exit and captures stdout cleanly.

### `headless`

Desktop windowless core acceptance (all desktop platforms; excludes iOS). Accepts the same flags as `shinki-emu-headless run`, while enforcing Manager's built-in game-directory recognition policy:

```sh
shinki-emu-manager headless --core <CORE> --game-dir <DIR> --output <DIR> [OPTIONS]
```

| Flag | Default | Description |
|---|---|---|
| `--core <PATH>` | Required | Path to a v2 core ZIP, unpacked core directory, or native dynamic library. |
| `--game-dir <DIR>` | Required | Source game directory (copied to an isolated temp directory before launch; original files and saves are never touched). |
| `--output <DIR>` | Required | Output directory for PNGs and JSON reports (must not reside inside `--game-dir` and must differ from `--baseline`). |
| `--frames <N>` | `60` | Number of 60 Hz host presentation samples captured after the first frame. |
| `--duration-ms <MS>` | None | Minimum presentation timeline in milliseconds (takes the greater of `--duration-ms` and `--frames`). |
| `--core-fps-limit <1..=240>` | None | Exercises the core's optional render frame-rate cap setting. |
| `--core-render-extent <W>x<H>` | None | Requests a logical/render extent resize after opening the core (e.g. `960x540`). |
| `--copy-out <REL-DIR>` | None | Exports a relative directory from the isolated game copy after normal session close. |
| `--capture-frame <N,N,...>` | None | Comma-separated 1-based sample indices to export as PNG + JSON sidecar; the final sample is always exported. |
| `--capture-ms <MS,MS,...>` | None | Comma-separated timestamps in milliseconds (rounded up to the next sample frame). |
| `--baseline <DIR>` | None | Directory of matching baseline PNGs for per-frame pixel comparison. |
| `--baseline-hash <sha256:...>` | None | Asserts the exact canonical RGBA8 pixel SHA-256 of the final frame. |
| `--max-channel-delta <0..=255>` | `0` | Maximum allowed per-channel difference tolerance. |
| `--changed-pixel-ratio <0.0..=1.0>` | `0.0` | Maximum allowed fraction of pixels exceeding `--max-channel-delta`. |
| `--script <FILE>` | None | Path to a `roukaku.user_input_sequence.v1` JSON array input replay script. |
| `--configuration <FILE>` | None | Path to a Manager `ConfigEntry` JSON array (e.g. `[{"id":"skip_disc_check","value":{"Bool":true}}]`). |
| `--startup-timeout-ms <MS>` | `30000` | Timeout in milliseconds after native `open` returns to receive the first completed CPU frame. |
| `--audio-device nullaudiodevice` | None | Explicitly selects the paced null audio device (requires the core to declare `headless_audio_device = nullaudiodevice`; exits with an error otherwise and never silently falls back). |

### `headless-ui`

Offscreen Manager UI capture using Slint's `MinimalSoftwareWindow` to render the real `ManagerWindow` without opening databases, networking, or native cores:

```sh
shinki-emu-manager headless-ui --page <PAGE> --output <DIR> [OPTIONS]
```

| Flag | Values / Range | Default | Description |
|---|---|---|---|
| `--page` | `library` \| `cores` \| `tools` \| `browser` \| `patches` \| `translation` \| `filters` \| `assembly` \| `settings` | Required | UI page to render. |
| `--language` | `zh-CN` \| `zh-cn` \| `en` \| `ja` | `zh-CN` | UI language. |
| `--theme` | `dark` \| `light` | `dark` | Dark or light theme. |
| `--width` | `360..=8192` | `1600` | Output pixel width (DPR fixed at 1). |
| `--height` | `360..=8192` | `1000` | Output pixel height (DPR fixed at 1). |
| `--output <DIR>` | Directory path | Required | Writes `<page>-<language>.png`, `.json`, and `.source.json`. |
| `--demo-data <FILE>` | JSON file | None | Optional display-only synthetic demo dataset. |
| `--settings-category` | `appearance` \| `system` \| `library-roots` \| `network` \| `translation` \| `input` \| `updates` \| `about` | `appearance` | Selects a settings category. The legacy `translation` value opens Tools → Live translation. |

### `core-package`

Desktop native Core ZIP management (Windows, macOS and Linux), without opening a game or modifying the game library database. It uses the same local package manifest/target validation, replacement consent, staging, and promotion as the Manager UI.

```sh
shinki-emu-manager core-package preview my-core.zip > preview.json
shinki-emu-manager core-package stage my-core.zip --preview preview.json > staged.json
# For a preview whose action is "replace", explicitly approve that exact preview:
shinki-emu-manager core-package stage my-core.zip --preview preview.json --confirm-replacement > staged.json
# If the stage receipt says "staged", activate that package only:
shinki-emu-manager core-package activate --receipt staged.json
```

Select the normal data directory, or set `SHINKI_EMU_DATA_DIR` to an absolute isolated Manager data directory before **all** commands. Review the preview's canonical data directory, plugin ID, version, archive SHA-256, and installed/pending receipts. Preview checks the package structure and archive identity, not the payload's complete binary/hash validation; stage performs the full checks. It may create the directory, permanent lock file and pending snapshot area, but publishes no package. A changed ZIP or changed slot invalidates the saved preview. A replacement requires the explicit flag in addition to that preview; there is no force flag. Identical installed archives are unchanged, and already-authorized identical pending packages are reused after payload verification.

The exclusive package operation is refused while this library has a cooperating Manager owner. Multiple Manager MCP or installed-core patch processes can hold shared package access; a normal Manager controller (GUI or headless-live) holds exclusive access because it may change packages/activate pending work. Independent directories remain independent. Close any older Manager version or external/direct DLL loader using these files first; they do not honor this cooperative OS lock. Never delete the lock file to unlock a running process. Manager access stays bound to the canonical leased root. On Windows, an open lock handle denies delete and rename sharing; external replacement or moving of the directory, and Unix unlinking of the lock file, are outside this cooperative protocol.

Activation verifies the exact stage receipt and old installed receipt again, invokes the existing single-package promotion, leaves unrelated pending packages alone, and returns an installed receipt only after verification. Unresolved promotion journals require normal Manager startup recovery. An activation error is not an assertion that rollback completed; inspect the package/startup result. Normal Manager startup can also activate already staged packages in the usual way. Only success returns a receipt on stdout; errors are JSON on stderr with nonzero exit. Use UTF-8 files for previews and receipts.

### `patch`

Listing, applying, and restoring offline Luau file patches:

```sh
# List patch metadata in a directory (one NDJSON record per line, no script execution)
shinki-emu-manager patch list [--scripts <DIR>]

# Apply an offline patch (--output and --in-place are mutually exclusive)
shinki-emu-manager patch apply \
  --script <FILE> \
  --source <DIR> \
  [--patch <DIR>] \
  [--core <PLUGIN-ID>] \
  (--output <NEW-DIR> | --in-place)

# Restore the most recent in-place patch (verifies patched files and backup hashes first)
shinki-emu-manager patch restore --game <GAME-DIR>
```

- When `--scripts` is omitted, `patch list` reads the `metadata/` directory beside the executable.
- When `--patch` is omitted, `patch apply` defaults to `--source`. `--core` accepts only the exact `plugin_id` of an installed core (never a bare library path) to service `ctx.transform`.
- Exit codes: `0` success, `1` error, `130` cancelled via `Ctrl-C`.

### Runtime Luau Text Extensions

Manage local trusted Luau text extensions loaded by `TextReplacementBridge` during gameplay:

```sh
shinki-emu-manager extension-install <ID> <SOURCE>           # Install a local extension (disabled by default)
shinki-emu-manager extension-enable <ID> <true|false>        # Enable or disable an installed extension
shinki-emu-manager extension-configure <ID> <CONFIGURATION>  # Provide an extension configuration file path
shinki-emu-manager extension-list                            # List installed text extensions
```

---

## 2. `shinki-emu-headless`

Standalone headless core acceptance and baseline comparison binary (`Source/Programs/shinki-emu-headless`). Building with `--no-default-features` drops `manager-ui` (omitting Slint). See [Headless execution](headless.md) for replay events, canonical pixel normalization, and output schemas.

| Subcommand | Usage | Description |
|---|---|---|
| `run` | `shinki-emu-headless run --core <CORE> --game-dir <DIR> --output <DIR> [...]` | Identical flag set to `shinki-emu-manager headless`, without Manager's pre-launch directory detection gate. |
| `compare` | `shinki-emu-headless compare --actual <PNG> --baseline <PNG> [--max-channel-delta <U8>] [--changed-pixel-ratio <F64>]` | Compares two PNGs in canonical RGBA8 pixel space and prints JSON metrics to stdout. |
| `ui` | `shinki-emu-headless ui --page <PAGE> --output <DIR> [...]` | Available when built with the `manager-ui` feature; identical flags to `shinki-emu-manager headless-ui`. |

### Exit Codes

| Code | Meaning |
|---|---|
| `0` | Succeeded (including all baseline pixel and replay assertions). |
| `1` | Invalid inputs, filesystem I/O failure, ABI/runtime error, or startup timeout without a frame. |
| `2` | CLI argument syntax error in standalone `shinki-emu-headless` (Manager retains exit code `1`). |
| `3` | Baseline pixel comparison mismatch or unmet `await` assertion in a replay script. |

---

## 3. `shinki-pack` (`Source/Tools/shinki-emu-pack`)

`shinki-pack` (Cargo package `shinki-emu-pack`) assembles prebuilt v2 native core packages into a 0-core base iOS `.ipa` or OpenHarmony `.hap`, seals the bundle manifest, re-signs the package, and verifies integrity.

### 1. Subcommand Reference

```sh
# Inspect the signed manifest JSON and platform metadata inside an IPA or HAP
shinki-pack inspect <BUNDLE>

# Assemble one or more core ZIPs/directories into a 0-core base bundle
shinki-pack assemble --base <BUNDLE> [--core <PATH>]... --out <OUT> [--replace] [SIGNING OPTIONS]

# Verify architectures, shinki_emu_query exports, per-file SHA-256 digests, and platform rules
shinki-pack verify <BUNDLE>
```

#### All `assemble` Flags

| Flag | Platform | Description |
|---|---|---|
| `--base <BUNDLE>` | iOS / OHOS | Required: path to a 0-core (`bundled_cores = none`) base IPA or HAP. |
| `--core <PATH>` | iOS / OHOS | Repeatable: path to a v2 core ZIP or unpacked core directory; omit to emit a 0-core bundle. |
| `--out <OUT>` | iOS / OHOS | Required: output path matching the base bundle extension (`.ipa` or `.hap`). |
| `--replace` | iOS / OHOS | Allow overwriting an existing `--out` file (refused by default). |
| `--codesign-identity <ID>` | iOS only (macOS host) | Runs `codesign --force --timestamp=none --sign <ID>` and strict verification on each embedded `.framework` and `Payload/ShinkiEMU.app` (pass `-` for ad hoc signing). |
| `--ohos-sign-tool <JAR>` | OHOS only | Path to OpenHarmony `hap-sign-tool.jar`; requires all 7 remaining `--ohos-*` signing flags below. |
| `--ohos-java <BIN>` | OHOS only | Path to the `java` executable used to invoke `hap-sign-tool.jar`. |
| `--ohos-keystore <P12>` | OHOS only | Path to the OpenHarmony `.p12` keystore. |
| `--ohos-keystore-pwd <PWD>` | OHOS only | Keystore password. |
| `--ohos-key-alias <ALIAS>` | OHOS only | Signing private key alias. |
| `--ohos-key-pwd <PWD>` | OHOS only | Signing private key password. |
| `--ohos-cert <CER>` | OHOS only | Application signing certificate (`.cer`). |
| `--ohos-profile <P7B>` | OHOS only | Debug or release signing profile (`.p7b`). |

### 2. Supported Mobile Targets

| Platform | Rust Target Triple | Architecture / ABI | Verification Rules |
|---|---|---|---|
| **iOS Device** | `aarch64-apple-ios` | AArch64 (`PLATFORM_IOS`) | Thin Mach-O64 dylib, minimum iOS 16.0, exports `_shinki_emu_query`, links only system libraries and its own `@rpath` Framework, forbids bundled `embedded.mobileprovision`. |
| **iOS Simulator** | `aarch64-apple-ios-sim`, `x86_64-apple-ios` | AArch64 / x86_64 (`PLATFORM_IOSSIMULATOR`) | Same as above; emits `iPhoneSimulator` Framework `Info.plist`. |
| **OpenHarmony** | `aarch64-unknown-linux-ohos`, `x86_64-unknown-linux-ohos` | `arm64-v8a` / `x86_64` | Little-endian ELF64 shared library; primary library exports `shinki_emu_query`; bundled `.so` files are placed under `libs/<abi>/` and hash-bound in `native-dependencies.json` and `bundled.manifest`. |

### 3. Cloud Assembly Workflow (`.github/workflows/assemble-mobile.yml`)

This repository ships a manual `workflow_dispatch` GitHub Actions workflow at [`.github/workflows/assemble-mobile.yml`](../../.github/workflows/assemble-mobile.yml) that fetches the base bundle and v2 core catalog, runs `shinki-pack assemble` and `verify`, and uploads downloadable artifacts:

| Input | Type | Default | Description |
|---|---|---|---|
| `manager_version` | `string` (required) | — | Manager release tag (bare SemVer, e.g. `0.4.3`). |
| `platform` | `choice` (required) | — | Target mobile platform: `ios` or `ohos`. |
| `cores` | `string` | `all` | `all` to bundle every compatible core, or a comma-separated list of `plugin_id[@version]` selectors. |
| `publish_to_release` | `boolean` | `false` | Attach the assembled bundle directly to the matching Manager GitHub Release. |

---

## 4. `cargo xtask`

`xtask` provides unified commands for target matrices, packaging, release verification, `shinki-metadata` maintenance, CI execution, and Apple cross-image builds (see [`xtask/src/cli.rs`](../../xtask/src/cli.rs) and [`xtask/src/metadata.rs`](../../xtask/src/metadata.rs)).

### 1. `matrix`: Query the Build Target Matrix

```sh
cargo xtask matrix
cargo xtask matrix --json --ci --since origin/main
cargo xtask matrix --json --scope no-ios
```

- `--json`: Outputs supported Manager build rows as JSON only.
- `--ci` (requires `--json`): Drops the redundant `x86_64-linux-android` row already covered by the universal Android APK build.
- `--since <REF>` (requires `--json`; mutually exclusive with `--scope`): Keeps only rows affected by changes since `<REF>`.
- `--scope <all|no-ios|windows-android>` (requires `--json`): Filters rows by release platform scope.

### 2. `package`: Build & Stage Manager Release Packages Locally

Requires the pinned `cargo-about 0.9.3` tool (see [Build from Source → Inputs and prerequisites](build-and-release.md#inputs-and-prerequisites)):

```sh
cargo xtask package \
  --target <TRIPLE> \
  --manager \
  [--version <SEMVER>] \
  --out <DIR> \
  [--bundled-cores none]
```

- `--manager` and `--core <ID>` are mutually exclusive (core packaging lives in each core's producer repo; passing `--core` prints the owning repository URL).
- `--bundled-cores` defaults to `none` (produces a 0-core base bundle ready for `shinki-pack assemble`; the legacy alias `configured` directs iOS/OHOS users to `shinki-pack assemble`).

### 3. `release`: Plan, Prepare & Verify Releases

```sh
# Dry-run the release plan without compiling
cargo xtask release --component manager --version 0.4.4 --scope all --dry-run

# Build one target's release artifact
cargo xtask release --component manager --target x86_64-pc-windows-msvc --version 0.4.4

# Verify all staged target artifacts in the selected scope
cargo xtask release --component manager --version 0.4.4 --scope all --verify
```

- `--component` must be `manager` (independent cores release from their own repositories).
- `--target`, `--verify`, and `--dry-run` are mutually exclusive; `--scope` accepts `all`, `no-ios`, or `windows-android`; `--bundled-cores` is also accepted.

### 4. `metadata`: Validate, Build & Intake `shinki-metadata`

When `--root` is omitted, `xtask` resolves `SHINKI_EMU_METADATA_DIR`, then `../shinki-metadata`, then `.work/shinki-metadata`:

| Subcommand | Flags | Description |
|---|---|---|
| `metadata schema` | `[--out <DIR>]` | Exports all JSON Schemas from Rust DTOs (defaults to `<metadata>/schema`). |
| `metadata validate` | `[--root <DIR>]` | Validates all source entries, the full v1 snapshot, and the v2 runtime core catalog. |
| `metadata build` | `--out <NEW-DIR> [--root <DIR>]` | Builds the static v1 snapshot (`index.json`, `compatibility*.json`, `patches*.json`, `cores*.json`). |
| `metadata build-runtime` | `--out <NEW-DIR> [--root <DIR>]` | Builds only the v2 runtime core distribution feed (excluding legacy packages). |
| `metadata resolve-core` | `--plugin-id <ID> --platform <PLAT> --abi <ABI> [--root <DIR>]` | Resolves the newest installable core record and outputs JSON without downloading. |
| `metadata intake` | `--kind <compatibility\|patch> [--repo <OWNER/REPO>] --event <FILE> --out <NEW-DIR> [--root <DIR>]` | Converts a reviewed issue event JSON into candidate repository files and `approval.json` without executing scripts. |

### 5. `ci`: Execute a Single Manager CI Matrix Row

```sh
cargo xtask ci \
  --target x86_64-pc-windows-msvc \
  --component manager \
  --report .work/reports/manager-windows.json \
  [--bundled-cores none]
```

### 6. `apple-image`: Build a Private Apple Cross-Compilation Image on Linux

Requires `SHINKI_APPLE_SDK_DIR` pointing to a lawfully obtained, extracted Apple SDK directory:

```sh
cargo xtask apple-image --target aarch64-apple-darwin
```

---

## 5. Environment Variables

### 1. Runtime Environment Variables

| Variable | Scope | Description |
|---|---|---|
| `SHINKI_EMU_DATA_DIR` | All platforms (Manager) | Overrides the default data directory (useful for portable mode, profile isolation, or automated testing). |
| `SHINKI_EMU_GAME_DIR` | Desktop (Manager) | Additional single game directory (or platform path-separated list) scanned at startup. |
| `SHINKI_EMU_GAME_DIRS` | Desktop (Manager) | Additional game root directories scanned at startup (split on the OS `PATH` separator: `;` on Windows, `:` on Unix). |
| `RUST_LOG` | Manager / Headless | `tracing-subscriber` log filter (e.g. `info`, `shinki_emu_manager=debug`); overrides the in-app dynamic log-level toggle when set. |
| `WGPU_BACKEND` | Desktop / Android / OHOS | Forces a specific WGPU backend (`dx12`, `vulkan`, `gl`, `metal`; setting `software` on OHOS enables software rendering). Bypasses persisted `graphics.backend` and the crash watchdog. |
| `SHINKI_EMU_OHOS_SOFTWARE` | OpenHarmony | Truthy values (e.g. `1`) force the OpenHarmony software presentation path, bypassing hardware EGL/Vulkan. |
| `SHINKI_EMU_DXC_PATH` | Desktop (Filter) | Explicit path to the external DXC library (`dxcompiler.dll` / `libdxcompiler.so` / `libdxcompiler.dylib`) for Magpie Format 4 HLSL filter compilation. |
| `RUST_MIN_STACK` | Headless / Core debugging | Overrides the default Rust thread stack size in isolated child processes; `shinki-emu-headless` guarantees at least **8 MiB** and preserves larger caller-supplied values. |
| `APPIMAGE_EXTRACT_AND_RUN` | Linux AppImage | Set to `1` to extract and run the AppImage automatically on systems or containers without FUSE. |

### 2. Build, Metadata & Packaging Environment Variables

| Variable | Tool | Description |
|---|---|---|
| `SHINKI_EMU_METADATA_DIR` | `cargo xtask metadata` | Path to a local `shinki-metadata` checkout (lower priority than `--root`). |
| `SHINKI_EMU_VCPKG_ROOT` | CoreKit / build scripts | Shared pinned vcpkg root to avoid rebuilding third-party C/C++ dependencies across repositories. |
| `SHINKI_EMU_PRODUCT_VERSION` | Cargo / `xtask` | Overrides the SemVer product version compiled into Manager (defaults to `Cargo.toml`; must match `SHINKI_EMU_CI_VERSION` when both are set). |
| `SHINKI_EMU_MANAGER_FEATURES` | `xtask build` / `package` | Comma-separated extra Manager Cargo features (e.g. `no-core-download`). |
| `SHINKI_EMU_GRADLE_OFFLINE` | `xtask package` (Android) | Set to `1` to pass `--offline` to Gradle for offline build verification. |
| `SHINKI_EMU_CORE_INPUTS` | `xtask package` (Mobile) | Root directory of staged mobile producer core/host inputs (must be paired with `SHINKI_EMU_CORE_INPUT_LOCK`). |
| `SHINKI_EMU_CORE_INPUT_LOCK` | `xtask package` (Mobile) | Path to the reviewed `shinki.emu.core-input-lock.v1` JSON digest lock file. |
| `SHINKI_EMU_ANDROID_KEYSTORE` | `xtask` / Gradle (Android) | Path to the Android production signing keystore (mutually exclusive with `SHINKI_EMU_ANDROID_KEYSTORE_BASE64`). |
| `SHINKI_EMU_ANDROID_KEYSTORE_BASE64` | `xtask` (Android) | Base64-encoded Android production signing keystore (for CI secret injection). |
| `SHINKI_EMU_ANDROID_KEYSTORE_PASSWORD` | `xtask` / Gradle (Android) | Android signing keystore password. |
| `SHINKI_EMU_ANDROID_KEY_ALIAS` | `xtask` / Gradle (Android) | Android signing private key alias. |
| `SHINKI_EMU_ANDROID_KEY_PASSWORD` | `xtask` / Gradle (Android) | Android signing private key password. |
| `SHINKI_EMU_ANDROID_VERSION_CODE` | `xtask` / Gradle (Android) | Positive integer Android APK `versionCode` (required for packaging). |
| `SHINKI_EMU_OHOS_SIGNING_DIR` | `xtask package` (OHOS) | Directory **outside the repository** holding OpenHarmony test/release signing materials. |
| `SHINKI_APPLE_SDK_DIR` | `cargo xtask apple-image` | Extracted Apple SDK directory containing `SDKSettings.json`, `System/`, and `usr/`. |

---

## 6. Default Data Directories Across All Six Platforms

Manager stores its SQLite game library, installed cores (`cores/`), diagnostic logs (`diagnostics/`), cover/metadata caches, and Real-ESRGAN weights (`effects/models/`) inside the platform data directory. Any platform can override this path with `SHINKI_EMU_DATA_DIR`.

| Platform | Default Data Directory | Source Location |
|---|---|---|
| **Windows** | `%APPDATA%\Shinkirou\ShinkiEMU\data` | `directories::ProjectDirs::from("org", "Shinkirou", "ShinkiEMU").data_dir()` (`platform/desktop.rs`) |
| **macOS** | `~/Library/Application Support/org.Shinkirou.ShinkiEMU` | Same as above (`platform/desktop.rs`) |
| **Linux** | `$XDG_DATA_HOME/shinkiemu` (defaults to `~/.local/share/shinkiemu`) | Same as above (`platform/desktop.rs`) |
| **Android** | `/data/user/0/org.shinkirou.shinkiemu/files` (app-private `internal_data_path`) | `AndroidApp::internal_data_path()` (`platform/android.rs`) |
| **iOS** | `<AppSandbox>/Library/Application Support/org.shinkirou.shinkiemu` | `sandbox().join("Library/Application Support/org.shinkirou.shinkiemu")` (`platform/ios.rs`) |
| **OpenHarmony** | `<Ability.filesDir>/ShinkiEMU` | `files_directory().join("ShinkiEMU")` (`platform/ohos.rs`) |

> [!NOTE]
> The paths above store Manager's own data and installed cores. **Game-local ShinkiEMU state** (such as Musica saves, downloaded patch caches, staging transactions, and in-place patch backups) lives inside `<game>/.shinki/` so original game layouts stay clean and unmodified.
