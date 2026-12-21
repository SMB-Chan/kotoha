// Two CPU models, serialized by Neural.java. No network server or prompt logging.
//
// decode() returns an N-best list, one "surface\tlogprob\n" line per hypothesis:
// the greedy reading first, then alternatives that take the
// runner-up token where the model was least certain (as the Linux daemon does).
// Only the accurate model branches, at most twice.
// A branch reuses the KV cache up to its split point and, once it decodes the
// same ANCHOR tokens as the greedy path, adopts the greedy tail.
#include <jni.h>
#include <llama.h>
#include <math.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define CTX 512
#define MARGIN 2.2f
#define ANCHOR 3
#define TEXT 1024

static struct llama_model *models[2];
static struct llama_context *contexts[2];
static bool initialized;
static int64_t deadline;
static atomic_bool cancelled;
JNIEXPORT void JNICALL Java_io_github_kotoha_ime_Neural_cancel(JNIEnv *env, jclass cls) {
    atomic_store(&cancelled, true);
}
static int64_t millis(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000LL + ts.tv_nsec / 1000000;
}
static bool expired(void *unused) { return atomic_load(&cancelled) || millis() >= deadline; }
static void quiet(enum ggml_log_level level, const char *text, void *data) {}

JNIEXPORT jboolean JNICALL Java_io_github_kotoha_ime_Neural_open(
    JNIEnv *env, jclass cls, jstring path, jstring backend, jboolean accurate) {
    int slot = accurate ? 1 : 0;
    struct llama_context *ctx = contexts[slot];
    if (ctx) return JNI_TRUE;
    if (!initialized) {
        llama_log_set(quiet, NULL);
        const char *lib = (*env)->GetStringUTFChars(env, backend, NULL);
        if (!lib) return JNI_FALSE;
        bool loaded = ggml_backend_load(lib) != NULL;
        (*env)->ReleaseStringUTFChars(env, backend, lib);
        if (!loaded) return JNI_FALSE;
        llama_backend_init();
        initialized = true;
    }
    const char *file = (*env)->GetStringUTFChars(env, path, NULL);
    if (!file) return JNI_FALSE;
    struct llama_model_params mp = llama_model_default_params();
    mp.n_gpu_layers = 0;
    struct llama_model *model = llama_model_load_from_file(file, mp);
    (*env)->ReleaseStringUTFChars(env, path, file);
    if (!model) return JNI_FALSE;
    struct llama_context_params cp = llama_context_default_params();
    cp.n_ctx = cp.n_batch = cp.n_ubatch = CTX;
    cp.n_threads = cp.n_threads_batch = 2;
    cp.abort_callback = expired;
    atomic_store(&cancelled, false);
    deadline = INT64_MAX;
    ctx = llama_init_from_model(model, cp);
    if (!ctx) { llama_model_free(model); model = NULL; }
    models[slot] = model;
    contexts[slot] = ctx;
    return ctx != NULL;
}

typedef struct {
    struct llama_context *ctx;
    const struct llama_vocab *vocab;
    struct llama_batch_ext *batch;
    int n_vocab;
} decoder;

typedef struct { llama_token token, alt; float lp, alt_lp; } step;

// Decode tokens at consecutive positions; only the last one produces logits.
static bool feed(decoder *d, const llama_token *tokens, int n, llama_pos pos) {
    if (expired(NULL)) return false;
    llama_batch_ext_clear(d->batch);
    for (int j = 0; j < n; j++, pos++) {
        int at = llama_batch_ext_add_token(d->batch, 0, tokens[j]);
        if (at < 0 || !llama_batch_ext_set_pos(d->batch, at, &pos) ||
            !llama_batch_ext_set_output_logits(d->batch, at, j == n-1)) return false;
    }
    return llama_process(d->ctx, LLAMA_PROCESS_TYPE_DECODE, d->batch) == 0;
}

// Best and runner-up tokens with their log-probabilities.
static bool top2(decoder *d, step *s) {
    const float *logits = llama_get_logits_ith(d->ctx, -1);
    if (!logits) return false;
    int a = 0, b = 1;
    if (logits[b] > logits[a]) { a = 1; b = 0; }
    for (int i = 2; i < d->n_vocab; i++) {
        if (logits[i] > logits[a]) { b = a; a = i; }
        else if (logits[i] > logits[b]) b = i;
    }
    double sum = 0;
    for (int i = 0; i < d->n_vocab; i++) sum += exp((double)logits[i] - logits[a]);
    float lse = logits[a] + (float)log(sum);
    s->token = a; s->lp = logits[a] - lse;
    s->alt = b; s->alt_lp = logits[b] - lse;
    return true;
}

static bool special(decoder *d, llama_token t) {
    return llama_vocab_is_eog(d->vocab, t) || llama_vocab_is_control(d->vocab, t);
}

enum { BAD = -1, STOP = 0, OK = 1 };

// Append a token's text. Zenz's private-use prompt markers (U+EE00..) end the
// conversion like an end-of-sequence token, as the stop strings of the Linux
// daemon do; text before the marker is kept. Line breaks and tabs are refused.
static int append(decoder *d, llama_token t, char *text, int *used) {
    int size = llama_token_to_piece(d->vocab, t, text + *used, TEXT - 64 - *used, 0, false);
    if (size <= 0) return BAD;
    for (int i = 0; i < size; i++) {
        unsigned char c = text[*used + i];
        if (c == '\n' || c == '\r' || c == '\t') return BAD;
        if (c == 0xEE || (c == 0xEF && i + 1 < size && (unsigned char)text[*used + i + 1] < 0xA4)) {
            *used += i;
            return STOP;
        }
    }
    *used += size;
    return OK;
}

// End of sequence, or a prompt marker that ends the conversion.
static bool finished(decoder *d, llama_token t, char *text, int *used, int *status) {
    if (llama_vocab_is_eog(d->vocab, t)) { *status = STOP; return true; }
    if (llama_vocab_is_control(d->vocab, t)) { *status = BAD; return true; }
    *status = append(d, t, text, used);
    return *status != OK;
}

static void emit(char *out, int *len, int cap, const char *text, int used, double lp) {
    if (*len + used + 32 >= cap) return;
    memcpy(out + *len, text, used);
    *len += used;
    *len += snprintf(out + *len, cap - *len, "\t%.4f\n", lp);
}

// Continue from greedy step k with its runner-up token.
static void branch(decoder *d, const step *g, int len, int k, int limit, llama_pos n_prompt,
                   char *out, int *out_len, int cap) {
    llama_memory_seq_rm(llama_get_memory(d->ctx), 0, n_prompt + k, -1);
    char text[TEXT];
    int used = 0;
    double lp = 0;
    for (int i = 0; i < k; i++) {
        if (append(d, g[i].token, text, &used) != OK) return;
        lp += g[i].lp;
    }
    llama_token mine[CTX];
    int m = 0;
    llama_token cur = g[k].alt;
    lp += g[k].alt_lp;
    if (append(d, cur, text, &used) != OK) return;
    mine[m++] = cur;
    llama_pos pos = n_prompt + k;
    for (int i = k + 1; i < limit; i++) {
        if (!feed(d, &cur, 1, pos++)) return;
        step s;
        if (!top2(d, &s)) return;
        lp += s.lp;
        int status;
        if (finished(d, s.token, text, &used, &status)) {
            if (status == STOP && used > 0) emit(out, out_len, cap, text, used, lp);
            return;
        }
        cur = s.token;
        mine[m++] = cur;
        if (m < ANCHOR) continue;
        // Rejoin: the last ANCHOR tokens match exactly one nearby greedy window.
        int found = -1, hits = 0;
        for (int e = k + ANCHOR; e < len; e++) {
            if (abs(e - i) > 2) continue;
            bool same = true;
            for (int a = 0; a < ANCHOR && same; a++)
                same = g[e - a].token == mine[m - 1 - a];
            if (same) { found = e; hits++; }
        }
        if (hits == 1) {
            for (int e = found + 1; e < len; e++) {
                if (append(d, g[e].token, text, &used) != OK) return;
                lp += g[e].lp;
            }
            lp += g[len].lp;  // end of sequence
            emit(out, out_len, cap, text, used, lp);
            return;
        }
    }
}

JNIEXPORT jbyteArray JNICALL Java_io_github_kotoha_ime_Neural_decode(
    JNIEnv *env, jclass cls, jbyteArray prompt, jint limit, jboolean accurate) {
    struct llama_context *ctx = contexts[accurate ? 1 : 0];
    struct llama_model *model = models[accurate ? 1 : 0];
    if (!ctx || limit < 1 || limit > 128) return NULL;
    char bytes[1024];
    int len = (*env)->GetArrayLength(env, prompt);
    if (len <= 0 || len > sizeof(bytes)) return NULL;
    (*env)->GetByteArrayRegion(env, prompt, 0, len, (jbyte *)bytes);
    decoder d = { ctx, llama_model_get_vocab(model), NULL, 0 };
    d.n_vocab = llama_vocab_n_tokens(d.vocab);
    llama_token tokens[CTX];
    int n = llama_tokenize(d.vocab, bytes, len, tokens, CTX, true, true);
    if (n <= 0 || n + limit > CTX || d.n_vocab < 2) return NULL;
    atomic_store(&cancelled, false);
    // Short readings keep the interactive budget; long ones get time per token.
    int extra = limit > 48 ? limit - 48 : 0;
    deadline = millis() + (accurate ? 1000 + 10 * extra : 450 + 4 * extra);
    d.batch = llama_batch_ext_init(ctx);
    if (!d.batch) return NULL;

    static step g[CTX];
    char text[TEXT], out[4096];
    int used = 0, steps = 0, out_len = 0;
    bool done = false;
    double lp = 0;
    if (feed(&d, tokens, n, 0)) {
        for (int i = 0; i < limit; i++) {
            if (!top2(&d, &g[i])) break;
            lp += g[i].lp;
            int status;
            if (finished(&d, g[i].token, text, &used, &status)) {
                done = status == STOP && used > 0;
                break;
            }
            steps = i + 1;
            if (!feed(&d, &g[i].token, 1, n + i)) break;
        }
    }
    jbyteArray result = NULL;
    if (done) {
        emit(out, &out_len, sizeof(out), text, used, lp);
        // Most uncertain split points first.
        bool taken[CTX] = { false };
        // The fast model only drafts the first display; the accurate one explores.
        int branches = accurate ? 2 : 0;
        for (int b = 0; b < branches && !expired(NULL); b++) {
            int pick = -1;
            for (int i = 0; i < steps; i++) {
                float margin = g[i].lp - g[i].alt_lp;
                if (taken[i] || margin >= MARGIN || special(&d, g[i].alt)) continue;
                if (pick < 0 || margin < g[pick].lp - g[pick].alt_lp) pick = i;
            }
            if (pick < 0) break;
            taken[pick] = true;
            branch(&d, g, steps, pick, limit, n, out, &out_len, sizeof(out));
        }
        result = (*env)->NewByteArray(env, out_len);
        if (result) (*env)->SetByteArrayRegion(env, result, 0, out_len, (jbyte *)out);
    }
    llama_batch_ext_free(d.batch);
    llama_memory_clear(llama_get_memory(ctx), true);
    return result;
}
