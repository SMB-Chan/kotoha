package io.github.kotoha.ime;

import java.nio.charset.StandardCharsets;

final class Neural {
    // Intentionally unsynchronized: the input thread can interrupt decode.
    static native void cancel();
    private static native boolean open(String path, String backend, boolean accurate);
    private static native byte[] decode(byte[] prompt, int limit, boolean accurate);

    static synchronized boolean load(String path, String backend, boolean accurate) {
        try {
            System.loadLibrary("kotoha_neural");
            return open(path, backend, accurate);
        } catch (LinkageError unavailable) {
            return false;
        }
    }

    static synchronized String predict(String query, int length, boolean accurate) {
        String prompt = Native.request(Native.PROMPT, query);
        if (prompt == null) return null;
        byte[] bytes = decode(prompt.getBytes(StandardCharsets.UTF_8), Math.min(128, length + 8), accurate);
        if (bytes == null) return null;
        // "surface\tlogprob" lines, best first. Drop lines with broken UTF-8.
        StringBuilder list = new StringBuilder();
        for (String line : new String(bytes, StandardCharsets.UTF_8).split("\n")) {
            int tab = line.lastIndexOf('\t');
            if (tab <= 0 || line.contains("\uFFFD")) continue;
            if (list.length() > 0) list.append('\n');
            list.append(line);
        }
        return list.length() == 0 ? null : list.toString();
    }

    // The greedy surface of an N-best list.
    static String best(String list) {
        if (list == null) return null;
        int end = list.indexOf('\n');
        String line = end < 0 ? list : list.substring(0, end);
        return line.substring(0, line.lastIndexOf('\t'));
    }
}
