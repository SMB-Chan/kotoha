# Kotoha（ことは / `linuxime`）

変換精度を最優先にゼロから設計した、Linux / Windows 向け次世代ニューラル日本語 IME です。
[Android 試作版（Pixel 8a 向け）](android/README.md) は、共通の Rust コア、Mozc OSS 辞書、端末内の Zenz 推論と任意の候補学習を使ってオフライン変換できます。

* **Windows 11 / 10 ネイティブ TSF IME 版（Git / Rust / Python 不要）**: [windows/README.md](windows/README.md) を参照してください。
  - **ワンライナー導入**: `irm https://raw.githubusercontent.com/SMB-Chan/kotoha/main/windows/web-install.ps1 | iex`
  - **GUI インストーラ**: [GitHub Releases](https://github.com/SMB-Chan/kotoha/releases/latest) の `KotohaSetup-x64-full.exe`（オフライン完全版）または `KotohaSetup-x64-online.exe`（軽量版）を実行
  - **ソースから開発**: `.\kotoha.cmd setup` → `.\kotoha.cmd install` → `.\kotoha.cmd start`（配布ビルド: `.\kotoha.cmd package`）
* **GNOME 上部バーの `mozc` を `Kotoha (ことは)`（`言`）へ切り替える手順**:
  ```bash
  sudo ./ibus/install_system.sh   # 初回のみ: /usr/share/ibus/component/kotoha.xml を登録
  ./kotoha topbar on              # GNOME 上部バーを Kotoha (言) へ切替（Mozcもバックアップ保持）
  # 戻すとき: ./kotoha topbar off
  ```

## 設計方針

- **言語選定**: Rust（`anthropics/rattle` は非本番向けの研究プレビューであり、`llama.cpp`/GGUF 推論・辞書・Fcitx5/IBus 統合エコシステムが存在しないため不採用。詳細は [docs/architecture.md](docs/architecture.md)）。
- **コアアーキテクチャ**:
  - `crates/core/src/romaji.rs`: ステートレスなローマ字→ひらがな変換
  - `crates/core/src/context.rs`: Wayland `surrounding_text`（4,000B上限・UTF-8バイトオフセット・選択範囲アンカー）安全処理＋IME側フォールバック履歴
  - `crates/core/src/dict.rs`: 128万語 Mozc OSS 辞書（高速バイナリキャッシュ `LIMEDIC2` / `LIMECONN`）＋独立ユーザー辞書レイヤー
  - `crates/core/src/align.rs`: 連濁・漢数字/英字略語対応の **音韻ラティスアライメント**（読み不整合・途中欠落ハルシネーションを `< 0.2ms` で検出）
  - `crates/core/src/learning.rs`: `nagamochi-v1` 着想の確定後訂正履歴メモリ＋単語訂正の文レベル転移
  - `crates/core/src/converter.rs`: Viterbi N-best + **ニューラル–Mozc 音韻対数線形フュージョン** + 右側文脈接続スコアリング + ユーザー辞書文融合
  - `crates/core/src/collocation.rs`: 助詞・目的語・数量表現と前後の文脈を使った同音異義語の順位調整
  - `crates/core/src/zenz.rs`: Zero-dep HTTP Keep-Alive クライアント + KVキャッシュ不確実性分岐 N-Best + 有界 LRU キャッシュ (`< 0.05ms`)
  - `crates/core/src/state.rs`: `Empty → Composing → EnglishWord → Conversion` 状態機械と文節編集・再変換・確定後訂正検出
- **評価ハーネス (`crates/eval`)**: `AJIMEE-Bench` 互換の JSON/TSV 形式で Acc@1 / Recall@5 / CER / レイテンシ（p50/p95）・誤り分析を比較計測。主指標は独自の [JIME-Bench](data/jime-bench/README.md)（`--jime`）。

## JIME-Bench（主指標）

AJIMEE-Bench が頭打ちになったため、726問・13カテゴリ（文脈ミニマルペア、文中挿入、数詞、熟語、話し言葉、長文など）に、ライブ変換と学習の評価を加えた [JIME-Bench v1](data/jime-bench/README.md) を主指標にしています。調整は dev 分割だけで行い、封印した test 分割で報告します。

| 指標（test 401問） | 改良前 | 改良後 |
| --- | ---: | ---: |
| JIME スコア（13カテゴリのマクロ平均） | 95.4% | 96.6% |
| Acc@1 | 96.0% | 96.8% |
| 文脈ミニマルペア（27組） | 23組 | 25組 |
| 学習: 無関係な入力の保持（全20シナリオ） | 87.5% | 100% |
| 遅延 p50 / p95 | 82 / 323 ms | 91 / 280 ms |

```bash
cargo run --release -p linuxime-eval -- --jime --split test --out run.jsonl
```

## 実測ベンチマーク（AJIMEE-Bench JWTD v2/v1 200問・CPUのみ）

環境: 4-core x86_64 CPU (Intel Kaby Lake-U)、GPUなし、ローカル `llama.cpp b13555` (`-t 2`)

| エンジン | Acc@1（全体） | 文脈あり | 文脈なし | Recall@5 | CER | レイテンシ (p50 / p95) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| Mozc OSS辞書 + 簡易品詞 (Legacy) | 1.5% (3/200) | 2.0% | 1.0% | 2.0% (4/200) | 71.98% | 13.85 ms / 151.09 ms |
| Mozc OSS辞書 + 実接続コスト行列 (2672×2672) | 54.5% (109/200) | 51.0% | 58.0% | 76.5% (153/200) | 5.41% | 10.29 ms / 99.41 ms |
| `zenz-v3.2-xsmall` Q5_K_M (21 MB, Live Draft用) | 69.5% (139/200) | 65.0% | 74.0% | — | 4.51% | 43.69 ms / 122.97 ms |
| Hybrid (Greedy `zenz-v3.2-small` + Output Guard + Alignment) | 85.5% (171/200) | 82.0% | 89.0% | 89.0% (178/200) | 1.77% | 114.08 ms / 475.94 ms |
| Hybrid (KVキャッシュ Neural N-Best のみ, `branches=2`) | 85.0% (170/200) | 82.0% | 88.0% | 92.5% (185/200) | 1.80% | 142.13 ms / 667.54 ms |
| **Kotoha 音韻ラティス融合 + KVキャッシュ N-Best (`branches=2`)** | **88.5% (177/200)** | **86.0%** | **91.0%** | **93.0% (186/200)** | **1.30%** | **157.55 ms / 718.02 ms** |
| **Kotoha 文脈判定 + 長文の末尾再利用 (`branches=2`)** | **91.0% (182/200)** | **88.0%** | **94.0%** | **93.0% (186/200)** | **1.11%** | **156.63 ms / 557.72 ms** |
| **Kotoha 位置多様性 N-Best + 非重複再結合 + 左右文脈境界 (`branches=3`, Win11 i5-10400 CPU)** | **93.5% (187/200)** | **92.0%** | **95.0%** | **95.0% (190/200)** | **0.92%** | **176.27 ms / 532.58 ms** |

> 備考: `zenz-v3.2-*.gguf` は `tokenizer.ggml.pre = "gpt2-small-japanese-char"` を持つため、上流 `llama.cpp` でロードできるよう [scripts/patch_zenz_gguf.py](scripts/patch_zenz_gguf.py) で `"default"` にパッチして使用しています。

### セッション管理と推論の待ち時間

デーモンはセッションごとに未確定文字列、変換候補、直前の確定内容、訂正中の状態、前後の文脈を保持します。非アクティブなセッションは最大64件で、最後に使った時刻が古いものから破棄します。フロントエンドから `reset` を受け取ると、そのセッションの編集中の内容と再変換用の履歴を消去します。保存済みの学習データは共有します。

通常の末尾入力と Space・Tab 変換では、推論中に他のセッションの入力を処理できます。モデルの応答を待つ時間はライブ変換で45ms、Space・Tab と `convert_preview` で1,500msです。時間切れやキューの満杯時は辞書変換を使います。その後の追加処理（ユーザー辞書の文中語、上位候補の厳密な再採点）は、Space・Tab と `convert_preview` で合わせて450ms、それ以外で150msまでです。時間切れのときは再採点を省いた順位を使います。

### 同音異義語と長文処理の比較

同一文内の熟語の表記をそろえる処理までを含む前版と、今回の変更後を同じ環境で各1回計測しました。長文は読みが40文字以上の46問です。評価プログラムはデーモンの待ち時間制限を適用しません。

| 指標 | 変更前 | 変更後 |
| --- | ---: | ---: |
| 第一候補正解数 | 178/200 | 182/200 |
| 上位5候補の正解数 | 186/200 | 186/200 |
| 文字誤り率（CER） | 1.22% | 1.11% |
| 全体 p50 / p95 | 168.88 / 827.45 ms | 156.63 / 557.72 ms |
| 長文の第一候補正解数 | 37/46 | 39/46 |
| 長文 p50 / p95 | 556.95 / 1108.27 ms | 371.45 / 790.39 ms |

「専攻／先行」「過熱／加熱」「書く／描く」「弱冠／若干」の4問で第一候補が改善しました。追加の [同音異義語16問](data/homophones.json) は15問正解から16問正解になりました。どちらの問題集も誤変換の分析と調整に使用しており、未知の文章に対する精度は別途検証が必要です。

```bash
cargo run --release -p linuxime-eval -- --error-analysis
cargo run --release -p linuxime-eval -- --error-analysis data/homophones.json
```

## クイックスタート（統合 CLI `./linuxime`）

```bash
# 初回環境構築（別マシン含む・冪等）
./scripts/setup.sh

# 統合CLIを ~/.local/bin/linuxime に登録（任意）
./linuxime install-cli

# Ubuntu GNOME / Wayland で起動（sudo・ibus restart不要）
./linuxime start              # Dual-model (xsmall ライブ変換 + small 確定変換) 起動 & IBus切替
./linuxime settings           # ネイティブ GTK4 + Libadwaita 設定・辞書・学習・診断GUI
./linuxime doctor             # 環境・キャッシュ・実変換レイテンシ一括診断
./linuxime status             # 稼働状態・辞書語数・学習件数・セッション確認
./linuxime reload             # config.toml / user_dict.tsv を無停止ホットリロード
./linuxime add ぜんざい Zenzai # ユーザー辞書へ即時追加
./linuxime convert --ctx かわを はしをわたる  # ワンショット変換テスト
./linuxime autostart on       # ログイン時自動起動＋GNOMEアプリ一覧登録（sudo不要）
./linuxime stop               # mozc-on へ復帰 + デーモン停止
```

* **GNOME `Super+Space` 入力ソース一覧へ正式統合したい場合（任意・要 `sudo`）**: `sudo ./ibus/install_system.sh`
* **KDE Plasma / Hyprland / Sway / Arch 向け（Fcitx5）**: [fcitx5/README.md](fcitx5/README.md) を参照してください。
* **テスト一括実行**: `make test`（Rust 45件 + Python 構文 + C++17 Fcitx5 クライアント）

```bash
# 開発用テスト・ベンチマーク
cargo test
cargo run -p linuxime-eval -- data/sample_dict.tsv data/sample_bench.tsv
./linuxime bench
cargo run --release -p linuxime-eval -- --interactive
```

### 主なキー操作（IBusモード）

| キー | 動作 |
| :--- | :--- |
| `Ctrl+Space` / `半角/全角` / `英数` / `かな` | 日本語 (`あ`) ↔ 直接入力 (`A`) 切替（ウィンドウ／アプリ単位で独立保持） |
| `Shift+英字`（例: `Rust`, `GitHub`, `API`） | モード切替なしで英単語を入力し、`Enter` で確定後すぐ日本語入力へ復帰 |
| `Ctrl+L` | ライブ変換 ON/OFF（既定ON、`zenz-v3.2-xsmall` で約15msのリアルタイム変換） |
| `Space` / `Down` / `Up` / `Tab` / `1`–`9` | `zenz-v3.2-small` + Mozc実接続候補の展開・選択 |
| 変換中に次の文字を打鍵 | 現在の候補を自動確定しつつ次文節の入力を即時開始 |
| `Left` / `Right` / `Home` / `End` / `Delete` | 未確定中のカーソル移動・途中挿入削除、変換中の文節フォーカス移動 |
| `Shift+Left` / `Shift+Right` | フォーカス中・文節の縮小 / 伸長と再変換 |
| `Ctrl+R` | 直前確定語または選択文字列の**再変換**（確定すると自動で訂正学習） |
| `きょう` / `あした` / `きのう` / `いま` + `Space` | 今日の日付・曜日・令和和暦・現在時刻を候補に自動展開 |
| `=12*(34+56)` + `Space` / `やじるし` / `かっこ` | インライン電卓（`1080` / `1,080`）・矢印・括弧・記号を即時展開 |
| `~/.config/linuxime/config.toml` | 句読点（`、。`/`，．`/`、．`）・全半角スペース・分岐数等を自由に設定（雛形: [config.example.toml](config.example.toml)） |
| `F6` / `F7` / `F8` / `F9` / `F10` | ひらがな / 全角カタカナ / 半角カタカナ / 全角英数 / 半角英数へ変換 |
| `Ctrl+H / D / A / E / M / G / N / P / F / B` | 未確定中のみ macOS/Emacs 風の削除・行頭末・確定・キャンセル・移動 |
