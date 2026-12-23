---
title: コア ABI と SDK
description: C ABI v3 のライフサイクル、機能ビット、ネゴシエート拡張、GPU シーンサービス、ディレクトリ識別、コアパッケージ仕様。
---

# コア ABI と SDK

このページでは、ShinkiEMU のネイティブコア境界契約、C ABI v3 のライフサイクル、ディレクトリ識別ルール、およびコアパッケージ構造を説明します。システム全体のモジュール構成は[システムアーキテクチャ](architecture.md)、既存エンジンの移植や新規コア開発の実践手順は[コア開発ガイド](core-development.md)を参照してください。

## アーキテクチャと呼び出し概要

```mermaid
sequenceDiagram
  participant Host as Manager / Headless（ホスト owner スレッド）
  participant Core as Native Core（コア owner スレッド）
  Host->>Core: query() → CoreApi v3 テーブル
  Host->>Core: initialize() / describe()
  Host->>Core: open(config, host_services) → セッションハンドル
  loop アクティブセッション
    Host->>Core: input() / control()（所有イベントをキュー投入）
    Core-->>Host: state() / frame()（公開済み状態と不変 CPU フレームリース）
    Host->>Core: release_frame(lease)（アップロード完了後に 1 回返却）
  end
  Host->>Core: cancel()（ブロック中呼び出しを並行起床）
  Host->>Core: close()（ワーカー終了待機とハンドル消費）
```

Manager はコア記述子（descriptor）の読み込み時に、次の 9 個の機能ビット（`Descriptor.capabilities`）をマッピングします。

| 機能ビット（`Descriptor.capabilities`） | 値 | 内容 |
|---|---|---|
| `CAP_CPU_SURFACE` | `1` | 必須機能。不変 CPU フレームリースによる画面公開に対応 |
| `CAP_TEXT_HOOK` | `4` | ホストによるテキスト置換に対応。単独宣言時は同期置換経路を使用 |
| `CAP_RENDER_EXTENT` | `16` | カスタム描画サイズに対応。`Descriptor.render` で有効範囲（`1..=16384`）を宣言する必要あり |
| `CAP_ASYNC_TEXT` | `32` | 非ブロッキング非同期テキスト置換（`async-v1`）。`CAP_TEXT_HOOK` との同時宣言が必須で、同期コールバックへはフォールバックしない |
| `CAP_NATIVE_SCRIPT_IDENTITY` | `64` | 変換済みスクリプトのハッシュを検証し、対応するセーブ・既読の名前空間を分離 |
| `CAP_CONFIGURED_FONT_PRIORITY` | `128` | スクリプトや復元状態の優先フォントより設定フォントを優先（ルビと UI テキストを含む） |
| `CAP_NATIVE_EMBEDDED_TEXT` | `256` | ネイティブ SC の表示オペランドでオフライン埋め込み Unicode 訳文に対応（Musica レシピ） |
| `CAP_NATIVE_NAME_RESOURCES` | `512` | ネイティブ SC から名前定数を読み取り、原作のリアルタイム／履歴表示規則に従う。リソース欠落時のみ EXE を読み取り専用でフォールバック |
| `CAP_AUTHORED_GALLERY_CLIP` | `1024` | 鑑賞レイアウトのレイヤーを論理 `clip` 矩形で切り抜く |

## プロトコルとエントリーポイント

ネイティブプロトコルは `shinki.emu.native.c.v3` で、ABI の数値バージョンは **3** です。動的コアは `shinki_emu_query` をエクスポートし、静的統合では同じシグネチャの Query 関数を登録します。Rust の契約は公開の [ShinkiEMU CoreKit](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit) リポジトリの `Source/FamilyApi/shinki-emu-abi` で保守されており、C と C++ では同一コミットから生成された [`shinki_emu.h`](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/main/Source/FamilyApi/shinki-emu-abi/include/shinki_emu.h) を使用します。利用側（コンシューマー）が固定している CoreKit リビジョンに対応するヘッダーを選んでください。Rust の型定義を変更した場合は、cbindgen 0.29.2 をインストールし、CoreKit リポジトリのルートでヘッダーを再生成します。

```sh
cargo install --locked cbindgen@0.29.2
mkdir -p .work
abi=Source/FamilyApi/shinki-emu-abi
cargo metadata --locked --format-version 1 > .work/metadata.json
cbindgen --config "$abi/cbindgen.toml" --crate shinki-emu-abi --metadata .work/metadata.json --output "$abi/include/shinki_emu.h" "$abi"
```

再生成したヘッダーは CoreKit 側で Rust の変更と一緒にコミットしてください。[CoreKit CI（`abi.yml`）](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/main/.github/workflows/abi.yml)が再生成結果との差分と C 構文を検証します。`--metadata` を渡すことで、cbindgen 内部の `cargo metadata` 呼び出しによる `Cargo.lock` の書き換えを防ぎます。

境界を越えるのは C レイアウトの値のみ（バージョン付きヘッダー、長さ上限のある借用バイト列、不透明ハンドル、ステータスコード、関数ポインター）であり、Rust 所有型コンテナや例外の巻き戻しは ABI を越えません。動的ライブラリと不変の descriptor ストレージは常駐したまま維持されます。`query` はバージョン番号と関数テーブルの出力ポインターを受け取り、未対応のバージョンでは出力を null にします。`query` は I/O を行わず、ワーカーを起動せず、ロガーもインストールしません。

Manager は `INPUT_POINTER_CANCEL` を送信する前に `shinki.emu.input_pointer_cancel` v1（ABI v3 の `Header` を返却）をネゴシエートします。このイベントはクリックを発生させずに押下中のボタンを取り消すためのもので、現在有効なフレームがない場合は最後に受理されたポインター位置を再利用し、`pressed` と `repeat` はともに 0 とします。通常のクリック解放には引き続き `INPUT_POINTER_BUTTON` を送信し、この拡張を提供しない旧コアには従来の解放イベントを送信します。

## ディレクトリ識別

読み取り専用のディレクトリ識別は独立クレート `shinki-emu-probe`（`Source/Manager/shinki-emu-probe/src/detection/`）で実装されています。`shinki_emu_probe::detection::detect_game_directory(&Path, &NativeCancellation)` は `Result<Vec<EngineDetection>, DetectionError>` を返します。同モジュールは抽象読み取り専用ファイルツリー trait `DetectionTree` に基づく `detect_game_tree` も提供しており、Android SAF などのプラットフォーム別ファイルプロバイダーも同じ形式ルールと読み込み上限を共有できます。一致結果には `family_id` と `format`（および任意の宣言的一致情報）のみが含まれ、インストール済みプラグインやネイティブの `FamilyProbeCandidate` レポートには依存しません。同じ系統（family）ごとに最大 1 件を `family_id` 順で返し、複数系統が検出された場合は呼び出し側が選択します。空配列は未識別を意味します。系統の識別、コア実装の互換性、実際の実行成功はそれぞれ切り離して判定します。

識別対象はゲームルートおよび `Data`、`GameData`、`Data/pack`、`StartData`、`game`、`USRDIR` で、ディレクトリ名の大文字・小文字は区別しません。スキャンではリンクと特殊ファイルをスキップし、最大 **4,096** 項目の列挙と **1,024** ファイルの読み込みに制限します。物理読み込みの上限は合計 **32 MiB**、開いたファイルハンドル 1 つあたりの累計読み込み上限は **16 MiB** です。再オープンした解析段階も合計枠を共有します。読み込みと解析の各段階でキャンセルフラグを確認しますが、ブロック中のファイルシステム呼び出しは強制中断できません。実際の I/O 失敗、キャンセル、読み込み上限超過はエラーを返し、部分的な候補の返却や未一致キャッシュへの書き込みは行いません。破損・切り詰められた候補は除外しつつ、ほかのファイルの検査を継続します。ルール変更時には `detection::CACHE_VERSION`（現在は **`14`**）を更新し、キャッシュはディレクトリ内容の変更も追跡します。

識別処理では `Select.ini` 内の最初の有効な TAB 区切りレコードによるアクティブ append ディレクトリも解決し、範囲外パスやリンクを拒否します。検証済みの Musica 鍵を用いてアーカイブ別名や入れ子別名を有界探索し、パッチ受領書が宣言する制限付きの profile/archive/loose-script パスも解決します。PAZ の連続する `A`–`Z` ボリュームは同一の論理ストリームとして読み込み、上記の上限を共有します。これらのルールは特定のフォーマット構造を対象とするものであり、プログラムを実行せずにエンジンが受理する全入力を網羅できることを意味しません。

Manager は [`build/engine-families.toml`](../../build/engine-families.toml) に計 **85** の識別済みエンジン系統を管理しています。主な系統の識別根拠は次のとおりです。

| Family ID | 確認内容 | 対象範囲 |
| --- | --- | --- |
| `fvp` | HCB/BCH システム記述子オフセット、エントリーポイント、タイトル境界、syscall レコード | 固定 magic はなく、拡張子は構造解析を試みるかどうかの判定にのみ使用し、単独では一致しない |
| `siglus` | `Scene.pck`/`Scene.chs`、Steam 版 `sceneen.pck`/`scenezh.pck` の構造、任意の `pack_scn`、UTF-8/CP932 `Select.ini` の最初の有効な append | アクティブディレクトリが欠落・危険な場合も後続項目へフォールバックしない。鍵は起動時に検証 |
| `artemis` | PF2/6/8 の有界な完全索引、`system.ini` 項目、リソース範囲 | プロジェクト入口のない PF アーカイブは登録しない |
| `musica` | `keys.v2` マーカー、スクリプトおよびシステムアーカイブのディレクトリ構成とボリューム連続性の有界検査。パッチ受領書で安全な別名を宣言可能 | 候補提示のみ。鍵の読み込みやアーカイブ復号は行わず、インストール済みコアのネイティブ probe を正とする |
| `softpal` | 直接の Sv20 または PAC 有界索引内の Sv20／入口。`data.pac`/`csv.pac` 内を含む `archive.dat` 初期 profile パスを解決 | ネイティブ起動と同じ profile 0 に従い、後続 profile へ置換せず EXE/appid 許可リストも使わない。範囲外パスや非 PAC 形式は未識別 |
| `krkr` | XP3 索引、または `Scripts.execStorage` のリテラル起動参照と実ターゲット内の KiriKiri builtin 呼び出し（コメント・文字列を除外） | 動的計算の loose TJS、曖昧なソース、EXE 埋め込み XP3、独自アーカイブは未識別 |
| `ethornell` | 候補ディレクトリ直下の BURIKO ARC20 索引、または `ipl._bp` を含む PackFile 索引とリソース範囲 | ブートスクリプトの展開は行わず、VM 互換性は保証しない |
| `cmvs` | CPZ3/5/6/7 の固定ヘッダーと索引範囲、または PS2A セグメント範囲 | CPZ1/2 は未識別。暗号化索引、チェックサム、profile 互換性は起動時の検査に委ねる |
| `lucifen` | ルートの `SCRIPT.LPK`（大文字・小文字を区別しない）、LPK1 ヘッダーと索引範囲 | 暗号化索引、`gameinit.sob`、起動リソースは選択したコアが起動時に検証 |
| `adv32` | ルートの `AdvData/MES/start.mes`（大文字・小文字を区別しない）、対応 MES バージョンマーカー、有効なエントリーオフセット表 | 命令と入口が命令境界上にあるかは選択したコアが起動時に検証 |
| `leaf` | 候補ディレクトリ直下の KCAP または LAC アーカイブの索引が有効で、同名の空でない BNR/TXT シナリオ対を含むこと | EXE や作品名に依存しない。アーカイブ内容と起動リソースは選択したコアが検証 |
| `mages` | MPK v2 の有界な完全索引とリソース範囲。Steam/PC 版でルートに `game.exe` がある場合は、対になる `USRDIR/script.mpk` + `USRDIR/system.mpk` または `data/script.cpk` + `data/mes00.cpk`（CRI CPK）を検証 | アーカイブ構造で系統を判定するが、Impacto が選ぶ実行 profile の利用可否までは保証しない |
| `stcm2` | 展開先ルートの `control.nacp` と `romfs`、平文の CPK/TOC 索引、スクリプトアーカイブ先頭 8 項目中の独立した 2 個の STCM2L v2 ヘッダー | 展開先ルートのみを候補とする。非圧縮ヘッダーまたは CRILAYLA にそのまま格納された先頭部を確認し、展開・リリース照合は行わない。リリースは起動時に選択コアが検証する |
| `renpy` | RPA2/3、RPC2、または旧 zlib-RPYC 内の完全な pickle opcode 列が宣言するシリアライズ済み `renpy.ast` オブジェクト | バイト列のみ検査し、pickle の import・構築・実行は行わない。汎用 zlib/pickle、RPA1、純ソース構成は未識別 |
| `onscripter` | ルートで優先順に `0.txt`、`00.txt`、`nscr_sec.dat`、`nscript.dat` を検査（テキストスクリプトは必要に応じて番号付き分冊を継続読み込みし、`*define` → `game` → `*start` を検証）、任意で `arc.nsa`/`arc.sar` アーカイブ索引を検証。`crysirror-onscripter` で実行可能 | 外部鍵テーブルを要する `nscript.___` は未識別。具体的なスクリプト互換性はコア側の検証に委ねる |

Manager は YU-RIS の YPF、Yuka System の YKC、Shiina Rio の WARC、LiveMaker の VF、EntisGLS の CSX、LC-Script Engine の関連アーカイブと索引といったクラシック形式も識別し、`build/engine-families.toml` の全 85 系統をカバーしています。シグネチャ、索引範囲、関連ファイルを検証し、表示名は [VNDB エンジン表](https://dl.vndb.org/dump/)に基づきます。フォーマット仕様は [GARbro](https://github.com/morkt/GARbro/tree/b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0/ArcFormats)、[FuckGalEngine](https://github.com/Inori/FuckGalEngine/tree/c966c2bf82975d078beb3b9c0b53f7390d3618d9)、[VNTranslationTools](https://github.com/arcusmaximus/VNTranslationTools/tree/36fbe909d02f2e9bb187443e03e2df595f56bfec/VNTextPatch.Shared/Scripts) を参照しています。

CrySirror の 33 個の論理コアは 1 つの動的ライブラリを共有します。上表で既に対応している `qlie` や `onscripter` 以外の系統について、Manager は以下のインストール構成から作品を識別します。すべてのルールでディレクトリ走査の上限を共有します。

| エンジン | 識別方法 |
| --- | --- |
| AVG32、RealLive | `Gameexe.ini` と PDT リソース、または `Seen.txt` |
| CatSystem2、System4、CVNS、ExHibit | 起動設定と、設定が宣言する KIF、AIN、PSS、RLD リソース |
| Majiro、SugarPot、codeX RScript、N-System、N2System、WillPlus | リソースパック索引境界、起動用リソースパック、エンジン固有マーカー |
| System-NNN、Malie | インストールディレクトリ内の起動ファイル、またはエンジン設定と暗号化リソースパック。コールバック ABI とリソースパック構成は選択したコアが確認 |
| CM3D2、COM3D2、AmanatsuLocation、Unity | プレイヤーデータディレクトリ、シリアライズ済み設定、スクリプトリソースパック、Mono または IL2CPP 構成 |
| Cocos2d-x、TyranoScript、Flash、Naughty Dog | Lua または JavaScript の入口、KAG スクリプト、単独 SWF、または PS3 ゲームリソースパックとマニフェスト |

スキャンは読み込み上限付きのファイル署名、構造、宣言パスのみを使用し、エンジン専用フォーマットライブラリや作品名での照合には依存しません。ゲームライブラリとコア一覧は識別結果、メタデータのみの `core_catalog`、および検証済み `core.json` だけで構成し、この目的でネイティブコアに query しません。候補の根拠だけではコアを自動紐付けしません。

ユーザーが高度な設定の準備、診断、または起動を明示的に要求したときにのみ、owner が選択済み plugin を非同期で有効化します（診断ではゲームを開きません）。起動時は選択済みコアで新しく probe を行い、open 前の再検証も維持します。常駐コアとステージング済み更新は引き続き再起動セマンティクスに従い、別実装へ自動切替しません。未知の plugin や単独ライブラリは自動 query で情報を補完せず、診断対象として表示を残します。

ファイルパッチでは `ctx.transform(operation, bytes, parameters)` により、選択済みコアの任意拡張 `shinki.emu.patch_transform` v1 をネイティブ owner スレッド上で呼び出します。コアへ渡すのはリソースのバイト列と JSON のみで、ゲームパスや書き込み可能なファイルハンドルは渡しません。読み書き権限、ステージング、ロールバックは引き続きパッチワーカーが管理します。旧エンジン専用の Lua インターフェースはサポート対象外です。

高度な設定の失敗理由は現在のゲームと選択 plugin に、既定設定の失敗理由は現在の既定 plugin に紐付け、グローバル通知には依存しません。通知を閉じたり別の作品を表示したりしても元のエラー理由は失われず、再試行、成功、または別実装への変更時に初めてクリアまたは切り替わります。

既存の schema 7 の game ID、パス、family、および NULL 許容の `GameSettings.emulator_id` はそのまま維持します。各ゲームの family/format 識別結果と未検証の受領書文字列は既存の `app_state` に保存し、架空の plugin ID や重複レコードは作成しません。キャッシュ形式 2 は識別結果を保存し、`detection::CACHE_VERSION` と有界な前後リソース指紋で失効させ、コア一覧には依存しません。旧キャッシュは未一致（miss）として扱い、キャンセル、I/O、読み込み上限エラーを NoMatch や負のキャッシュに変換しません。

スキャンに失敗しても owner が利用可能であれば、同じアプリセッション内で識別を再試行できます（既存レコードは保持し、再試行時にコアは初期化しません）。owner やインベントリの起動失敗には引き続き再起動が必要です。

## ライフサイクル

1. **query** 不変の `CoreApi` テーブルを取得し、バージョン、サイズ、必須の関数ポインターを検証します。
2. **initialize** 通常のコア操作に先立ち、診断機能を接続します。
3. **describe** family/plugin 識別子、バージョン、フォーマット、型付き設定、能力を返します。CPU surface は必須能力であり、0 以外の描画サイズは descriptor で宣言され範囲内にある場合のみ有効です。
4. **probe** ゲームディレクトリを検査します。`NO_MATCH` は正常な結果です。返却文字列はモジュールストレージを借用し、次の通常呼び出しまで有効なため、ホストが必要なメタデータを先にコピーします。
5. **open** 設定を検証してネイティブセッションを作成します。失敗時はリソースを解放して null ハンドルを返し、成功時は session/context/output の識別子と surface メタデータを返します。
6. **input** 入力を順序付きの所有型イベントとしてコピーしキュー投入します。**control** は一時停止、再開、または保持済みで安全に再試行できる操作を要求します。ポインター座標は現在表示中フレームのラスターピクセルおよびその識別子に対応します。
7. **state**、**frame** 公開済みの状態と画面を読み取るだけで VM は進めません。失敗セッションは型付きエラーを保持し、コアが安全と宣言した場合のみホストが再試行を提示します。
8. **cancel** 並行呼び出しが可能で、ブロック中のネイティブサービスを必ず起床させます。キャンセル対象操作の後ろに並んで待ってはなりません。
9. **close** 結果にかかわらずハンドルを消費し、戻る前にワーカーとコールバックの終了を待機します。ホストは新規 cancel を遮断し、実行中の cancel が戻ってから close を呼びます。
10. **extension** 名前とバージョンを持つ C テーブルをネゴシエートします。未対応の場合は `UNSUPPORTED` と空出力を返します。

### オプションのネゴシエート拡張（`CoreApi.extension`）

ホストは `CoreApi.extension(name, version, &out)` を通じて以下の 10 項目の ABI v3 拡張を必要に応じてネゴシエートします。すべての拡張テーブルはライブラリのライフタイム全体で不変です。

| 拡張名 | バージョン | C テーブル／主なコールバック | 用途 |
| --- | --- | --- | --- |
| `shinki.emu.multi_core` | `1` | `MultiCoreV1`（`size`、`select_game`、`select_plugin`） | 単一動的ライブラリ内で、ゲームディレクトリまたは論理 `plugin_id` に応じて対応する論理コアの `CoreApi` を選択 |
| `shinki.emu.android_context` | `1` | `AndroidContextV1`（`initialize`） | Android 動的コアの `initialize` 前に、プロセス単位の `JavaVM*` と Application の JNI グローバル参照を紐付け |
| `shinki.emu.config_paths` | `1` | `ConfigPathsV1`（`fields`、`count`） | パス設定項目に拡張子フィルターと読み取り専用のネイティブパス検証を追加 |
| `shinki.emu.input_pointer_cancel` | `1` | `Header`（ABI v3） | `INPUT_POINTER_CANCEL` ポインターキャンセルイベントへの対応を宣言し、クリックを発生させずに押下状態を取り消す |
| `shinki.module_owner` | `1` | `ModuleOwnerApi`（`create`、`destroy`） | セッションをまたぐ実際のモジュールリソース（共有グラフィックスインスタンス等）に明示的な owner ライフサイクル管理を提供 |
| `shinki.emu.patch_transform` | `1` | `PatchTransformV1`（`transform`） | ネイティブ owner スレッド上でパッチの `ctx.transform(...)` 向けにファイルハンドルなしの純メモリリソース変換を提供 |
| `shinki.emu.session_menu` | `1` | `SessionMenuApi`（`items`、`count`、上限 16 項目） | コア独自のゲーム内メニュー項目を宣言し、ホストが `control >= CONTROL_CORE_BASE`（`0x1000`）で呼び出す |
| `shinki.emu.audio_output` | `1` | `OpenRequestAudioV1` / `AudioOutputV1` | ホストがミックス済み 48 kHz ステレオ f32 PCM を再生します。SDK の `HostAudioSink` で書き込み、フラッシュ、進捗確認とキャンセルができます。未対応の場合は元の出力を使います。 |
| `shinki.emu.session_pause` | `1` | `SessionPauseV1`（`set_paused`） | ウィンドウのライフサイクル通知とは独立に、owner スレッドでセッションの一時停止（`1`）または再開（`0`）を明示要求 |
| `shinki.emu.frame_pacing` | `1` | `FramePacingV1`（`update`） | コアへ `FramePacingHint`（リフレッシュ周期、次回リフレッシュオフセット、最小フレーム間隔）を渡し、描画 FPS 制限と表示タイミング同期に利用 |
| `shinki.emu.dynamic_render_extent` | `1` | `DynamicRenderExtentV1`（`request`） | 実行中に `Descriptor.render` の宣言範囲内で描画解像度の動的変更を要求 |

`shinki.module_owner` はモジュール owner スレッド上で診断初期化の後に作成され、すべてのセッション終了後に破棄されます。セッションをまたぐリソースを持たないコアは空の owner を作らず、`UNSUPPORTED` を返してください。

`shinki.emu.config_paths` v1 は既存のパス項目にファイル種別フィルターと読み取り専用検証を追加します。ホストはコア有効化時に長さ上限付きのメタデータをコピーし、ファイル選択ダイアログが返した絶対パスを owner スレッド上でコアに検証させます。検証失敗時は既存の設定値を保持します。この拡張を提供しないコアは従来どおり無フィルターの選択画面とセッション開始時検証を使用します。ABI v3 の記述子と設定項目のレイアウトは変更されません。

Android 動的コアを明示的に有効化する際、ホストは `initialize` の前に `shinki.emu.android_context` v1（`AndroidContextV1`、ヘッダーは ABI v3）をネゴシエートし、`JavaVM*` とプロセスの存続期間中ずっと有効な Application の JNI グローバル参照を渡します。Activity やスレッドローカルの `JNIEnv*` は渡せません。同一パラメーターでの再登録は安全です。コアの発見・インストール時にはこの拡張を呼び出しません。

OpenHarmony ホストは `OpenRequestDirectoriesV1` で Ability の `cacheDir` と `filesDir` を渡します。先頭の `OpenRequestGpuV1` プレフィックスは維持されるため、コアはディレクトリ項目を読む前にリクエストサイズを確認します。空バイト列は未指定を示します。パスは絶対 UTF-8 文字列で `open` 呼び出し中のみ有効なため、セッション中で保持する場合はコア自身がコピーしてください。動画デコードなどの一時ファイルは `cacheDir` に置き終了時に削除します。永続ファイルは `filesDir` に置き、コア側でコア・ゲームごとにサブディレクトリを分けてください。

通常の ABI 呼び出しはホストの owner スレッド上で直列実行されます。VM の進行、描画・音声スケジューリング、およびリソースのライフサイクルはコア自身のネイティブ owner が担います。Manager は入力、制御、ホストサービスのみを提供し、advance コールバックは存在しません。キャンセルと epoch 検証により、古いセッションや古い出力世代からの遅延結果を拒否します。

共有 Rust 診断ブリッジは各オリジナルイベントを 1 回だけ転送します。ホストコールバックが同一の静的リンク tracing subscriber に対して発行したネストイベントは、ABI 経由で再送されません。スレッドローカルガードがフィールド整形とコールバックを保護し、通常復帰または例外巻き戻し時にリセットされます。他スレッドおよび後続イベントには影響しません。この挙動は `shinki-emu-abi/diagnostic-bridge` を使用する全コアで共通であり、ログレベルやワーカーのスタック予算は変更しません。

## 単一ライブラリ内の複数論理コア（Multi-Core）

オプションの `shinki.emu.multi_core` v1 拡張は、ライブラリのライフタイム全体で不変な C テーブルを返します。フィールドは順に `uint32_t size` と、`Status(Bytes selector, const CoreApi **out, Error *error)` のシグネチャを持つ 2 つのコールバックです。`select_game` はインストール済みゲームディレクトリを、`select_plugin` は論理 `plugin_id` を受け取ります。

どちらのコールバックも、選択された論理コアの通常の ABI v3 `CoreApi` テーブルを返します。セレクターを識別できない場合は `NO_MATCH` を返して出力を null にします。選択処理ではゲームリソースを読み取り専用で検査できますが、`initialize` より前に実行され、セッションは作成しません。

返された `CoreApi` テーブルは自身の descriptor、拡張ネゴシエーション、初期化、セッション操作を独立して管理します。ヘッドレスランナーはゲームディレクトリで `select_game` を呼び出して論理コアを選びます。Manager は有効化時にカタログ記録の論理 `plugin_id` で `select_plugin` を呼び出し、返された descriptor の `plugin_id` と `family_id` が一致するかを照合します。この拡張を持たないライブラリは通常の ABI v3 エントリーポイントを使用します。

## オプションの GPU シーンサービス

`OpenRequestGpuV1` は `OpenRequestTextV1` のプレフィックス全体を保持し、末尾に `GpuSceneServiceV1` ポインターを追加します。コアはリクエストサイズを確認してから、サービステーブルのバージョン、サイズ、コールバックを検証します。ホストがサービスを提供していない場合、または `create` が `UNSUPPORTED` を返した場合は、開始時に従来の CPU フレームを選択します。コアは引き続き旧ホストおよびヘッドレス実行をサポートする必要があります。ABI v3 とコアエントリーポイントは不変です。

Manager が WGPU デバイスとキューを所有します。コアには現行セッション内でのみ有効なターゲット ID が渡され、C レイアウトで順序付きの描画コマンドを提出します。SDK は呼び出し中のみコマンドを貸し出し、ホストは retain/release で不変テクスチャやグリフを保持できます。Manager は自身のテクスチャに描画して直接サンプリングするか、フィルターへ入力します。通常の描画ではデバイス、Rust オブジェクト、フレームバッファー画素を ABI 越しに受け渡しません。フレーム世代はホストが採番し、ターゲット切替でも巻き戻らず、クローズ後の提出は拒否されます。

`shinki_emu_sdk::gpu_scene::SceneOutput` は開始時に出力経路を決定して描画ターゲットを保持し、ターゲット再作成時に再ネゴシエートしません。全描画コマンドを v1 で表現できるコアは `SceneRequirements::Sprites` で開き、`submit(&frame, logical)` を呼び出します。従来の CPU フレームリースを使うのはオフスクリーン分岐が画素を返した場合のみで、ホスト GPU 分岐では実際に画素が必要なときだけ `capture()` を呼び出します。Musica はこのインターフェースで描画し、セーブサムネイル生成時のみ明示的にキャプチャします。

`GpuSceneServiceV2` は変更のない v1 テーブル末尾に `present_raster` を追加し、テーブルサイズで対応を宣言します（先頭プレフィックスのバージョンは `1` のまま）。すでに CPU 上で描画済みのエフェクトをこのコールバック経由で提示しても、基本 CPU フレームリースへは切り替わりません。2 つの提出コールバックは同一のターゲット連番とホストフレーム世代を共有します。ホストは不変のエフェクト画面を保持し、表示時のみアップロードします。ハードウェア合成を有効にした ADV32 は `SpritesWithNativeRaster` を要求し、通常シーンはホスト GPU 上に維持したまま、画面破砕エフェクトの開始時のみオンデマンドで 1 回画面をキャプチャします。従来の CPU セーブ描画は変更ありません。

`GpuSceneServiceV3` は変更のない v2 テーブル末尾に `register_filtered_asset` コールバックを追加し（`base.base.size` で対応を宣言、サービスバージョンは `1` のまま）、`GpuAssetScaleRequestV3` を受け取ってリソース読み込み時にアセット単位の GPU スケーリングおよびフィルタリングを実行します。

- **フィルターモードフラグ**：`GPU_ASSET_FILTER_OPAQUE = 1` は不透明な CG・背景向けで、完全な GPU フィルターチェーン（Anime4K、Real-ESRGAN、FSR 等を含む）の実行を許可します（`flags = 0` は既定で不透明扱い）。`GPU_ASSET_FILTER_ALPHA_SAFE = 2` は透過素材用です。
- Anime4K または Real-ESRGAN を含む場合、完全に透明な領域へ境界色を最大 4 ピクセル拡張し、不透明な RGB を処理します。元のアルファを最終サイズにバイリニア補間して合成します。その他のチェーンでは全段がアルファ対応の場合のみ RGBA を直接処理し、それ以外は必要に応じて Lanczos3 を使用します。
- **VRAM キャッシュとフォールバック**：ホストはフィルター済みアセットごとに VRAM LRU キャッシュを管理し、既定上限はモバイル **192 MiB**、デスクトップ **512 MiB** です。キャッシュ破棄、フィルター切替、デバイス再作成時に元テクスチャへ自動フォールバックまたは再フィルターできるよう、ホスト側でソースピクセルも保持します。シーンフレームが常駐済みのフィルター済みアセットを参照している場合、ホストはフレーム全体の提示時に重複フィルタリングをスキップします。現在アクティブなフィルターがない場合や拡大が不要な場合、`register_filtered_asset` は `UNSUPPORTED` を返し、コアは通常経路で元画像をアップロードします。
- **Android と OpenHarmony の遅延同スレッド `GpuStage`**：Android および OpenHarmony ホストでは遅延同スレッド `GpuStage` モードが有効になっており、コアが提出したシーンコマンドと `register_filtered_asset` アセットをいったんキューへ格納し、Slint 描画スレッドが同一 GPU スレッド内でゼロリードバックのままフィルタリングと合成を完了します。

旧ホスト、ヘッドレス、および利用可能な GPU ステージのない環境（OpenHarmony のソフトウェア描画フォールバック経路など）で必要なサービスが欠けている場合、セッション全体を通じてオフスクリーン描画と CPU フレームリースを使用します。自社 CMVS コアは SDK オフスクリーン経路に固定しています。プロトコル未対応のカメラ、メッシュ、射影メッシュ、クロスフェードに加え、親子レイヤーマスクは中間画面の合成とバイト精度の alpha ルックアップテーブル適用を経て元の描画順へ挿入する必要があるため、ホスト GPU へ移行するには合成器が同一デバイス上でこれらの手順を完結させ、中間テクスチャをそのまま後続描画リソースとして扱える必要があります。Lucifen は引き続き `native::lease_cpu` で可変 CPU キャンバスの不変スナップショットを公開しており、ホストに渡すシーンコマンドは生成しません。

## 変換結果の互換性

`Descriptor.capabilities` マスクは任意の意味ビットを提供し、ABI バージョン 3、C レイアウト、fingerprint はいずれも変更されません。

- `CAP_NATIVE_SCRIPT_IDENTITY`（64）：明示宣言された変換済みスクリプトのハッシュを検証し、そのスクリプトのセーブ・既読を分離します。marker のないゲームは元の名前空間を維持します。
- `CAP_CONFIGURED_FONT_PRIORITY`（128）：スクリプトや復元状態の優先フォントよりも設定フォントを優先します（ルビおよび UI テキストを含む）。
- `CAP_NATIVE_EMBEDDED_TEXT`（256）：ネイティブ SC の表示オペランドが Unicode scalar リテラルエスケープに対応し、実行時翻訳テーブルなしでオフライン埋め込み訳文を表示します。Musica レシピは 256、RFVP のネイティブ GBK／統一フォントレシピは引き続き 192 を要求し、同一の descriptor/receipt 検証を共有します。
- `CAP_NATIVE_NAME_RESOURCES`（512）：ネイティブ SC から名前定数を読み取り、原作のリアルタイム／履歴名前規則を再現します。リソース欠落時のみ EXE へ読み取り専用フォールバックします。Yorino は `256|512=768` を要求し、EXE は変更しません。
- `CAP_AUTHORED_GALLERY_CLIP`（1024）：鑑賞レイアウトのレイヤーで論理 `clip` 矩形に対応します。鑑賞レイアウトを生成する Perseus レシピがこの能力を要求します。

Luau レシピは出力プロファイルの `plugin_id`、`configuration` と並べて `required_capabilities = 192` のように宣言でき、受領書（receipt）がこの要件を保持します。ネイティブ呼び出しを伴わないインポートでは識別済みゲームと受領書文字列を保存し、高度な設定の明示的な準備や起動時に初めて選択コアの実際の descriptor で型と能力を検証し、通過後にゲームを開きます。自動インポートは変換完了後に改変された受領書を拒否します。能力不足の場合はコア更新を明確に案内し、未知の要件は無視せずプロファイルを無効とします。バージョン文字列やファイル名で機能有無を判定しません。旧プロファイルで未指定の場合は 0 とみなし、新しい受領書でも 0 値は省略します。

## テキスト置換のレベル

descriptor の機能ビットが唯一の判断基準です。`CAP_TEXT_HOOK` なしは **none**、`CAP_TEXT_HOOK` のみは **synchronous**、`CAP_TEXT_HOOK | CAP_ASYNC_TEXT` の両方は **async-v1** です。`CAP_ASYNC_TEXT` 単独の宣言は無効です。サードパーティー製コアは自身のスケジューリング方式を保ったまま同期置換を選択できます。Musica と自社 CMVS はそれぞれ独立リポジトリで保守されており、Artemis は SDK オーディオを利用するサードパーティー製コアです。

ABI バージョンは **3** のままです。`OpenRequestTextV1` は基本の `OpenRequest` 全体を保持し、末尾に `AsyncTextServiceV1` ポインターのみを追加します（サービステーブル自身がバージョン 1 とサイズを保持）。ホストは基本ヘッダーの size に拡張構造体のサイズを設定します。コアはまず size が拡張部を包含しているかを確認し、次にサービスのバージョン、サイズ、コールバックを検証します。null ポインターは置換無効を意味します。既存の外部バイナリはレイアウト不変の `HostServices.text` 同期コールバックを引き続き利用します。async-v1 コアは同期経路へフォールバックしません。

`submit` は戻る前に有界テキスト項目をコピーし、完了まで `poll` は即座に `PENDING` を返します。待機するのはテキスト進行だけで、画面、アニメーション、入力、音声は動き続けます。結果には置換セマンティクス、テキスト項目 ID、および `(session_epoch, context_epoch, request_id)` 識別子が保持され、同一 context 内で request ID は単調増加します。未確認の同一リクエストを再送しても二重実行されません。`CAPACITY` はプロバイダーや拡張を再実行せず、呼び出し側バッファーの必要容量を返します。完了結果は `acknowledge` まで保持されます。`cancel` は指定リクエストのみ破棄し、`invalidate` は context を進めて古いリクエスト、コンテキスト、プロバイダーキャッシュを破棄します。コールバック内でネットワークやスクリプトの完了を待ってはなりません。

Manager の両経路はプロバイダーの `AsyncTranslationService` を共有し、同期互換コールバックも同じ結果を待機します。Musica は自身の pump で 1 回だけ submit し、保持したバッファーで poll するため音声を止めません。Enter、スペース、主ボタンクリック、または Ctrl で完了待ち翻訳をスキップして置換入力の原文を表示でき、その入力は消費されるため同じ行まで同時に送られません。スキップモードでも完了待ち翻訳をスキップします。スキップ、ロード、巻き戻し、終了では遅延結果を破棄し、失敗時の再試行は VM を再実行せずテキストイベントと識別子を保持します。

## CPU フレームリース

Ready 状態の `FrameSurface` は実寸法、stride、ピクセル／色／行順メタデータ、フレーム識別子、および 1 つの不変 CPU リースを含みます。引き取り前にメタデータと epoch を検証します。Pending と Unchanged はピクセル所有権を持ちません。表示時は宣言されたラスター／論理ジオメトリと色解釈に従います。

`frame` の返却値は Pending や Unchanged を含め常にセッションの実識別子を保持します。`identity.session_epoch` は `open` へ渡した `OpenRequest.session_epoch`、`identity.output_epoch` は `open` が返し `state` が報告する非ゼロの output epoch、`reserved` は 0 です。初回フレーム公開前の Pending は generation が 0 でもよく、リースは空のままにします（ピクセルと owner は null、長さ 0、release コールバックなし）。Unchanged は呼び出し側が渡した非ゼロの generation をそのまま返します。Ready は非ゼロの generation と、ちょうど `stride × ラスター高さ` バイトのリースを要求します。ホストは全結果を `FrameSurface::validate_cpu(session_epoch)` で受け取るため、全ゼロ識別子の Pending は `STALE_CONTEXT`、output epoch が 0 なら `INVALID_ARGUMENT` で失敗します。`shinki_emu_sdk::native::lease_cpu` はリース作成のみを担い、未返却リースが 3 個ある場合は `None` を返します。識別子はコア側が設定し、その場合は Pending を返してください。コアのテストでは返却するすべての surface に対して `validate_cpu` を呼び出してください。

各リースは 1 回だけ返却し、実際のアップロード API がピクセルを読み終えてから返却します。owner と release コールバックはセッション終了後も有効で別スレッドからも呼び出せる必要があり、返却処理で VM、デバイス、ウィンドウ、session、ホストサービスにアクセスしてはなりません。フレームの保持はゲームセッションを延長せず、コアが貸出中のピクセルを上書きすることもできません。ABI の `CpuFrame` ラッパーは検証失敗時でも引き取ったリースを返却します。

## SDK の役割

CoreKit の [SDK](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/tree/main/Source/SDK/shinki-emu-sdk) は共通機構を提供するものであり、別のゲームランタイムを構築するものではありません。`runtime` の値はプロセス内部専用です。`native` は設定検証、epoch、キャンセル、遅延ウィンドウ結果の拒否、独立 CPU リースを共通化し、`native_input` は VM を呼ばずに入力を有界コピーします。`NativeAudioOutput`／`NativeAudioConverter` はコア所有のデバイススレッド向けで、`NativeAudioOutput::progress()` は 48 kHz ソース時間軸で受理済みフレーム数と再生済みフレーム数（デバイスおよびリサンプラー遅延を控除済み）を返し、コアがこれを基にメディアクロックを進めます。`progress_reader()` は複製可能な `NativeAudioProgressReader` を返し、デバイススレッドが書き込みブロック中やアイドル中でも他スレッドから同一時間軸を読み取れます。`write` は任意長を受け入れ、デバイスブロック未満の端数は次回書き込みへ繰り越します。デバイススレッドがアイドルに入る前に `flush()` を呼ぶことで受理済みフレームをすべて再生出力できます（パディングされた無音も受理済みフレームに含まれます）。ミキシング、メディアクロック、ネイティブセーブ形式、ゲームロジックは引き続き各コアが担当します。

## コアパッケージ

各コアリポジトリが生成する独立 ZIP は、`core.json` とネイティブライブラリをアーカイブのルートに配置します。Manager はインストール時、ライブラリ名から拡張子を除いた名前をコアディレクトリ名として使用します。

```text
core.json
source-commit.txt          # 自社コアの製品ビルド
shinki_emu_<core>.dll     # または libshinki_emu_<core>.so/.dylib
Resources/                # ネイティブコアが必要とする場合
licenses/
<ネイティブ依存ファイル>
```

`core.json` は `shinki.emu.core_package.v2` を使用し、パッケージの `plugin_id`、`library`、`version`、`abi`、および各ファイルのパスと SHA-256 を記録します。`runtime` には `display_name`、正確な Rust `target`、`android_context`（`required` または `optional`）、および ID 順に並べた `implementations`（各項目に `plugin_id` と `family_id` を含む）を宣言します。読み込みインターフェースは引き続き ABI v3 と `shinki_emu_query` です。パッケージ ID は 1 つのインストールを識別し、実装一覧へ明示的に記載されている場合のみ選択可能です。

Manager はマニフェスト読み取り時にコアコードを実行しません。[既知のエンジン系統](../../build/engine-families.toml)に属する実装のみ表示し、1 つも含まれない場合はインストールを拒否します。ローカル ZIP のインポートはカタログ掲載を要しません。カタログからのダウンロードでは、選択ソースに対してアーカイブサイズ、SHA-256、およびリリース情報も照合します。ローカルパッケージが公式 ID を名乗っても公式ソースとはみなされません。旧 v1 パッケージを新しい Manager で動作させるには v2 版への差し替えが必要です。

公式の自社コアは引き続き、コアリポジトリの Git コミットを表す小文字 16 進数 40 文字（改行なし）を `source-commit.txt` に同梱し、マニフェストにハッシュを記録します。公式 fork は `identity` とそこから導出される `version` を維持し、コミュニティ製コアは SemVer のみでも配布可能です。詳細は [CoreKit 生産仕様](https://github.com/Project-Shinkirou/ShinkiEMU-CoreKit/blob/3b1d6e97dcfae94a6fa7b2991014cf89ea9059e9/tools/core-ci/README.md#self-describing-core-packages)を参照してください。
