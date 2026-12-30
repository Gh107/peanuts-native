// The on-screen controls without a game (dev.peanuts.app.TouchTry, libpntouch.so): the host's own touch code (engine/host/android/input_map.c) compiled into a
// library of its own, so Settings' preview and the layout editor's Try press the controls exactly as a game does. The state is the caller's direct buffer
#include <jni.h>
#include <string.h>
#include "input_map.h"

static nxin_touch *of(JNIEnv *env, jobject state) { return (*env)->GetDirectBufferAddress(env, state); }

JNIEXPORT jint JNICALL Java_dev_peanuts_app_TouchTry_size(JNIEnv *env, jclass cls) { (void)env; (void)cls; return (jint)sizeof(nxin_touch); }
JNIEXPORT void JNICALL Java_dev_peanuts_app_TouchTry_init(JNIEnv *env, jclass cls, jobject state) { (void)cls; nxin_touch_init(of(env, state)); }
JNIEXPORT void JNICALL Java_dev_peanuts_app_TouchTry_tune(JNIEnv *env, jclass cls, jobject state, jint pair, jint diagonal, jboolean slide, jint method, jint contact) {
    (void)cls; nxin_touch_tune(of(env, state), pair, diagonal, slide, method, contact);
}
// A layout for a w x h view: six floats per control, as Native.touchControlsSet takes them; every finger on the layout before is let go
JNIEXPORT void JNICALL Java_dev_peanuts_app_TouchTry_set(JNIEnv *env, jclass cls, jobject state, jfloat w, jfloat h, jfloatArray a) {
    (void)cls;
    nxin_touch *t = of(env, state);
    jfloat f[NXT_MAX * 6]; nxhost_touch_control c[NXT_MAX]; memset(c, 0, sizeof c);
    int n = (*env)->GetArrayLength(env, a) / 6; if (n > NXT_MAX) n = NXT_MAX;
    (*env)->GetFloatArrayRegion(env, a, 0, n * 6, f);
    for (int i = 0; i < n; i++) { const jfloat *o = f + 6 * i; c[i].kind = (int)o[0]; c[i].buttons = (uint64_t)o[1]; c[i].stick = (int)o[2]; c[i].x = o[3]; c[i].y = o[4]; c[i].r = o[5]; }
    t->sw = w; t->sh = h;
    nxin_touch_set_layout(t, c, n, NULL);
    if (n == 0) t->n = 0;   // every control hidden: none, not the host's own default layout
}
JNIEXPORT void JNICALL Java_dev_peanuts_app_TouchTry_dpadShape(JNIEnv *env, jclass cls, jobject state, jint i, jfloat wide, jfloat tall, jboolean centre) {
    (void)cls; nxin_touch_dpad_shape(of(env, state), i, wide, tall, centre);   // after each set
}
JNIEXPORT void JNICALL Java_dev_peanuts_app_TouchTry_touch(JNIEnv *env, jclass cls, jobject state, jint action, jint id, jfloat x, jfloat y, jfloat size) {
    (void)cls; nxin_touch_event2(of(env, state), action, id, x, y, size);
}
// What each control holds and the sticks' deflection (lx, ly, rx, ry), as Native.touchControlsState
JNIEXPORT void JNICALL Java_dev_peanuts_app_TouchTry_state(JNIEnv *env, jclass cls, jobject state, jlongArray pressed, jfloatArray stick) {
    (void)cls;
    const nxin_touch *t = of(env, state);
    const jfloat s[4] = {t->sx[0], t->sy[0], t->sx[1], t->sy[1]};
    (*env)->SetLongArrayRegion(env, pressed, 0, NXT_MAX, (const jlong *)t->pressed);
    (*env)->SetFloatArrayRegion(env, stick, 0, 4, s);
}
