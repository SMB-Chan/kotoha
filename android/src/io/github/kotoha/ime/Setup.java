package io.github.kotoha.ime;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.provider.Settings;
import android.view.View;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;

public final class Setup extends Activity {
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        int pad = (int)(24 * getResources().getDisplayMetrics().density);
        panel.setPadding(pad, pad * 3, pad, pad);
        panel.setBackgroundColor(0xfff5f7ef);
        TextView title = new TextView(this);
        title.setText("ことは  /  Kotoha");
        title.setTextColor(0xff146356);
        title.setTextSize(28);
        panel.addView(title);
        TextView guide = new TextView(this);
        guide.setText("オフライン日本語キーボード  ·  試作版\n\n設定で「ことは」を有効にしてから選択してください。\n\n「あ」を左・上・右・下に払うと「い・う・え・お」。続けて押しても送れます。候補をタップすると確定します。\n");
        guide.setTextSize(16);
        panel.addView(guide);
        Button enable = new Button(this);
        enable.setText("1   キーボード設定を開く");
        enable.setOnClickListener(v -> startActivity(new Intent(Settings.ACTION_INPUT_METHOD_SETTINGS)));
        panel.addView(enable);
        Button pick = new Button(this);
        pick.setText("2   キーボードを選ぶ");
        pick.setOnClickListener(v -> getSystemService(InputMethodManager.class).showInputMethodPicker());
        panel.addView(pick);
        android.content.SharedPreferences prefs = getSharedPreferences("settings",0);
        Switch toggle = new Switch(this);
        toggle.setText("ガラケー打ち（同じキーを続けて押して文字を送る）");
        toggle.setChecked(prefs.getBoolean("toggle",true));
        toggle.setOnCheckedChangeListener((v, enabled) -> prefs.edit().putBoolean("toggle",enabled).apply());
        panel.addView(toggle);
        TextView toggleNote = new TextView(this);
        toggleNote.setText("フリックと併用できます。1秒以内に同じキーを押すと次の文字、↶で前の文字、→で同じキーの文字を続けて入力できます。");
        panel.addView(toggleNote);
        choice(panel, prefs, "ガラケー打ちで次の文字へ送れる時間", "toggleMs", 1000,
            new String[]{"短い 0.6秒", "標準 1秒", "長い 1.5秒"}, new int[]{600, 1000, 1500});
        choice(panel, prefs, "キーの高さ", "height", 100,
            new String[]{"低い", "標準", "高い"}, new int[]{88, 100, 112});
        Switch learn = new Switch(this);
        learn.setText("選んだ候補を端末内で学習");
        learn.setChecked(prefs.getBoolean("learn",false));
        learn.setOnCheckedChangeListener((v, enabled) -> prefs.edit().putBoolean("learn",enabled).apply());
        panel.addView(learn);
        TextView note = new TextView(this);
        note.setText("読みと候補、続けて確定した語の組を端末内に保存します。オフにすると学習と履歴の利用を停止します。");
        panel.addView(note);
        Button reset = new Button(this);
        reset.setText("学習履歴を消去");
        reset.setOnClickListener(v -> new android.app.AlertDialog.Builder(this)
            .setMessage("保存した学習履歴をすべて消去しますか？")
            .setNegativeButton("キャンセル", null)
            .setPositiveButton("消去", (dialog, which) -> Native.history.execute(() -> {
                boolean ok = "ok".equals(Native.request(Native.CLEAR, getNoBackupFilesDir().getPath()));
                runOnUiThread(() -> Toast.makeText(this, ok ? "消去しました" : "消去できませんでした", Toast.LENGTH_SHORT).show());
            })).show());
        panel.addView(reset);
        TextView applies = new TextView(this);
        applies.setText("高さと時間は次にキーボードを開いたときに反映されます。");
        panel.addView(applies);
        EditText test = new EditText(this);
        test.setHint("ここで入力を試す");
        test.setSaveEnabled(false);
        panel.addView(test);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(panel);
        setContentView(scroll);
    }

    private void choice(LinearLayout panel, android.content.SharedPreferences prefs, String title,
                        String key, int fallback, String[] labels, int[] values) {
        TextView heading = new TextView(this);
        heading.setText(title);
        heading.setTextSize(16);
        heading.setPadding(0, (int)(16 * getResources().getDisplayMetrics().density), 0, 0);
        panel.addView(heading);
        RadioGroup group = new RadioGroup(this);
        group.setOrientation(RadioGroup.HORIZONTAL);
        int current = prefs.getInt(key, fallback);
        for (int i = 0; i < labels.length; i++) {
            RadioButton button = new RadioButton(this);
            button.setText(labels[i]);
            button.setId(View.generateViewId());
            int value = values[i];
            group.addView(button);
            if (value == current) group.check(button.getId());
            button.setOnCheckedChangeListener((v, on) -> { if (on) prefs.edit().putInt(key, value).apply(); });
        }
        panel.addView(group);
    }
}
