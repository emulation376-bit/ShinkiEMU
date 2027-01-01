---
title: 命令行工具与环境变量参考
description: ShinkiEMU 全部可执行工具（shinki-emu-manager、shinki-emu-headless、shinki-pack、cargo xtask）的完整命令参数、退出码、环境变量与六平台数据目录参考。
---

# 命令行工具与环境变量参考

本文汇总 ShinkiEMU 仓库内四个主要命令行入口（`shinki-emu-manager`、`shinki-emu-headless`、`shinki-pack`、`cargo xtask`）的全部子命令与参数、运行时及构建环境变量，以及六大平台的数据目录布局。

---

## 一、`shinki-emu-manager`

桌面端主程序支持直接启动图形界面，也内置无窗口验收、界面截图、离线补丁与运行时 Luau 文本扩展管理子命令（Android 与 OpenHarmony 仅通过系统应用壳入口启动）。

### 基础用法与 Windows 终端输出提示

```sh
shinki-emu-manager              # 启动图形界面
shinki-emu-manager --version    # 打印产品版本号（缩写 -V）
shinki-emu-manager --help       # 查看帮助（缩写 -h）
```

> [!TIP]
> **Windows Release 构建终端输出说明**：Windows Release 二进制使用 `windows_subsystem = "windows"`，启动时会调用 `AttachConsole(ATTACH_PARENT_PROCESS)` 附着父终端。在 PowerShell 中调用 CLI 子命令（如 `--version`、`patch list`、`headless`）时，为确保同步等待命令退出并完整捕获标准输出，建议通过管道（例如 `.\shinki-emu-manager.exe --version | Out-String`）或重定向运行。

### `headless`

桌面端核心无窗口验收（iOS 除外），与独立工具 `shinki-emu-headless run` 共用同一套参数，但遵循 Manager 内置的游戏目录识别策略：

```sh
shinki-emu-manager headless --core <CORE> --game-dir <DIR> --output <DIR> [选项]
```

| 参数 | 默认值 | 说明 |
|---|---|---|
| `--core <PATH>` | 必填 | 核心 v2 ZIP、已解压核心目录或原生动态库路径。 |
| `--game-dir <DIR>` | 必填 | 源游戏目录（运行前自动复制到隔离临时目录，不修改源目录与原存档）。 |
| `--output <DIR>` | 必填 | 截图与 JSON 报告输出目录（不可位于源游戏目录内，也不可与 `--baseline` 相同）。 |
| `--frames <N>` | `60` | 首帧后的 60 Hz 宿主呈现采样帧数。 |
| `--duration-ms <MS>` | 无 | 最短呈现时间线（毫秒），与 `--frames` 取较大值。 |
| `--core-fps-limit <1..=240>` | 无 | 测试核心可选的渲染帧率上限设置。 |
| `--core-render-extent <W>x<H>` | 无 | 打开核心后请求切换逻辑/渲染尺寸（例如 `960x540`）。 |
| `--copy-out <REL-DIR>` | 无 | 会话正常关闭后，从隔离游戏副本导出指定相对目录。 |
| `--capture-frame <N,N,...>` | 无 | 逗号分隔的采样帧号（从 1 开始），导出对应 PNG 与 JSON sidecar；末帧始终导出。 |
| `--capture-ms <MS,MS,...>` | 无 | 逗号分隔的时间点（毫秒，向上取整到采样帧）。 |
| `--baseline <DIR>` | 无 | 包含同名基线 PNG 的目录，用于逐帧像素比对。 |
| `--baseline-hash <sha256:...>` | 无 | 断言末帧规范 RGBA8 像素的精确 SHA-256。 |
| `--max-channel-delta <0..=255>` | `0` | 允许的单通道最大差值容差。 |
| `--changed-pixel-ratio <0.0..=1.0>` | `0.0` | 允许超过通道容差的像素占比上限。 |
| `--script <FILE>` | 无 | `roukaku.user_input_sequence.v1` 输入回放 JSON 数组文件。 |
| `--configuration <FILE>` | 无 | Manager `ConfigEntry` JSON 数组文件（如 `[{"id":"skip_disc_check","value":{"Bool":true}}]`）。 |
| `--startup-timeout-ms <MS>` | `30000` | 原生 `open` 返回后等待首个完整 CPU 帧的超时毫秒数。 |
| `--audio-device nullaudiodevice` | 无 | 显式启用空音频设备（要求核心声明支持 `headless_audio_device = nullaudiodevice`，否则报错退出，绝不静默回退）。 |

### `headless-ui`

Manager 界面离屏截图，通过 Slint `MinimalSoftwareWindow` 软件渲染真实 `ManagerWindow`，不打开数据库、网络或原生核心：

```sh
shinki-emu-manager headless-ui --page <PAGE> --output <DIR> [选项]
```

| 参数 | 可选值 / 范围 | 默认值 | 说明 |
|---|---|---|---|
| `--page` | `library` \| `cores` \| `tools` \| `browser` \| `patches` \| `translation` \| `filters` \| `assembly` \| `settings` | 必填 | 要截取的界面页面。 |
| `--language` | `zh-CN` \| `zh-cn` \| `en` \| `ja` | `zh-CN` | 界面语言。 |
| `--theme` | `dark` \| `light` | `dark` | 深色或浅色主题。 |
| `--width` | `360..=8192` | `1600` | 输出像素宽度（DPR 固定为 1）。 |
| `--height` | `360..=8192` | `1000` | 输出像素高度（DPR 固定为 1）。 |
| `--output <DIR>` | 目录路径 | 必填 | 输出 `<page>-<language>.png`、`.json` 与 `.source.json`。 |
| `--demo-data <FILE>` | JSON 文件 | 无 | 自定义仅用于展示的合成演示数据集。 |
| `--settings-category` | `appearance` \| `system` \| `library-roots` \| `network` \| `translation` \| `input` \| `updates` \| `about` | `appearance` | 选择设置分类。旧值 `translation` 打开工具中的实时翻译。 |

### `core-package`

桌面端（Windows、macOS、Linux）本地原生核心 ZIP 管理，不打开游戏、不改动游戏库数据库。复用 Manager 界面原有的本地包校验、替换确认、暂存及激活机制。

```sh
shinki-emu-manager core-package preview my-core.zip > preview.json
shinki-emu-manager core-package stage my-core.zip --preview preview.json > staged.json
# 如果预览 action 是 replace，明确确认这一份精确预览：
shinki-emu-manager core-package stage my-core.zip --preview preview.json --confirm-replacement > staged.json
# 仅当暂存回执的 state 为 staged 时激活这一包：
shinki-emu-manager core-package activate --receipt staged.json
```

使用默认数据目录，或在所有命令前设置绝对路径的 `SHINKI_EMU_DATA_DIR`。检查预览中的实际数据目录、插件 ID、版本、ZIP SHA-256 及已安装/待处理回执。预览验证包结构和 ZIP 身份，并非完整的二进制和文件哈希校验；暂存执行完整校验。预览可能创建目录、锁文件、待处理快照区域，但不发布核心包。ZIP 或槽位变化会使预览失效，替换必须同时提交精确预览和确认参数，无强制覆盖参数。相同已安装包不变，已授权的同一待处理包在校验后复用。

独占包操作会在同库有合作的 Manager 所有者时拒绝。多个 Manager MCP 或已安装核心补丁程序可持共享锁；普通 Manager 控制器（GUI/headless-live）可激活和修改包，持独占锁。不同数据目录互不影响。旧版本 Manager、直接加载 DLL 或外部工具不遵守该锁，必须先关闭。不要删除锁文件解除运行中的所有权。Manager 始终使用取得租约时的规范化根目录。Windows 持锁句柄拒绝删除及重命名共享；外部替换或移动目录，以及 Unix 上删除锁文件，均不在协作式文件锁协议保障范围内。

激活再次核对精确暂存回执和旧安装回执，调用现有单包激活机制，不处理其他待安装包。未完成的激活日志须由正常 Manager 启动恢复。激活报错不表示已回滚，需检查实际安装/启动结果。正常 Manager 启动也可按既有方式激活已暂存包。成功时 stdout 输出 JSON 回执，失败时 stderr 输出 JSON 错误并返回非零退出码。预览和回执文件使用 UTF-8。

### `patch`

离线 Luau 文件补丁列举、应用与原位还原：

```sh
# 列举目录中的补丁元数据（每条一行 NDJSON，不执行脚本）
shinki-emu-manager patch list [--scripts <DIR>]

# 执行离线补丁（--output 与 --in-place 二选一）
shinki-emu-manager patch apply \
  --script <FILE> \
  --source <DIR> \
  [--patch <DIR>] \
  [--core <PLUGIN-ID>] \
  (--output <NEW-DIR> | --in-place)

# 还原最近一次原位补丁（先校验已修改文件与备份哈希）
shinki-emu-manager patch restore --game <GAME-DIR>
```

- `patch list` 省略 `--scripts` 时默认读取可执行文件同级的 `metadata/` 目录。
- `patch apply` 省略 `--patch` 时默认同 `--source`；`--core` 仅接受已安装核心的精确 `plugin_id`（不接受裸动态库路径），供脚本调用 `ctx.transform`。
- 退出码：`0` 成功、`1` 错误、`130` 用户按 `Ctrl-C` 取消。

### Luau 运行时文本扩展管理

用于管理游戏运行期间由 `TextReplacementBridge` 加载的本地受信任 Luau 文本扩展：

```sh
shinki-emu-manager extension-install <ID> <SOURCE>           # 安装本地扩展（默认禁用）
shinki-emu-manager extension-enable <ID> <true|false>        # 启用或禁用指定扩展
shinki-emu-manager extension-configure <ID> <CONFIGURATION>  # 传入扩展配置文件路径
shinki-emu-manager extension-list                            # 列出已安装的文本扩展
```

---

## 二、`shinki-emu-headless`

独立无窗口验收与基线比对可执行文件（`Source/Programs/shinki-emu-headless`），使用 `--no-default-features` 构建可剔除 `manager-ui`（即不编译 Slint 界面）。详细协议、回放事件与输出格式见 [无窗口运行与界面截图](headless.md)。

| 子命令 | 用法 | 说明 |
|---|---|---|
| `run` | `shinki-emu-headless run --core <CORE> --game-dir <DIR> --output <DIR> [...]` | 参数表与 `shinki-emu-manager headless` 完全一致；不附加 Manager 目录识别前置检查。 |
| `compare` | `shinki-emu-headless compare --actual <PNG> --baseline <PNG> [--max-channel-delta <U8>] [--changed-pixel-ratio <F64>]` | 按规范 RGBA8 像素比对两张 PNG，stdout 输出 JSON 结果。 |
| `ui` | `shinki-emu-headless ui --page <PAGE> --output <DIR> [...]` | 仅在启用 `manager-ui` feature 时可用，参数表与 `shinki-emu-manager headless-ui` 完全一致。 |

### 退出码约定

| 退出码 | 含义 |
|---|---|
| `0` | 执行成功（且所有像素基线与回放断言通过）。 |
| `1` | 输入无效、文件 I/O 失败、ABI/运行错误或启动超时未出帧。 |
| `2` | 独立程序 `shinki-emu-headless` 的命令行参数语法错误（Manager 沿用自身退出码 `1`）。 |
| `3` | 基线像素比对不通过，或回放脚本中的 `await` 断言失败。 |

---

## 三、`shinki-pack`（`Source/Tools/shinki-emu-pack`）

`shinki-pack`（Cargo 包名 `shinki-emu-pack`）用于将预编译好的 v2 原生核心包装配进 0 核心的 iOS 基础 `.ipa` 或 OpenHarmony 基础 `.hap`，并完成清单封签、重签与完整性校验。

### 1. 子命令参考

```sh
# 查看 IPA 或 HAP 内的签名清单 JSON 与平台信息
shinki-pack inspect <BUNDLE>

# 将一个或多个核心 ZIP/目录装配进 0 核心基础包
shinki-pack assemble --base <BUNDLE> [--core <PATH>]... --out <OUT> [--replace] [签名选项]

# 校验组装包的架构、shinki_emu_query 导出、逐文件 SHA-256 及平台约束
shinki-pack verify <BUNDLE>
```

#### `assemble` 全部参数

| 参数 | 适用平台 | 说明 |
|---|---|---|
| `--base <BUNDLE>` | iOS / OHOS | 必填：0 核心（`bundled_cores = none`）基础 IPA 或 HAP 路径。 |
| `--core <PATH>` | iOS / OHOS | 可重复传入：核心 v2 ZIP 或已解压目录路径；省略时产出 0 核心包。 |
| `--out <OUT>` | iOS / OHOS | 必填：输出路径，扩展名必须与基础包一致（`.ipa` 或 `.hap`）。 |
| `--replace` | iOS / OHOS | 允许覆盖已存在的 `--out` 文件（默认拒绝覆盖）。 |
| `--codesign-identity <ID>` | 仅 iOS（macOS 宿主） | 对嵌入的每个 `.framework` 及 `Payload/ShinkiEMU.app` 执行 `codesign --force --timestamp=none --sign <ID>` 与严格校验（传 `-` 做 ad hoc 签名）。 |
| `--ohos-sign-tool <JAR>` | 仅 OHOS | OpenHarmony `hap-sign-tool.jar` 路径；指定此项时须同时提供下方全部 7 项 OHOS 签名参数。 |
| `--ohos-java <BIN>` | 仅 OHOS | 用于执行 `hap-sign-tool.jar` 的 `java` 可执行文件路径。 |
| `--ohos-keystore <P12>` | 仅 OHOS | OpenHarmony `.p12` 密钥库文件路径。 |
| `--ohos-keystore-pwd <PWD>` | 仅 OHOS | 密钥库密码。 |
| `--ohos-key-alias <ALIAS>` | 仅 OHOS | 签名私钥别名。 |
| `--ohos-key-pwd <PWD>` | 仅 OHOS | 私钥密码。 |
| `--ohos-cert <CER>` | 仅 OHOS | 应用签名证书（`.cer`）路径。 |
| `--ohos-profile <P7B>` | 仅 OHOS | 调试或发布签名 Profile（`.p7b`）路径。 |

### 2. 支持的移动端目标

| 平台 | Rust Target Triple | 架构 / ABI | 校验规则 |
|---|---|---|---|
| **iOS 真机** | `aarch64-apple-ios` | AArch64 (`PLATFORM_IOS`) | 薄 Mach-O64 dylib，最低 iOS 16.0，导出 `_shinki_emu_query`，仅链接系统库与自身 `@rpath` Framework，禁止内置 `embedded.mobileprovision`。 |
| **iOS 模拟器** | `aarch64-apple-ios-sim`、`x86_64-apple-ios` | AArch64 / x86_64 (`PLATFORM_IOSSIMULATOR`) | 同上，写入 `iPhoneSimulator` Framework `Info.plist`。 |
| **OpenHarmony** | `aarch64-unknown-linux-ohos`、`x86_64-unknown-linux-ohos` | `arm64-v8a` / `x86_64` | 小端 ELF64 动态库，主库导出 `shinki_emu_query`，随包 `.so` 归置到 `libs/<abi>/` 并经 `native-dependencies.json` 与 `bundled.manifest` 哈希绑定。 |

### 3. 云端装配工作流（`.github/workflows/assemble-mobile.yml`）

仓库提供手动触发的 GitHub Actions 工作流 [`.github/workflows/assemble-mobile.yml`](../../.github/workflows/assemble-mobile.yml)（`workflow_dispatch`），用于在云端自动拉取基础包与 v2 核心目录、执行 `shinki-pack assemble` + `verify` 并产出可下载制品：

| 输入参数 | 类型 | 默认值 | 说明 |
|---|---|---|---|
| `manager_version` | `string`（必填） | — | Manager 发行标签（裸 SemVer，例如 `0.4.3`）。 |
| `platform` | `choice`（必填） | — | 目标移动平台：`ios` 或 `ohos`。 |
| `cores` | `string` | `all` | 填 `all` 装配全部兼容核心，或逗号分隔的 `plugin_id[@version]` 选择器。 |
| `publish_to_release` | `boolean` | `false` | 是否将装配结果直接上传附加到对应 Manager Release。 |

---

## 四、`cargo xtask`

`xtask` 提供统一的矩阵查询、打包、发布校验、元数据管理、CI 执行与 Apple 交叉镜像构建命令（源码见 [`xtask/src/cli.rs`](../../xtask/src/cli.rs) 与 [`xtask/src/metadata.rs`](../../xtask/src/metadata.rs)）。

### 1. `matrix`：查询构建目标矩阵

```sh
cargo xtask matrix
cargo xtask matrix --json --ci --since origin/main
cargo xtask matrix --json --scope no-ios
```

- `--json`：仅输出受支持的 Manager 构建行 JSON。
- `--ci`（需配 `--json`）：剔除已被通用 Android APK 行覆盖的冗余 `x86_64-linux-android` 行。
- `--since <REF>`（需配 `--json`，与 `--scope` 互斥）：仅保留自 `<REF>` 起受变更影响的组件行。
- `--scope <all|no-ios|windows-android>`（需配 `--json`）：按发布平台范围筛选。

### 2. `package`：本地构建并暂存 Manager 发行包

需先安装固定版本 `cargo-about 0.9.3`（见[从源码构建](build-and-release.md#输入与依赖)）：

```sh
cargo xtask package \
  --target <TRIPLE> \
  --manager \
  [--version <SEMVER>] \
  --out <DIR> \
  [--bundled-cores none]
```

- `--manager` 与 `--core <ID>` 二选一（核心打包已归属各自独立仓库，传 `--core` 会提示对应生产仓地址）。
- `--bundled-cores` 默认 `none`（产出 0 核心基础包供 `shinki-pack assemble` 装配；旧别名 `configured` 在 iOS/OHOS 上会提示改用 `shinki-pack assemble`）。

### 3. `release`：发布计划、准备与全量校验

```sh
# 演练发布计划（不编译）
cargo xtask release --component manager --version 0.4.4 --scope all --dry-run

# 构建单个目标发布物
cargo xtask release --component manager --target x86_64-pc-windows-msvc --version 0.4.4

# 校验选定范围内全部已准备的目标制品
cargo xtask release --component manager --version 0.4.4 --scope all --verify
```

- `--component`：须传 `manager`（独立核心由各自仓库发布）。
- `--target`、`--verify`、`--dry-run` 互斥；`--scope` 可选 `all`、`no-ios`、`windows-android`；支持 `--bundled-cores`。

### 4. `metadata`：`shinki-metadata` 校验、构建与 Intake

未显式传 `--root` 时，依次查找 `SHINKI_EMU_METADATA_DIR` → `../shinki-metadata` → `.work/shinki-metadata`：

| 子命令 | 参数 | 说明 |
|---|---|---|
| `metadata schema` | `[--out <DIR>]` | 从 Rust DTO 导出全部 JSON Schema（默认写入 `<metadata>/schema`）。 |
| `metadata validate` | `[--root <DIR>]` | 全量校验源条目、v1 完整快照与 v2 运行时核心目录。 |
| `metadata build` | `--out <NEW-DIR> [--root <DIR>]` | 生成 v1 静态快照（含 `index.json`、`compatibility*.json`、`patches*.json`、`cores*.json`）。 |
| `metadata build-runtime` | `--out <NEW-DIR> [--root <DIR>]` | 仅生成 v2 运行时核心分发源（排除旧版包）。 |
| `metadata resolve-core` | `--plugin-id <ID> --platform <PLAT> --abi <ABI> [--root <DIR>]` | 查询最新可安装核心记录并输出 JSON（不执行下载）。 |
| `metadata intake` | `--kind <compatibility\|patch> [--repo <OWNER/REPO>] --event <FILE> --out <NEW-DIR> [--root <DIR>]` | 将已审核 Issue 事件 JSON 转为候选入库文件与 `approval.json`（不执行脚本）。 |

### 5. `ci`：执行单条 Manager CI 矩阵行

```sh
cargo xtask ci \
  --target x86_64-pc-windows-msvc \
  --component manager \
  --report .work/reports/manager-windows.json \
  [--bundled-cores none]
```

### 6. `apple-image`：在 Linux 上构建私有 Apple 交叉镜像

需先设置 `SHINKI_APPLE_SDK_DIR` 指向合法获取并解压的 Apple SDK 目录：

```sh
cargo xtask apple-image --target aarch64-apple-darwin
```

---

## 五、环境变量完整参考

### 1. 运行时环境变量

| 变量名 | 适用范围 | 说明 |
|---|---|---|
| `SHINKI_EMU_DATA_DIR` | 全部平台（Manager） | 覆盖默认数据目录路径（用于便携模式、多配置隔离或自动化测试）。 |
| `SHINKI_EMU_GAME_DIR` | 桌面端（Manager） | 启动时额外扫描的单个（或按平台路径分隔符分隔的）游戏目录。 |
| `SHINKI_EMU_GAME_DIRS` | 桌面端（Manager） | 启动时额外扫描的多个游戏根目录（按系统 `PATH` 分隔符拆分，Windows 用 `;`，Unix 用 `:`）。 |
| `RUST_LOG` | Manager / Headless | `tracing-subscriber` 日志过滤器（如 `info`、`shinki_emu_manager=debug`）；设置后会覆盖界面内的动态日志级别切换。 |
| `WGPU_BACKEND` | 桌面 / Android / OHOS | 强制指定 WGPU 图形后端（如 `dx12`、`vulkan`、`gl`、`metal`；OHOS 上设为 `software` 等价于启用软件渲染）。设置时会跳过 `graphics.backend` 持久化设置与崩溃看门狗。 |
| `SHINKI_EMU_OHOS_SOFTWARE` | OpenHarmony | 设为真值（如 `1`）强制启用 OpenHarmony 软件呈递路径，绕过硬件 EGL/Vulkan。 |
| `SHINKI_EMU_DXC_PATH` | 桌面端（Filter） | 显式指定外部 DXC 编译器库路径（`dxcompiler.dll` / `libdxcompiler.so` / `libdxcompiler.dylib`），供 Magpie Format 4 HLSL 滤镜编译使用。 |
| `RUST_MIN_STACK` | Headless / 核心调试 | 覆盖隔离子进程中 Rust 线程默认栈大小；`shinki-emu-headless` 默认至少保留 **8 MiB**，若调用方设置更大值则会透传保留。 |
| `APPIMAGE_EXTRACT_AND_RUN` | Linux AppImage | 设为 `1` 时在缺少 FUSE 的环境（容器/精简系统）中自动解包运行 AppImage。 |

### 2. 构建、元数据与打包环境变量

| 变量名 | 适用工具 | 说明 |
|---|---|---|
| `SHINKI_EMU_METADATA_DIR` | `cargo xtask metadata` | 指定本地 `shinki-metadata` 仓库根目录（优先级低于 `--root`）。 |
| `SHINKI_EMU_VCPKG_ROOT` | CoreKit / 构建脚本 | 指定共用的固定版本 vcpkg 根目录，避免各仓库重复下载编译三方 C/C++ 库。 |
| `SHINKI_EMU_PRODUCT_VERSION` | Cargo / `xtask` | 显式覆盖编译进 Manager 的产品 SemVer 版本号（未设时沿用 `Cargo.toml` 版本；若与 `SHINKI_EMU_CI_VERSION` 同时存在须保持一致）。 |
| `SHINKI_EMU_MANAGER_FEATURES` | `xtask build` / `package` | 逗号分隔的附加 Manager Cargo feature 列表（例如 `no-core-download`）。 |
| `SHINKI_EMU_GRADLE_OFFLINE` | `xtask package`（Android） | 设为 `1` 时向 Gradle 传入 `--offline`，用于离线构建校验。 |
| `SHINKI_EMU_CORE_INPUTS` | `xtask package`（移动端） | 指向已暂存的移动端生产方核心/宿主输入根目录（必须与 `SHINKI_EMU_CORE_INPUT_LOCK` 成对设置）。 |
| `SHINKI_EMU_CORE_INPUT_LOCK` | `xtask package`（移动端） | 指向经人工审查的 `shinki.emu.core-input-lock.v1` JSON 摘要锁文件。 |
| `SHINKI_EMU_ANDROID_KEYSTORE` | `xtask` / Gradle（Android） | Android 生产签名密钥库文件路径（与 `SHINKI_EMU_ANDROID_KEYSTORE_BASE64` 二选一）。 |
| `SHINKI_EMU_ANDROID_KEYSTORE_BASE64` | `xtask`（Android） | Base64 编码的 Android 生产签名密钥库内容（适合 CI Secret 注入）。 |
| `SHINKI_EMU_ANDROID_KEYSTORE_PASSWORD` | `xtask` / Gradle（Android） | Android 签名密钥库密码。 |
| `SHINKI_EMU_ANDROID_KEY_ALIAS` | `xtask` / Gradle（Android） | Android 签名私钥别名。 |
| `SHINKI_EMU_ANDROID_KEY_PASSWORD` | `xtask` / Gradle（Android） | Android 签名私钥密码。 |
| `SHINKI_EMU_ANDROID_VERSION_CODE` | `xtask` / Gradle（Android） | Android APK 整数 `versionCode`（正整数，打包必填）。 |
| `SHINKI_EMU_OHOS_SIGNING_DIR` | `xtask package`（OHOS） | 指向**仓库外部**的 OpenHarmony 测试/发布签名材料目录。 |
| `SHINKI_APPLE_SDK_DIR` | `cargo xtask apple-image` | 指向解压后含 `SDKSettings.json`、`System/`、`usr/` 的 Apple SDK 目录。 |

---

## 六、六大平台默认数据目录路径

Manager 的 SQLite 游戏库、核心安装目录（`cores/`）、诊断日志（`diagnostics/`）、封面/元数据缓存以及 Real-ESRGAN 权重（`effects/models/`）均存放在平台数据目录下；任何平台均可通过环境变量 `SHINKI_EMU_DATA_DIR` 覆盖默认位置。

| 平台 | 默认数据目录路径 | 代码来源 |
|---|---|---|
| **Windows** | `%APPDATA%\Shinkirou\ShinkiEMU\data` | `directories::ProjectDirs::from("org", "Shinkirou", "ShinkiEMU").data_dir()`（`platform/desktop.rs`） |
| **macOS** | `~/Library/Application Support/org.Shinkirou.ShinkiEMU` | 同上（`platform/desktop.rs`） |
| **Linux** | `$XDG_DATA_HOME/shinkiemu`（默认 `~/.local/share/shinkiemu`） | 同上（`platform/desktop.rs`） |
| **Android** | `/data/user/0/org.shinkirou.shinkiemu/files`（应用私有 `internal_data_path`） | `AndroidApp::internal_data_path()`（`platform/android.rs`） |
| **iOS** | `<AppSandbox>/Library/Application Support/org.shinkirou.shinkiemu` | `sandbox().join("Library/Application Support/org.shinkirou.shinkiemu")`（`platform/ios.rs`） |
| **OpenHarmony** | `<Ability.filesDir>/ShinkiEMU` | `files_directory().join("ShinkiEMU")`（`platform/ohos.rs`） |

> [!NOTE]
> 以上路径存储的是 Manager 自身的数据与已安装核心；**游戏内产生的 ShinkiEMU 私有状态**（例如 Musica 存档、下载的补丁缓存、事务暂存区与原位补丁备份）则统一存放在对应游戏目录的 `<game>/.shinki/` 下，不会污染原版游戏文件结构。
