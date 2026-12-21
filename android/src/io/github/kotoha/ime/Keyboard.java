package io.github.kotoha.ime;

import android.graphics.drawable.GradientDrawable;
import android.inputmethodservice.InputMethodService;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.*;
import android.view.inputmethod.*;
import android.widget.*;
import java.io.*;
import java.util.Locale;
import java.util.concurrent.*;

public final class Keyboard extends InputMethodService {
    private enum Mode { KANA, ROMAJI, ASCII, SYMBOL, EMOJI }
    private Mode mode = Mode.KANA;
    private LinearLayout root, choices;
    private HorizontalScrollView strip;
    // Full candidate list shown in place of the keys.
    private LinearLayout body, panelList;
    private ScrollView panel;
    private TextView more;
    private boolean expanded;
    private TextView guide, spaceKey, enterKey;
    private final java.util.ArrayDeque<String> undo = new java.util.ArrayDeque<>();
    private void remember() {
        if (mode != Mode.KANA) return;
        if (undo.size() >= 32) undo.removeFirst();
        undo.addLast(raw);
    }

    // ガラケー打ち: tapping the same key again within TOGGLE_MS steps its cycle.
    private int toggleMs = 1000;
    private float heightScale = 1;
    private boolean toggleInput = true;

    private void loadPrefs() {
        android.content.SharedPreferences prefs = getSharedPreferences("settings",0);
        toggleInput = prefs.getBoolean("toggle", true);
        toggleMs = prefs.getInt("toggleMs", 1000);
        heightScale = prefs.getInt("height", 100) / 100f;
    }

    private int rowHeight(boolean kana) {
        boolean landscape = getResources().getConfiguration().orientation == 2;
        int base = landscape ? (kana ? 42 : 38) : (kana ? 64 : 58);
        return dp(Math.round(base * heightScale));
    }
    private String toggleRow, toggleRaw;
    private long toggleTime;
    private TextView toggleKey;
    private final Runnable expire = this::endToggle;

    private boolean toggling(String row) {
        return toggleInput && toggleRaw != null && toggleRaw.equals(raw) && selected < 0
            && (row == null || row.equals(toggleRow))
            && android.os.SystemClock.uptimeMillis() - toggleTime < toggleMs;
    }

    private void endToggle() {
        ui.removeCallbacks(expire);
        toggleRaw = null;
        if (toggleKey != null) ((GradientDrawable)toggleKey.getBackground()).setColor(0xfffafcf8);
        toggleKey = null;
    }

    private void startToggle(String row, TextView view) {
        if (!toggleInput) return;
        toggleRow = row;
        toggleRaw = raw;
        toggleTime = android.os.SystemClock.uptimeMillis();
        toggleKey = view;
        ((GradientDrawable)view.getBackground()).setColor(0xffcdeee0);
        ui.postDelayed(expire, toggleMs);
    }

    private void tap(String row, TextView view) {
        if (toggling(row)) {
            raw = Kana.toggle(raw, row, 1);
            update();
        } else append(row.substring(0, 1));
        startToggle(row, view);
    }

    // ↶ steps the cycle backwards while toggling, otherwise undoes an edit.
    private void back() {
        if (!toggling(null)) { undoEdit(); return; }
        TextView view = toggleKey;
        raw = Kana.toggle(raw, toggleRow, -1);
        update();
        startToggle(toggleRow, view);
    }

    // → ends the toggle so the same key can start a new character.
    private void forward() {
        if (toggling(null)) endToggle();
        else move(KeyEvent.KEYCODE_DPAD_RIGHT);
    }

    private void undoEdit() {
        if (selected >= 0) { update(); return; }
        if (undo.isEmpty()) return;
        raw = undo.removeLast();
        update();
    }

    private void move(int code) {
        finish();
        clear();
        lastCommit = "";
        sendDownUpKeyEvents(code);
    }

    private void side(LinearLayout row, String label, String desc, Runnable action) {
        TextView button = repeat(key(row,label,1,true,action), action);
        button.setContentDescription(desc);
        button.setTextSize(21);
    }

    private void leftKeys(LinearLayout row, int index) {
        switch (index) {
            case 0:
                TextView back = key(row,"↶",1,true,this::back);
                back.setContentDescription("戻す（ガラケー打ちでは逆順）");
                back.setTextSize(21);
                break;
            case 1: side(row,"←","左へ移動",() -> move(KeyEvent.KEYCODE_DPAD_LEFT)); break;
            case 2:
                key(row,"?123",.55f,true,() -> change(Mode.SYMBOL)).setTextSize(12);
                key(row,"☺",.45f,true,() -> change(Mode.EMOJI)).setContentDescription("絵文字");
                break;
            case 3: key(row,"ABC",1,true,() -> change(Mode.ASCII)); break;
        }
    }

    private void rightKeys(LinearLayout row, int index) {
        switch (index) {
            case 0: side(row,"⌫","削除",this::delete); break;
            case 1: side(row,"→","右へ移動（ガラケー打ちでは次の文字へ）",this::forward); break;
            case 2:
                spaceKey = key(row,"空白",1,true,() -> {
                    if (raw.isEmpty()) commit("　"); else convert();
                });
                spaceKey.setOnLongClickListener(v -> {finish(); commit("　"); return true;});
                break;
            case 3:
                enterKey = key(row,"↵",1,true,this::enter);
                ((GradientDrawable)enterKey.getBackground()).setColor(0xffa4ebcd);
                enterKey.setTextColor(0xff123e35);
                break;
        }
    }

    private volatile boolean browsing;
    private volatile boolean smallReady;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final ScheduledExecutorService worker = Executors.newSingleThreadScheduledExecutor();
    private Future<?> pending;
    private final ExecutorService inference = Executors.newSingleThreadExecutor();
    private volatile int generation;
    private int selected = -1;
    private boolean privateField;
    private volatile boolean neuralReady;
    private boolean direct, shift, waiting;
    private volatile boolean ready, failed;
    private String raw = "", displayed = "";
    private String[] candidates = {};
    // For completions (予測), the full reading of candidates[i]; null for conversions.
    private String[] completion = {};
    // First line is the clause reading; the rest are its candidates.
    private String[] clause = {};

    @Override public void onCreate() {
        super.onCreate();
        worker.execute(() -> {
            try {
                File dir = new File(getNoBackupFilesDir(), "dict-" +
                    getPackageManager().getPackageInfo(getPackageName(), 0).lastUpdateTime);
                if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException();
                unpack(dir, "dict.bin");
                unpack(dir, "conn.bin");
                unpack(dir, "predict.bin");
                // Keep only this package version's unpacked dictionary.
                File[] oldDirs = getNoBackupFilesDir().listFiles();
                if (oldDirs != null) for (File old : oldDirs) {
                    if (!old.equals(dir) && old.getName().matches("dict-[0-9]+")) {
                        new File(old, "dict.bin").delete();
                        new File(old, "conn.bin").delete();
                        new File(old, "predict.bin").delete();
                        new File(old, "zenz.gguf").delete();
                        new File(old, "small.gguf").delete();
                        old.delete();
                    }
                }
                ready = "ok".equals(Native.request(Native.LOAD, dir.getPath()));
                if (ready) inference.execute(() -> {
                    String cpu = new File(getApplicationInfo().nativeLibraryDir,
                            "libggml-cpu-android_armv8.0_1.so").getPath();
                    neuralReady = loadModel(dir, cpu, false);
                    ui.post(this::showChoices);
                    smallReady = loadModel(dir, cpu, true);
                    ui.post(this::showChoices);
                });
            } catch (Exception e) {
                ready = false;
            }
            failed = !ready;
            ui.post(this::showChoices);
        });
    }

    private boolean loadModel(File dir, String cpu, boolean accurate) {
        try {
            File model = unpack(dir, accurate ? "small.gguf" : "zenz.gguf");
            return Neural.load(model.getPath(), cpu, accurate);
        } catch (IOException unavailable) {
            return false;
        }
    }

    private File unpack(File dir, String name) throws IOException {
        File dst = new File(dir, name);
        if (dst.isFile()) return dst;
        File tmp = new File(dir, name + ".tmp");
        try (InputStream in = getAssets().open(name);
             OutputStream out = new FileOutputStream(tmp)) {
            byte[] buf = new byte[65536];
            int n;
            while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
        }
        if (!tmp.renameTo(dst)) throw new IOException();
        return dst;
    }

    private boolean personalized() {
        return !privateField && !direct && getSharedPreferences("settings",0).getBoolean("learn", false);
    }

    @Override public boolean onEvaluateFullscreenMode() { return false; }

    @Override public void onStartInput(EditorInfo info, boolean restarting) {
        super.onStartInput(info, restarting);
        clear();
        int type = info.inputType & InputType.TYPE_MASK_CLASS;
        int variation = info.inputType & InputType.TYPE_MASK_VARIATION;
        direct = type != InputType.TYPE_CLASS_TEXT
            || variation == InputType.TYPE_TEXT_VARIATION_PASSWORD
            || variation == InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
            || variation == InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD;
        privateField = (info.imeOptions & EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING) != 0
            || (info.inputType & InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS) != 0;
        boolean numeric = type == InputType.TYPE_CLASS_PHONE || type == InputType.TYPE_CLASS_NUMBER
            || type == InputType.TYPE_CLASS_DATETIME;
        mode = numeric ? Mode.SYMBOL : direct ? Mode.ASCII : Mode.KANA;
        shift = false;
        loadPrefs();
        lastCommit = "";
        if (root != null) rebuild();
    }

    @Override public void onFinishInput() { clear(); super.onFinishInput(); }
    @Override public void onDestroy() { clear(); worker.shutdownNow(); inference.shutdownNow(); super.onDestroy(); }

    @Override public void onUpdateSelection(int oldStart, int oldEnd, int start, int end, int from, int to) {
        super.onUpdateSelection(oldStart, oldEnd, start, end, from, to);
        if (!raw.isEmpty() && (start != to || end != to) && (start != oldStart || end != oldEnd)) {
            clear();
            InputConnection ic = getCurrentInputConnection();
            if (ic != null) ic.finishComposingText();
        }
    }

    private void cancel() {
        generation++;
        if (neuralReady || smallReady) Neural.cancel();
        browsing = false;
        if (pending != null) pending.cancel(false);
        waiting = false;
        candidates = new String[0];
        completion = new String[0];
        clause = new String[0];
        selected = -1;
    }

    private void clear() {
        endToggle();
        cancel();
        undo.clear();
        raw = displayed = "";
        showChoices();
    }

    private void commit(String value) { commit(value, false); }

    // The last Japanese word committed in this field, for word-pair learning.
    private String lastCommit = "";

    // Offer what may come next after a commit: learned word pairs, and with
    // grammar also particles, auxiliaries and punctuation that fit.
    private void suggestNext(String reading, String surface, boolean grammar) {
        if (direct || !ready || reading == null || reading.isEmpty()) return;
        int token = generation;
        String query = reading + "\n" + surface + "\n" + (personalized() ? "p" : "") + (grammar ? "g" : "");
        worker.execute(() -> {
            if (token != generation) return;
            String next = Native.request(Native.NEXT, query);
            if (next == null || next.isEmpty()) return;
            ui.post(() -> {
                if (token != generation || !raw.isEmpty()) return;
                candidates = next.split("\n");
                completion = new String[candidates.length];
                showChoices();
            });
        });
    }

    private void commit(String value, boolean tapped) {
        InputConnection ic = getCurrentInputConnection();
        // Japanese input continues the chain; anything else breaks it.
        boolean japanese = !raw.isEmpty() || (tapped && candidates.length > 0);
        boolean followUp = raw.isEmpty() && tapped;
        String read = raw.isEmpty() ? (followUp ? value : null) : reading(true);
        String prev = lastCommit;
        String lesson = null;
        if (personalized() && !raw.isEmpty() && candidates.length > 0
                && java.util.Arrays.asList(candidates).contains(value) && (selected >= 0 || tapped)) {
            int at = java.util.Arrays.asList(candidates).indexOf(value);
            // A completion teaches its own full reading, so it is predicted again.
            lesson = completion[at] != null ? completion[at] + "\n" + value + "\n" + value
                : reading(true) + "\n" + candidates[0] + "\n" + value;
        }
        clear();
        lastCommit = "";
        if (ic == null || !ic.commitText(value, 1)) return;
        if (lesson != null) {
            String record = lesson;
            Native.history.execute(() -> Native.request(Native.LEARN, record));
        }
        if (!japanese) return;
        if (personalized() && !prev.isEmpty()) {
            String pair = prev + "\n" + value;
            Native.history.execute(() -> Native.request(Native.FOLLOW, pair));
        }
        lastCommit = value;
        suggestNext(read, value, !followUp);
    }

    // Commit only the first clause and keep converting the rest of the reading.
    private void commitClause(String value) {
        if (clause.length < 2) return;
        String head = clause[0], first = clause[1];
        String kana = reading(true);
        if (kana == null || !kana.startsWith(head) || kana.length() == head.length()) { commit(value, true); return; }
        InputConnection ic = getCurrentInputConnection();
        if (ic == null || !ic.commitText(value, 1)) return;
        if (personalized()) {
            String record = head + "\n" + first + "\n" + value;
            Native.history.execute(() -> Native.request(Native.LEARN, record));
        }
        undo.clear();
        if (personalized() && !lastCommit.isEmpty()) {
            String pair = lastCommit + "\n" + value;
            Native.history.execute(() -> Native.request(Native.FOLLOW, pair));
        }
        lastCommit = value;
        raw = kana.substring(head.length());
        update();
    }

    private String reading(boolean flush) {
        if (mode != Mode.ROMAJI) return raw;
        return Native.request(flush ? Native.FLUSH : Native.PREVIEW, raw);
    }

    private void finish() {
        if (!raw.isEmpty()) commit(selected >= 0 ? displayed : reading(true));
    }

    private void append(String text) {
        if (mode == Mode.ASCII || mode == Mode.SYMBOL) {
            commit(text);
            if (shift) { shift = false; rebuild(); }
            return;
        }
        if (selected >= 0 || raw.length() >= 128) finish();
        remember();
        raw += text;
        update();
    }

    private void update() {
        endToggle();
        cancel();
        InputConnection ic = getCurrentInputConnection();
        if (ic == null) { clear(); return; }
        displayed = reading(false);
        ic.setComposingText(displayed, 1);
        if (raw.isEmpty()) ic.finishComposingText();
        showChoices();
        if (raw.isEmpty() || direct) return;
        int token = generation;
        String kana = reading(true);
        pending = worker.schedule(() -> {
            if (!ready) return;
            ui.post(() -> {
                if (generation != token) return;
                InputConnection editor = getCurrentInputConnection();
                if (editor == null) return;
                CharSequence before = editor.getTextBeforeCursor(64 + displayed.length(), 0);
                CharSequence after = editor.getTextAfterCursor(48, 0);
                String left = before == null ? "" : before.toString();
                left = left.endsWith(displayed) ? left.substring(0,left.length()-displayed.length()) : "";
                String query = kana + "\n" + left.replace('\n',' ') + "\n" + (after == null ? "" : after.toString().replace('\n',' '));
                int op = personalized() ? Native.PERSONAL : Native.CONVERT;
                worker.execute(() -> {
                    if (generation != token) return;
                    publish(token, Native.request(op, query));
                    if (kana.length() >= 4 && generation == token) {
                        String split = Native.request(op == Native.PERSONAL ? Native.PERSONAL_CLAUSE : Native.CLAUSE, query);
                        if (split != null && !split.isEmpty()) ui.post(() -> {
                            if (token != generation || browsing || selected >= 0) return;
                            clause = split.split("\n");
                            showChoices();
                        });
                    }
                    if (kana.length() < 2 || kana.length() > 128 || generation != token || inference.isShutdown()) return;
                    predict(token, op, query, kana.length(), false);
                    // Only run the larger model after a short pause in typing.
                    worker.schedule(() -> {
                        if (token == generation && !inference.isShutdown())
                            predict(token, op, query, kana.length(), true);
                    }, 150, TimeUnit.MILLISECONDS);
                });
            });
        }, 40, TimeUnit.MILLISECONDS);
    }

    private void predict(int token, int op, String query, int length, boolean accurate) {
        inference.execute(() -> {
            if (generation != token || browsing || !(accurate ? smallReady : neuralReady)) return;
            String draft = Neural.predict(query, length, accurate);
            if (draft != null && generation == token) {
                publish(token, Native.request(op, query + "\n" + draft));
            }
        });
    }

    private void publish(int token, String result) {
        ui.post(() -> {
            if (token != generation || browsing || selected >= 0 || result == null || result.isEmpty()) return;
            String[] lines = result.split("\n");
            candidates = new String[lines.length];
            completion = new String[lines.length];
            for (int i = 0; i < lines.length; i++) {
                int tab = lines[i].indexOf('\t');
                boolean predicted = lines[i].startsWith("\u0001") && tab > 1;
                candidates[i] = predicted ? lines[i].substring(1, tab) : lines[i];
                completion[i] = predicted ? lines[i].substring(tab + 1) : null;
            }
            if (waiting) convert();
            else showChoices();
        });
    }

    private void convert() {
        if (raw.isEmpty()) { commit(" "); return; }
        if (failed) { finish(); return; }
        if (candidates.length == 0) { waiting = true; return; }
        waiting = false;
        browsing = true;
        if (neuralReady || smallReady) Neural.cancel();
        // The convert key steps through conversions only; completions are tapped.
        do selected = (selected + 1) % candidates.length;
        while (completion[selected] != null);
        displayed = candidates[selected];
        InputConnection ic = getCurrentInputConnection();
        if (ic != null) ic.setComposingText(displayed, 1);
        showChoices();
    }

    private void delete() {
        if (!raw.isEmpty()) {
            if (selected < 0) { remember(); raw = raw.substring(0,raw.length()-1); }
            update();
        } else {
            if (candidates.length > 0) clear();
            lastCommit = "";
            sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL);
        }
    }

    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }

    private TextView key(LinearLayout row, String text, float weight, boolean special, Runnable tap) {
        TextView v = new TextView(this);
        v.setText(text);
        v.setGravity(Gravity.CENTER);
        v.setSingleLine(true);
        v.setTextSize(special ? 15 : mode == Mode.KANA && weight > 0 ? 24 : 20);
        v.setTextColor(special ? 0xffe2f8ee : 0xff143a34);
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(9));
        bg.setColor(special ? 0xff226357 : 0xfffafcf8);
        v.setBackground(bg);
        GradientDrawable mask = new GradientDrawable();
        mask.setCornerRadius(dp(9));
        mask.setColor(0xffffffff);
        v.setForeground(new android.graphics.drawable.RippleDrawable(
            android.content.res.ColorStateList.valueOf(special ? 0x44ffffff : 0x33226357), null, mask));
        v.setOnClickListener(k -> tap.run());
        v.setOnTouchListener((view, event) -> {
            if (event.getActionMasked() == MotionEvent.ACTION_DOWN) press(view);
            return false;
        });
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(weight == 0 ? -2 : 0,-1,weight);
        if (weight == 0) v.setPadding(dp(14),0,dp(14),0);
        p.setMargins(dp(2),dp(3),dp(2),dp(3));
        row.addView(v,p);
        return v;
    }

    private void togglePanel() {
        if (expanded) { closePanel(); return; }
        if (candidates.length == 0) return;
        browsing = true;
        expanded = true;
        panel.setLayoutParams(new FrameLayout.LayoutParams(-1, body.getHeight()));
        body.setVisibility(View.INVISIBLE);
        panel.setVisibility(View.VISIBLE);
        more.setText("▴");
        more.setContentDescription("候補一覧を閉じる");
        fillPanel();
    }

    private void closePanel() {
        if (!expanded) return;
        expanded = false;
        panel.setVisibility(View.GONE);
        body.setVisibility(View.VISIBLE);
        more.setText("▾");
        more.setContentDescription("候補をすべて表示");
    }

    // Wrap candidates into rows; each row stretches its keys to the full width.
    private void fillPanel() {
        panelList.removeAllViews();
        panel.scrollTo(0,0);
        int width = root.getWidth() - root.getPaddingLeft() - root.getPaddingRight();
        android.graphics.Paint paint = new android.graphics.Paint();
        paint.setTextSize(18 * getResources().getDisplayMetrics().scaledDensity);
        LinearLayout row = null;
        int used = 0;
        int total = candidates.length + Math.max(0, clause.length - 1);
        for (int i=0; i<total; i++) {
            boolean part = i >= candidates.length;
            String word = part ? clause[i - candidates.length + 1] : candidates[i];
            if (part && i == candidates.length) {
                TextView label = new TextView(this);
                label.setText(clause[0] + " だけ確定");
                label.setTextColor(0xffc4e5d9);
                label.setPadding(dp(8),dp(10),0,dp(2));
                panelList.addView(label,-1,-2);
                row = null;
            }
            int need = Math.max(dp(52), (int)paint.measureText(word) + dp(32));
            if (row == null || used + need > width) {
                row = new LinearLayout(this);
                panelList.addView(row,-1,dp(52));
                used = 0;
            }
            used += need;
            TextView choice = key(row,word,need,!part && i == selected,
                part ? () -> commitClause(word) : () -> commit(word, true));
            choice.setTextSize(18);
            if (!part) predicted(choice, i);
            if (part) choice.setContentDescription(word + "、" + clause[0] + "の部分だけ確定");
        }
    }

    private void showChoices() {
        if (choices == null) return;
        if (more != null) more.setVisibility(candidates.length > 0 ? View.VISIBLE : View.GONE);
        if (candidates.length == 0) closePanel();
        else if (expanded) fillPanel();
        if (spaceKey != null) spaceKey.setText(raw.isEmpty() ? "空白" : "変換");
        if (enterKey != null) enterKey.setText(raw.isEmpty() ? "↵" : "確定");
        choices.removeAllViews();
        strip.scrollTo(0,0);
        if (candidates.length == 0) {
            TextView status = new TextView(this);
            status.setText(direct ? "ABC  ·  直接入力" : failed ? "辞書を開けません" : !ready ? "辞書を準備中…" :
                (mode == Mode.ROMAJI ? "ローマ字" : "ことは") + (smallReady ? "  ·  AI small" : neuralReady ? "  ·  AI xsmall" : "  ·  辞書"));
            status.setTextColor(0xffc4e5d9);
            status.setGravity(Gravity.CENTER);
            status.setPadding(dp(12),0,0,0);
            choices.addView(status,-2,-1);
        }
        for (int i=0; i<candidates.length; i++) {
            String word = candidates[i];
            predicted(browse(key(choices,word,0,i == selected,() -> commit(word, true))), i);
        }
        if (candidates.length == 0 || clause.length < 2) return;
        TextView label = new TextView(this);
        label.setText("│ " + clause[0] + " だけ");
        label.setTextColor(0xffc4e5d9);
        label.setTextSize(12);
        label.setGravity(Gravity.CENTER);
        label.setPadding(dp(8),0,dp(4),0);
        choices.addView(label,-2,-1);
        for (int i=1; i<clause.length; i++) {
            String word = clause[i];
            TextView choice = browse(key(choices,word,0,false,() -> commitClause(word)));
            choice.setContentDescription(word + "、" + clause[0] + "の部分だけ確定");
        }
    }

    // Follows the system "touch feedback" setting.
    private void press(View view) {
        view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
    }

    // Completions get a tinted key so they read as suggestions, not conversions.
    private void predicted(TextView choice, int i) {
        if (i >= completion.length || completion[i] == null) return;
        ((GradientDrawable)choice.getBackground()).setColor(0xffdcefe6);
        choice.setContentDescription("予測 " + candidates[i]);
    }

    private TextView browse(TextView choice) {
        choice.setOnTouchListener((view, event) -> {
            if (event.getActionMasked() == MotionEvent.ACTION_DOWN) { browsing = true; press(view); }
            return false;
        });
        return choice;
    }

    // Hold to repeat, like a hardware key. Accessibility clicks still run once.
    private TextView repeat(TextView key, Runnable action) {
        Runnable[] tick = new Runnable[1];
        tick[0] = () -> {
            if (!key.isPressed() || !key.isAttachedToWindow()) return;
            action.run();
            ui.postDelayed(tick[0], 60);
        };
        key.setOnTouchListener((view, event) -> {
            switch (event.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    view.drawableHotspotChanged(event.getX(), event.getY());
                    view.setPressed(true);
                    press(view);
                    action.run();
                    ui.postDelayed(tick[0], 400);
                    return true;
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_CANCEL:
                    view.setPressed(false);
                    ui.removeCallbacks(tick[0]);
                    return true;
            }
            return true;
        });
        return key;
    }

    private void change(Mode next) {
        finish();
        mode = next;
        shift = false;
        rebuild();
    }

    private void flick(LinearLayout row, String group) {
        String center = group.substring(0,1);
        TextView[] self = new TextView[1];
        TextView v = key(row,center,1,false,() -> tap(group, self[0]));
        self[0] = v;
        v.setOnTouchListener(new View.OnTouchListener() {
            float x, y;
            int direction;
            final String[] arrows = {"・", "←", "↑", "→", "↓"};
            public boolean onTouch(View view, MotionEvent e) {
                int action = e.getActionMasked();
                if (action == MotionEvent.ACTION_DOWN) {
                    x = e.getX(); y = e.getY();
                    direction = 0;
                    guide.setVisibility(View.VISIBLE);
                    v.drawableHotspotChanged(x, y);
                    v.setPressed(true);
                    press(v);
                }
                int next = Kana.direction(e.getX()-x, e.getY()-y, dp(16), direction);
                if (next != direction && next > 0)
                    v.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK);
                direction = next;
                if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                    v.setPressed(false); v.setText(center);
                    guide.setVisibility(View.GONE);
                    if (action == MotionEvent.ACTION_UP && direction >= 0) {
                        if (direction == 0) v.performClick();
                        else append(group.substring(direction, direction+1));
                    }
                } else {
                    v.setText(direction < 0 ? "×" : group.substring(direction,direction+1));
                    StringBuilder hint = new StringBuilder();
                    for (int i=0; i<5; i++) {
                        hint.append(i == direction ? "【" : " ").append(arrows[i])
                            .append(group.charAt(i)).append(i == direction ? "】" : " ");
                    }
                    guide.setText(direction < 0 ? "離すとキャンセル" : hint.toString());
                }
                return true;
            }
        });
    }

    private LinearLayout row() {
        LinearLayout r = new LinearLayout(this);
        body.addView(r,-1,rowHeight(false));
        return r;
    }

    private void rebuild() {
        endToggle();
        loadPrefs();
        expanded = false;
        root.removeAllViews();
        spaceKey = enterKey = null;
        strip = new HorizontalScrollView(this);
        choices = new LinearLayout(this);
        strip.addView(choices,-2,-1);
        FrameLayout header = new FrameLayout(this);
        LinearLayout tools = new LinearLayout(this);
        header.addView(tools,-1,-1);
        if (mode == Mode.KANA)
            key(tools,"ローマ字",0,true,() -> change(Mode.ROMAJI)).setTextSize(12);
        tools.addView(strip,new LinearLayout.LayoutParams(0,-1,1));
        more = key(tools,"▾",0,true,this::togglePanel);
        more.setTextSize(16);
        more.setContentDescription("候補をすべて表示");
        more.setVisibility(View.GONE);
        if (mode == Mode.KANA)
            key(tools,"切替",0,true,() -> getSystemService(InputMethodManager.class).showInputMethodPicker()).setTextSize(12);
        strip.setOnScrollChangeListener((v,x,y,oldX,oldY) -> {
            if (x > 0 && candidates.length > 0) browsing = true;
        });
        guide = new TextView(this);
        guide.setGravity(Gravity.CENTER);
        guide.setBackgroundColor(0xff226357);
        guide.setTextColor(0xfffafcf8);
        guide.setSingleLine(true);
        guide.setAutoSizeTextTypeUniformWithConfiguration(10,18,1,android.util.TypedValue.COMPLEX_UNIT_SP);
        guide.setVisibility(View.GONE);
        header.addView(guide,-1,-1);
        root.addView(header,-1,dp(44));
        FrameLayout stack = new FrameLayout(this);
        body = new LinearLayout(this);
        body.setOrientation(LinearLayout.VERTICAL);
        stack.addView(body,-1,-2);
        panel = new ScrollView(this);
        panelList = new LinearLayout(this);
        panelList.setOrientation(LinearLayout.VERTICAL);
        panel.addView(panelList,-1,-2);
        panel.setVisibility(View.GONE);
        stack.addView(panel,-1,-1);
        root.addView(stack,-1,-2);
        boolean kana = mode == Mode.KANA;
        if (kana) {
            for (int i=0; i<4; i++) {
                LinearLayout r = new LinearLayout(this);
                body.addView(r,-1,rowHeight(true));
                leftKeys(r,i);
                for (int j=0;j<3;j++) {
                    String group = Kana.ROWS[i*3+j];
                    if (group.length()>1) flick(r,group);
                    else key(r,"小゛゜",1,false,() -> {
                        if (!raw.isEmpty()) { remember(); raw = Kana.modify(raw); update(); }
                    }).setTextSize(17);
                }
                rightKeys(r,i);
            }
            showChoices();
            return;
        }
        showChoices();
        String[] rows = mode == Mode.SYMBOL
            ? new String[]{"1234567890","-/:;()$&@\"'","!?.,#%+=*`\\","[]{}<>_~^|"}
            : new String[]{"qwertyuiop","asdfghjkl","zxcvbnm"};
        if (mode == Mode.EMOJI) {
            for (String group : new String[]{"😀 😄 😂 😊 🥰 😎 🤔", "😭 😅 🙏 👍 👏 💪 🎉", "❤️ 🌸 ✨ 🔥 🍀 ☕ 🐾"}) {
                LinearLayout r = row();
                for (String emoji : group.split(" "))
                    key(r,emoji,1,false,() -> commit(emoji));
            }
        } else {
            for (int i=0;i<rows.length;i++) {
                LinearLayout r = row();
                boolean qwerty = mode == Mode.ASCII || mode == Mode.ROMAJI;
                if (i==1 && qwerty) r.addView(new View(this), new LinearLayout.LayoutParams(0,-1,.5f));
                if (i==2 && mode == Mode.ASCII) key(r,"⇧",1.5f,true,() -> {shift=!shift;rebuild();})
                    .setContentDescription(shift ? "大文字オン" : "シフト");
                if (i==2 && mode == Mode.ROMAJI) key(r,"ー",1.5f,true,() -> append("-"));
                for (char c: rows[i].toCharArray()) {
                    String label = String.valueOf(c);
                    String value = shift ? label.toUpperCase(Locale.ROOT) : label;
                    key(r,value,1,false,() -> append(value));
                }
                if (i==1 && qwerty) r.addView(new View(this), new LinearLayout.LayoutParams(0,-1,.5f));
                if (i==rows.length-1) repeat(key(r,"⌫",1.5f,true,this::delete), this::delete).setContentDescription("削除");
            }
        }
        LinearLayout bottom = row();
        key(bottom,"切替",1,true,() -> getSystemService(InputMethodManager.class).showInputMethodPicker());
        if (!direct) key(bottom,"かな",1.5f,true,() -> change(Mode.KANA));
        key(bottom,"ABC",1,true,() -> change(Mode.ASCII));
        key(bottom,"123",1,true,() -> change(Mode.SYMBOL));
        if (mode == Mode.EMOJI) side(bottom,"⌫","削除",this::delete);
        else {
            key(bottom,mode == Mode.ROMAJI ? "変換" : "空白",1.5f,true,this::convert);
            key(bottom,"↵",1,true,this::enter);
        }
    }

    private void enter() {
        if (!raw.isEmpty()) { finish(); return; }
        if (candidates.length > 0) clear();
        lastCommit = "";
        if (!sendDefaultEditorAction(true)) sendDownUpKeyEvents(KeyEvent.KEYCODE_ENTER);
    }

    private int navigationFrame() {
        android.content.res.Resources system = android.content.res.Resources.getSystem();
        boolean landscape = getResources().getConfiguration().orientation == 2;
        int id = system.getIdentifier(landscape ? "navigation_bar_frame_height_landscape"
            : "navigation_bar_frame_height", "dimen", "android");
        if (id == 0) id = system.getIdentifier("navigation_bar_frame_height", "dimen", "android");
        int frame = 0;
        try { if (id != 0) frame = system.getDimensionPixelSize(id); }
        catch (android.content.res.Resources.NotFoundException ignored) { }
        return frame > 0 ? frame : dp(48);
    }

    @Override public View onCreateInputView() {
        root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(0xff153b36);
        root.setPadding(dp(3),0,dp(3),dp(4));
        // Since Android 15 the keyboard window extends under the navigation bar,
        // where the system draws its hide and switch buttons. Keep keys clear of it.
        root.setOnApplyWindowInsetsListener((view, insets) -> {
            int left, right, bottom;
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets bars = insets.getInsets(
                    WindowInsets.Type.navigationBars() | WindowInsets.Type.displayCutout());
                left = bars.left; right = bars.right; bottom = bars.bottom;
            } else {
                left = insets.getSystemWindowInsetLeft();
                right = insets.getSystemWindowInsetRight();
                bottom = insets.getSystemWindowInsetBottom();
            }
            // With gesture navigation the reported inset covers only the gesture
            // handle, while the system draws its hide/switch buttons for the
            // keyboard in a taller frame. Reserve that frame's full height.
            if (bottom > 0) bottom = Math.max(bottom, navigationFrame());
            view.setPadding(dp(3) + left, 0, dp(3) + right, dp(4) + bottom);
            return insets;
        });
        rebuild();
        return root;
    }
}
