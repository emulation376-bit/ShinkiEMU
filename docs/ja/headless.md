---
title: ヘッドレス実行
description: コアの描画確認、入力リプレイ、null 音声、画像比較、Manager UI のウィンドウなし撮影。
---

# ヘッドレス実行と Manager のスクリーンショット

`shinki-emu-headless` は自動コア描画検証とドキュメント／ポータル向け Manager UI 撮影のための共有ランナーで、Manager の C ABI v4 ローダー、ネイティブセッション、CPU フレームリースを再利用します。入力リプレイには固定済み RoukakuEngine の `roukaku-headless-protocol` にある `roukaku.user_input_sequence.v1` をそのまま使用し、独自の第 2 プロトコルは設けません。

| 用途 | 独立ランナー | Manager 内蔵コマンド |
|---|---|---|
| コア描画検証・入力リプレイ | `shinki-emu-headless run ...` | `shinki-emu-manager headless ...` |
| PNG ピクセル比較 | `shinki-emu-headless compare ...` | — |
| Manager ライト／ダーク 3 言語 UI 撮影 | `shinki-emu-headless ui ...` | `shinki-emu-manager headless-ui ...` |

> [!NOTE]
> 過去の [Manager `0.1.0-beta.8` パッケージ](https://github.com/Project-Shinkirou/ShinkiEMU/releases/tag/manager-v0.1.0-beta.8)には単独実行ファイルが含まれていません。以下のコマンドでソースからビルドしてください。

## ネイティブサービスと Luau 拡張

バッチ実行と単体 MCP では起動時に `--extension-data <root>` を指定すると、信頼済みの `<root>/extensions/*.json` から有効な拡張を読み込みます。オンライン翻訳には `--translation-profile <TranslationProfile.json>` と環境変数 `SHINKI_HEADLESS_TRANSLATION_KEY` を使用します。Manager MCP は本体の拡張設定、翻訳設定、有効なプロバイダーとシステムの秘密情報ストアを使用します。翻訳を有効にするとゲームの文章がプロバイダーに送信される場合があります。

同期・非同期のテキスト置換、コールバック、字幕 v1/v2 は Manager と共通です。`run.json` と MCP の画面応答の `services` にコア拡張、メニュー、アクションと提供サービスを、`caption` に直近の字幕を記録します。既定は CPU です。`--gpu-scene` でオフスクリーン描画を有効にし、対応する DX12 環境では `--gpu-interop` を加えて共有テクスチャを利用できます。実際の出力経路は `output_frames` または `route` で確認できます。

`--initial-render-extent` は起動時、`--core-render-extent` は起動後の解像度です。MCP の `game_open` ではハイフンをアンダースコアに置き換えます。`gpu_scene`、`gpu_interop`、`core_fps_limit`、`ack_single_button_modals` も利用できます。

`--service-action '10:{"type":"pause","paused":true}'` で指定 tick の入力前に一時停止します。MCP の `game_computer.actions` では `{"type":"service","command":{"type":"pause","paused":true}}` を使用し、再開には `false` を指定します。`menu`（公開された `control`）、`extension`（`name`）、`gamepad`（`control` は 0–19、`value` は −1 から 1、解放は 0）も利用できます。物理入力の記録中はサービス操作を受け付けません。

## MCP で遊ぶ

**設定 → システム → MCP サーバー** で Codex TOML または JSON を選び、設定をコピーしてクライアントに追加します。初期設定はオンです。クライアントが必要に応じて起動します。オフにすると Manager での新規ゲーム起動を拒否します。起動中のゲームや単体版には影響しません。

デスクトップ版の `shinki-emu-manager mcp` ではコアを設定済みのゲームの ID または正確なタイトルを指定します。同名の場合は ID を使います。単体版の `shinki-emu-headless mcp --core <path>` では信頼できるコアを指定し、ゲームの絶対パスを渡します。両方とも stdio を使います。UI なしでビルドする場合は `--no-default-features --features mcp` を指定します。

サーバーごとにゲームを一つ起動します。MCP は元のゲームを開くのでプレイヤーのセーブが更新される場合があります。履歴やセーブにはゲーム内の機能を使ってください。サーバー終了時にゲームも終了します。以下の一時隔離と null 音声の指定は一括テスト用です。

座標は返された PNG の左上を原点とするピクセル単位です。呼び出しの間もゲームは進むので、画面遷移中は待機または再撮影してください。

| Tool | Arguments |
| --- | --- |
| `game_open` | `{"game":"C:/Games/MyGame","record":true,"audio_device":"nullaudiodevice"}` |
| `game_computer` | `{"actions":[{"type":"screenshot"}],"checkpoint":"initial"}` |
| `game_computer` | `{"actions":[{"type":"keypress","key":"Space"},{"type":"wait","duration_ms":350}],"checkpoint":"after-space"}` |
| `game_status` | `{}` (任意の参照専用メタデータ) |
| `game_listen` | `{"duration_ms":2000}` |
| `game_watch` | `{"duration_ms":1000,"frames":4}` |
| `game_observe` | `{"duration_ms":2000,"frames":4}` |
| `game_close` | `{}` |

任意の `game_status` は、通常のオーナーの処理で最後に取得したネイティブセッションの状態、出力 epoch、取得からの経過時間、ホストが観測したフレーム数、最後に受理したフレームの ID・サイズ・既知の出力経路を返します。オーナーへのコマンド送信や起床、コアの再照会、コールバックの配信は行いません。状態不明や失敗時は固定のエラー分類を返し、ネイティブエラーテキストは含みません。フレームが存在しない場合や、出力 epoch が異なる場合があります。epoch が一致しても、現在のゲーム UI や入力受付を保証するものではありません。画像取得やクリック座標の更新は行わず、選択肢や入力消費を報告するものでもありません。`game_computer` の応答は従来通りです。

無音テストではゲームのコピーを使い、`game_open` の `audio_device` に `nullaudiodevice` を指定します。省略時は通常再生です。

`game_listen` は直近最大 5000 ミリ秒のホスト PCM を 48 kHz ステレオ WAV で返します。`game_watch` と `game_observe` は次の 100–5000 ミリ秒に 2–8 枚の PNG（最大 640 × 360）を取得します。入力座標には `game_computer` の原寸画像を使います。JSON に経過ミリ秒と音声フレーム位置を記録します。`game_observe` は対応する音声も返します。PCM の欠落やリセットは `audio` で確認できます。クライアント側の MCP 音声対応が必要です。

記録は任意です。`record: true` の場合、`game_close` の応答テキストを JSON として保存し、同じ開始状態から `run --script` で再生します。チェックポイント名は一意にし、共有前にキー入力を確認してください。

## ビルドとコア実行

```powershell
cargo build --locked -p shinki-emu-headless
cargo test --locked -p shinki-emu-headless
cargo clippy --locked -p shinki-emu-headless --all-targets -- -D warnings
shinki-emu-headless run --core core-package.zip --game-dir C:/Games/MyGame --frames 180 --capture-frame 1,60,180 --output artifacts/run
shinki-emu-headless run --core core-package.zip --game-dir C:/Games/MyGame --frames 180 --script replay.json --output artifacts/compare --baseline artifacts/run
shinki-emu-headless compare --actual artifacts/compare/frame-000180.png --baseline artifacts/run/frame-000180.png --max-channel-delta 4 --changed-pixel-ratio 0.001
```

独立ランナーとデスクトップ版の `shinki-emu-manager headless` はどちらも、`--core` にコア ZIP、展開済みディレクトリ、動的ライブラリのいずれかを指定します。ZIP 内の依存ファイルは展開後のライブラリと同階層に保持されます。独立ランナーは `--no-default-features` で Manager UI を省けます。Manager の UI 撮影には `headless-ui` を使います。

両コマンドと単体版 MCP は Manager の組み込み判定と同じ優先順位で、指定パッケージ内の論理コアを選択します。ライブラリに保存された選択は参照しません。ゲームを識別できない場合は `SHINKI_EMU_GAME_ENGINE_UNRECOGNIZED`、識別したゲームに対応する実装がない場合は `SHINKI_EMU_FAMILY_BINDING_MISMATCH` を返します。

ゲーム全体を専用の一時ディレクトリにコピーしてから、そのコピーのパスをコアに渡します。ゲーム内のセーブや設定への書き込みはコピーだけを変更し、元のセーブ先を書き込み先として渡しません。大容量タイトルには十分な一時空き容量が必要です。シンボリックリンクや特殊ファイルは拒否します。これは通常の保存先保護であり、信頼できないネイティブコード用の OS サンドボックスではありません。ゲーム外パスを明示した設定は一時パスに変更してください。

コアは HOME、AppData、XDG、キャッシュ、TEMP を一時領域に向けた子プロセスで起動します。ネイティブスレッド起動後にプロセス環境は書き換えません。文字列の `save_root` が宣言されている場合は、指定値を専用の一時セーブ先で上書きします。出力先を元のゲーム内に置くことや、ベースラインと同一ディレクトリを使うことはできません。

owner と Rust ネイティブワーカーの既定スタック予算は 8 MiB です。デバッグビルドの起動時に大きな一時領域が必要なコアには、より大きい `RUST_MIN_STACK` を明示でき、ランナーはそれを維持します。コア自身が指定したスレッドスタックサイズはコア側の責任です。

サイズ、位置、モード、表示、最小化の要求は OS ウィンドウではなく一貫した仮想ディスプレイ状態を更新し、状態照会もこの仮想状態を返します。ユーザー応答が必要なネイティブモーダル要求は明示的に失敗し、ホストが回答を捏造することはありません。

既定ではモーダルダイアログのタイトルと本文を報告して停止します。隔離テストで `--ack-single-button-modals` を指定すると、エラー通知を含めボタンが 1 つだけの通知を自動で閉じます。複数の選択肢や文字入力には応答しません。ゲームの本文を含むログは公開しないでください。

`--configuration` は既存の Manager `ConfigEntry` JSON 配列（例：`[{"id":"profile_path","value":{"String":"key.toml"}}]`）を受け取り、フィールド ID はコアの宣言に従います。`--startup-timeout-ms` の既定値は `30000` で、ネイティブ `open` 完了後から最初の完成 CPU フレームを待ちます。描画、スクリプト、音声、動画を暗黙に無効化して成功扱いにはしません。コアが必要とする GPU や音声デバイスは引き続き必要です。

### 実行時制御と成果物の抽出オプション

`run`（および `shinki-emu-manager headless`）は次の実行時検証・抽出オプションに対応しています。

- `--core-fps-limit <1..=240>`：ディスプレイ同期のない環境でコアのフレームレート上限を検証します。開始前にコアが `shinki.emu.frame_pacing` v1 をネゴシエーションしているか確認し（未対応なら失敗）、`open` 成功後に最小フレーム間隔へ換算して `FramePacingV1::update` を呼び出します。
- `--core-render-extent <WxH>`：`open` 成功後にレンダリング解像度の動的変更を要求します（例：`960x540`、幅・高さとも正の整数）。コアが `shinki.emu.dynamic_render_extent` v1 に対応し、要求サイズが `Descriptor.render` の範囲内である必要があります。
- `--copy-out <REL_DIR>`：セッション正常終了後に、一時ゲーム複製内の指定相対サブディレクトリを `<output>/game-copy-out` へコピーします。実行中に生成されたセーブや状態ファイルの検証に便利です。`<REL_DIR>` は通常相対パス限定（`.`、`..`、`:`、シンボリックリンク不可）で、既存の `<output>/game-copy-out` は上書きしません。

### null 音声出力と CrySirror の時間軸早送り

ヘッドレスでロジックや描画を検証する場合、`--audio-device nullaudiodevice` でクロックに従って PCM を消費する null 音声出力を選択できます。ランナーは probe の前にコアが `headless_audio_device` として `nullaudiodevice` を宣言しているか確認し、未対応なら `core does not support the requested headless audio device` と出力して終了コード 1 で終了します。このオプションは `--configuration` 内の同フィールドを上書きし、`run.json` に記録されます。

- デスクトップ版 Siglus は隔離されたヘッドレス子プロセスでのみこの項目を公開し、RoukakuEngine のクロック付き null デバイスを使用します（デコードとミキシングは通常どおり動作）。
- Windows 版 Lucifen コアおよび ADV32 も SDK のクロック付き null 出力を通じてこのオプションに対応します。

null 音声では実機の音声再生は検証できません。Manager およびオプション未指定のヘッドレス実行では実デバイスを使用し、デバイス故障時に null 出力へ自動フォールバックしません。

```powershell
shinki-emu-headless run --core siglus-core.zip --game-dir C:/Games/MyGame --audio-device nullaudiodevice --frames 180 --output artifacts/siglus-null
```

CrySirror は 1 プレゼンテーションフレームあたり最大 8 ステップ（`1..=8`）の時間軸早送りリプレイに対応します。`--audio-device nullaudiodevice` と併用し、`--configuration` に整数設定 `headless_steps_per_frame` を渡します。`1` は通常クロック、より大きい値（例：`4`）は連続した 60 Hz シミュレーションステップを実行しバッチ末尾で 1 フレーム描画します。リプレイ入力は引き続きホスト時間軸でスケジュールされます。

```json
[{"id":"headless_steps_per_frame","value":{"Integer":4}}]
```

### CrySirror QLIE

QLIE は既定で元の DVD チェックを実行します。光ディスクがない場合はコア設定の `skip_disc_check` を有効化します（認識済み QLIE DVD チェックモジュールに適用）。ヘッドレス実行では以下を JSON ファイルに保存し `--configuration` で渡します。

```json
[{"id":"skip_disc_check","value":{"Bool":true}}]
```

リポジトリ内の `Source/Tools/shinki-emu-patch/examples/qlie-overlay/qlie-overlay-local.luau` を使い、翻訳リソースを新規ゲームフォルダーへ適用できます。パッチ入力フォルダーには `release.json` を配置し、リソースは `translation.pack` またはマニフェストの `launcher` フィールドで指定した Silvana 翻訳ランチャーから供給します。

`release.json` の `directory` には元パックがある `GameData` ディレクトリ名（ゲーム直下なら空文字）、`source_name` に元アーカイブ名、`source_sha256` にその SHA-256、元ランチャーを残す場合は `executable` にファイル名を記載します。

```sh
shinki-emu-manager patch apply \
  --script Source/Tools/shinki-emu-patch/examples/qlie-overlay/qlie-overlay-local.luau \
  --source original-game --patch translation-input --output translated-game
```

Manager はパッチ結果の取り込み時に中国語フォント設定を適用します。パッチ済み出力をヘッドレスランナーへ渡す場合は、`--configuration` に次の項目を含めてください。Silvana 経由の取り込みでは GBK シナリオ内の CP932 リソース名を解決するため `mixed_resource_names` が必要です。

```json
[
  {"id":"font_locale","value":{"Enum":"zh-Hans"}},
  {"id":"mixed_resource_names","value":{"Bool":true}}
]
```

## 時間軸・リプレイ・ベースライン

C ABI v4 ではコアがゲームクロックと生成スレッドを所有し、決定論的な単一ステップ API は提供しません。ランナーは最初の完成フレーム後から `16,666,667 ns`（60 Hz）間隔のホスト時間軸で完成フレームをサンプリングします。`--frames N` は N 回のホスト表示サンプルであり、厳密に N 回のネイティブ VM ティック実行を意味しません。`--duration-ms` は最短時間軸長で、両者の大きい方を採用します。レポートの `acquired_frames` は実際に取得した異なる完成フレームリース数であり、静止タイトル画面が複数サンプルに跨って同一であることは正常です。

`--capture-frame 1,60,180` は 1 始まりのサンプル番号指定、`--capture-ms 2500` はミリ秒指定（次のホストサンプルへ切り上げ）で、最終サンプルは常に保存されます。`--baseline <ディレクトリ>` は同名 PNG と比較し、`--baseline-hash sha256:<64桁16進>` は最終フレームの正規化ピクセルハッシュを検証します。

`--script replay.json` は `roukaku.user_input_sequence.v1` の `InputMessage` JSON 配列を読み込みます。各要素は `schema`、一定の `session`、厳密に単調増加する `sequence`、非減少の `tick`、`event` を持ちます。ポインター座標は正規化範囲 `0..65535` で、現在表示中フレームのラスターピクセルへ写像されたのちコアが論理座標へ変換します（論理サイズとラスターサイズが異なる場合も二重スケーリングしません）。クリックは移動・押下・解放の 3 メッセージで構成されます。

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

対応イベントは `resume`、`focus`、`keyboard`、`ime_commit`、`pointer_move`、`pointer_button`、`wheel`、`advance_ticks`、`await`、`checkpoint` で、未対応イベントは明示的に失敗します。キー名は Manager の物理キー名（`KeyA`、`Enter`、`ControlLeft`、`ArrowDown`、`F1` 等）を用い、押下と解放を個別に記述します。`advance_ticks` は予定済みキャプチャを止めずに後続メッセージのみ遅らせます。

`checkpoint` の `id` は出力 `<id>.png` および `--baseline` 比較ファイル名になり、重複不可・予約接頭辞 `frame-` 禁止です。`await` は `exists`（`key: "frame"`）または `equals`（`key: "frame.sha256"` と `value_hash: "sha256:<64桁16進>"`）に対応し、`timeout_ticks` 内に満たされないと失敗します。ネイティブクロックを巻き戻せないため `continue_at_match` は常に `false` とします。待機中もスケジュール済みキャプチャは継続されます。

## 出力形式と終了コード

コア描画と Manager UI 撮影は共通して `<id>.png` と `<id>.json` を出力します。sidecar JSON には寸法、サンプル番号、正規化ピクセルハッシュ（`pixel_hash`）、PNG ファイルハッシュ（`png_hash`）、任意の比較メトリクスを記録します。コア実行成功時は `run.json`、失敗時は診断内容と終了コードを含む `failure.json` を追加します。比較不一致でも実測 PNG と比較 sidecar は保持されます。

正規化ピクセルは上から下へ密に並んだ RGBA8 sRGB（alpha=255）に統一し、BGRA・ストライドパディング・上下反転・リニア sRGB を正規化したうえで `sha256:` 付きの SHA-256 を算出するため、PNG エンコーダー差は影響しません。既定は厳密一致です。許容差指定時はいずれかの RGBA チャンネル差が `--max-channel-delta` を超える画素を差分と数え、全画素に対する割合が `--changed-pixel-ratio` 以下であることを求めます。寸法は常に完全一致が必要です。

終了コード：

- `0`：成功
- `1`：入力・ファイル・ABI・実行時・初回フレーム未到着エラー
- `2`：単独ランナーの CLI 構文エラー（Clap）
- `3`：ベースライン比較不一致またはリプレイアサーション失敗

Manager 内蔵入口は既存の構文エラー時終了コードを維持します。

## Manager UI のウィンドウなし撮影

```powershell
shinki-emu-headless ui --page library --language zh-CN --theme dark --width 1600 --height 1000 --output artifacts/ui/dark
shinki-emu-headless ui --page cores --language en --theme light --output artifacts/ui/light
shinki-emu-headless ui --page patches --language ja --theme dark --output artifacts/ui/dark
shinki-emu-headless ui --page settings --settings-category library-roots --language ja --output artifacts/ui/dark
```

ページは `library`、`cores`、`tools`、`browser`、`patches`、`translation`、`filters`、`assembly`、`settings`、言語は `zh-CN`（`zh-cn` も可）、`en`、`ja`、テーマは `dark` または `light` です。幅・高さは `360..=8192`、DPR は 1 固定です。Manager の対応コマンドは `headless-ui` です。

実際の `ManagerWindow` と `SlintManagerAdapter` を `MinimalSoftwareWindow` ソフトウェアレンダラーでオフスクリーン描画するため、OS ウィンドウや実データベース・ライブラリスキャン・アカウント・ストア・ネットワークは起動しません。既定データは商用カバーを含まない自作テキストです。`--demo-data` で次のような表示専用 JSON を渡せます。

```json
{"games":[{"title":"自作サンプル","description":"UI デモ"}],"roots":["C:/ShinkiEMU/Demo"]}
```

指定された文字列は表示専用で、ディレクトリ走査や外部画像読み込みは行いません。出力は `<page>-<language>.png`、ハッシュ sidecar、レンダラーとデータ出典を記録した `.source.json` で、ライト／ダークごとに別出力先を使用します。

`--settings-category` は次の値に対応します（旧指定 `translation` はツールに移動します）：`appearance`、`system`、`library-roots`、`network`、`translation`、`input`、`updates`、`about`。
