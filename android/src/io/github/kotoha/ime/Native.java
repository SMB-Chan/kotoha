package io.github.kotoha.ime;

final class Native {
    static { System.loadLibrary("kotoha"); }
    static final int LOAD = 0, PREVIEW = 1, FLUSH = 2, CONVERT = 3;
    static final int PROMPT = 4, PERSONAL = 5, LEARN = 6, CLEAR = 7;
    static final int CLAUSE = 8, PERSONAL_CLAUSE = 9, NEXT = 10, FOLLOW = 11;
    static final java.util.concurrent.ExecutorService history = java.util.concurrent.Executors.newSingleThreadExecutor();
    static native String request(int op, String text);
}
