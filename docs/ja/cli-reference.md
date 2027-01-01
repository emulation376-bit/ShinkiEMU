---
title: CLI・環境変数リファレンス
description: ShinkiEMU の全コマンドラインツール（shinki-emu-manager、shinki-emu-headless、shinki-pack、cargo xtask）、終了コード、環境変数、6 プラットフォームのデータ保存先リファレンス。
---

# CLI・環境変数リファレンス

本ドキュメントでは、ShinkiEMU リポジトリに含まれる 4 つの主要コマンドラインツール（`shinki-emu-manager`、`shinki-emu-headless`、`shinki-pack`、`cargo xtask`）の全サブコマンドとオプション、実行時およびビルド時の環境変数、さらに 6 プラットフォームの既定データディレクトリをまとめています。

---

## 1. `shinki-emu-manager`

デスクトップ版 Manager は引数なしで GUI を起動するほか、ヘッドレス描画検証、UI スクリーンショット撮影、オフライン Luau パッチ適用、ランタイム Luau テキスト拡張管理の各サブコマンドを備えています（Android / OpenHarmony ではシステムアプリとして起動します）。

### 基本コマンドと Windows ターミナル出力の注意

```sh
shinki-emu-manager              # GUI を起動
shinki-emu-manager --version    # 製品バージョンを表示（短縮形 -V）
shinki-emu-manager --help       # ヘルプを表示（短縮形 -h）
```

> [!TIP]
> **Windows Release ビルドでの標準出力**：Windows の Release バイナリは `windows_subsystem = "windows"` でビルドされ、起動時に `AttachConsole(ATTACH_PARENT_PROCESS)` で親コンソールへ接続します。PowerShell から CLI サブコマンド（`--version`、`patch list`、`headless` 等）を実行し、終了まで同期待機して標準出力を確実に取得したい場合は、パイプ（例：`.\shinki-emu-manager.exe --version | Out-String`）またはリダイレクト経由で呼び出してください。

### `headless`

デスクトップ環境向けのコアヘッドレス検証（iOS 除く）。独立ツール `shinki-emu-headless run` と同一のオプションを受け付け、Manager のゲームディレクトリ認識ルールを適用します。

```sh
shinki-emu-manager headless --core <CORE> --game-dir <DIR> --output <DIR> [オプション]
```

| オプション | 既定値 | 説明 |
|---|---|---|
| `--core <PATH>` | 必須 | コア v2 ZIP、展開済みコアディレクトリ、またはネイティブ動的ライブラリのパス。 |
| `--game-dir <DIR>` | 必須 | 元ゲームディレクトリ（実行前に隔離された一時ディレクトリへコピーされ、元データや元セーブは変更しません）。 |
| `--output <DIR>` | 必須 | キャプチャ PNG および JSON レポートの出力先（元ゲーム内や `--baseline` と同一パスは不可）。 |
| `--frames <N>` | `60` | 最初の完成フレーム後に取得する 60 Hz ホスト表示サンプル数。 |
| `--duration-ms <MS>` | なし | 最短実行時間（ミリ秒）。`--frames` と長い方を採用。 |
| `--core-fps-limit <1..=240>` | なし | コアのフレームペーシング上限（`shinki.emu.frame_pacing` v1）を検証。 |
| `--core-render-extent <W>x<H>` | なし | 起動後に動的解像度変更（`shinki.emu.dynamic_render_extent` v1、例：`960x540`）を要求。 |
| `--copy-out <REL-DIR>` | なし | セッション正常終了後、一時ゲーム複製内の指定相対ディレクトリを `<output>/game-copy-out` へ抽出。 |
| `--capture-frame <N,N,...>` | なし | 1 始まりのサンプル番号（カンマ区切り）で PNG と JSON sidecar を保存。最終サンプルは常に保存。 |
| `--capture-ms <MS,MS,...>` | なし | ミリ秒指定（カンマ区切り、次のサンプルへ切り上げ）でキャプチャ。 |
| `--baseline <DIR>` | なし | 同名 PNG とピクセル比較する基準ディレクトリ。 |
| `--baseline-hash <sha256:...>` | なし | 最終フレームの正規化 RGBA8 ピクセル SHA-256 を検証。 |
| `--max-channel-delta <0..=255>` | `0` | 許容するチャンネル単位の最大差分。 |
| `--changed-pixel-ratio <0.0..=1.0>` | `0.0` | チャンネル許容差を超えたピクセルの最大許容割合。 |
| `--script <FILE>` | なし | `roukaku.user_input_sequence.v1` 入力リプレイ JSON 配列ファイル。 |
| `--configuration <FILE>` | なし | Manager `ConfigEntry` JSON 配列ファイル（例：`[{"id":"skip_disc_check","value":{"Bool":true}}]`）。 |
| `--startup-timeout-ms <MS>` | `30000` | ネイティブ `open` 完了後から初回 CPU フレーム到着までの待機上限（ミリ秒）。 |
| `--audio-device nullaudiodevice` | なし | クロック駆動の null 音声出力を明示指定（コアが `headless_audio_device = nullaudiodevice` を宣言していない場合は終了コード 1 で失敗し、暗黙フォールバックは行いません）。 |

### `headless-ui`

Manager UI のオフスクリーン撮影コマンドです。Slint の `MinimalSoftwareWindow` を用いて実際の `ManagerWindow` を描画し、DB・ネットワーク・ネイティブコアは起動しません。

```sh
shinki-emu-manager headless-ui --page <PAGE> --output <DIR> [オプション]
```

| オプション | 選択値 / 範囲 | 既定値 | 説明 |
|---|---|---|---|
| `--page` | `library` \| `cores` \| `tools` \| `browser` \| `patches` \| `translation` \| `filters` \| `assembly` \| `settings` | 必須 | 撮影対象ページ。 |
| `--language` | `zh-CN` \| `zh-cn` \| `en` \| `ja` | `zh-CN` | UI 表示言語。 |
| `--theme` | `dark` \| `light` | `dark` | ダークまたはライトテーマ。 |
| `--width` | `360..=8192` | `1600` | 出力幅（ピクセル、DPR 1 固定）。 |
| `--height` | `360..=8192` | `1000` | 出力高さ（ピクセル、DPR 1 固定）。 |
| `--output <DIR>` | ディレクトリ | 必須 | `<page>-<language>.png`、`.json`、`.source.json` を出力。 |
| `--demo-data <FILE>` | JSON ファイル | なし | 表示専用の自作デモデータ JSON。 |
| `--settings-category` | `appearance` \| `system` \| `library-roots` \| `network` \| `translation` \| `input` \| `updates` \| `about` | `appearance` | 設定カテゴリ。従来の `translation` はツールのリアルタイム翻訳を開きます。 |

### `core-package`

デスクトップ（Windows、macOS、Linux）のローカル Core ZIP 管理です。ゲームを起動せず、ゲームライブラリのデータベースも変更しません。Manager UI と同じパッケージ検証、置換確認、ステージング、適用処理を使用します。

```sh
shinki-emu-manager core-package preview my-core.zip > preview.json
shinki-emu-manager core-package stage my-core.zip --preview preview.json > staged.json
# action が replace の場合、そのプレビューを明示的に承認する：
shinki-emu-manager core-package stage my-core.zip --preview preview.json --confirm-replacement > staged.json
# state が staged の場合、そのパッケージだけを適用する：
shinki-emu-manager core-package activate --receipt staged.json
```

通常のデータディレクトリを使用するか、全コマンドの前に絶対パスの `SHINKI_EMU_DATA_DIR` を設定してください。プレビューの実ディレクトリ、プラグイン ID、バージョン、ZIP SHA-256、インストール済み/保留中のレシートを確認します。プレビューは構造と ZIP の同一性を検証し、完全なファイルハッシュおよびバイナリ検証はステージング時に行います。プレビューはディレクトリ、ロックファイル、一時スナップショット領域を作成する場合がありますが、パッケージを公開しません。ZIP またはスロットが変わるとプレビューは無効になります。置換には正確なプレビューと明示的な承認が必要で、強制オプションはありません。

同じライブラリに対応する Manager プロセスが存在する場合、排他的なパッケージ操作は拒否されます。Manager MCP とインストール済み Core のパッチ実行は共有ロック、通常のコントローラー（GUI/headless-live）は排他ロックを保持します。別ディレクトリは独立しています。旧 Manager や外部の直接 DLL ローダーはこのロックに参加しないので、先に終了してください。ロックファイルを削除して実行中の所有権を解除しないでください。Manager は取得時に正規化したルートにアクセスを固定します。Windows のロックハンドルは削除・名前変更の共有を拒否します。外部によるディレクトリの置換・移動、および Unix でのロックファイルの unlink はこの協調プロトコルの対象外です。

適用時にはステージ済みレシートと旧インストールレシートを再検証し、既存の単一パッケージ適用処理を使用します。他の保留パッケージには触れません。未完了の適用ログは通常の Manager 起動で復旧します。適用エラーはロールバック完了を保証しません。通常の Manager 起動でもステージ済みパッケージを適用できます。成功時は stdout に JSON、失敗時は stderr に JSON エラーと非ゼロ終了コードを返します。プレビュー/レシートは UTF-8 ファイルを使用してください。

### `patch`

オフライン Luau ファイルパッチの一覧取得・適用・上書き復元を行います。

```sh
# ディレクトリ内のパッチメタデータを NDJSON で一覧出力（スクリプトは実行しない）
shinki-emu-manager patch list [--scripts <DIR>]

# オフラインパッチを適用（--output と --in-place は二者択一）
shinki-emu-manager patch apply \
  --script <FILE> \
  --source <DIR> \
  [--patch <DIR>] \
  [--core <PLUGIN-ID>] \
  (--output <NEW-DIR> | --in-place)

# 直近の上書きパッチを復元（適用済みファイルとバックアップのハッシュを事前検証）
shinki-emu-manager patch restore --game <GAME-DIR>
```

- `patch list` で `--scripts` を省略すると実行ファイルと同階層の `metadata/` を参照します。
- `patch apply` で `--patch` を省略すると `--source` と同一ディレクトリを使用します。`--core` には `ctx.transform` 用の導入済みコアの正確な `plugin_id` のみ指定可能です（裸の動的ライブラリパス不可）。
- 終了コード：`0` 成功、`1` エラー、`130` ユーザーによる `Ctrl-C` 中断。

### Luau ランタイムテキスト拡張管理

ゲーム実行中に `TextReplacementBridge` が読み込むローカルの信頼済み Luau テキスト拡張を管理します。

```sh
shinki-emu-manager extension-install <ID> <SOURCE>           # ローカル拡張を導入（既定は無効）
shinki-emu-manager extension-enable <ID> <true|false>        # 指定拡張を有効化／無効化
shinki-emu-manager extension-configure <ID> <CONFIGURATION>  # 拡張設定ファイルパスを指定
shinki-emu-manager extension-list                            # 導入済みテキスト拡張を一覧表示
```

---

## 2. `shinki-emu-headless`

単独のヘッドレス検証・画像比較バイナリです（`Source/Programs/shinki-emu-headless`）。`--no-default-features` でビルドすると `manager-ui`（Slint UI）を省いて軽量化できます。プロトコルやリプレイ形式の詳細は [ヘッドレス実行と UI 撮影](headless.md) を参照してください。

| サブコマンド | 構文 | 説明 |
|---|---|---|
| `run` | `shinki-emu-headless run --core <CORE> --game-dir <DIR> --output <DIR> [...]` | オプションは `shinki-emu-manager headless` と同一（Manager の事前ディレクトリ認識は行わない）。 |
| `compare` | `shinki-emu-headless compare --actual <PNG> --baseline <PNG> [--max-channel-delta <U8>] [--changed-pixel-ratio <F64>]` | 2 枚の PNG を正規化 RGBA8 で比較し、結果を JSON で標準出力へ出力。 |
| `ui` | `shinki-emu-headless ui --page <PAGE> --output <DIR> [...]` | `manager-ui` 機能有効時のみ使用可能。オプションは `shinki-emu-manager headless-ui` と同一。 |

### 終了コード

| 終了コード | 意味 |
|---|---|
| `0` | 成功（ピクセル比較とリプレイ検証もすべて通過）。 |
| `1` | 入力不正、ファイル I/O、ABI／実行エラー、または起動タイムアウト。 |
| `2` | 単独 CLI `shinki-emu-headless` の引数構文エラー（Manager 経由では既存の `1`）。 |
| `3` | ベースライン画像比較の不一致、またはリプレイ内の `await` アサーション失敗。 |

---

## 3. `shinki-pack`（`Source/Tools/shinki-emu-pack`）

`shinki-pack`（Cargo パッケージ名 `shinki-emu-pack`）は、ビルド済みの v2 ネイティブコアパッケージを 0 コアの iOS ベース `.ipa` または OpenHarmony ベース `.hap` に組み込み、マニフェスト記録・再署名・整合性検証を行う CLI です。

### 1. サブコマンド

```sh
# IPA / HAP 内の署名済みバンドルマニフェストとプラットフォーム情報を JSON 表示
shinki-pack inspect <BUNDLE>

# 0 コアベースパッケージへ 1 つ以上のコア ZIP / ディレクトリを組み込む
shinki-pack assemble --base <BUNDLE> [--core <PATH>]... --out <OUT> [--replace] [署名オプション]

# 組み込み済みパッケージのアーキテクチャ、shinki_emu_query エクスポート、全ファイル SHA-256、プラットフォーム規則を検証
shinki-pack verify <BUNDLE>
```

#### `assemble` 全オプション

| オプション | 対象プラットフォーム | 説明 |
|---|---|---|
| `--base <BUNDLE>` | iOS / OHOS | 必須：0 コア（`bundled_cores = none`）ベース IPA または HAP。 |
| `--core <PATH>` | iOS / OHOS | 複数指定可：v2 コア ZIP または展開済みディレクトリ。省略時は 0 コアパッケージを生成。 |
| `--out <OUT>` | iOS / OHOS | 必須：出力先パス（拡張子はベースと同じ `.ipa` または `.hap`）。 |
| `--replace` | iOS / OHOS | 既存の `--out` 上書きを許可（既定では拒否）。 |
| `--codesign-identity <ID>` | iOS のみ（macOS ホスト） | 同梱全 `.framework` と `Payload/ShinkiEMU.app` に `codesign --force --timestamp=none --sign <ID>` を適用し検証（`-` で ad hoc 署名）。 |
| `--ohos-sign-tool <JAR>` | OHOS のみ | OpenHarmony `hap-sign-tool.jar` のパス。指定時は以下 7 つの `--ohos-*` 引数もすべて必須。 |
| `--ohos-java <BIN>` | OHOS のみ | `hap-sign-tool.jar` を実行する `java` 実行ファイル。 |
| `--ohos-keystore <P12>` | OHOS のみ | OpenHarmony `.p12` キーストアファイル。 |
| `--ohos-keystore-pwd <PWD>` | OHOS のみ | キーストアパスワード。 |
| `--ohos-key-alias <ALIAS>` | OHOS のみ | 署名鍵エイリアス。 |
| `--ohos-key-pwd <PWD>` | OHOS のみ | 署名鍵パスワード。 |
| `--ohos-cert <CER>` | OHOS のみ | アプリ署名証明書（`.cer`）。 |
| `--ohos-profile <P7B>` | OHOS のみ | 署名プロファイル（`.p7b`）。 |

### 2. 対応モバイルターゲット

| プラットフォーム | Rust Target Triple | アーキテクチャ / ABI | 検証ルール |
|---|---|---|---|
| **iOS 実機** | `aarch64-apple-ios` | AArch64 (`PLATFORM_IOS`) | 単一アーキテクチャ Mach-O64 dylib、最小 iOS 16.0、`_shinki_emu_query` エクスポート、システムライブラリと自身の `@rpath` Framework のみ依存、`embedded.mobileprovision` 同梱禁止。 |
| **iOS シミュレーター** | `aarch64-apple-ios-sim`、`x86_64-apple-ios` | AArch64 / x86_64 (`PLATFORM_IOSSIMULATOR`) | 同上、`iPhoneSimulator` 用 Framework `Info.plist` を生成。 |
| **OpenHarmony** | `aarch64-unknown-linux-ohos`、`x86_64-unknown-linux-ohos` | `arm64-v8a` / `x86_64` | リトルエンディアン ELF64 `.so`、主ライブラリは `shinki_emu_query` をエクスポート、依存 `.so` を `libs/<abi>/` に 4096 バイト整列 Stored 格納し `native-dependencies.json` と `bundled.manifest` でハッシュ保護。 |

### 3. クラウド組み込みワークフロー（`.github/workflows/assemble-mobile.yml`）

手動実行（`workflow_dispatch`）の [`.github/workflows/assemble-mobile.yml`](../../.github/workflows/assemble-mobile.yml) により、クラウド上でベースパッケージと v2 コアカタログを取得し `shinki-pack assemble` + `verify` を自動実行できます。

| 入力 | 型 | 既定値 | 説明 |
|---|---|---|---|
| `manager_version` | `string`（必須） | — | Manager リリースバージョン（裸の SemVer、例：`0.4.3`）。 |
| `platform` | `choice`（必須） | — | 対象プラットフォーム：`ios` または `ohos`。 |
| `cores` | `string` | `all` | `all` で互換コア一括組み込み、またはカンマ区切りの `plugin_id[@version]`。 |
| `publish_to_release` | `boolean` | `false` | 組み立てたパッケージを該当 Manager Release へ直接添付するか。 |

---

## 4. `cargo xtask`

`xtask` はターゲットマトリクス確認、パッケージング、リリース検証、メタデータ操作、CI 実行、Apple クロスイメージ作成を提供します（実装は [`xtask/src/cli.rs`](../../xtask/src/cli.rs) および [`xtask/src/metadata.rs`](../../xtask/src/metadata.rs)）。

### 1. `matrix`：ビルドマトリクスの照会

```sh
cargo xtask matrix
cargo xtask matrix --json --ci --since origin/main
cargo xtask matrix --json --scope no-ios
```

- `--json`：サポート対象 Manager 行を JSON 出力。
- `--ci`（`--json` 併用）：ユニバーサル Android APK に包含される重複 `x86_64-linux-android` 行を除外。
- `--since <REF>`（`--json` 併用、`--scope` と排他）：`<REF>` 以降の変更影響を受ける行のみ抽出。
- `--scope <all|no-ios|windows-android>`（`--json` 併用）：対象プラットフォーム範囲で絞り込み。

### 2. `package`：Manager パッケージのローカル生成

事前に固定版 `cargo-about 0.9.3` を導入してください（[ソースからのビルド](build-and-release.md#入力と依存関係)参照）。

```sh
cargo xtask package \
  --target <TRIPLE> \
  --manager \
  [--version <SEMVER>] \
  --out <DIR> \
  [--bundled-cores none]
```

- `--manager` と `--core <ID>` は二者択一（コア単体のパッケージングは各コアリポジトリへ移管済みで、`--core` 指定時は該当リポジトリを案内します）。
- `--bundled-cores` の既定値は `none`（0 コアベース生成）。iOS / OHOS で `configured` を指定すると `shinki-pack assemble` の利用を案内して終了します。

### 3. `release`：リリース計画・準備・全体検証

```sh
# リリース計画のドライラン（ビルドなし）
cargo xtask release --component manager --version 0.4.4 --scope all --dry-run

# 単一ターゲットのリリース物生成
cargo xtask release --component manager --target x86_64-pc-windows-msvc --version 0.4.4

# 指定スコープ内の準備済み全ターゲットを一括検証
cargo xtask release --component manager --version 0.4.4 --scope all --verify
```

- `--component` には `manager` を指定します（独立コアは各コアリポジトリから公開）。
- `--target`、`--verify`、`--dry-run` は相互排他です。`--scope` は `all`、`no-ios`、`windows-android` から選択します。

### 4. `metadata`：`shinki-metadata` の検証・ビルド・Intake

`--root` 未指定時は `SHINKI_EMU_METADATA_DIR` → `../shinki-metadata` → `.work/shinki-metadata` の順に探索します。

| サブコマンド | 引数 | 説明 |
|---|---|---|
| `metadata schema` | `[--out <DIR>]` | Rust DTO から全 JSON Schema をエクスポート（既定は `<metadata>/schema`）。 |
| `metadata validate` | `[--root <DIR>]` | ソースエントリ、v1 スナップショット、v2 ランタイムコアカタログを全件検証。 |
| `metadata build` | `--out <NEW-DIR> [--root <DIR>]` | v1 静的スナップショット（`index.json`、`compatibility*.json`、`patches*.json`、`cores*.json`）を生成。 |
| `metadata build-runtime` | `--out <NEW-DIR> [--root <DIR>]` | v2 ランタイムコア配布フィードのみ生成（旧版パッケージを除外）。 |
| `metadata resolve-core` | `--plugin-id <ID> --platform <PLAT> --abi <ABI> [--root <DIR>]` | 導入可能な最新コア情報を JSON 出力（ダウンロードは実行しない）。 |
| `metadata intake` | `--kind <compatibility\|patch> [--repo <OWNER/REPO>] --event <FILE> --out <NEW-DIR> [--root <DIR>]` | 承認済み Issue イベント JSON から候補ファイルと `approval.json` を生成（スクリプト未実行）。 |

### 5. `ci`：Manager CI マトリクス行の実行

```sh
cargo xtask ci \
  --target x86_64-pc-windows-msvc \
  --component manager \
  --report .work/reports/manager-windows.json \
  [--bundled-cores none]
```

### 6. `apple-image`：Linux 上で非公開 Apple クロスイメージを作成

正当に入手・展開した Apple SDK ディレクトリを `SHINKI_APPLE_SDK_DIR` で指定して実行します。

```sh
cargo xtask apple-image --target aarch64-apple-darwin
```

---

## 5. 環境変数リファレンス

### 1. 実行時環境変数

| 変数名 | 対象 | 説明 |
|---|---|---|
| `SHINKI_EMU_DATA_DIR` | 全プラットフォーム（Manager） | 既定のデータ保存先を絶対パスで上書き（ポータブル運用やテスト分離用。Android では `cores/` の位置は不変）。 |
| `SHINKI_EMU_GAME_DIR` | デスクトップ（Manager） | 起動時に追加スキャンするゲームディレクトリ（または OS パス区切りの複数パス）。 |
| `SHINKI_EMU_GAME_DIRS` | デスクトップ（Manager） | 起動時に追加スキャンする複数ゲームルート（Windows は `;`、Unix は `:` 区切り）。 |
| `RUST_LOG` | Manager / Headless | `tracing-subscriber` のログフィルター（例：`info`、`shinki_emu_manager=debug`）。設定時は UI のログレベル切替を非表示・上書き。 |
| `WGPU_BACKEND` | デスクトップ / Android / OHOS | WGPU グラフィックバックエンドを強制指定（`dx12`、`vulkan`、`gl`、`metal`。OHOS では `software` でソフトウェア描画）。設定時は永続設定と起動ウォッチドッグをバイパス。 |
| `SHINKI_EMU_OHOS_SOFTWARE` | OpenHarmony | `1` を設定するとハードウェア EGL/Vulkan をバイパスしソフトウェア描画を強制。 |
| `SHINKI_EMU_DXC_PATH` | デスクトップ（Filter） | Magpie Format 4 HLSL コンパイル用の外部 DXC ライブラリ（`dxcompiler.dll` / `libdxcompiler.so` / `libdxcompiler.dylib`）パスを指定。 |
| `RUST_MIN_STACK` | Headless / コアデバッグ | 隔離子プロセス内 Rust スレッドのスタックサイズ上書き。`shinki-emu-headless` は既定で最低 **8 MiB** を確保し、それより大きい指定値を維持。 |
| `APPIMAGE_EXTRACT_AND_RUN` | Linux AppImage | `1` にすると FUSE 非対応環境（コンテナ等）でも展開実行可能。 |

### 2. ビルド・メタデータ・パッケージング用環境変数

| 変数名 | 対象ツール | 説明 |
|---|---|---|
| `SHINKI_EMU_METADATA_DIR` | `cargo xtask metadata` | ローカルの `shinki-metadata` ルートパス（`--root` が優先）。 |
| `SHINKI_EMU_VCPKG_ROOT` | CoreKit / ビルドスクリプト | 共有の固定版 vcpkg ルートを指定し重複ビルドを回避。 |
| `SHINKI_EMU_PRODUCT_VERSION` | Cargo / `xtask` | Manager に埋め込む製品 SemVer を上書き（未設定時は `Cargo.toml` の値）。 |
| `SHINKI_EMU_MANAGER_FEATURES` | `xtask build` / `package` | カンマ区切りで追加する Manager Cargo feature（例：`no-core-download`）。 |
| `SHINKI_EMU_GRADLE_OFFLINE` | `xtask package`（Android） | `1` で Gradle に `--offline` を付与。 |
| `SHINKI_EMU_CORE_INPUTS` | `xtask package`（モバイル） | ステージング済みモバイルコア／ホスト入力ルート（`SHINKI_EMU_CORE_INPUT_LOCK` と併用必須）。 |
| `SHINKI_EMU_CORE_INPUT_LOCK` | `xtask package`（モバイル） | 審査済み `shinki.emu.core-input-lock.v1` JSON ロックファイル。 |
| `SHINKI_EMU_ANDROID_KEYSTORE` | `xtask` / Gradle（Android） | Android 本番署名キーストアのファイルパス（`_BASE64` と二者択一）。 |
| `SHINKI_EMU_ANDROID_KEYSTORE_BASE64` | `xtask`（Android） | Base64 エンコードされた Android キーストア（CI Secret 向け）。 |
| `SHINKI_EMU_ANDROID_KEYSTORE_PASSWORD` | `xtask` / Gradle（Android） | Android キーストアパスワード。 |
| `SHINKI_EMU_ANDROID_KEY_ALIAS` | `xtask` / Gradle（Android） | Android 署名鍵エイリアス。 |
| `SHINKI_EMU_ANDROID_KEY_PASSWORD` | `xtask` / Gradle（Android） | Android 署名鍵パスワード。 |
| `SHINKI_EMU_ANDROID_VERSION_CODE` | `xtask` / Gradle（Android） | Android APK の正整数 `versionCode`（前回公開版より大きい値）。 |
| `SHINKI_EMU_OHOS_SIGNING_DIR` | `xtask package`（OHOS） | **リポジトリ外**に配置した OpenHarmony 署名資材ディレクトリ。 |
| `SHINKI_APPLE_SDK_DIR` | `cargo xtask apple-image` | `SDKSettings.json`、`System/`、`usr/` を含む展開済み Apple SDK パス。 |

---

## 6. 全 6 プラットフォームの既定データディレクトリ

Manager の SQLite データベース、導入済みコア（`cores/`）、診断ログ（`diagnostics/`）、メタデータ／カバーキャッシュ、Real-ESRGAN モデル（`effects/models/`）は以下の既定パスに保存されます。

| プラットフォーム | 既定データディレクトリ | 実装箇所 |
|---|---|---|
| **Windows** | `%APPDATA%\Shinkirou\ShinkiEMU\data` | `directories::ProjectDirs::from("org", "Shinkirou", "ShinkiEMU").data_dir()`（`platform/desktop.rs`） |
| **macOS** | `~/Library/Application Support/org.Shinkirou.ShinkiEMU` | 同上（`platform/desktop.rs`） |
| **Linux** | `$XDG_DATA_HOME/shinkiemu`（既定 `~/.local/share/shinkiemu`） | 同上（`platform/desktop.rs`） |
| **Android** | `/data/user/0/org.shinkirou.shinkiemu/files`（アプリ専用 `internal_data_path`） | `AndroidApp::internal_data_path()`（`platform/android.rs`） |
| **iOS** | `<AppSandbox>/Library/Application Support/org.shinkirou.shinkiemu` | `sandbox().join("Library/Application Support/org.shinkirou.shinkiemu")`（`platform/ios.rs`） |
| **OpenHarmony** | `<Ability.filesDir>/ShinkiEMU` | `files_directory().join("ShinkiEMU")`（`platform/ohos.rs`） |

> [!NOTE]
> 上記は Manager 本体と導入済みコアの保存先です。ShinkiEMU がゲームフォルダー側へ書き込む固有データ（Musica セーブ、パッチキャッシュ、ステージング、上書きバックアップ等）はすべて `<game>/.shinki/` 以下に隔離され、元のゲーム構成を汚しません。
