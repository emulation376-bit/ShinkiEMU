---
title: 核心 ABI 与 SDK
description: C ABI v3 生命周期、能力位、协商扩展、GPU 场景服务、目录识别与核心包格式。
---

# 核心 ABI 与 SDK

本页说明 ShinkiEMU 的原生核心边界契约、C ABI v3 生命周期、目录识别规则与核心包结构。整体模块分层见[架构说明](architecture.md)，适配现有引擎或编写新核心的实战步骤见[核心开发指南](core-development.md)。

## 架构与调用总览

```mermaid
sequenceDiagram
  participant Host as Manager / Headless (宿主 owner 线程)
  participant Core as Native Core (原生核心 owner 线程)
  Host->>Core: query() → CoreApi v3 表
  Host->>Core: initialize() / describe()
  Host->>Core: open(config, host_services) → session handle
  loop 活跃会话
    Host->>Core: input() / control() (入队拥有型事件)
    Core-->>Host: state() / frame() (只读已发布状态与不可变 CPU 帧租约)
    Host->>Core: release_frame(lease) (上传完成后归还一次)
  end
  Host->>Core: cancel() (可并发唤醒阻塞调用)
  Host->>Core: close() (等待 worker 退出并释放句柄)
```

Manager 在加载核心描述符时映射以下 9 个能力位（`Descriptor.capabilities`）：

| 能力位（`Descriptor.capabilities`） | 数值 | 含义 |
|---|---|---|
| `CAP_CPU_SURFACE` | `1` | 必需能力；支持通过不可变 CPU 帧租约发布画面 |
| `CAP_TEXT_HOOK` | `4` | 支持宿主文本替换；单独声明时走同步替换路径 |
| `CAP_RENDER_EXTENT` | `16` | 支持自定义渲染尺寸；须配合 `Descriptor.render` 声明合法范围（`1..=16384`） |
| `CAP_ASYNC_TEXT` | `32` | 非阻塞异步文本替换（`async-v1`）；须同时声明 `CAP_TEXT_HOOK`，不回退到同步回调 |
| `CAP_NATIVE_SCRIPT_IDENTITY` | `64` | 校验转换脚本 hash，隔离对应存档与既读命名空间 |
| `CAP_CONFIGURED_FONT_PRIORITY` | `128` | 配置字体优先于脚本或恢复状态中的首选字体，包括 ruby 和 UI 文字 |
| `CAP_NATIVE_EMBEDDED_TEXT` | `256` | 原生 SC 显示操作数支持离线嵌入 Unicode 译文（Musica 配方） |
| `CAP_NATIVE_NAME_RESOURCES` | `512` | 从原生 SC 读取姓名常量并遵循原版实时/历史姓名规则，资源缺失时只读回退 EXE |
| `CAP_AUTHORED_GALLERY_CLIP` | `1024` | 按逻辑 `clip` 矩形裁剪鉴赏布局图层 |

## 协议与入口

原生协议为 `shinki.emu.native.c.v3`，ABI 数值版本为 **3**。动态核心导出 `shinki_emu_query`，静态集成注册同一签名的 Query 函数。Rust 契约由公开的 [ShinkiEMU CoreKit](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit) 仓库维护在 `Source/FamilyApi/shinki-emu-abi`，C 与 C++ 使用同一提交中生成的 [`shinki_emu.h`](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/main/Source/FamilyApi/shinki-emu-abi/include/shinki_emu.h)。请选用消费方所固定 CoreKit 版本对应的头文件。修改 Rust 类型定义后，安装 cbindgen 0.29.2 并在 CoreKit 仓库根目录重新生成头文件：

```sh
cargo install --locked cbindgen@0.29.2
mkdir -p .work
abi=Source/FamilyApi/shinki-emu-abi
cargo metadata --locked --format-version 1 > .work/metadata.json
cbindgen --config "$abi/cbindgen.toml" --crate shinki-emu-abi --metadata .work/metadata.json --output "$abi/include/shinki_emu.h" "$abi"
```

在 CoreKit 中将重新生成的头文件与 Rust 改动一同提交。[CoreKit CI（`abi.yml`）](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/main/.github/workflows/abi.yml)会比对重新生成的结果并校验 C 语法。传入 `--metadata` 可避免 cbindgen 内部的 `cargo metadata` 调用改写 `Cargo.lock`。

边界只传 C 布局值，包括版本头、有界借用字节、不透明句柄、状态码和函数指针；Rust 拥有型容器与异常展开不跨 ABI。动态库及不可变 descriptor 存储保持驻留。`query` 接收版本号和函数表输出指针；不支持的版本将输出置空。`query` 不执行 I/O、不启动 worker，也不安装 logger。

Manager 在发送 `INPUT_POINTER_CANCEL` 前会先协商 `shinki.emu.input_pointer_cancel` v1（返回 ABI v3 的 `Header`）。该事件用于撤回按住的按键而不触发点击，在当前无有效帧时沿用最近一次接受的指针位置，且 `pressed` 与 `repeat` 均为 0。正常点击抬起仍发送 `INPUT_POINTER_BUTTON`；未提供该扩展的旧核心继续接收原有释放事件。

## 目录识别

只读目录识别由独立 crate `shinki-emu-probe`（`Source/Manager/shinki-emu-probe/src/detection/`）实现。`shinki_emu_probe::detection::detect_game_directory(&Path, &NativeCancellation)` 返回 `Result<Vec<EngineDetection>, DetectionError>`；同模块还提供基于抽象只读文件树 trait `DetectionTree` 的 `detect_game_tree`，供 Android SAF 等平台文件提供方复用相同的格式规则与读取预算。匹配结果只含 `family_id` 与 `format`（及可选的声明式匹配信息），不依赖已安装插件，也不使用原生 `FamilyProbeCandidate` 报告。每个家族最多返回一项，按 `family_id` 排序；出现多个家族时交由调用方选择，空数组表示未识别。家族识别、核心实现兼容性与实际运行成功分开判断。

识别范围涵盖游戏根目录及 `Data`、`GameData`、`Data/pack`、`StartData`、`game`、`USRDIR`，目录名不区分大小写。扫描跳过链接和特殊文件，最多枚举 **4,096** 个条目、读取 **1,024** 个文件，总物理读取上限为 **32 MiB**，单个打开的文件句柄累计读取上限为 **16 MiB**；重新打开的解析阶段共用总额度。读取和解析阶段之间会检查取消标志，阻塞中的文件系统调用不会被强行中断。真实 I/O 失败、取消和读取超限返回错误，不返回部分候选，也不能写入未匹配缓存。坏格式和截断候选不命中，但继续检查其他文件。规则变更时递增 `detection::CACHE_VERSION`（当前为 **`14`**），缓存同时跟踪目录内容变化。

识别流程还会解析 `Select.ini` 首条合法 TAB 分隔记录的活动 append 目录，拒绝越界和链接路径。验证过的 Musica 密钥可用于有界发现归档别名及嵌套别名；补丁回执提供受限的 profile/archive/loose-script 路径。PAZ 的连续 `A`–`Z` 分卷按同一逻辑流读取，沿用上述预算。各项规则覆盖特定格式结构，不代表在不执行程序的条件下能够穷举引擎接受的全部输入。

Manager 在 [`build/engine-families.toml`](../../build/engine-families.toml) 中共维护 **85** 个已识别引擎家族。下面列出部分家族的识别依据：

| Family ID | 检查内容 | 覆盖边界 |
| --- | --- | --- |
| `fvp` | HCB/BCH 系统描述偏移、入口、标题边界和 syscall 记录 | 无固定 magic；后缀只决定是否尝试结构解析，不能单独命中 |
| `siglus` | `Scene.pck`/`Scene.chs`、Steam 版 `sceneen.pck`/`scenezh.pck` 结构、可选 `pack_scn`，以及 UTF-8/CP932 `Select.ini` 的首条合法 append | 活动目录缺失或不安全时不回退到后续条目；密钥由启动阶段检查 |
| `artemis` | PF2/6/8 有界完整索引、`system.ini` 条目及资源范围 | 没有项目入口的 PF 归档不入库 |
| `musica` | 限量检查 `keys.v2` 标记、脚本和系统归档的目录结构及分卷连续性；补丁回执可声明安全的别名 | 仅列为候选。不读取密钥或解密归档，以已安装核心的原生 probe 为准 |
| `softpal` | 直接 Sv20 或 PAC 有界索引中的 Sv20/入口；解析 `archive.dat` 初始 profile 路径，包括 `data.pac`/`csv.pac` 内的清单 | 遵循原生引导的 profile 0，不替换后续 profile，不用 EXE/appid 白名单；越界路径和非 PAC 封装保持未知 |
| `krkr` | XP3 索引，或 `Scripts.execStorage` 字面启动引用及实际目标中的 KiriKiri builtin 调用，排除注释和字符串 | 动态计算 loose TJS、歧义源码、EXE 内嵌 XP3 和自定义归档保持未知 |
| `ethornell` | 候选目录直属文件中的 BURIKO ARC20 索引，或含 `ipl._bp` 的 PackFile 索引，以及资源范围 | 不解压引导脚本，不保证 VM 兼容 |
| `cmvs` | CPZ3/5/6/7 固定头和索引范围，或 PS2A 段范围 | CPZ1/2 保持未知；加密索引、校验和、profile 兼容性留给启动检查 |
| `lucifen` | 根目录的 `SCRIPT.LPK`（不区分大小写）、LPK1 文件头和索引范围 | 加密索引、`gameinit.sob` 和启动资源由选定核心在启动时校验 |
| `adv32` | 根目录的 `AdvData/MES/start.mes`（不区分大小写）、受支持的 MES 版本标记和有效的入口偏移表 | 指令与入口是否落在指令边界上，由选定核心在启动时校验 |
| `leaf` | 候选目录直属的 KCAP 或 LAC 归档索引有效，且包含同名、非空的 BNR/TXT 剧本配对 | 不依赖 EXE 或作品名；归档内容与启动资源由所选核心验证 |
| `mages` | MPK v2 有界完整索引和资源范围；Steam/PC 版根目录存在 `game.exe` 时，校验成对的 `USRDIR/script.mpk` + `USRDIR/system.mpk` 或 `data/script.cpk` + `data/mes00.cpk`（CRI CPK） | 归档结构证明家族，不代表 Impacto 选定运行 profile 可用 |
| `stcm2` | 导出根目录包含 `control.nacp` 和 `romfs`；校验明文 CPK/TOC 索引，以及剧本归档前八个成员中的两个独立 STCM2L v2 文件头 | 仅将导出根目录列为候选。检查原始文件头或 CRILAYLA 中原样保存的前缀，不解压、不匹配发行版；由选定核心在启动时验证发行版 |
| `renpy` | RPA2/3、RPC2，或旧 zlib-RPYC 中完整 pickle opcode 流声明的序列化 `renpy.ast` 对象 | 只检查字节，不导入、构造或执行 pickle；通用 zlib/pickle、RPA1、纯源码保持未知 |
| `onscripter` | 根目录按优先级检查 `0.txt`、`00.txt`、`nscr_sec.dat`、`nscript.dat`（文本脚本按需续读编号分卷，校验 `*define` → `game` → `*start`），并可选校验 `arc.nsa`/`arc.sar` 归档索引；可由 `crysirror-onscripter` 执行 | 需外部密钥表的 `nscript.___` 保持未知；具体脚本兼容性留给核心验证 |

Manager 同时识别 YU-RIS 的 YPF、Yuka System 的 YKC、Shiina Rio 的 WARC、LiveMaker 的 VF、EntisGLS 的 CSX、LC-Script Engine 的配套归档和索引等经典格式，覆盖 `build/engine-families.toml` 中的全部 85 个家族。识别检查签名、索引范围或配套文件，显示名称取自 [VNDB 引擎表](https://dl.vndb.org/dump/)。格式依据参考 [GARbro](https://github.com/morkt/GARbro/tree/b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0/ArcFormats)、[FuckGalEngine](https://github.com/Inori/FuckGalEngine/tree/c966c2bf82975d078beb3b9c0b53f7390d3618d9) 和 [VNTranslationTools](https://github.com/arcusmaximus/VNTranslationTools/tree/36fbe909d02f2e9bb187443e03e2df595f56bfec/VNTextPatch.Shared/Scripts)。

CrySirror 的 33 个逻辑核心共用一个动态库。除上表已覆盖的 `qlie`、`onscripter` 等家族外，Manager 按下列安装布局识别其余作品，所有规则共用目录扫描预算：

| 引擎 | 识别方式 |
| --- | --- |
| AVG32、RealLive | `Gameexe.ini` 配合 PDT 资源或 `Seen.txt` |
| CatSystem2、System4、CVNS、ExHibit | 启动配置及其声明的 KIF、AIN、PSS 或 RLD 资源 |
| Majiro、SugarPot、codeX RScript、N-System、N2System、WillPlus | 资源包索引边界、启动资源包和引擎标记 |
| System-NNN、Malie | 安装目录中的启动文件，或引擎配置与加密资源包；回调 ABI 和资源包配置由所选核心检查 |
| CM3D2、COM3D2、AmanatsuLocation、Unity | 播放器数据目录、序列化设置、脚本资源包以及 Mono 或 IL2CPP 布局 |
| Cocos2d-x、TyranoScript、Flash、Naughty Dog | Lua 或 JavaScript 入口、KAG 脚本、独立 SWF，或 PS3 游戏资源包及清单 |

扫描只用限量读取的文件签名、结构和声明路径，不依赖引擎格式库，也不按作品名匹配。游戏库和核心列表依赖扫描结果、只含元数据的 `core_catalog` 与已校验的 `core.json`，不会为此查询原生核心。仅有候选证据时不会自动绑定核心。

用户显式准备高级配置、诊断或启动时，owner 才异步激活选定 plugin；诊断不打开游戏。启动使用选定核心的新鲜 probe，并保留 open 前的再次校验。已驻留核心及暂存更新仍遵守重启语义，不自动换用其他实现。未知 plugin 和裸库保留可见诊断，不靠自动 query 补全信息。

文件补丁通过 `ctx.transform(operation, bytes, parameters)` 在原生 owner 线程上调用已选核心的可选扩展 `shinki.emu.patch_transform` v1。核心只收到资源字节和 JSON，不接收游戏路径或可写文件句柄。补丁工作线程仍负责读写授权、暂存和回滚；旧的引擎专用 Lua 接口不受支持。

高级配置失败原因关联当前游戏与所选 plugin，默认配置失败关联当前默认 plugin，不读取全局通知。关闭通知或查看另一部游戏不会丢失原条目的原因；重试、成功或更换实现时，再清除或切换对应原因。

现有 schema 7 的 game ID、路径、family 和可空 `GameSettings.emulator_id` 原样保留。每个游戏的 family/format 识别结果、待验证的回执字符串使用既有 `app_state` 保存，不伪造 plugin ID，不重复建库。缓存格式 2 保存识别器结果，以 `detection::CACHE_VERSION` 和有界的资源前后指纹失效，不再依赖核心清单。旧缓存作未命中；取消、I/O 和读取上限错误不会变成 NoMatch 或负缓存。

扫描失败但 owner 仍可用时，可在同一会话中重试识别，已有记录保留，重试不初始化核心。owner 或清单启动失败仍需重启。

## 生命周期

1. **query** 取得不可变 `CoreApi` 表，检查版本、大小和必需函数指针。
2. **initialize** 在普通核心操作之前接入诊断。
3. **describe** 返回 family/plugin 标识、版本、格式、类型化配置和能力。CPU surface 是必需能力；非零渲染尺寸须由 descriptor 声明并落在范围内。
4. **probe** 检查游戏目录，`NO_MATCH` 属于正常结果。返回字符串借用模块存储，到下一次普通调用前有效，宿主先复制所需元数据。
5. **open** 校验配置并创建原生会话。失败时清理资源并返回空句柄；成功返回 session/context/output 身份和 surface 元数据。
6. **input** 将输入复制为有序拥有型事件并入队；**control** 请求暂停、恢复或已保留且可安全重试的操作。指针坐标对应当前显示帧的光栅像素及身份。
7. **state**、**frame** 读取已发布状态和画面，不推进 VM。失败会话携带类型化错误；只有核心声明安全时，宿主才提供重试。
8. **cancel** 可以并发调用，必须唤醒阻塞中的原生服务，不能排在被取消操作后面等待。
9. **close** 无论返回何种结果都消耗句柄；返回前等待 worker 和回调结束。宿主先阻止新 cancel，再等已有 cancel 返回，最后 close。
10. **extension** 协商具名、带版本的 C 表。不支持时返回 `UNSUPPORTED` 和空输出。

### 可选协商扩展（`CoreApi.extension`）

宿主通过 `CoreApi.extension(name, version, &out)` 按需协商以下 10 项 ABI v3 扩展；所有扩展表在库生命周期内保持不可变：

| 扩展名 | 版本 | C 表 / 主要回调 | 用途 |
| --- | --- | --- | --- |
| `shinki.emu.multi_core` | `1` | `MultiCoreV1`（`size`、`select_game`、`select_plugin`） | 在单动态库内按游戏目录或逻辑 `plugin_id` 选择对应逻辑核心的 `CoreApi` |
| `shinki.emu.android_context` | `1` | `AndroidContextV1`（`initialize`） | Android 动态核心在 `initialize` 前绑定进程级 `JavaVM*` 与 Application JNI 全局引用 |
| `shinki.emu.config_paths` | `1` | `ConfigPathsV1`（`fields`、`count`） | 为路径配置字段提供文件后缀筛选与只读原生路径校验 |
| `shinki.emu.input_pointer_cancel` | `1` | `Header`（ABI v3） | 声明支持 `INPUT_POINTER_CANCEL` 指针取消事件，撤回按下状态而不产生点击 |
| `shinki.module_owner` | `1` | `ModuleOwnerApi`（`create`、`destroy`） | 为真实跨会话模块资源（如共享图形实例）提供显式 owner 生命周期管理 |
| `shinki.emu.patch_transform` | `1` | `PatchTransformV1`（`transform`） | 在原生 owner 线程上为补丁 `ctx.transform(...)` 提供无文件句柄的纯内存资源转换 |
| `shinki.emu.session_menu` | `1` | `SessionMenuApi`（`items`、`count`，上限 16 项） | 声明核心自定义游戏内菜单项，宿主通过 `control >= CONTROL_CORE_BASE`（`0x1000`）调用 |
| `shinki.emu.audio_output` | `1` | `OpenRequestAudioV1` / `AudioOutputV1` | 由宿主播放核心提交的 48 kHz 立体声 f32 混音。SDK 的 `HostAudioSink` 提供写入、排空、进度查询与取消。未协商时沿用原有设备。 |
| `shinki.emu.session_pause` | `1` | `SessionPauseV1`（`set_paused`） | 在 owner 线程显式请求会话暂停（`1`）或恢复（`0`），独立于窗口生命周期通知 |
| `shinki.emu.frame_pacing` | `1` | `FramePacingV1`（`update`） | 向核心传递 `FramePacingHint`（刷新周期、下次刷新偏移、最小帧间隔），用于渲染限帧与显示节拍同步 |
| `shinki.emu.dynamic_render_extent` | `1` | `DynamicRenderExtentV1`（`request`） | 运行期间在 `Descriptor.render` 声明范围内动态请求变更渲染分辨率 |

`shinki.module_owner` 由模块 owner 线程在诊断初始化后创建，在全部会话结束后销毁。其他无需跨会话资源的核心应返回 `UNSUPPORTED`，无需构造空壳 owner。

`shinki.emu.config_paths` v1 为已有路径字段补充文件类型筛选和只读校验。宿主在激活核心时复制有长度上限的元数据，并在 owner 线程上将文件选择器返回的绝对路径交给核心校验；校验失败时保留原有设置。未提供扩展的核心仍使用不筛选文件类型的选择器，并在打开会话时校验。ABI v3 描述符和配置字段的布局不变。

显式激活 Android 动态核心时，宿主在 `initialize` 前协商 `shinki.emu.android_context` v1（`AndroidContextV1`，表头沿用 ABI v3），传入 `JavaVM*` 和进程生命周期内有效的 Application JNI 全局引用。不能传入 Activity 或线程局部的 `JNIEnv*`。同一组参数可重复绑定。发现和安装核心时不调用此扩展。

OpenHarmony 的宿主在 `OpenRequestDirectoriesV1` 中附带 Ability 的 `cacheDir` 和 `filesDir`。该结构保留 `OpenRequestGpuV1` 前缀，核心读取目录字段前检查请求大小；空字节串表示未提供。路径是绝对 UTF-8 字符串，仅在 `open` 调用期间有效，核心若要在会话中保留必须自行复制。电影解码等临时文件放入 `cacheDir`，关闭后删除；持久文件放入 `filesDir`，由核心按核心和游戏区分子目录。

普通 ABI 调用在宿主 owner 线程串行执行。核心自己的原生 owner 负责 VM 推进、渲染/音频调度及资源生命周期。Manager 只提供输入、控制和宿主服务，没有 advance 回调。取消和 epoch 校验会拒绝旧会话或旧输出代次的迟到结果。

共享 Rust 诊断桥对每条原始事件只转发一次。宿主回调向同一个静态链接 tracing subscriber 发出的嵌套事件，不会再次经 ABI 回传。线程局部保护覆盖字段格式化和回调，在返回或异常展开时复位；其他线程和后续事件不受影响。所有使用 `shinki-emu-abi/diagnostic-bridge` 的核心共用这项行为，无需改变日志级别或 worker 栈预算。

## 单库多逻辑核心（Multi-Core）

可选的 `shinki.emu.multi_core` v1 扩展返回一个库生命周期内不可变的 C 表。其字段依次为 `uint32_t size` 以及两个签名为 `Status(Bytes selector, const CoreApi **out, Error *error)` 的回调：`select_game` 接收已安装游戏目录，`select_plugin` 接收逻辑 `plugin_id`。

两个回调均返回所选逻辑核心的普通 ABI v3 `CoreApi` 表；无法识别选择器时返回 `NO_MATCH` 并将输出置空。选择过程可以只读方式检查游戏资源，但发生在 `initialize` 之前，且不创建会话。

选中返回的 `CoreApi` 表独立负责自身的 descriptor、扩展协商、初始化与会话操作。Headless 运行器通过游戏目录调用 `select_game` 选择逻辑核心；Manager 在激活阶段按目录记录的逻辑 `plugin_id` 调用 `select_plugin`，并核对返回 descriptor 的 `plugin_id` 与 `family_id` 是否一致。未提供该扩展的库沿用普通的 ABI v3 入口。

## 可选 GPU 场景服务

`OpenRequestGpuV1` 保留完整的 `OpenRequestTextV1` 前缀，末尾新增 `GpuSceneServiceV1` 指针。核心先检查请求大小，再检查服务表的版本、大小和回调。宿主未提供服务，或 `create` 返回 `UNSUPPORTED`，就在开局时选用原有 CPU 帧。核心仍须支持旧宿主和 headless。ABI v3 和核心入口不变。

Manager 持有 WGPU 设备和队列。核心只拿到当前会话内有效的目标 ID，通过 C 布局提交有序绘制命令。SDK 在调用期间借出命令；宿主可通过 retain/release 保留不可变的贴图和字形。Manager 在自己的纹理上绘制，直接采样，或把纹理交给滤镜。普通出帧不跨 ABI 传设备、Rust 对象或帧缓冲像素。帧代次由宿主分配；换目标不重置代次，关闭后的提交会被拒绝。

`shinki_emu_sdk::gpu_scene::SceneOutput` 在开局时选定出帧路径，持有绘制目标，重建目标时不重新协商。整套绘制命令都能用 v1 表达的核心以 `SceneRequirements::Sprites` 打开，再调用 `submit(&frame, logical)`。只有离屏分支返回的像素才走原有 CPU 帧租约；宿主 GPU 分支只在确实需要像素时调用 `capture()`。Musica 用这套接口出帧，并显式捕获存档缩略图。

`GpuSceneServiceV2` 在原样保留的 v1 表尾部加上 `present_raster`，用表大小声明支持，前缀的版本仍为 `1`。已经在 CPU 上画好的特效可以走这个回调，不会改用基础 CPU 帧租约；两个提交回调共用同一目标序号和宿主帧代次。宿主保留不可变的特效画面，只在显示时上传。启用硬件合成的 ADV32 请求 `SpritesWithNativeRaster`。普通场景留在宿主 GPU 上；碎屏特效在进入时按需捕获一次画面，原有的 CPU 存档绘制不变。

`GpuSceneServiceV3` 在原样保留的 v2 表尾部追加 `register_filtered_asset` 回调（由 `base.base.size` 声明支持，服务版本仍为 `1`），接收 `GpuAssetScaleRequestV3`，用于在资源加载期按资产执行 GPU 缩放与过滤：

- **过滤模式标志**：`GPU_ASSET_FILTER_OPAQUE = 1` 用于不透明 CG 或背景，允许运行完整的 GPU 滤镜链（包括 Anime4K、Real-ESRGAN、FSR 等；`flags = 0` 默认按不透明处理）；`GPU_ASSET_FILTER_ALPHA_SAFE = 2` 用于透明立绘和 UI。
- 含 Anime4K 或 Real-ESRGAN 的链先向全透明区域扩张最多 4 像素的边缘颜色，再过滤不透明 RGB。宿主将原始 Alpha 双线性缩放到最终尺寸后合并。其他链仅在所有阶段都支持透明度时直接处理 RGBA，否则按需使用 Lanczos3。
- **显存缓存与回退**：宿主为每项已过滤资产维护显存 LRU 缓存，默认上限为移动端 **192 MiB**、桌面端 **512 MiB**；同时保留宿主侧源像素，以便缓存淘汰、切换滤镜或设备重建时自动回退到原始纹理或重新过滤。若场景帧引用了已驻留的过滤资产，宿主在整帧呈现时跳过重复过滤；若当前无激活滤镜或无需放大，`register_filtered_asset` 返回 `UNSUPPORTED`，核心改走常规路径上传原图。
- **Android 与 OpenHarmony 延迟同线程 `GpuStage`**：Android 和 OpenHarmony 宿主已启用延迟同线程 `GpuStage` 模式，核心提交的场景命令与 `register_filtered_asset` 资产先入队，再由 Slint 渲染线程在同一 GPU 线程内完成零回读过滤与合成。

旧宿主、headless，以及无可用 GPU 舞台的环境（如 OpenHarmony 软件渲染回退路径）缺少所需服务时，整个会话沿用离屏渲染与 CPU 帧租约。自研 CMVS 核心固定选择 SDK 离屏路径：除了协议未覆盖的相机、网格、投影网格和交叉淡入淡出，父子层遮罩还要求先合成中间画面，精确地按字节应用 alpha 查找表，再按原绘制顺序插入结果。接入宿主 GPU 前，合成器必须能在同一设备完成这些步骤，并把中间纹理直接用作后续绘制资源。Lucifen 继续用 `native::lease_cpu` 发布可变 CPU 画布的不可变快照，不产生可交给宿主的场景命令。

## 转换结果兼容性

`Descriptor.capabilities` 掩码提供可选语义位，ABI 版本 3、C 布局和 fingerprint 均不变：

- `CAP_NATIVE_SCRIPT_IDENTITY`（64）：校验显式声明的转换脚本 hash，隔离该脚本的存档与既读；没有 marker 的游戏保留原命名空间。
- `CAP_CONFIGURED_FONT_PRIORITY`（128）：配置的字体优先于脚本或恢复状态中的首选字体，包括 ruby 和 UI 文字。
- `CAP_NATIVE_EMBEDDED_TEXT`（256）：原生 SC 显示操作数支持 Unicode scalar 字面转义，离线嵌入译文，不加载运行时翻译表。Musica 配方要求 256，RFVP 原生 GBK/统一字体配方仍要求 192，复用同一 descriptor/receipt 检查。
- `CAP_NATIVE_NAME_RESOURCES`（512）：从原生 SC 读取姓名常量，复现实时/历史姓名规则，资源缺失时只读回退 EXE。Yorino 要求 `256|512=768`，不修改 EXE。
- `CAP_AUTHORED_GALLERY_CLIP`（1024）：支持鉴赏布局图层的逻辑 `clip` 矩形。生成鉴赏布局的 Perseus 配方要求此能力。

Luau recipe 在输出 profile 的 `plugin_id`、`configuration` 旁声明 `required_capabilities = 192`，receipt 保留此要求。无原生调用的导入保存已识别游戏及回执字符串；显式准备高级配置或启动时，才用选定核心的真实 descriptor 验证类型与能力，校验通过后再打开游戏。自动导入仍拒绝转换完成后被改动的 receipt。缺少能力时明确提示更新；未知要求使 profile 无效，不会被忽略。不以版本字符串或文件名判定功能。旧 profile 省略该字段时要求为零，新 receipt 也省略零值。

## 文本替换等级

descriptor 能力位是唯一依据：不带 `CAP_TEXT_HOOK` 为 **none**；仅带 `CAP_TEXT_HOOK` 为 **synchronous**；同时带 `CAP_TEXT_HOOK | CAP_ASYNC_TEXT` 为 **async-v1**。单独声明 `CAP_ASYNC_TEXT` 无效。第三方核心可以选择同步替换，保留自己的调度方式。Musica 和自研 CMVS 各自在独立仓库维护；Artemis 使用 SDK 音频，仍是第三方核心。

ABI 版本保持 **3**。`OpenRequestTextV1` 保留完整的基础 `OpenRequest`，只在末尾追加 `AsyncTextServiceV1` 指针；服务表自带版本 1 和大小。宿主将基础 header 的 size 设为扩展结构大小。核心先检查 size 是否覆盖扩展，再校验服务版本、大小和回调；空指针表示关闭替换。已有外部二进制继续使用布局不变的 `HostServices.text` 同步回调。async-v1 核心不回退到同步路径。

`submit` 在返回前复制有界文本项；完成前，`poll` 立即返回 `PENDING`。只有文字推进等待，画面、动画、输入和音频继续运行。结果保留替换语义、文本项 ID 和 `(session_epoch, context_epoch, request_id)` 身份；同一 context 内 request ID 递增。重复提交尚未确认的同一请求不会重复执行。`CAPACITY` 返回调用方缓冲区所需容量，不重复执行 provider 或扩展；完成结果保留到 `acknowledge`。`cancel` 只废弃指定请求；`invalidate` 推进 context，丢弃旧请求、上下文和 provider 缓存。回调不能等待网络或脚本执行完成。

Manager 的两条路径共用 provider 的 `AsyncTranslationService`；同步兼容回调等待同一份结果。Musica 在自己的 pump 中提交一次，使用保留的缓冲区轮询，不暂停音频。Enter、空格、主键点击或 Ctrl 可以跳过待完成翻译并显示替换输入原文；该输入会被消费，不会同时跳过这一句。快进模式也会跳过待完成翻译。跳过、读档、回溯和关闭都会丢弃迟到结果；失败重试保留文本事件和身份，不重新执行 VM。

## CPU 帧租约

Ready 状态的 `FrameSurface` 包含实际尺寸、stride、像素/颜色/行序元数据、帧身份及一个不可变 CPU 租约。接管前先校验元数据和 epoch。Pending、Unchanged 不携带像素所有权；显示时遵守声明的光栅/逻辑几何和颜色解释。

每次 `frame` 返回都带会话的真实身份，Pending 和 Unchanged 也一样：`identity.session_epoch` 等于传给 `open` 的 `OpenRequest.session_epoch`，`identity.output_epoch` 等于 `open` 返回、`state` 报告的非零 output epoch，`reserved` 为 0。第一帧发布之前，Pending 的 generation 可以是 0，租约保持为空（像素和 owner 为空指针、长度 0、没有 release 回调）。Unchanged 沿用调用方给出的非零 generation。Ready 要求 generation 非零，租约长度正好是 `stride × raster 高度`。宿主用 `FrameSurface::validate_cpu(session_epoch)` 接管每个结果，所以全零身份的 Pending 会以 `STALE_CONTEXT` 失败，output epoch 为 0 则返回 `INVALID_ARGUMENT`。`shinki_emu_sdk::native::lease_cpu` 只创建租约，已有三个租约未归还时返回 `None`；身份由核心自己填写，这时核心返回 Pending。核心测试应对每个返回的 surface 调用 `validate_cpu`。

每个租约只归还一次，而且要等真实上传 API 不再读取像素。owner 和 release 回调在会话关闭后仍有效，也能在其他线程调用；归还不得访问 VM、设备、窗口、session 或宿主服务。持有帧不会延长游戏会话，也不能让核心覆盖仍在借出的像素。ABI 的 `CpuFrame` 包装器即使校验失败，也会归还已接管的租约。

## SDK 职责

CoreKit 的 [SDK](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/tree/main/Source/SDK/shinki-emu-sdk) 提供共用机制，不另建游戏运行时。`runtime` 值只在进程内部使用；`native` 复用配置校验、epoch、取消、窗口迟到结果拒绝和独立 CPU 租约；`native_input` 有界复制输入，不调用 VM。`NativeAudioOutput`/`NativeAudioConverter` 服务于核心拥有的设备线程；`NativeAudioOutput::progress()` 按 48 kHz 来源时间轴返回已接收帧和已播放帧，已播放帧扣除了设备与重采样延迟，核心据此推进媒体时钟。`progress_reader()` 返回可克隆的 `NativeAudioProgressReader`，设备线程阻塞在写入或空闲时，其他线程也能读到同一时间轴。`write` 接受任意长度，不足一个设备块的尾部会留到下一次写入；设备线程空闲前调用 `flush()`，已接收的帧就都能播放出来（补入的静音计入已接收帧）。混音、媒体时钟、原生存档和游戏规则仍由核心负责。

## 核心包

核心仓库生成的独立 ZIP 将 `core.json` 和原生库放在归档根目录。Manager 安装时使用库文件去掉扩展名后的名字作为核心目录名：

```text
core.json
source-commit.txt          # 自研核心的产品构建
shinki_emu_<core>.dll     # 或 libshinki_emu_<core>.so/.dylib
Resources/                # 原生核心需要时提供
licenses/
<原生依赖文件>
```

`core.json` 使用 `shinki.emu.core_package.v2`，记录包的 `plugin_id`、`library`、`version`、`abi` 以及各文件的路径和 SHA-256。`runtime` 声明 `display_name`、准确的 Rust `target`、`android_context`（`required` 或 `optional`），以及按 ID 排序的 `implementations`（每项包含 `plugin_id` 和 `family_id`）。加载接口仍为 ABI v3 和 `shinki_emu_query`。包 ID 标识一次安装，只有显式列入实现列表时才可选用。

Manager 读取清单时不执行核心代码。只有属于[已知引擎族](../../build/engine-families.toml)的实现会显示；如果一个都没有，则拒绝安装。导入本地 ZIP 不要求目录收录；从目录下载还会按所选来源核对归档大小、SHA-256 和发行信息。本地包不能靠使用官方 ID 获得官方来源。旧 v1 包需要换成 v2 版才能在新版 Manager 中运行。

官方自研核心继续随包提供 `source-commit.txt`：核心仓库提交的 40 个小写十六进制字符，不带换行，并由清单记录哈希。官方 fork 继续使用 `identity` 及由其推导的 `version`；社区核心可只用 SemVer。参见 [CoreKit 生产规范](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/3b1d6e97dcfae94a6fa7b2991014cf89ea9059e9/tools/core-ci/README.md#self-describing-core-packages)。
