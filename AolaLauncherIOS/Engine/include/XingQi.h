#pragma once
#include <stdint.h>
#include <stdbool.h>

// Single owner. All calls run on the main thread. Keep the CAMetalLayer alive
// through destroy. Strings are UTF-8, NUL-terminated and copied during the call.
// An empty callback with empty cookies selects the embedded offline scene.
void * _Nullable xq_create(void * _Nonnull layer, uint32_t width, uint32_t height,
                           const char * _Nonnull callback, const char * _Nonnull cookies,
                           const char * _Nonnull scriptCookies);
// 0 loading, 1 running, 2/3 show/hide keyboard, -1 entry, -2 engine, -3 sign in.
int32_t xq_frame(void * _Nonnull handle);
void xq_font(void * _Nonnull handle, const char * _Nonnull path);
void xq_resize(void * _Nonnull handle, uint32_t width, uint32_t height);
// 0 down, 1 move, 2 up, 3 cancelled. Coordinates in drawable pixels.
void xq_touch(void * _Nonnull handle, uint8_t phase, double x, double y);
void xq_text(void * _Nonnull handle, const char * _Nonnull text, bool enter);
void xq_pause(void * _Nonnull handle, bool paused);
void xq_destroy(void * _Nonnull handle);
