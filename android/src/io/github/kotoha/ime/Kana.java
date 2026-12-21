package io.github.kotoha.ime;

final class Kana {
    // Tap, left, up, right, down.
    static final String[] ROWS = {
        "あいうえお", "かきくけこ", "さしすせそ",
        "たちつてと", "なにぬねの", "はひふへほ",
        "まみむめも", "や「ゆ」よ", "らりるれろ",
        "゛", "わをんー〜", "、。？！…"
    };
    static String flick(String row, float dx, float dy, int distance) {
        int index = direction(dx, dy, distance, 0);
        return index < 0 ? "" : row.substring(index, index + 1);
    }

    // Hold the previous axis near diagonals. A smaller return threshold
    // prevents jitter at the boundary between a tap and a flick.
    static int direction(float dx, float dy, int distance, int prior) {
        float x = Math.abs(dx), y = Math.abs(dy);
        float travel = Math.max(x, y);
        if (travel >= distance * 7) return -1;
        if (travel < distance * (prior > 0 ? .65f : 1f)) return 0;
        boolean horizontal = x > y;
        if (prior > 0 && Math.abs(x-y) < distance * .4f)
            horizontal = prior == 1 || prior == 3;
        return horizontal ? (dx < 0 ? 1 : 3) : (dy < 0 ? 2 : 4);
    }

    // Characters a repeated tap steps through (ガラケー打ち).
    static String cycle(String row) {
        switch (row.charAt(0)) {
            case 'あ': return "あいうえおぁぃぅぇぉ";
            case 'た': return "たちつてとっ";
            case 'や': return "やゆよゃゅょ";
            case 'わ': return "わをんーゎ";
            default: return row.replace("「", "").replace("」", "");
        }
    }

    // The character after (or before, with step -1) the last one in the cycle.
    static String toggle(String s, String row, int step) {
        String cycle = cycle(row);
        int i = s.isEmpty() ? -1 : cycle.indexOf(s.charAt(s.length()-1));
        if (i < 0) return s;
        int n = cycle.length();
        return s.substring(0, s.length()-1) + cycle.charAt(((i + step) % n + n) % n);
    }

    static String modify(String s) {
        if (s.isEmpty()) return s;
        char last = s.charAt(s.length()-1);
        for (String cycle : "あぁ いぃ うぅゔ えぇ おぉ かが きぎ くぐ けげ こご さざ しじ すず せぜ そぞ ただ ちぢ つっづ てで とど はばぱ ひびぴ ふぶぷ へべぺ ほぼぽ やゃ ゆゅ よょ わゎ".split(" ")) {
            int i = cycle.indexOf(last);
            if (i >= 0) return s.substring(0, s.length()-1) + cycle.charAt((i+1) % cycle.length());
        }
        return s;
    }
}
