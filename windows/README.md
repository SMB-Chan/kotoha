# Kotoha (ことは) for Windows 11 / 10

Kotoha の高精度かな漢字変換コア（Rust + Mozc OSS 128万語辞書 + 実接続コスト行列 + `zenz-v3.2` 音韻ラティス融合 + `nagamochi-v1` 着想の訂正学習）を、**Windows ネイティブ TSF (Text Services Framework) IME** として動作させるための Windows 実装です。

## アーキテクチャ

```text
任意の Windows アプリ (メモ帳 / Edge / Chrome / VS Code / Terminal / Office / UWP)
  └─ kotoha_tsf.dll (Rust COM / TSF Text Input Processor)
       ├─ インライン未確定表示 (ITfDisplayAttributeProvider: 点線・太下線文節フォーカス)
       ├─ 前後文脈取得 & Ctrl+R 再変換 (ITfRange / ReadSurroundingEditSession)
       ├─ Windows 11 タスクバー入力モード表示 あ / A (ITfLangBarItemButton + 単語登録/辞書/診断メニュー)
       ├─ モード切替フローティング HUD (あ / A / ライブ変換 ON・OFF、フェードアウト対応)
       └─ Win11 角丸・テーマ/フォントサイズ/候補数カスタム対応 候補ポップアップ (GDI + DWM)
            │
            │ Windows Named Pipe (\\.\pipe\kotoha-ime)
            │ ※ AppContainer (S-1-15-2-1) + LPAC (S-1-15-2-2) + Low Integrity ACL 対応
            ▼
     linuxime-daemon.exe (Rust Zero-Dep コア + マルチクライアント同時処理)
       ├─ Mozc OSS 辞書 (128万語) + 2672×2672 実接続コスト行列 (バイナリキャッシュ ~0.5s)
       ├─ Dual-Model Cascade (zenz-v3.2-xsmall ライブ変換 + zenz-v3.2-small 確定変換)
       └─ Windows Job Object (終了時に llama-server.exe を確実に自動解放)
            │
            ▼
     kotoha-tray.exe (ブランド「言」システムトレイ常駐・稼働監視・クイック操作)
     kotoha-settings.exe (ネイティブ Win11 Fluent 設定・外観プレビュー・ユーザー辞書・学習履歴・単語登録・診断 GUI)
```

## 簡単インストール（Git / Rust / Python 不要）

### 方法 1: PowerShell ワンライナー（推奨・コマンド 1 行）

```powershell
irm https://raw.githubusercontent.com/SMB-Chan/kotoha/main/windows/web-install.ps1 | iex
```

> GUI ウィザードで確認しながら導入したい場合: `$env:KOTOHA_GUI = "1"; irm https://raw.githubusercontent.com/SMB-Chan/kotoha/main/windows/web-install.ps1 | iex`
>
> ワンライナーでアンインストール: `irm https://raw.githubusercontent.com/SMB-Chan/kotoha/main/windows/web-uninstall.ps1 | iex`（Windows「設定 → アプリ」からもアンインストールできます）

### 方法 2: ダブルクリック型 GUI インストーラ (`.exe`)

[GitHub Releases](https://github.com/SMB-Chan/kotoha/releases/latest) からいずれかをダウンロードして実行するだけです：

| インストーラ | サイズ目安 | 特徴 |
| :--- | :---: | :--- |
| **`KotohaSetup-x64-full.exe`** | 約 125 MB | **オフライン完全版**（バイナリ + `llama-server` + Zenz v3.2 + バイナリ化済み Mozc 辞書を全同梱。最速導入） |
| **`KotohaSetup-x64-online.exe`** | 約 1 MB | **オンライン軽量版**（導入時に公式元からモデル・辞書を自動ダウンロード＆最適化） |
| **`kotoha-windows-x64.zip`** | 約 124 MB | ポータブル／自動化向けアーカイブ |

> サイレント導入（企業展開・Winget 向け）: `KotohaSetup-x64-full.exe --silent`（アンインストール: `"C:\Program Files\Kotoha\kotoha-uninstall.exe" --uninstall --silent`）

## 開発者向けクイックスタート（ソースからビルド・パッケージ生成）

```powershell
# 1. 初回セットアップ（llama.cpp Windows版・Zenz v3.2 GGUF・Mozc辞書・AJIMEE-Bench 取得＆ビルド）
.\kotoha.cmd setup

# 2. TSF IME を Windows に登録（管理者権限 / UAC プロンプトが表示されます）
#    C:\Program Files\Kotoha\kotoha_tsf.dll へ配置し、AppContainer 権限付与と regsvr32 を実行します
.\kotoha.cmd install

# 3. ニューラル変換デーモン＆システムトレイを起動
.\kotoha.cmd start

# 4. 配布用インストーラ一式 (dist/KotohaSetup-x64-full.exe, online.exe, ZIP) をローカル生成
.\kotoha.cmd package

# 5. Win+Space で「Kotoha (ことは)」へ切り替え！
```

### よく使うコマンド

```powershell
.\kotoha.cmd status                 # デーモン稼働状態・辞書語数・学習件数を確認
.\kotoha.cmd doctor                 # 環境・TSF登録・実変換レイテンシを一括診断
.\kotoha.cmd settings               # ネイティブ Windows 11 設定・外観・辞書・学習・診断GUIを開く
.\kotoha.cmd register               # 単語登録クイックダイアログを開く
.\kotoha.cmd reload                 # %APPDATA%\kotoha\config.toml / user_dict.tsv を無停止反映
.\kotoha.cmd add ぜんざい Zenzai     # ユーザー辞書へ即時追加
.\kotoha.cmd convert --ctx かわを はしをわたる  # ワンショット変換テスト
.\kotoha.cmd autostart on           # Windows ログイン時に自動起動
.\kotoha.cmd bench                  # AJIMEE-Bench 200問 精度・レイテンシベンチマーク
.\kotoha.cmd test                   # 全 Rust ユニットテスト & 構文チェック
.\kotoha.cmd stop                   # デーモン・トレイを停止
.\kotoha.cmd uninstall              # TSF IME の登録を解除（要管理者権限）
```

## 設定・データ保存先（Windows）

| ファイル | パス |
| :--- | :--- |
| 設定ファイル | `%APPDATA%\kotoha\config.toml` |
| ユーザー辞書 | `%APPDATA%\kotoha\user_dict.tsv` |
| 学習・訂正履歴 | `%LOCALAPPDATA%\kotoha\memory.tsv` |
| デーモンログ | `%LOCALAPPDATA%\kotoha\daemon.err.log` |
| 通信パイプ | `\\.\pipe\kotoha-ime` (`KOTOHA_PIPE` で変更可) |

## 主なキー操作（Windows TSF）

| キー | 動作 |
| :--- | :--- |
| `半角/全角` / `Alt+~` / `Ctrl+Space` | ひらがな (`あ`) ↔ 直接入力 (`A`) 切替 |
| `変換` / `ひらがな` / `無変換` / `英数` | ひらがなモード / 直接入力へ直接切替 |
| `Ctrl+L` | ライブ変換 ON/OFF 切替 |
| `Shift+英字`（例: `Rust`, `GitHub`, `API`） | モード切替なしで英単語を入力し、`Enter` で確定後ひらがなへ復帰 |
| `Space` / `Tab` / `Down` / `Up` / `1`–`9` | 候補リストの展開・選択・確定（マウスクリック＆ホイール対応） |
| `Left` / `Right` / `Shift+Left` / `Shift+Right` | 文節移動・文節の縮小 / 伸長と再変換 |
| `Ctrl+R` | 直前確定語または選択文字列の**再変換**（訂正学習連携） |
| `F6` / `F7` / `F8` / `F9` / `F10` | ひらがな / 全角カタカナ / 半角カタカナ / 全角英数 / 半角英数 |
| `Ctrl+H / D / A / E / M / G / N / P / F / B` | 未確定中のみ macOS/Emacs 風編集ショートカット |

## GPU / CPU 推論設定

Windows 版では、小型モデル（21MB / 74MB）で p95 レイテンシが最も安定した **CPU AVX2 推論 (`-ngl 0`)** を既定としています。Vulkan 対応 GPU オフロードを試したい場合は環境変数 `KOTOHA_GPU_LAYERS=99` または `linuxime-daemon.exe --gpu-layers 99` を指定できます。
