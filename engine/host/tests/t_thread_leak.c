#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <assert.h>
void guest_thread_init(void);
void guest_thread_set_id(uint64_t);
static _Thread_local void *slots[4];
void *plat_slots_own(void) { return slots; }
static long bytes, frees;
void *__real_calloc(size_t, size_t);
void __real_free(void *);
void *__wrap_calloc(size_t n, size_t size) {
    if (slots[3]) bytes += n * size;
    return __real_calloc(n, size);
}
void __wrap_free(void *p) {
    if (p && slots[3]) frees++;
    __real_free(p);
}
static void *one(void *arg) {
    slots[3] = arg;
    guest_thread_init();
    guest_thread_set_id(73);
    uint8_t *tlr = slots[2];
    assert(*(uint32_t *)(tlr + 0x110) == 73);
    assert(*(void **)(tlr + 0x1f8) == tlr + 0x200);
    slots[1] = slots[2] = arg;
    return NULL;
}
int main(void) {
    pthread_t t;
    for (int i = 0; i < 200; i++)
        if (pthread_create(&t, NULL, one, &t) || pthread_join(t, NULL)) return 2;
    return bytes != 200 * 9744 || frees != 600;
}
