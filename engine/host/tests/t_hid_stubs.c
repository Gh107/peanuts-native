// For building t_hid.c (and t_peanuts_padgate.c over it) on a Linux PC as if for Android: services hle_hid.c names that live in files the test does not link
#include <stdlib.h>
int plat_sort_stable(void *base, size_t n, size_t size, int (*cmp)(const void *, const void *)) { qsort(base, n, size, cmp); return 0; }
void dm_gfx_ctl_env(const char *key, const char *val) { (void)key; (void)val; }
int dm_gfx_ctl(const char *line) { (void)line; return 0; }
// host_os/touch.rs's touch history (hle_hid.c touch_states; t_touch_hist.c tests it): t_hid.c stands in for the rest of host_os/touch.rs, so it is not linked; no touch state here
int touch_history(void *s, int N, int n, void (*read)(void *, int)) { (void)s; (void)N; (void)n; (void)read; return 0; }
