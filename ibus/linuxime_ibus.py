#!/usr/bin/env python3
"""Thin IBus Engine bridge for Ubuntu GNOME / Wayland forwarding to `linuxime-daemon`."""

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

import gi

gi.require_version("IBus", "1.0")
from gi.repository import GLib, IBus

REPO_DIR = Path(__file__).resolve().parent.parent


SOCKET_PATH = os.environ.get(
    "LINUXIME_SOCKET",
    os.path.join(os.environ.get("XDG_RUNTIME_DIR", "/tmp"), "linuxime.sock"),
)

SPECIAL_KEY_MAP = {
    IBus.KEY_space: "Space",
    IBus.KEY_Return: "Enter",
    IBus.KEY_KP_Enter: "Enter",
    IBus.KEY_BackSpace: "Backspace",
    IBus.KEY_Delete: "Delete",
    IBus.KEY_Home: "Home",
    IBus.KEY_End: "End",
    IBus.KEY_Escape: "Escape",
    IBus.KEY_Tab: "Tab",
    IBus.KEY_Up: "Up",
    IBus.KEY_Down: "Down",
    IBus.KEY_Page_Up: "PageUp",
    IBus.KEY_Page_Down: "PageDown",
    IBus.KEY_Left: "Left",
    IBus.KEY_Right: "Right",
    IBus.KEY_F6: "F6",
    IBus.KEY_F7: "F7",
    IBus.KEY_F8: "F8",
    IBus.KEY_F9: "F9",
    IBus.KEY_F10: "F10",
    # Japanese / MacBook mode keys
    IBus.KEY_Zenkaku_Hankaku: "ToggleMode",
    IBus.KEY_Kanji: "ToggleMode",
    IBus.KEY_Eisu_toggle: "SetDirect",
    IBus.KEY_Muhenkan: "SetDirect",
    IBus.KEY_Henkan: "SetHiragana",
    IBus.KEY_Henkan_Mode: "SetHiragana",
    IBus.KEY_Hiragana_Katakana: "SetHiragana",
}


class DaemonClient:
    def __init__(self, path: str):
        self.path = path
        self.sock = None
        self.rfile = None
        self._daemon_spawned = False

    def _maybe_autostart_daemon(self):
        if self._daemon_spawned:
            return
        daemon_bin = REPO_DIR / "target" / "release" / "linuxime-daemon"
        if not daemon_bin.exists():
            return
        self._daemon_spawned = True
        log_path = os.path.join(os.environ.get("XDG_RUNTIME_DIR", "/tmp"), "linuxime-daemon.log")
        try:
            with open(log_path, "ab") as logf:
                subprocess.Popen(
                    [str(daemon_bin), "--socket", self.path],
                    cwd=str(REPO_DIR),
                    stdin=subprocess.DEVNULL,
                    stdout=logf,
                    stderr=logf,
                    start_new_session=True,
                )
        except Exception:
            pass

    def _ensure_connected(self):
        if self.sock is not None:
            return
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(5.0)
        try:
            s.connect(self.path)
        except Exception:
            s.close()
            if not self._daemon_spawned:
                self._maybe_autostart_daemon()
                # Give a newly spawned daemon a brief moment to bind its socket.
                for _ in range(10):
                    time.sleep(0.08)
                    s2 = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                    s2.settimeout(5.0)
                    try:
                        s2.connect(self.path)
                        self.sock = s2
                        self.rfile = s2.makefile("r", encoding="utf-8")
                        return
                    except Exception:
                        s2.close()
            raise
        self.sock = s
        self.rfile = s.makefile("r", encoding="utf-8")

    def request(self, payload: dict):
        # Reconnect on failure, but never replay a key after a response timeout.
        for _attempt in range(2):
            try:
                self._ensure_connected()
                data = (json.dumps(payload, ensure_ascii=False) + "\n").encode("utf-8")
                self.sock.sendall(data)
                line = self.rfile.readline()
                if not line:
                    raise ConnectionError("EOF from linuxime-daemon")
                return json.loads(line)
            except TimeoutError:
                self.close()
                return None
            except Exception:
                self.close()
        return None

    def close(self):
        try:
            if self.rfile:
                self.rfile.close()
        except Exception:
            pass
        try:
            if self.sock:
                self.sock.close()
        except Exception:
            pass
        self.sock = None
        self.rfile = None


class LinuxImeEngine(IBus.Engine):
    __gtype_name__ = "LinuxImeEngine"
    _session_seq = 0

    def __init__(self):
        super().__init__()
        LinuxImeEngine._session_seq += 1
        self.session_id = f"ibus-{os.getpid()}-{LinuxImeEngine._session_seq}"
        self.client = DaemonClient(SOCKET_PATH)
        self.lookup_table = IBus.LookupTable.new(9, 0, True, True)
        self.lookup_table.set_orientation(IBus.Orientation.VERTICAL)
        self.direct_mode = False
        self.live_mode = True
        self.has_preedit = False
        self.mode_prop = IBus.Property.new(
            "InputMode",
            IBus.PropType.NORMAL,
            IBus.Text.new_from_string("Kotoha (あ)"),
            "",
            IBus.Text.new_from_string("Kotoha 入力モード (言 / A)"),
            True,
            True,
            IBus.PropState.UNCHECKED,
            None,
        )
        self.mode_prop.set_symbol(IBus.Text.new_from_string("言"))
        self.live_prop = IBus.Property.new(
            "LiveConversion",
            IBus.PropType.TOGGLE,
            IBus.Text.new_from_string("ライブ変換 (Ctrl+L)"),
            "",
            IBus.Text.new_from_string("Toggle Live Conversion"),
            True,
            True,
            IBus.PropState.CHECKED,
            None,
        )
        self.settings_prop = IBus.Property.new(
            "OpenSettings",
            IBus.PropType.NORMAL,
            IBus.Text.new_from_string("Kotoha 設定・辞書を開く..."),
            "preferences-system",
            IBus.Text.new_from_string("Open Kotoha GTK4 Settings"),
            True,
            True,
            IBus.PropState.UNCHECKED,
            None,
        )
        self.prop_list = IBus.PropList()
        self.prop_list.append(self.mode_prop)
        self.prop_list.append(self.live_prop)
        self.prop_list.append(self.settings_prop)

    def _req(self, payload: dict):
        payload["session"] = self.session_id
        return self.client.request(payload)

    def _update_mode_indicator(self, direct: bool):
        if direct == self.direct_mode:
            return
        self.direct_mode = direct
        symbol = "A" if direct else "言"
        label = "Kotoha (直接入力 A)" if direct else "Kotoha (ひらがな あ)"
        self.mode_prop.set_label(IBus.Text.new_from_string(label))
        self.mode_prop.set_symbol(IBus.Text.new_from_string(symbol))
        self.update_property(self.mode_prop)

    def _update_live_indicator(self, live: bool):
        if live == self.live_mode:
            return
        self.live_mode = live
        self.live_prop.set_state(
            IBus.PropState.CHECKED if live else IBus.PropState.UNCHECKED
        )
        self.update_property(self.live_prop)

    def _apply_response(self, resp: dict) -> bool:
        if not resp or not resp.get("ok"):
            return False

        if "direct" in resp:
            self._update_mode_indicator(bool(resp["direct"]))
        if "live" in resp:
            self._update_live_indicator(bool(resp["live"]))

        del_chars = int(resp.get("delete_chars", 0))
        if del_chars > 0:
            del_offset = int(resp.get("delete_offset", -del_chars))
            self.delete_surrounding_text(del_offset, del_chars)

        commit = resp.get("commit")
        if commit:
            self.commit_text(IBus.Text.new_from_string(commit))

        preedit = resp.get("preedit") or ""
        self.has_preedit = bool(preedit)
        if preedit:
            t = IBus.Text.new_from_string(preedit)
            f_start = int(resp.get("focus_start", 0))
            f_end = int(resp.get("focus_end", 0))
            cursor = int(resp.get("cursor", len(preedit)))
            cursor = max(0, min(cursor, len(preedit)))
            if f_end > f_start and f_end <= len(preedit):
                if f_start > 0:
                    t.append_attribute(IBus.AttrType.UNDERLINE, IBus.AttrUnderline.SINGLE, 0, f_start)
                t.append_attribute(IBus.AttrType.UNDERLINE, IBus.AttrUnderline.DOUBLE, f_start, f_end)
                if f_end < len(preedit):
                    t.append_attribute(IBus.AttrType.UNDERLINE, IBus.AttrUnderline.SINGLE, f_end, len(preedit))
            else:
                t.append_attribute(IBus.AttrType.UNDERLINE, IBus.AttrUnderline.SINGLE, 0, len(preedit))
            self.update_preedit_text(t, cursor, True)
        else:
            self.hide_preedit_text()

        cands = resp.get("candidates") or []
        if cands:
            self.lookup_table.clear()
            for c in cands:
                self.lookup_table.append_candidate(IBus.Text.new_from_string(c))
            self.lookup_table.set_cursor_pos(int(resp.get("selected", 0)))
            self.update_lookup_table(self.lookup_table, True)
        else:
            self.hide_lookup_table()

        return bool(resp.get("consumed", False))

    def do_enable(self):
        self.register_properties(self.prop_list)
        # Prompt Wayland/GTK/Qt apps to start emitting surrounding_text events.
        try:
            self.get_surrounding_text()
        except Exception:
            pass

    def do_focus_in(self):
        self.register_properties(self.prop_list)
        resp = self._req({"op": "status"})
        if resp and resp.get("ok"):
            self._update_mode_indicator(bool(resp.get("direct", False)))
            self._update_live_indicator(bool(resp.get("live", True)))
        try:
            self.get_surrounding_text()
        except Exception:
            pass

    def do_property_activate(self, prop_name, state):
        if prop_name == "InputMode":
            resp = self._req({"op": "special", "key": "ToggleMode"})
            self._apply_response(resp)
        elif prop_name == "LiveConversion":
            resp = self._req({"op": "special", "key": "ToggleLive"})
            self._apply_response(resp)
        elif prop_name == "OpenSettings":
            gui_script = REPO_DIR / "gui" / "linuxime_settings.py"
            if gui_script.exists():
                subprocess.Popen(
                    ["python3", str(gui_script)],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )

    def do_set_surrounding_text(self, text, cursor_pos, anchor_pos):
        s = text.get_text() if text else ""
        # IBus passes character offsets; convert safely to UTF-8 byte offsets.
        cursor_byte = len(s[:cursor_pos].encode("utf-8"))
        anchor_byte = len(s[:anchor_pos].encode("utf-8"))
        self._req({
            "op": "surrounding",
            "text": s,
            "cursor_byte": cursor_byte,
            "anchor_byte": anchor_byte,
        })

    def do_process_key_event(self, keyval, keycode, state):
        # Ignore key releases.
        if state & IBus.ModifierType.RELEASE_MASK:
            return False

        # Ctrl+Space toggles Hiragana/Direct; Ctrl+L toggles Live Conversion; Ctrl+R reconverts.
        # While preedit is active, also support macOS/Emacs muscle-memory shortcuts.
        if state & IBus.ModifierType.CONTROL_MASK:
            if keyval == IBus.KEY_space:
                resp = self._req({"op": "special", "key": "ToggleMode"})
                return self._apply_response(resp)
            if keyval in (IBus.KEY_l, IBus.KEY_L):
                resp = self._req({"op": "special", "key": "ToggleLive"})
                return self._apply_response(resp)
            if keyval in (IBus.KEY_r, IBus.KEY_R) and not self.has_preedit:
                resp = self._req({"op": "special", "key": "Reconvert"})
                return self._apply_response(resp)
            if self.has_preedit:
                emacs_map = {
                    IBus.KEY_h: "Backspace",
                    IBus.KEY_d: "Delete",
                    IBus.KEY_a: "Home",
                    IBus.KEY_e: "End",
                    IBus.KEY_m: "Enter",
                    IBus.KEY_g: "Escape",
                    IBus.KEY_n: "Down",
                    IBus.KEY_p: "Up",
                    IBus.KEY_f: "Right",
                    IBus.KEY_b: "Left",
                }
                if keyval in emacs_map:
                    resp = self._req({"op": "special", "key": emacs_map[keyval]})
                    return self._apply_response(resp)
            return False

        # Ignore shortcuts with Alt / Super.
        if state & (IBus.ModifierType.MOD1_MASK | IBus.ModifierType.SUPER_MASK):
            return False

        # Shift+Left / Shift+Right resizes the focused clause during conversion.
        if (state & IBus.ModifierType.SHIFT_MASK) and keyval == IBus.KEY_Left:
            resp = self._req({"op": "special", "key": "ShiftLeft"})
            return self._apply_response(resp)
        if (state & IBus.ModifierType.SHIFT_MASK) and keyval == IBus.KEY_Right:
            resp = self._req({"op": "special", "key": "ShiftRight"})
            return self._apply_response(resp)

        if keyval in SPECIAL_KEY_MAP:
            resp = self._req({"op": "special", "key": SPECIAL_KEY_MAP[keyval]})
            return self._apply_response(resp)

        ch = IBus.keyval_to_unicode(keyval)
        if ch and ch != "\x00" and ch.isprintable():
            resp = self._req({"op": "key", "char": ch})
            return self._apply_response(resp)

        return False

    def do_candidate_clicked(self, index, button, state):
        resp = self._req({"op": "select", "index": int(index)})
        self._apply_response(resp)

    def do_focus_out(self):
        self._req({"op": "reset"})
        self.hide_preedit_text()
        self.hide_lookup_table()

    def do_reset(self):
        self._req({"op": "reset"})
        self.hide_preedit_text()
        self.hide_lookup_table()


def main():
    if "--settings" in sys.argv:
        settings_py = REPO_DIR / "gui" / "linuxime_settings.py"
        if settings_py.exists():
            os.execv(sys.executable, [sys.executable, str(settings_py)])
        sys.exit(1)

    IBus.init()
    bus = IBus.Bus()
    if not bus.is_connected():
        print("Failed to connect to IBus bus", file=sys.stderr)
        sys.exit(1)

    factory = IBus.Factory.new(bus.get_connection())
    factory.add_engine("kotoha", LinuxImeEngine)
    factory.add_engine("linuxime", LinuxImeEngine)

    if "--ibus" in sys.argv:
        # Warm up linuxime-daemon in the background if it is not already listening.
        probe = DaemonClient(SOCKET_PATH)
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.settimeout(0.3)
            s.connect(SOCKET_PATH)
            s.close()
        except Exception:
            probe._maybe_autostart_daemon()
        bus.request_name("org.freedesktop.IBus.Kotoha", 0)
    else:
        component = IBus.Component.new(
            "org.freedesktop.IBus.Kotoha",
            "Kotoha (ことは) Neural Japanese IME",
            "0.1.0",
            "MIT OR Apache-2.0",
            "Kotoha",
            "",
            "",
            "kotoha",
        )
        engine_desc = IBus.EngineDesc.new(
            "kotoha",
            "Kotoha (ことは)",
            "文脈理解ニューラル日本語IME（Rust + Mozc + Zenz v3.2）",
            "ja",
            "MIT OR Apache-2.0",
            "Kotoha",
            "",
            "default",
        )
        component.add_engine(engine_desc)
        if not bus.register_component(component):
            print("Failed to register kotoha component with IBus", file=sys.stderr)
            sys.exit(1)
        print("[kotoha-ibus] Registered live engine 'kotoha' on IBus bus.", flush=True)

    loop = GLib.MainLoop()
    bus.connect("disconnected", lambda _bus: loop.quit())
    try:
        loop.run()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
