#pragma once
#include <desktop_stub_note.h>
#define PROP_VALUE_MAX 92
static inline int __system_property_get(const char *key, char *value) {
    (void)key;
    desktop_stub_note("__system_property_get");
    if (value) value[0] = 0;
    return 0;
}
