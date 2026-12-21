package io.github.kotoha.ime;

public class Smoke {
    public static void main(String[] args) {
        assert "あ".equals(Kana.flick(Kana.ROWS[0], 2, 3, 12));
        assert "い".equals(Kana.flick(Kana.ROWS[0], -30, 3, 12));
        assert "う".equals(Kana.flick(Kana.ROWS[0], 1, -30, 12));
        assert "え".equals(Kana.flick(Kana.ROWS[0], 30, -1, 12));
        assert "お".equals(Kana.flick(Kana.ROWS[0], 0, 30, 12));
        assert Kana.direction(17,18,16,3) == 3;
        assert Kana.direction(17,26,16,3) == 4;
        assert Kana.direction(12,0,16,3) == 3;
        assert Kana.direction(7,0,16,3) == 0;
        assert Kana.flick(Kana.ROWS[0],120,0,16).isEmpty();
        assert "ぱ".equals(Kana.modify(Kana.modify("は")));
        String typed = "か";
        for (int i=0; i<6; i++) typed = Kana.toggle(typed, Kana.ROWS[1], 1);
        assert "き".equals(typed);
        assert "ぉ".equals(Kana.toggle("あ", Kana.ROWS[0], -1));
        assert "にゆ".equals(Kana.toggle("にや", Kana.ROWS[7], 1));
        assert "っ".equals(Kana.toggle("と", Kana.ROWS[3], 1));
        assert "。".equals(Kana.toggle("、", Kana.ROWS[11], 1));
        assert "きゃ".equals(Kana.modify("きや"));
        assert "にほんご".equals(Native.request(Native.FLUSH, "nihongo"));
        assert "ok".equals(Native.request(Native.LOAD, args[0]));
        String result = Native.request(Native.CONVERT, "にほんご\n🍎\nです");

        assert result.startsWith("日本語\n");
        assert result.contains("ニホンゴ");
        String thanks = Native.request(Native.CONVERT, "ありが\n\n");
        System.out.println("Predict: " + thanks.replace("\u0001", "*").replace("\n", " | "));
        assert thanks.contains("\u0001ありがとう\tありがとう");
        assert !thanks.startsWith("\u0001");
        long t = System.nanoTime();
        for (int i=0; i<50; i++) Native.request(Native.CONVERT, "かい\n\n");
        System.out.println("Convert かい: " + (System.nanoTime()-t)/50000 + " us");
        String learned = "\u0001Kotohaのアンドロイド\tことはのあんどろいど";
        String next = Native.request(Native.NEXT, "にほんご\n日本語\ng");
        System.out.println("Next: " + next.replace("\n", " "));
        assert next.startsWith("を\n") && next.contains("は");
        assert Native.request(Native.NEXT, "を\nを\n").isEmpty();
        assert "きょうは".equals(Native.request(Native.PREVIEW, "きょうha"));
        String[] split = Native.request(Native.CLAUSE, "きょうはいいてんきです\n\n").split("\n");
        System.out.println("Clause: " + String.join(" ", split));
        assert split.length > 2 && "きょうは".equals(split[0]);
        assert java.util.Arrays.asList(split).contains("今日は");
        assert Native.request(Native.CLAUSE, "にほんご\n\n").isEmpty();
        String query = "にほんご\n\n";
        if (args[1].equals("learn")) {
            assert Neural.load(args[0]+"/zenz.gguf",System.getProperty("backend","bin/llama/libggml-cpu-x64.so"),false);
            assert Neural.load(args[0]+"/small.gguf",System.getProperty("backend","bin/llama/libggml-cpu-x64.so"),true);
            for (int i=0; i<4; i++) {
                String model = Neural.predict(query,4,i%2==1);
                System.out.println("Zenz: " + model.replace("\n", " | "));
                assert "日本語".equals(Neural.best(model));
                assert Native.request(Native.CONVERT, query+"\n"+model).startsWith("日本語\n");
            }
            assert "ok".equals(Native.request(Native.LEARN,"にほんご\n日本語\nニホンゴ"));
            assert "ok".equals(Native.request(Native.LEARN,"ことはのあんどろいど\nKotohaのアンドロイド\nKotohaのアンドロイド"));
            assert "ok".equals(Native.request(Native.FOLLOW,"日本語\nが得意"));
            assert Native.request(Native.PERSONAL,"ことはの\n\n").contains(learned);
        } else if (args[1].equals("reload")) {
            assert Native.request(Native.PERSONAL,query+"\n日本語").startsWith("ニホンゴ\n");
            assert Native.request(Native.CONVERT,query).startsWith("日本語\n");
            assert Native.request(Native.PERSONAL,"ことはの\n\n").split("\n")[1].equals(learned);
            assert !Native.request(Native.CONVERT,"ことはの\n\n").contains(learned);
            assert Native.request(Native.NEXT,"にほんご\n日本語\npg").startsWith("が得意\nを\n");
            assert Native.request(Native.NEXT,"にほんご\n日本語\ng").startsWith("を\n");
            assert "ok".equals(Native.request(Native.CLEAR,new java.io.File(args[0]).getParent()));
        } else {
            assert Native.request(Native.PERSONAL,query).startsWith("日本語\n");
            assert !Native.request(Native.PERSONAL,"ことはの\n\n").contains(learned);
            assert !Native.request(Native.NEXT,"にほんご\n日本語\npg").contains("が得意");
        }
        System.out.println(args[1]+" passed");
    }
}
