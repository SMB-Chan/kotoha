# linuxime アーキテクチャ設計メモ

## 1. 言語選定：`rattle` vs `Rust`

検討した `https://github.com/anthropics/rattle` は、依存型と Cubical 証明支援系 `AnTT` により低レイヤコード（カーネル・ドライバ・x86-64 バイナリ）の数学的検証を可能にする**研究プレビュー**である。

- **本番・変換精度重視のIME全体には不適**:
  - Anthropic 自身が「unmaintained research preview / 非本番向け」と明記している。
  - `llama.cpp` / GGUF / ONNX 等のニューラル推論エコシステム、Unicode/NLP辞書基盤、Fcitx5/IBus の C ABI バインディングが存在しない。
  - 最優先課題である**かな漢字変換精度**の改善ではなく、言語処理系と証明の維持に工数が奪われる。
- **採用言語: Rust**（所有権・メモリ安全性は Rattle と同系統でありながら、最新ニューラル推論・辞書・Linux IM統合のエコシステムが揃っている）。
- **将来の `rattle` 活用余地**: 必要であれば、`surrounding_text` の UTF-8 バイト境界スライスや状態機械不変条件など、純粋で極小なコア仕様のみを独立検証する実験対象にできる。

## 2. 変換精度を軸にしたコア構成（Zero-dependency Core）

```
ローマ字入力
  ↓  romaji.rs     (ステートレス変換・促音/撥音/小書き文字対応)
ひらがな読み + 文脈バッファ (context.rs: Wayland 4000B制限 + 未実装アプリ補完)
  ↓  dict.rs       (Prefixインデックス辞書 / Mozc TSV・Sudachi CSVロード対応)
  ↓  converter.rs  (ラティス構築 + Viterbi N-best ドラフト生成)
ドラフト候補群 (Zenzai型 投機的デコーディングの入力)
  ↓  NeuralReranker trait  (差替可能: 現在は軽量ベースライン、将来は zenz-v3 / nagamochi-v1 GGUF)
  ↓  learning.rs   (nagamochi-v1着想: 確定頻度 + 確定後訂正履歴の即時反映)
最終候補 / ライブ変換結果
```

## 3. 既存課題への設計上の対策

1. **Wayland `surrounding_text` の4,000バイト制限・欠落問題 (`context.rs`)**
   - UTF-8文字境界を絶対に壊さない安全なスライス処理。
   - アプリが `surrounding_text` を送らない場合でも、IME自身で保持する確定履歴リングバッファを文脈として利用する。
2. **確定後の訂正を逃さない学習 (`learning.rs`)**
   - `変換確定 → 直後にBackspaceで削除 → 別候補で再確定` という行動を検出し、`reading → rejected / accepted` ペアを即時学習。
   - 次回のリランキング・プロンプト注入（RAG的コンテキスト）に利用する。
3. **評価駆動の精度改善 (`crates/eval`)**
   - `AJIMEE-Bench` と互換性の高い TSV (`context \t reading \t expected`) 形式で Acc@1 / CER / レイテンシ (p50/p95) を常時計測。

## 4. 実装済みモジュール & 次のステップ

- **実装・実測済み**:
  1. **実辞書 + 実接続コスト行列 (`dict.rs` / `converter.rs`)**: Mozc OSS辞書（744,004読み / 1,261,881語）を `0.97s`、`connection_single_column.txt`（2672×2672 = 713万エントリ / 約14.3MB RAM）を `0.12s` でロードし、Viterbi単体で Acc@1 `54.5%` / Recall@5 `73.0%` を達成。
  2. **ローカルニューラル推論 (`zenz.rs`)**: `llama.cpp b13555` + `zenz-v3.2-small` Q5_K_M（74MB、パッチ済み）+ `sanitize_neural_output` 出力ガードにより **Acc@1 `84.5%` / CER `2.01%`**。
  3. **ハイブリッド統合**: 実Mozc N-best + `zenz-v3.2-small` + Output Guard で **Recall@5 `88.5%`（177/200）** を達成し、`/fix` 訂正学習は `2.2 ms` で1位即時反映。
  4. **二段カスケード (`CascadeZenz`)**: 打鍵プレビュー用の軽量モデル（`xsmall`, 21MB, p50 ≈ 35–44ms）と確定用の高精度モデル（`small`, 74MB, Acc@1 = 84.5%）を分離。
- **次のステップ**:
  1. **Ubuntu 26.04（Wayland / GNOME）統合**: `libibus-1.0-dev` または `fcitx5` アドオン経由の薄いフロントエンドを `linuxime-core`（C ABI）に接続。
  2. **学習ストア永続化**: `LearningMemory` の訂正履歴をローカルTSV/SQLiteへ保存し、再起動後も維持。
  3. **文脈・RAG強化**: 訂正履歴を `zenz-v3.2` の左文脈や `nagamochi-v1` 系モデルへ安全に注入し、複合語・固有名詞の誤変換をさらに削減。
