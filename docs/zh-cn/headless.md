---
title: 无窗口运行
description: 核心出帧验收、输入回放、截图基线比较和 Manager 界面截图。
---

# 无窗口运行与界面截图

`shinki-emu-headless` 面向自动化核心验收与文档/门户 UI 截图，复用 Manager 的 C ABI v4 loader、原生会话和 CPU 帧租约。输入脚本直接使用工作区已固定 RoukakuEngine 版本的 `roukaku-headless-protocol` 中的 `roukaku.user_input_sequence.v1`，不引入第二套输入协议。

| 场景 | 独立运行器命令 | Manager 内置入口 |
|---|---|---|
| 核心出帧验收与输入回放 | `shinki-emu-headless run ...` | `shinki-emu-manager headless ...` |
| PNG 像素基线比对 | `shinki-emu-headless compare ...` | — |
| 截取 Manager 深/浅主题三语界面 | `shinki-emu-headless ui ...` | `shinki-emu-manager headless-ui ...` |

> [!NOTE]
> 历史发行版 [Manager `0.1.0-beta.8`](https://github.com/Project-Shinkirou/ShinkiEMU/releases/tag/manager-v0.1.0-beta.8) 不含独立可执行文件。可以用下方命令从源码构建。

## 原生服务与 Luau 扩展

批量运行和独立 MCP 可在启动时用 `--extension-data <根目录>` 加载可信的 `extensions/*.json` 已启用记录。在线翻译使用 `--translation-profile <TranslationProfile.json>` 和环境变量 `SHINKI_HEADLESS_TRANSLATION_KEY`。Manager MCP 沿用本机扩展开关、翻译开关、当前服务商和系统密钥存储。启用在线翻译后，游戏文本可能发送到所选服务商。

CLI 的 `run.json` 和 MCP 原图响应中的 `services` 列出核心扩展、菜单、可用动作和宿主提供的服务。同步与异步文本替换、原生回调和两版字幕服务复用 Manager 实现。`caption` 保存最近观察到的字幕，报告可能包含游戏原文。默认使用 CPU，`--gpu-scene` 启用离屏渲染，追加 `--gpu-interop` 可在兼容的 DX12 设备上协商资源互操作和共享纹理。实际路径见 `output_frames` 或 MCP 的 `route`。

`--initial-render-extent` 指定启动分辨率，`--core-render-extent` 在打开后动态调整。MCP 的 `game_open` 使用同名下划线字段，也支持 `gpu_scene`、`gpu_interop`、`core_fps_limit` 和 `ack_single_button_modals`。

批量运行可重复传入 `--service-action '10:{"type":"pause","paused":true}'`，在指定 tick 的物理输入前执行。MCP 在 `game_computer.actions` 中传入 `{"type":"service","command":{"type":"pause","paused":true}}`，将 `paused` 设为 `false` 恢复。其他命令包括按已公布编号调用菜单的 `menu`（`control`）、扩展动作 `extension`（`name`）和手柄 `gamepad`（`control` 为 0–19，`value` 为 −1 到 1，归零释放）。物理输入脚本不能回放这些命令，MCP 录制期间会拒绝执行。

## 用 MCP 操作游戏

在桌面版的 **设置 → 系统 → MCP 服务** 中选择 Codex TOML 或 JSON，复制配置并合并到客户端。开关默认开启，客户端连接时按需启动服务。关闭后，Manager 会拒绝新的游戏会话，正在运行的游戏和独立 Headless 不受影响。

桌面版运行 `shinki-emu-manager mcp`，在 `game_open` 中传入已选好核心的游戏库 ID 或完整标题。重名时使用 ID。独立版运行 `shinki-emu-headless mcp --core <核心路径>`，传入游戏目录。只加载可信的本地核心。两个命令都使用 stdio，标准输出留给 MCP 客户端。无界面构建可使用 `--no-default-features --features mcp`。

每个 Server 同时运行一个游戏。操作仅作用于游戏画面。MCP 在原游戏路径使用正常配置，游戏可写入实际存档。回看和存读档请操作游戏内菜单。关闭 Server 会关闭游戏。下文的临时隔离与空音频命令参数仅适用于批量测试。

依次调用以下工具。坐标以返回的 PNG 左上角为原点，按实际像素计算。游戏在调用间继续运行，遇到黑场可再次截图或稍等。

| Tool | Arguments |
| --- | --- |
| `game_open` | `{"game":"C:/Games/MyGame","record":true,"audio_device":"nullaudiodevice"}` |
| `game_computer` | `{"actions":[{"type":"screenshot"}],"checkpoint":"initial"}` |
| `game_computer` | `{"actions":[{"type":"keypress","key":"Space"},{"type":"wait","duration_ms":350}],"checkpoint":"after-space"}` |
| `game_status` | `{}`（可选的只读元数据） |
| `game_listen` | `{"duration_ms":2000}` |
| `game_watch` | `{"duration_ms":1000,"frames":4}` |
| `game_observe` | `{"duration_ms":2000,"frames":4}` |
| `game_close` | `{}` |

可选的 `game_status` 返回普通 owner 最近一次采样的原生会话状态、输出 epoch、距采样的时间，以及宿主观测的帧计数和最后接受帧的标识、尺寸及已知输出路径。它不向 owner 入队命令或唤醒 owner，不额外查询 Core 或交付回调。状态缺失或原生失败时只返回固定错误类别，不包含原生错误文本。可能尚无帧，也可能与当前输出 epoch 不同；即使 epoch 一致，也不能保证原生 UI 未发生变化。本查询不捕获像素，不更新点击坐标，也不报告游戏选项、输入是否可用或动作是否已消费。`game_computer` 的响应保持不变。

静音测试请使用游戏副本，在 `game_open` 中指定 `audio_device` 为 `nullaudiodevice`。省略时沿用正常播放方式。

`game_listen` 回听最近最多 5000 毫秒的宿主 PCM，返回 48 kHz 双声道 WAV。`game_watch` 和 `game_observe` 在接下来的 100–5000 毫秒内采集 2–8 张最大 640 × 360 的 PNG。点击坐标请以 `game_computer` 原图为准。JSON 列出相对毫秒数和音频帧偏移。`game_observe` 同时返回对应的音频，缺少 PCM 或发生重置时查看 `audio` 字段。客户端需要支持 MCP 音频。

默认不记录。传入 `record: true` 后，`game_close` 返回可保存为 JSON 的输入数组。用同一起点执行 `run --script`。检查点名称须唯一。脚本可能包含玩家按键，请在分享前检查。

## 构建与核心验收

```powershell
cargo build --locked -p shinki-emu-headless
cargo test --locked -p shinki-emu-headless
cargo clippy --locked -p shinki-emu-headless --all-targets -- -D warnings
shinki-emu-headless run --core core-package.zip --game-dir C:/Games/MyGame --frames 180 --capture-frame 1,60,180 --output artifacts/run
shinki-emu-headless run --core core-package.zip --game-dir C:/Games/MyGame --frames 180 --script replay.json --output artifacts/compare --baseline artifacts/run
shinki-emu-headless compare --actual artifacts/compare/frame-000180.png --baseline artifacts/run/frame-000180.png --max-channel-delta 4 --changed-pixel-ratio 0.001
```

独立运行器和桌面端的 `shinki-emu-manager headless` 都通过 `--core` 接收核心 ZIP、解压目录或动态库路径。ZIP 内的依赖文件会保留在解压后的原生库同级目录中，与 Manager 行为一致。用 `--no-default-features` 构建独立运行器可省去 Manager 界面；Manager 的界面截图命令是 `headless-ui`。

两个命令和独立版 MCP 都使用 Manager 的内置识别规则，在指定包内按相同顺序选择逻辑核心，不读取游戏库中保存的选择。目录无法识别时返回 `SHINKI_EMU_GAME_ENGINE_UNRECOGNIZED`。已识别游戏但指定包内没有匹配实现时返回 `SHINKI_EMU_FAMILY_BINDING_MISMATCH`。

运行器先把整个游戏复制到独立临时目录，再把副本路径交给核心。游戏目录内的存档与配置写入只影响副本，原存档目录不会被作为可写路径传给核心。大游戏需要足够的临时空间；符号链接和特殊文件会被拒绝。核心是本机可执行代码，该隔离用于保护常规存储，不是针对不可信代码的操作系统沙箱；配置中明确指向游戏目录外的路径应改为临时路径。

核心在单独子进程中启动，HOME、AppData、XDG、缓存与 TEMP 均指向临时位置，原生线程启动后不再修改进程环境。核心声明字符串 `save_root` 时，运行器始终把它绑定到独立临时存档目录，覆盖传入值。输出目录不能位于源游戏内，也不能与基线目录相同。

owner 线程与 Rust 原生工作线程的默认栈预算为 8 MiB；核心调试构建若需要更大的启动临时空间，可显式设置更大的 `RUST_MIN_STACK`，运行器会保留它。核心自行指定的线程栈大小仍由核心负责。

核心的尺寸、位置、模式、可见性与最小化请求作用于一致的虚拟显示状态，不创建系统窗口；状态查询返回该虚拟状态。需要用户回答的原生模态请求明确失败，宿主不会编造对话框答案。

默认情况下，Headless 遇到模态对话框会停止并报告标题和正文。在隔离测试中可传入 `--ack-single-button-modals` 自动按下唯一按钮。该选项也会确认错误提示，不能代答多选或文本输入。日志可能包含游戏文本，请勿直接公开。

`--configuration` 接收 Manager 原有 `ConfigEntry` JSON 数组，例如 `[{"id":"profile_path","value":{"String":"key.toml"}}]`，字段 ID 以所选核心声明为准。`--startup-timeout-ms` 默认为 `30000`，从原生 `open` 返回后开始等待首个完整 CPU 帧。运行器不会静默关闭渲染、脚本、音频或视频来通过验收；核心自身需要的 GPU 和音频设备仍须可用。

### 运行期控制与产物导出参数

`run`（以及 `shinki-emu-manager headless`）还提供以下运行期验证与导出选项：

- `--core-fps-limit <1..=240>`：在无显示时钟条件下验证核心的可选渲染帧率上限。运行器会在开局前检查核心是否协商了 `shinki.emu.frame_pacing` v1 扩展（不支持则报错退出），在 `open` 成功后将帧率上限换算为最小帧间隔并调用 `FramePacingV1::update`。
- `--core-render-extent <WxH>`：在 `open` 成功后动态请求变更渲染分辨率（例如 `960x540`，宽高均须大于 0）。核心须支持 `shinki.emu.dynamic_render_extent` v1 扩展，且目标尺寸落在 `Descriptor.render` 声明的合法范围内，否则在打开会话前报错退出。
- `--copy-out <REL_DIR>`：会话正常关闭后，将隔离临时游戏目录中的指定相对子目录导出到 `<output>/game-copy-out`，便于保留并检查核心在运行过程中生成的存档或状态文件。`<REL_DIR>` 必须是游戏目录内的普通相对路径（不允许 `.`、`..`、冒号或符号链接），且 `<output>/game-copy-out` 已存在时拒绝覆盖。

### 空音频输出与 CrySirror 定时快进

无窗口检查逻辑或出帧时，可用 `--audio-device nullaudiodevice` 选择按时钟消费 PCM 的空音频输出。启动器在 probe 前检查核心是否在 `headless_audio_device` 中声明了 `nullaudiodevice`；没有则报 `core does not support the requested headless audio device`，退出码为 1。该参数覆盖 `--configuration` 中的对应字段，并记录在 `run.json`。

- 桌面 Siglus 只在隔离的无窗口子进程里声明该选项，使用 RoukakuEngine 的空音频设备，解码和混音照常运行。
- Windows 版 Lucifen 核心和 ADV32 也通过 SDK 的按时钟推进空音频输出支持该选项。

空音频模式不验证真实物理声音。Manager 和未传该参数的无窗口运行仍默认使用真实音频设备；设备故障不会自动回退到空输出。

```powershell
shinki-emu-headless run --core siglus-core.zip --game-dir C:/Games/MyGame --audio-device nullaudiodevice --frames 180 --output artifacts/siglus-null
```

CrySirror 支持定时回放快进，每个呈现帧最多执行 8 个模拟步进（`1..=8`）。搭配 `--audio-device nullaudiodevice`，并在 `--configuration` 配置文件中传入整数项 `headless_steps_per_frame`：设为 `1` 时使用正常宿主时钟；设为更高值（例如 `4`）时，核心连续执行多个 60 Hz 模拟步进并在每批结束后渲染一帧，回放输入仍按宿主时间线调度。

```json
[{"id":"headless_steps_per_frame","value":{"Integer":4}}]
```

### CrySirror QLIE

QLIE 默认执行原版 DVD 检查。没有光盘时，可在核心设置中启用 `skip_disc_check`（作用于已识别的 QLIE DVD 验证脚本模块）。无窗口运行时，把以下内容保存为 JSON 文件，再用 `--configuration` 指向该文件：

```json
[{"id":"skip_disc_check","value":{"Bool":true}}]
```

可用仓库内的 `Source/Tools/shinki-emu-patch/examples/qlie-overlay/qlie-overlay-local.luau` 将汉化资源装入新的游戏目录。补丁输入目录需包含 `release.json`，资源可用 `translation.pack` 提供，也可用清单 `launcher` 字段指定的 Silvana 汉化启动器提供。

清单中的 `directory` 填原版资源包所在的 `GameData` 目录名，资源包在游戏根目录时填空字符串；`source_name` 填用于识别版本的原版资源包文件名，`source_sha256` 填其 SHA-256；需要保留原版启动器时，`executable` 填它的文件名。

```sh
shinki-emu-manager patch apply \
  --script Source/Tools/shinki-emu-patch/examples/qlie-overlay/qlie-overlay-local.luau \
  --source original-game --patch translation-input --output translated-game
```

Manager 读取补丁结果时会应用中文字体设置。将补丁输出交给无窗口启动器时，可在 `--configuration` 文件中加入以下字段。Silvana 导入需要启用 `mixed_resource_names`，以解析 GBK 剧本中保留的 CP932 日文资源名：

```json
[
  {"id":"font_locale","value":{"Enum":"zh-Hans"}},
  {"id":"mixed_resource_names","value":{"Bool":true}}
]
```

## 时间、回放与基线

C ABI v4 由核心持有游戏时钟与生产线程，没有确定性单步接口。运行器在首个完整 CPU 帧之后按 `16,666,667 ns`（60 Hz）的宿主时间线采样呈现帧：`--frames N` 指 N 个宿主呈现采样点，不代表精确推进 N 个原生 VM 帧；`--duration-ms` 指最短时间线长度，两者取较大值。报告中的 `acquired_frames` 是实际取得的不同完整帧租约数，静态标题画面可以在多个采样点重复。精确跨次重放取决于核心本身的时序与确定性状态，必要时可启用 PNG 容差比较。

`--capture-frame 1,60,180` 按从 1 开始的采样号截图；`--capture-ms 2500` 按毫秒时间点向上取整到下一个宿主采样点截图。末帧始终导出。`--baseline <目录>` 比较同名 PNG；`--baseline-hash sha256:<64位十六进制>` 断言末帧的规范像素 hash。

`--script replay.json` 加载 `roukaku.user_input_sequence.v1` 协议的 `InputMessage` JSON 数组，每项包含 `schema`、固定 `session`、严格递增的 `sequence`、单调不降的 `tick` 和 `event`。指针坐标使用协议的归一化 `0..65535` 范围，先映射到当前显示帧的光栅像素，再由核心转换为逻辑坐标；逻辑尺寸与光栅尺寸不同时，运行器不重复缩放。一次点击由移动、按下和释放三条消息组成：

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

支持的事件类型包括 `resume`、`focus`、`keyboard`、`ime_commit`、`pointer_move`、`pointer_button`、`wheel`、`advance_ticks`、`await`、`checkpoint`；不受支持的协议事件明确失败。键盘使用 Manager 的物理键名（`KeyA`、`Enter`、`ControlLeft`、`ArrowDown`、`F1` 等），按下与释放分别记录。`advance_ticks` 延后后续消息而不打断已排期的定时截图。

`checkpoint` 的 `id` 同时用作导出的 `<id>.png` 文件名和 `--baseline` 目录中的比对文件名，必须唯一且为平面文件名，不能使用保留前缀 `frame-`。`await` 支持 `exists`（`key: "frame"`）和 `equals`（`key: "frame.sha256"` 与 `value_hash: "sha256:<64位十六进制>"`），在 `timeout_ticks` 内未满足即断言失败；`continue_at_match` 必须为 `false`，因为原生时钟无法回退。等待期间仍按计划截图，请确保总时间线留够加载与断言所需时长。

## 输出约定与退出码

核心帧和 Manager 界面截图共用 `<id>.png` 与 `<id>.json`。sidecar 包含尺寸、采样号、规范像素 hash（`pixel_hash`）、PNG 文件 hash（`png_hash`）和可选比较指标。核心成功运行另写 `run.json`；命令失败写 `failure.json`（含诊断信息与退出码）。基线不匹配时保留实际 PNG 和比较 sidecar。

规范像素统一为从上到下、紧密排列的 RGBA8 sRGB，alpha=255；先处理 BGRA、行间距、倒置行和线性 sRGB，再计算带 `sha256:` 前缀的 SHA-256。PNG 编码器差异不会影响像素 hash。默认零容差精确比较；启用容差时，任一 RGBA 通道差值大于 `--max-channel-delta` 的像素计为变化，变化像素占比不得超过 `--changed-pixel-ratio`。尺寸必须始终一致。

退出码定义如下：

- `0`：成功
- `1`：输入、文件、ABI、运行时或无帧失败
- `2`：独立程序的命令行语法错误（Clap 入口）
- `3`：基线比对或回放脚本断言失败

Manager 内置入口保留既有的语法错误退出码行为。

## 截取 Manager 自身界面

```powershell
shinki-emu-headless ui --page library --language zh-CN --theme dark --width 1600 --height 1000 --output artifacts/ui/dark
shinki-emu-headless ui --page cores --language en --theme light --output artifacts/ui/light
shinki-emu-headless ui --page patches --language ja --theme dark --output artifacts/ui/dark
shinki-emu-headless ui --page settings --settings-category library-roots --language zh-CN --output artifacts/ui/dark
```

页面支持 `library`、`cores`、`tools`、`browser`、`patches`、`translation`、`filters`、`assembly`、`settings`；语言支持 `zh-CN`（同时接受 `zh-cn`）、`en`、`ja`；主题支持 `dark` 与 `light`。宽高范围为 `360..=8192`，DPR 固定为 1。Manager 对应子命令为 `headless-ui`。

该模式直接用真实 `ManagerWindow` 与 `SlintManagerAdapter` 通过 `MinimalSoftwareWindow` 软件渲染路径离屏输出，不创建系统窗口，也不启动真实库扫描、数据库、账号、商店或网络服务。默认数据是自制演示文字，不含商业游戏封面或画面。可用 `--demo-data` 传入显示用 JSON，例如：

```json
{"games":[{"title":"自制示例","description":"界面演示"}],"roots":["C:/ShinkiEMU/Demo"]}
```

这些字符串仅用于界面展示，不会扫描目录或加载外部图片。输出文件为 `<page>-<language>.png`、对应 hash sidecar 与记录渲染器和数据来源的 `.source.json`；深浅主题请分别指定输出目录。

`--settings-category` 支持以下取值（`translation` 兼容旧命令，跳转至工具）：`appearance`、`system`、`library-roots`、`network`、`translation`、`input`、`updates`、`about`。
