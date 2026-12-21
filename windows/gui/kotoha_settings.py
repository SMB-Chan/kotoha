#!/usr/bin/env python3
"""Native Windows Settings, User Dictionary, Learning History, and Diagnostics GUI for Kotoha."""

import ctypes
import json
import os
import sys
import tkinter as tk
from pathlib import Path
from tkinter import filedialog, messagebox, ttk

# Enable crisp HiDPI rendering on Windows 10/11.
try:
    ctypes.windll.shcore.SetProcessDpiAwareness(1)
except Exception:
    pass

REPO_DIR = Path(__file__).resolve().parent.parent.parent
APPDATA = Path(os.environ.get("APPDATA", str(Path.home())))
LOCALAPPDATA = Path(os.environ.get("LOCALAPPDATA", str(Path.home())))
CONFIG_DIR = APPDATA / "kotoha"
CONFIG_PATH = CONFIG_DIR / "config.toml"
USER_DICT_PATH = CONFIG_DIR / "user_dict.tsv"
MEMORY_PATH = LOCALAPPDATA / "kotoha" / "memory.tsv"
PIPE_PREFIX = "\\\\.\\pipe\\"
PIPE_NAME = os.environ.get("KOTOHA_PIPE", PIPE_PREFIX + "kotoha-ime")
if not PIPE_NAME.startswith(PIPE_PREFIX) and not PIPE_NAME.startswith("\\\\?\\pipe\\"):
    PIPE_NAME = PIPE_PREFIX + PIPE_NAME.lstrip("\\/")


def daemon_call(payload: dict):
    """Send one JSON line to `linuxime-daemon.exe` over Windows Named Pipe using Win32 API."""
    kernel32 = ctypes.windll.kernel32
    GENERIC_READ = 0x80000000
    GENERIC_WRITE = 0x40000000
    OPEN_EXISTING = 3
    INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
    ERROR_PIPE_BUSY = 231

    kernel32.CreateFileW.restype = ctypes.c_void_p
    kernel32.CreateFileW.argtypes = [
        ctypes.c_wchar_p,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.c_void_p,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.c_void_p,
    ]
    kernel32.WaitNamedPipeW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32]
    kernel32.WriteFile.argtypes = [
        ctypes.c_void_p,
        ctypes.c_char_p,
        ctypes.c_uint32,
        ctypes.POINTER(ctypes.c_uint32),
        ctypes.c_void_p,
    ]
    kernel32.ReadFile.argtypes = [
        ctypes.c_void_p,
        ctypes.c_char_p,
        ctypes.c_uint32,
        ctypes.POINTER(ctypes.c_uint32),
        ctypes.c_void_p,
    ]
    kernel32.CloseHandle.argtypes = [ctypes.c_void_p]

    handle = None
    for _ in range(2):
        h = kernel32.CreateFileW(
            PIPE_NAME, GENERIC_READ | GENERIC_WRITE, 0, None, OPEN_EXISTING, 0, None
        )
        if h and h != INVALID_HANDLE_VALUE:
            handle = h
            break
        if kernel32.GetLastError() == ERROR_PIPE_BUSY:
            kernel32.WaitNamedPipeW(PIPE_NAME, 300)
        else:
            return None

    if not handle:
        return None

    try:
        data = (json.dumps(payload, ensure_ascii=False) + "\n").encode("utf-8")
        written = ctypes.c_uint32(0)
        if not kernel32.WriteFile(handle, data, len(data), ctypes.byref(written), None):
            return None

        buf = bytearray()
        chunk = ctypes.create_string_buffer(4096)
        read_n = ctypes.c_uint32(0)
        while True:
            ok = kernel32.ReadFile(handle, chunk, 4096, ctypes.byref(read_n), None)
            if not ok or read_n.value == 0:
                break
            buf.extend(chunk.raw[: read_n.value])
            if b"\n" in buf:
                break
        line = buf.split(b"\n", 1)[0].decode("utf-8", errors="replace").strip()
        return json.loads(line) if line else None
    except Exception:
        return None
    finally:
        kernel32.CloseHandle(handle)


def load_config() -> dict:
    cfg = {
        "live_conversion": True,
        "shift_english_mode": True,
        "emoji_candidates": True,
        "punctuation": "jp",
        "space_width": "half",
        "threads": 2,
        "max_branches": 3,
        "branch_margin": 2.5,
        "candidate_theme": "auto",
        "candidate_font_size": 15,
        "candidate_page_size": 9,
        "show_candidate_footer": True,
        "show_mode_indicator": True,
    }
    if not CONFIG_PATH.exists():
        return cfg
    for raw in CONFIG_PATH.read_text(encoding="utf-8", errors="ignore").splitlines():
        line = raw.split("#", 1)[0].strip()
        if "=" not in line:
            continue
        k, v = [p.strip() for p in line.split("=", 1)]
        v = v.strip("\"'")
        if k in (
            "live_conversion",
            "shift_english_mode",
            "emoji_candidates",
            "show_candidate_footer",
            "show_mode_indicator",
        ):
            cfg[k] = v.lower() == "true"
        elif k in ("punctuation", "punctuation_style"):
            cfg["punctuation"] = v.lower()
        elif k == "space_width":
            cfg["space_width"] = v.lower()
        elif k in ("candidate_theme", "ui_theme"):
            cfg["candidate_theme"] = v.lower()
        elif k in ("threads", "max_branches", "candidate_font_size", "candidate_page_size"):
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
        "# Kotoha (Windows) user configuration\n"
        f"live_conversion = {str(cfg['live_conversion']).lower()}\n"
        f"shift_english_mode = {str(cfg['shift_english_mode']).lower()}\n"
        f"emoji_candidates = {str(cfg['emoji_candidates']).lower()}\n"
        f"punctuation = \"{cfg['punctuation']}\"      # jp (、。) | en (，．) | mixed (、．)\n"
        f"space_width = \"{cfg['space_width']}\"      # half ( ) | full (　)\n"
        f"threads = {int(cfg['threads'])}\n"
        f"max_branches = {int(cfg['max_branches'])}\n"
        f"branch_margin = {float(cfg['branch_margin']):.1f}\n"
        f"candidate_theme = \"{cfg.get('candidate_theme', 'auto')}\"  # auto | light | dark\n"
        f"candidate_font_size = {int(cfg.get('candidate_font_size', 15))}\n"
        f"candidate_page_size = {int(cfg.get('candidate_page_size', 9))}\n"
        f"show_candidate_footer = {str(cfg.get('show_candidate_footer', True)).lower()}\n"
        f"show_mode_indicator = {str(cfg.get('show_mode_indicator', True)).lower()}\n"
    )
    CONFIG_PATH.write_text(text, encoding="utf-8")


def load_user_dict() -> list[tuple[str, str]]:
    if not USER_DICT_PATH.exists():
        return []
    rows = []
    for raw in USER_DICT_PATH.read_text(encoding="utf-8", errors="ignore").splitlines():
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


def load_memory_offline() -> list[dict]:
    if not MEMORY_PATH.exists():
        return []
    items = []
    for line in MEMORY_PATH.read_text(encoding="utf-8", errors="ignore").splitlines():
        parts = line.split("\t")
        if len(parts) >= 5 and parts[0] == "C":
            items.append(
                {
                    "reading": parts[1],
                    "rejected": parts[2],
                    "accepted": parts[3],
                    "tick": parts[4],
                }
            )
    items.reverse()
    return items


class KotohaSettingsApp(tk.Tk):
    def __init__(self):
        super().__init__()
        self.title("Kotoha (ことは) Windows 設定")
        self.geometry("740x580")
        self.minsize(640, 500)

        style = ttk.Style(self)
        if "vista" in style.theme_names():
            style.theme_use("vista")
        style.configure(".", font=("Yu Gothic UI", 10))
        style.configure("Header.TLabel", font=("Yu Gothic UI", 11, "bold"))
        style.configure("Muted.TLabel", foreground="#555555", font=("Yu Gothic UI", 9))

        self.cfg = load_config()
        self.status_var = tk.StringVar(value=f"設定ファイル: {CONFIG_PATH}")

        notebook = ttk.Notebook(self)
        notebook.pack(fill=tk.BOTH, expand=True, padx=10, pady=(10, 4))

        self._build_general_tab(notebook)
        self._build_dict_tab(notebook)
        self._build_learning_tab(notebook)
        self._build_diag_tab(notebook)

        bar = ttk.Frame(self)
        bar.pack(fill=tk.X, padx=12, pady=(0, 8))
        ttk.Label(bar, textvariable=self.status_var, style="Muted.TLabel").pack(side=tk.LEFT)

    def _set_status(self, msg: str):
        self.status_var.set(msg)

    # --- Tab 1: General ---
    def _build_general_tab(self, notebook: ttk.Notebook):
        frame = ttk.Frame(notebook, padding=14)
        notebook.add(frame, text="一般")

        ttk.Label(frame, text="入力体験", style="Header.TLabel").pack(anchor="w")
        ttk.Label(
            frame,
            text="変更は保存時に実行中の Kotoha デーモンへ無停止で反映されます。",
            style="Muted.TLabel",
        ).pack(anchor="w", pady=(0, 10))

        self.var_live = tk.BooleanVar(value=self.cfg["live_conversion"])
        self.var_shift_en = tk.BooleanVar(value=self.cfg["shift_english_mode"])
        self.var_emoji = tk.BooleanVar(value=self.cfg["emoji_candidates"])

        ttk.Checkbutton(
            frame,
            text="ライブ変換 (Ctrl+L) — 打鍵中に zenz-v3.2-xsmall でリアルタイム変換",
            variable=self.var_live,
        ).pack(anchor="w", pady=3)
        ttk.Checkbutton(
            frame,
            text="Shift+英字インライン入力 — モード切替なしで Rust / GitHub / API 等を入力",
            variable=self.var_shift_en,
        ).pack(anchor="w", pady=3)
        ttk.Checkbutton(
            frame,
            text="絵文字候補を提案 — 漢字候補の後に絵文字 (かんりょう → ✅ 等) を表示",
            variable=self.var_emoji,
        ).pack(anchor="w", pady=3)

        grid = ttk.Frame(frame)
        grid.pack(fill=tk.X, pady=(14, 8))

        ttk.Label(grid, text="句読点スタイル:").grid(row=0, column=0, sticky="w", pady=5)
        self.punct_map = [
            ("日本語標準 (、。)", "jp"),
            ("技術・論文 (，．)", "en"),
            ("混在 (、．)", "mixed"),
        ]
        cur_punct = next(
            (label for label, code in self.punct_map if code == self.cfg["punctuation"]),
            self.punct_map[0][0],
        )
        self.var_punct = tk.StringVar(value=cur_punct)
        ttk.Combobox(
            grid,
            textvariable=self.var_punct,
            values=[x[0] for x in self.punct_map],
            state="readonly",
            width=26,
        ).grid(row=0, column=1, sticky="w", padx=10, pady=5)

        ttk.Label(grid, text="空入力時のスペース幅:").grid(row=1, column=0, sticky="w", pady=5)
        self.space_map = [("半角スペース ( )", "half"), ("全角スペース (　)", "full")]
        cur_space = next(
            (label for label, code in self.space_map if code == self.cfg["space_width"]),
            self.space_map[0][0],
        )
        self.var_space = tk.StringVar(value=cur_space)
        ttk.Combobox(
            grid,
            textvariable=self.var_space,
            values=[x[0] for x in self.space_map],
            state="readonly",
            width=26,
        ).grid(row=1, column=1, sticky="w", padx=10, pady=5)

        ttk.Separator(frame).pack(fill=tk.X, pady=12)
        ttk.Label(frame, text="ニューラル推論チューニング (Zenz v3.2)", style="Header.TLabel").pack(
            anchor="w", pady=(0, 8)
        )

        ngrid = ttk.Frame(frame)
        ngrid.pack(fill=tk.X)

        self.var_threads = tk.IntVar(value=self.cfg["threads"])
        self.var_branches = tk.IntVar(value=self.cfg["max_branches"])
        self.var_margin = tk.DoubleVar(value=self.cfg["branch_margin"])

        ttk.Label(ngrid, text="CPU スレッド数 (次回デーモン起動時に反映):").grid(
            row=0, column=0, sticky="w", pady=4
        )
        ttk.Spinbox(ngrid, from_=1, to=16, textvariable=self.var_threads, width=8).grid(
            row=0, column=1, sticky="w", padx=10
        )

        ttk.Label(ngrid, text="KV キャッシュ不確実性分岐数 (0-4):").grid(
            row=1, column=0, sticky="w", pady=4
        )
        ttk.Spinbox(ngrid, from_=0, to=4, textvariable=self.var_branches, width=8).grid(
            row=1, column=1, sticky="w", padx=10
        )

        ttk.Label(ngrid, text="分岐マージン (logprob, 0.0-6.0):").grid(
            row=2, column=0, sticky="w", pady=4
        )
        ttk.Spinbox(
            ngrid, from_=0.0, to=6.0, increment=0.2, textvariable=self.var_margin, width=8
        ).grid(row=2, column=1, sticky="w", padx=10)

        btns = ttk.Frame(frame)
        btns.pack(anchor="e", pady=(18, 0))
        ttk.Button(btns, text="設定を保存して反映", command=self._save_general).pack(side=tk.RIGHT)

    def _save_general(self):
        punct = next(
            (code for label, code in self.punct_map if label == self.var_punct.get()), "jp"
        )
        space = next(
            (code for label, code in self.space_map if label == self.var_space.get()), "half"
        )
        self.cfg.update(
            {
                "live_conversion": bool(self.var_live.get()),
                "shift_english_mode": bool(self.var_shift_en.get()),
                "emoji_candidates": bool(self.var_emoji.get()),
                "punctuation": punct,
                "space_width": space,
                "threads": int(self.var_threads.get()),
                "max_branches": int(self.var_branches.get()),
                "branch_margin": float(self.var_margin.get()),
            }
        )
        save_config(self.cfg)
        resp = daemon_call({"op": "reload"})
        if resp and resp.get("ok"):
            self._set_status("設定を保存し、デーモンへ即時反映しました。")
        else:
            self._set_status("設定を保存しました（デーモン未起動のため次回起動時に反映）。")

    # --- Tab 2: User Dictionary ---
    def _build_dict_tab(self, notebook: ttk.Notebook):
        frame = ttk.Frame(notebook, padding=14)
        notebook.add(frame, text="ユーザー辞書")

        add_bar = ttk.Frame(frame)
        add_bar.pack(fill=tk.X, pady=(0, 8))
        ttk.Label(add_bar, text="よみ:").pack(side=tk.LEFT)
        self.ent_reading = ttk.Entry(add_bar, width=18)
        self.ent_reading.pack(side=tk.LEFT, padx=(4, 10))
        ttk.Label(add_bar, text="表記:").pack(side=tk.LEFT)
        self.ent_surface = ttk.Entry(add_bar, width=22)
        self.ent_surface.pack(side=tk.LEFT, padx=(4, 10))
        ttk.Button(add_bar, text="追加", command=self._add_user_word).pack(side=tk.LEFT)

        self.dict_tree = ttk.Treeview(
            frame, columns=("reading", "surface"), show="headings", height=14
        )
        self.dict_tree.heading("reading", text="よみ (ひらがな)")
        self.dict_tree.heading("surface", text="変換後の表記")
        self.dict_tree.column("reading", width=240)
        self.dict_tree.column("surface", width=360)
        self.dict_tree.pack(fill=tk.BOTH, expand=True)

        actions = ttk.Frame(frame)
        actions.pack(fill=tk.X, pady=(8, 0))
        ttk.Button(actions, text="選択を削除", command=self._delete_user_word).pack(side=tk.LEFT)
        ttk.Button(actions, text="TSVインポート (Mozc/Google IME)...", command=self._import_tsv).pack(
            side=tk.LEFT, padx=8
        )
        ttk.Button(actions, text="再読込", command=self._refresh_user_dict).pack(side=tk.RIGHT)

        self._refresh_user_dict()

    def _refresh_user_dict(self):
        for item in self.dict_tree.get_children():
            self.dict_tree.delete(item)
        for r, s in load_user_dict():
            self.dict_tree.insert("", tk.END, values=(r, s))

    def _add_user_word(self):
        r = self.ent_reading.get().strip()
        s = self.ent_surface.get().strip()
        if not r or not s:
            return
        resp = daemon_call({"op": "add_word", "reading": r, "surface": s})
        if not (resp and resp.get("ok")):
            rows = load_user_dict()
            rows.append((r, s))
            save_user_dict(rows)
        self.ent_reading.delete(0, tk.END)
        self.ent_surface.delete(0, tk.END)
        self._refresh_user_dict()
        self._set_status(f"ユーザー辞書へ追加しました: {r} → {s}")

    def _delete_user_word(self):
        sel = self.dict_tree.selection()
        if not sel:
            return
        targets = {tuple(self.dict_tree.item(i, "values")) for i in sel}
        rows = [pair for pair in load_user_dict() if pair not in targets]
        save_user_dict(rows)
        daemon_call({"op": "reload"})
        self._refresh_user_dict()
        self._set_status(f"{len(targets)} 件を削除しました。")

    def _import_tsv(self):
        path = filedialog.askopenfilename(
            title="Mozc / Google 日本語入力 TSV 辞書を選択",
            filetypes=[("TSV / Text files", "*.tsv *.txt"), ("All files", "*.*")],
        )
        if not path:
            return
        rows = load_user_dict()
        existing = set(rows)
        added = 0
        for raw in Path(path).read_text(encoding="utf-8", errors="ignore").splitlines():
            line = raw.strip()
            if not line or line.startswith("#") or line.startswith("!"):
                continue
            parts = line.split("\t")
            if len(parts) >= 2 and parts[0].strip() and parts[1].strip():
                pair = (parts[0].strip(), parts[1].strip())
                if pair not in existing:
                    existing.add(pair)
                    rows.append(pair)
                    added += 1
        save_user_dict(rows)
        daemon_call({"op": "reload"})
        self._refresh_user_dict()
        self._set_status(f"{added} 件をインポートしました（合計 {len(rows)} 件）。")

    # --- Tab 3: Learning History ---
    def _build_learning_tab(self, notebook: ttk.Notebook):
        frame = ttk.Frame(notebook, padding=14)
        notebook.add(frame, text="学習・訂正履歴")

        ttk.Label(
            frame,
            text="確定後の訂正や再変換から学習した履歴（nagamochi-v1 着想）を管理します。",
            style="Muted.TLabel",
        ).pack(anchor="w", pady=(0, 8))

        self.mem_tree = ttk.Treeview(
            frame, columns=("reading", "rejected", "accepted"), show="headings", height=14
        )
        self.mem_tree.heading("reading", text="よみ")
        self.mem_tree.heading("rejected", text="誤変換")
        self.mem_tree.heading("accepted", text="訂正後 (優先)")
        self.mem_tree.column("reading", width=200)
        self.mem_tree.column("rejected", width=200)
        self.mem_tree.column("accepted", width=220)
        self.mem_tree.pack(fill=tk.BOTH, expand=True)

        actions = ttk.Frame(frame)
        actions.pack(fill=tk.X, pady=(8, 0))
        ttk.Button(actions, text="選択した訂正を削除", command=self._delete_correction).pack(
            side=tk.LEFT
        )
        ttk.Button(actions, text="学習履歴を全消去", command=self._clear_memory).pack(
            side=tk.LEFT, padx=8
        )
        ttk.Button(actions, text="更新", command=self._refresh_memory).pack(side=tk.RIGHT)

        self._refresh_memory()

    def _refresh_memory(self):
        for item in self.mem_tree.get_children():
            self.mem_tree.delete(item)
        resp = daemon_call({"op": "list_memory"})
        items = resp.get("corrections", []) if (resp and resp.get("ok")) else load_memory_offline()
        for ev in items:
            self.mem_tree.insert(
                "",
                tk.END,
                values=(ev.get("reading", ""), ev.get("rejected", ""), ev.get("accepted", "")),
            )

    def _delete_correction(self):
        sel = self.mem_tree.selection()
        if not sel:
            return
        for item in sel:
            reading, _rej, accepted = self.mem_tree.item(item, "values")
            daemon_call({"op": "delete_correction", "reading": reading, "accepted": accepted})
        self._refresh_memory()
        self._set_status("選択した訂正履歴を削除しました。")

    def _clear_memory(self):
        if not messagebox.askyesno("確認", "学習・訂正履歴をすべて消去しますか？"):
            return
        daemon_call({"op": "clear_memory"})
        if MEMORY_PATH.exists():
            try:
                MEMORY_PATH.unlink()
            except OSError:
                pass
        self._refresh_memory()
        self._set_status("学習履歴を全消去しました。")

    # --- Tab 4: Diagnostics & Live Test ---
    def _build_diag_tab(self, notebook: ttk.Notebook):
        frame = ttk.Frame(notebook, padding=14)
        notebook.add(frame, text="診断・変換テスト")

        self.diag_label = ttk.Label(frame, text="状態確認中...", justify=tk.LEFT)
        self.diag_label.pack(anchor="w", pady=(0, 8))

        ttk.Button(frame, text="デーモン状態を更新", command=self._refresh_diag).pack(
            anchor="w", pady=(0, 14)
        )

        ttk.Separator(frame).pack(fill=tk.X, pady=6)
        ttk.Label(frame, text="ライブ変換テスト (Mozc + Zenz v3.2)", style="Header.TLabel").pack(
            anchor="w", pady=(4, 8)
        )

        tgrid = ttk.Frame(frame)
        tgrid.pack(fill=tk.X)
        ttk.Label(tgrid, text="左文脈 (任意):").grid(row=0, column=0, sticky="w", pady=4)
        self.ent_ctx = ttk.Entry(tgrid, width=44)
        self.ent_ctx.insert(0, "かわを")
        self.ent_ctx.grid(row=0, column=1, sticky="w", padx=8)

        ttk.Label(tgrid, text="読み (ひらがな):").grid(row=1, column=0, sticky="w", pady=4)
        self.ent_test = ttk.Entry(tgrid, width=44)
        self.ent_test.insert(0, "はしをわたる")
        self.ent_test.grid(row=1, column=1, sticky="w", padx=8)

        ttk.Button(tgrid, text="変換テスト実行", command=self._run_convert_test).grid(
            row=1, column=2, padx=6
        )

        self.test_out = tk.Text(frame, height=9, font=("Yu Gothic UI", 10), state=tk.DISABLED)
        self.test_out.pack(fill=tk.BOTH, expand=True, pady=(10, 0))

        self._refresh_diag()

    def _refresh_diag(self):
        st = daemon_call({"op": "status"})
        if st and st.get("ok"):
            txt = (
                f"デーモン接続: 正常 ({PIPE_NAME})\n"
                f"辞書語数: {st.get('entries', 0):,} 語 | 学習語数: {st.get('learned_readings', 0)} | 訂正履歴: {st.get('corrections', 0)}\n"
                f"Dual-Model カスケード (xsmall + small): {'有効' if st.get('cascade') else '単体モデル'} | "
                f"ライブ変換: {'ON' if st.get('live') else 'OFF'} | セッション数: {st.get('sessions', 1)}"
            )
        else:
            txt = (
                f"デーモン接続: 停止中 ({PIPE_NAME})\n"
                "起動コマンド: .\\kotoha.cmd start"
            )
        self.diag_label.config(text=txt)

    def _run_convert_test(self):
        ctx = self.ent_ctx.get().strip()
        reading = self.ent_test.get().strip()
        if not reading:
            return
        resp = daemon_call({"op": "convert_preview", "context": ctx, "reading": reading})
        self.test_out.config(state=tk.NORMAL)
        self.test_out.delete("1.0", tk.END)
        if resp and resp.get("ok"):
            cands = resp.get("candidates", [])
            ms = resp.get("ms", 0.0)
            self.test_out.insert(tk.END, f"レイテンシ: {ms:.1f} ms\n")
            for i, c in enumerate(cands, 1):
                self.test_out.insert(tk.END, f"  {i}. {c}\n")
        else:
            self.test_out.insert(tk.END, "エラー: Kotoha デーモンに接続できません。先に .\\kotoha.cmd start を実行してください。\n")
        self.test_out.config(state=tk.DISABLED)


if __name__ == "__main__":
    app = KotohaSettingsApp()
    app.mainloop()
