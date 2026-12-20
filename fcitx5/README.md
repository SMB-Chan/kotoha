# fcitx5-linuxime (KDE Plasma / Hyprland / Sway / Arch / NixOS)

薄い C++17 Fcitx5 アドオンです。変換・辞書・ニューラル推論・セッション分離はすべて稼働中の `linuxime-daemon`（`$XDG_RUNTIME_DIR/linuxime.sock`）に委譲するため、IBus 版と完全に同じ変換精度（AJIMEE-Bench Acc@1 85.0% / Recall@5 92.5%）と機能を利用できます。

## ビルド＆インストール（Fcitx5 開発ヘッダがある環境）

```bash
# 例 (Ubuntu/Debian): sudo apt install cmake fcitx5 libfcitx5core-dev
# 例 (Arch Linux):    sudo pacman -S cmake fcitx5
cmake -S fcitx5 -B fcitx5/build -DCMAKE_INSTALL_PREFIX=/usr
cmake --build fcitx5/build
sudo cmake --install fcitx5/build
```

`linuxime-daemon` を起動した状態で Fcitx5 設定から **linuxime (Neural)** を追加してください。
