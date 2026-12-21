#include <jni.h>
#include <stddef.h>

extern int kotoha_request(int op, const jchar *input, size_t len, jchar *output, size_t cap);

JNIEXPORT jstring JNICALL Java_io_github_kotoha_ime_Native_request(
        JNIEnv *env, jclass clazz, jint op, jstring text) {
    (void)clazz;
    if (!text) return NULL;
    jsize len = (*env)->GetStringLength(env, text);
    const jchar *input = (*env)->GetStringChars(env, text, NULL);
    if (!input) return NULL;
    jchar output[8192];
    int count = kotoha_request(op, input, len, output, 8192);
    (*env)->ReleaseStringChars(env, text, input);
    return count < 0 ? NULL : (*env)->NewString(env, output, count);
}
