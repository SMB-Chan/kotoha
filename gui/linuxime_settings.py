#!/usr/bin/env python3
"""Native GTK4 + Libadwaita Settings, User Dictionary, Learning History, and Diagnostics GUI for linuxime."""

import json
import os
import socket
import subprocess
import sys
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GLib, Gtk


REPO_DIR = Path(__file__).resolve().parent.parent
CONFIG_DIR = Path.home() / ".config" / "linuxime"
CONFIG_PATH = CONFIG_DIR / "config.toml"
USER_DICT_PATH = CONFIG_DIR / "user_dict.tsv"
MEMORY_PATH = Path.home() / ".local" / "share" / "linuxime" / "memory.tsv"
SOCK_PATH = os.environ.get(
    "LINUXIME_SOCKET",
    os.path.join(os.environ.get("XDG_RUNTIME_DIR", "/tmp"), "linuxime.sock"),
)


def daemon_call(payload: dict, timeout: float = 3.0):
    try:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(timeout)
        s.connect(SOCK_PATH)
        s.sendall((json.dumps(payload, ensure_ascii=False) + "\n").encode("utf-8"))
        rf = s.makefile("r", encoding="utf-8")
        line = rf.readline()
        s.close()
        return json.loads(line) if line else None
    except Exception:
        return None


def load_config() -> dict:
    cfg = {
        "live_conversion": True,
        "shift_english_mode": True,
        "emoji_candidates": True,
        "punctuation": "jp",
        "space_width": "half",
        "threads": 2,
        "max_branches": 2,
        "branch_margin": 2.2,
    }
    if not CONFIG_PATH.exists():
        return cfg
    for raw in CONFIG_PATH.read_text(encoding="utf-8").splitlines():
        line = raw.split("#", 1)[0].strip()
        if "=" not in line:
            continue
        k, v = [p.strip() for p in line.split("=", 1)]
        v = v.strip("\"'")
        if k in ("live_conversion", "shift_english_mode", "emoji_candidates"):
            cfg[k] = v.lower() == "true"
        elif k in ("punctuation", "punctuation_style"):
            cfg["punctuation"] = v.lower()
        elif k == "space_width":
            cfg["space_width"] = v.lower()
        elif k in ("threads", "max_branches"):
            try:
                cfg[k] = int(v)
            except ValueError:
                pass
        elif k == "branch_margin":
            try:
                cfg[k] = float(v)
            except ValueError:
                pass
    return cfg


def save_config(cfg: dict) -> None:
    CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    text = (
        "# linuxime user configuration\n"
        f"live_conversion = {str(cfg['live_conversion']).lower()}\n"
        f"shift_english_mode = {str(cfg['shift_english_mode']).lower()}\n"
        f"emoji_candidates = {str(cfg['emoji_candidates']).lower()}\n"
        f"punctuation = \"{cfg['punctuation']}\"      # jp (、。) | en (，．) | mixed (、．)\n"
        f"space_width = \"{cfg['space_width']}\"      # half ( ) | full (　)\n"
        f"threads = {int(cfg['threads'])}\n"
        f"max_branches = {int(cfg['max_branches'])}\n"
        f"branch_margin = {float(cfg['branch_margin']):.1f}\n"
    )
    CONFIG_PATH.write_text(text, encoding="utf-8")


def load_user_dict() -> list[tuple[str, str]]:
    if not USER_DICT_PATH.exists():
        return []
    rows = []
    for raw in USER_DICT_PATH.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) >= 2:
            rows.append((parts[0], parts[1]))
    return rows


def save_user_dict(rows: list[tuple[str, str]]) -> None:
    CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    lines = ["# reading\tsurface\tpos\tcost"]
    for r, s in rows:
        lines.append(f"{r}\t{s}\tnoun\t1500")
    USER_DICT_PATH.write_text("\n".join(lines) + "\n", encoding="utf-8")


def load_memory_corrections_offline() -> list[dict]:
    if not MEMORY_PATH.exists():
        return []
    items = []
    for line in MEMORY_PATH.read_text(encoding="utf-8").splitlines():
        parts = line.split("\t")
        if len(parts) >= 5 and parts[0] == "C":
            items.append({
                "reading": parts[1],
                "rejected": parts[2],
                "accepted": parts[3],
                "tick": parts[4],
            })
    items.reverse()
    return items


class LinuxImeSettingsWindow(Adw.PreferencesWindow):
    def __init__(self, app):
        super().__init__(application=app, title="Kotoha (ことは) 設定")
        self.set_default_size(680, 560)
        self.set_search_enabled(True)
        self.cfg = load_config()
        self._loading = True

        self._build_general_page()
        self._build_dict_page()
        self._build_learning_page()
        self._build_diagnostics_page()
        self._loading = False

    def _toast(self, msg: str):
        self.add_toast(Adw.Toast.new(msg))

    # --- Page 1: General ---
    def _build_general_page(self):
        page = Adw.PreferencesPage(title="一般", icon_name="preferences-system-symbolic")

        grp_input = Adw.PreferencesGroup(
            title="入力体験",
            description="変更は即座に ~/.config/linuxime/config.toml へ保存され、無停止で反映されます。",
        )

        self.sw_live = Adw.SwitchRow(
            title="ライブ変換 (Ctrl+L)",
            subtitle="打鍵中に軽量モデル (zenz-v3.2-xsmall) でリアルタイム変換します",
        )
        self.sw_live.set_active(self.cfg["live_conversion"])
        self.sw_live.connect("notify::active", self._on_config_changed)
        grp_input.add(self.sw_live)

        self.sw_shift_en = Adw.SwitchRow(
            title="Shift+英字インライン入力",
            subtitle="ひらがなモードのまま Rust / GitHub / API 等をモード切替なしで入力します",
        )
        self.sw_shift_en.set_active(self.cfg["shift_english_mode"])
        self.sw_shift_en.connect("notify::active", self._on_config_changed)
        grp_input.add(self.sw_shift_en)

        self.sw_emoji = Adw.SwitchRow(
            title="絵文字候補を提案",
            subtitle="漢字候補の後ろに関連絵文字（かんりょう → ✅、ばぐ → 🐛 等）を表示します",
        )
        self.sw_emoji.set_active(self.cfg["emoji_candidates"])
        self.sw_emoji.connect("notify::active", self._on_config_changed)
        grp_input.add(self.sw_emoji)

        punct_model = Gtk.StringList.new(["日本語標準 (、。)", "技術・論文 (，．)", "混在 (、．)"])
        self.cb_punct = Adw.ComboRow(title="句読点スタイル", model=punct_model)
        punct_idx = {"jp": 0, "en": 1, "mixed": 2}.get(self.cfg["punctuation"], 0)
        self.cb_punct.set_selected(punct_idx)
        self.cb_punct.connect("notify::selected", self._on_config_changed)
        grp_input.add(self.cb_punct)

        space_model = Gtk.StringList.new(["半角スペース ( )", "全角スペース (　)"])
        self.cb_space = Adw.ComboRow(title="空入力時のスペース幅", model=space_model)
        self.cb_space.set_selected(1 if self.cfg["space_width"] == "full" else 0)
        self.cb_space.connect("notify::selected", self._on_config_changed)
        grp_input.add(self.cb_space)

        page.add(grp_input)

        grp_engine = Adw.PreferencesGroup(
            title="ニューラル変換エンジン",
            description="スレッド数・分岐数の変更は次回デーモン起動時に反映されます。",
        )
        self.sp_threads = Adw.SpinRow.new_with_range(1, 8, 1)
        self.sp_threads.set_title("推論スレッド数")
        self.sp_threads.set_subtitle("物理コア数と同じ値（この環境では 2）が最速です")
        self.sp_threads.set_value(self.cfg["threads"])
        self.sp_threads.connect("notify::value", self._on_config_changed)
        grp_engine.add(self.sp_threads)

        self.sp_branches = Adw.SpinRow.new_with_range(0, 4, 1)
        self.sp_branches.set_title("KVキャッシュ N-best 分岐数")
        self.sp_branches.set_subtitle("0 = 貪欲法 (最速) / 2 = 推奨 (AJIMEE Recall@5 92.5%)")
        self.sp_branches.set_value(self.cfg["max_branches"])
        self.sp_branches.connect("notify::value", self._on_config_changed)
        grp_engine.add(self.sp_branches)

        page.add(grp_engine)
        self.add(page)

    def _on_config_changed(self, *_args):
        if self._loading:
            return
        punct_map = {0: "jp", 1: "en", 2: "mixed"}
        self.cfg["live_conversion"] = self.sw_live.get_active()
        self.cfg["shift_english_mode"] = self.sw_shift_en.get_active()
        self.cfg["emoji_candidates"] = self.sw_emoji.get_active()
        self.cfg["punctuation"] = punct_map.get(self.cb_punct.get_selected(), "jp")
        self.cfg["space_width"] = "full" if self.cb_space.get_selected() == 1 else "half"
        self.cfg["threads"] = int(self.sp_threads.get_value())
        self.cfg["max_branches"] = int(self.sp_branches.get_value())
        save_config(self.cfg)
        resp = daemon_call({"op": "reload"})
        if resp and resp.get("ok"):
            self._toast("設定を保存し、デーモンへ即時反映しました")
        else:
            self._toast("設定を保存しました（デーモン未起動）")

    # --- Page 2: User Dictionary ---
    def _build_dict_page(self):
        page = Adw.PreferencesPage(title="ユーザー辞書", icon_name="accessories-dictionary-symbolic")

        grp_add = Adw.PreferencesGroup(
            title="単語を追加",
            description="固有名詞・専門用語を登録すると Mozc + ニューラル変換で即座に優先されます。",
        )
        self.en_reading = Adw.EntryRow(title="よみ（ひらがな）")
        self.en_surface = Adw.EntryRow(title="表記（漢字・英字など）")
        grp_add.add(self.en_reading)
        grp_add.add(self.en_surface)

        btn_box = Gtk.Box(spacing=8, margin_top=8)
        btn_add = Gtk.Button(label="辞書に追加")
        btn_add.add_css_class("suggested-action")
        btn_add.connect("clicked", self._on_add_word)
        btn_import = Gtk.Button(label="Mozc / Google日本語入力 TSV インポート...")
        btn_import.connect("clicked", self._on_import_dict)
        btn_box.append(btn_add)
        btn_box.append(btn_import)
        grp_add.add(btn_box)
        page.add(grp_add)

        self.dict_group = Adw.PreferencesGroup(title="登録済みの単語")
        self._dict_rows = []
        page.add(self.dict_group)
        self._refresh_dict_rows()

        self.add(page)

    def _refresh_dict_rows(self):
        for w in self._dict_rows:
            self.dict_group.remove(w)
        self._dict_rows.clear()
        words = load_user_dict()
        if not words:
            empty = Adw.ActionRow(title="登録された単語はまだありません")
            self.dict_group.add(empty)
            self._dict_rows.append(empty)
            return
        for reading, surface in words:
            row = Adw.ActionRow(title=surface, subtitle=reading)
            btn_del = Gtk.Button(icon_name="user-trash-symbolic", valign=Gtk.Align.CENTER)
            btn_del.add_css_class("flat")
            btn_del.set_tooltip_text("削除")
            btn_del.connect("clicked", self._on_delete_word, reading, surface)
            row.add_suffix(btn_del)
            self.dict_group.add(row)
            self._dict_rows.append(row)

    def _on_add_word(self, _btn):
        reading = self.en_reading.get_text().strip()
        surface = self.en_surface.get_text().strip()
        if not reading or not surface:
            self._toast("「よみ」と「表記」の両方を入力してください")
            return
        resp = daemon_call({"op": "add_word", "reading": reading, "surface": surface})
        if not (resp and resp.get("ok")):
            rows = load_user_dict()
            rows.append((reading, surface))
            save_user_dict(rows)
        self.en_reading.set_text("")
        self.en_surface.set_text("")
        self._refresh_dict_rows()
        self._toast(f"「{reading} → {surface}」を追加しました")

    def _on_delete_word(self, _btn, reading: str, surface: str):
        rows = [(r, s) for (r, s) in load_user_dict() if not (r == reading and s == surface)]
        save_user_dict(rows)
        daemon_call({"op": "delete_correction", "reading": reading, "accepted": surface})
        self._refresh_dict_rows()
        self._toast(f"「{surface}」を削除しました")

    def _on_import_dict(self, _btn):
        dialog = Gtk.FileDialog(title="Mozc / Google日本語入力 辞書TSVを選択")
        dialog.open(self, None, self._on_import_dict_chosen)

    def _on_import_dict_chosen(self, dialog, result):
        try:
            gfile = dialog.open_finish(result)
            src = Path(gfile.get_path())
        except Exception:
            return
        existing = set(load_user_dict())
        merged = load_user_dict()
        added = 0
        for raw in src.read_text(encoding="utf-8", errors="ignore").splitlines():
            line = raw.strip()
            if not line or line.startswith("#") or line.startswith("!"):
                continue
            parts = line.split("\t")
            if len(parts) >= 2 and parts[0].strip() and parts[1].strip():
                pair = (parts[0].strip(), parts[1].strip())
                if pair not in existing:
                    existing.add(pair)
                    merged.append(pair)
                    added += 1
        save_user_dict(merged)
        daemon_call({"op": "reload"})
        self._refresh_dict_rows()
        self._toast(f"{added} 語をインポートし、デーモンへ反映しました")

    # --- Page 3: Learning History ---
    def _build_learning_page(self):
        page = Adw.PreferencesPage(title="学習履歴", icon_name="document-open-recent-symbolic")

        grp_actions = Adw.PreferencesGroup(
            title="訂正学習（nagamochi 方式）",
            description="確定後の訂正や Ctrl+R 再変換で学習したルールは長文変換にも自動転移されます。",
        )
        btn_box = Gtk.Box(spacing=8, margin_top=4)
        btn_refresh = Gtk.Button(label="再読み込み")
        btn_refresh.connect("clicked", lambda *_: self._refresh_learning_rows())
        btn_clear = Gtk.Button(label="学習履歴をすべてリセット")
        btn_clear.add_css_class("destructive-action")
        btn_clear.connect("clicked", self._on_clear_memory)
        btn_box.append(btn_refresh)
        btn_box.append(btn_clear)
        grp_actions.add(btn_box)
        page.add(grp_actions)

        self.learn_group = Adw.PreferencesGroup(title="最近の訂正ルール")
        self._learn_rows = []
        page.add(self.learn_group)
        self._refresh_learning_rows()

        self.add(page)

    def _refresh_learning_rows(self):
        for w in self._learn_rows:
            self.learn_group.remove(w)
        self._learn_rows.clear()
        resp = daemon_call({"op": "list_memory"})
        items = resp.get("corrections", []) if (resp and resp.get("ok")) else load_memory_corrections_offline()
        if not items:
            empty = Adw.ActionRow(title="訂正履歴はまだありません")
            self.learn_group.add(empty)
            self._learn_rows.append(empty)
            return
        for item in items:
            reading = item.get("reading", "")
            rejected = item.get("rejected", "")
            accepted = item.get("accepted", "")
            subtitle = f"{reading}  ({rejected} → {accepted})" if rejected else f"{reading} (優先登録)"
            row = Adw.ActionRow(title=accepted, subtitle=subtitle)
            btn_del = Gtk.Button(icon_name="user-trash-symbolic", valign=Gtk.Align.CENTER)
            btn_del.add_css_class("flat")
            btn_del.connect("clicked", self._on_delete_correction, reading, accepted)
            row.add_suffix(btn_del)
            self.learn_group.add(row)
            self._learn_rows.append(row)

    def _on_delete_correction(self, _btn, reading: str, accepted: str):
        daemon_call({"op": "delete_correction", "reading": reading, "accepted": accepted})
        self._refresh_learning_rows()
        self._toast(f"訂正ルール「{reading} → {accepted}」を削除しました")

    def _on_clear_memory(self, _btn):
        daemon_call({"op": "clear_memory"})
        if MEMORY_PATH.exists():
            MEMORY_PATH.unlink(missing_ok=True)
        self._refresh_learning_rows()
        self._toast("学習履歴をすべてリセットしました")

    # --- Page 4: Diagnostics & Live Test ---
    def _build_diagnostics_page(self):
        page = Adw.PreferencesPage(title="状態・診断", icon_name="utilities-system-monitor-symbolic")

        grp_stat = Adw.PreferencesGroup(title="デーモン稼働状況")
        self.row_status = Adw.ActionRow(title="状態", subtitle="確認中...")
        self.row_dict = Adw.ActionRow(title="辞書 / 学習", subtitle="-")
        grp_stat.add(self.row_status)
        grp_stat.add(self.row_dict)

        btn_row = Gtk.Box(spacing=8, margin_top=8)
        btn_check = Gtk.Button(label="状態を更新")
        btn_check.connect("clicked", lambda *_: self._refresh_status())
        btn_restart = Gtk.Button(label="デーモン起動 / 再起動")
        btn_restart.add_css_class("suggested-action")
        btn_restart.connect("clicked", self._on_restart_daemon)
        btn_row.append(btn_check)
        btn_row.append(btn_restart)
        grp_stat.add(btn_row)
        page.add(grp_stat)

        grp_test = Adw.PreferencesGroup(
            title="リアルタイム変換テスト",
            description="左文脈とひらがな読みを入力して、ハイブリッド変換の結果と速度を確認できます。",
        )
        self.en_ctx = Adw.EntryRow(title="左文脈（例: かわを / しょくじで）")
        self.en_ctx.set_text("かわを")
        self.en_test_read = Adw.EntryRow(title="読み（例: はしをわたる）")
        self.en_test_read.set_text("はしをわたる")
        grp_test.add(self.en_ctx)
        grp_test.add(self.en_test_read)

        btn_test = Gtk.Button(label="変換テスト実行")
        btn_test.set_margin_top(8)
        btn_test.connect("clicked", self._on_run_preview)
        grp_test.add(btn_test)

        self.row_test_out = Adw.ActionRow(title="変換結果", subtitle="ボタンを押してテスト")
        grp_test.add(self.row_test_out)
        page.add(grp_test)

        self._refresh_status()
        self.add(page)

    def _refresh_status(self):
        st = daemon_call({"op": "status"})
        if st and st.get("ok"):
            mode = "直接入力 (A)" if st.get("direct") else "ひらがな (あ)"
            live = "ON" if st.get("live") else "OFF"
            casc = "二段カスケード (xsmall + small)" if st.get("cascade") else "単一モデル"
            self.row_status.set_subtitle(f"稼働中 | {mode} | ライブ変換: {live} | {casc}")
            self.row_dict.set_subtitle(
                f"辞書 {st.get('entries', 0):,} 語 | 学習済み {st.get('learned_readings', 0)} 読み | 訂正 {st.get('corrections', 0)} 件 | セッション {st.get('sessions', 1)}"
            )
        else:
            self.row_status.set_subtitle("停止中（./ibus/run.sh または下のボタンで起動）")
            self.row_dict.set_subtitle("-")

    def _on_restart_daemon(self, _btn):
        run_sh = REPO_DIR / "ibus" / "run.sh"
        if not run_sh.exists():
            self._toast("ibus/run.sh が見つかりません")
            return
        self._toast("デーモンを起動/再起動しています...")
        subprocess.Popen(
            [str(run_sh), "--restart"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        GLib.timeout_add(3000, lambda: (self._refresh_status(), False)[1])

    def _on_run_preview(self, _btn):
        ctx = self.en_ctx.get_text().strip()
        reading = self.en_test_read.get_text().strip()
        if not reading:
            return
        resp = daemon_call({"op": "convert_preview", "context": ctx, "reading": reading}, timeout=5.0)
        if resp and resp.get("ok"):
            cands = resp.get("candidates", [])
            ms = resp.get("ms", 0.0)
            self.row_test_out.set_title(cands[0] if cands else "(候補なし)")
            alts = " / ".join(cands[1:6]) if len(cands) > 1 else "-"
            self.row_test_out.set_subtitle(f"{ms:.1f} ms | 他候補: {alts}")
        else:
            self.row_test_out.set_title("デーモン未接続")
            self.row_test_out.set_subtitle("./ibus/run.sh で起動してからお試しください")


class LinuxImeSettingsApp(Adw.Application):
    def __init__(self):
        super().__init__(application_id="dev.linuxime.Settings")

    def do_activate(self):
        win = self.props.active_window
        if not win:
            win = LinuxImeSettingsWindow(self)
        win.present()


def main():
    app = LinuxImeSettingsApp()
    sys.exit(app.run(sys.argv))


if __name__ == "__main__":
    main()
