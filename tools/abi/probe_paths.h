// SPDX-License-Identifier: AGPL-3.0-only

#ifndef NDMS_ABI_PROBE_PATHS_H
#define NDMS_ABI_PROBE_PATHS_H

#include <stdio.h>

#ifdef _WIN32
#include <string.h>
#include <windows.h>
#include <wchar.h>

static inline FILE *probe_fopen(const char *path, const char *mode) {
    wchar_t wide_path[4096], wide_mode[8];
    // The engine and fixture paths use UTF-8, while narrow CRT paths use the active code page.
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide_path, 4096) ||
        !MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, mode, -1, wide_mode, 8))
        return NULL;
    return _wfopen(wide_path, wide_mode);
}
#else
#define probe_fopen fopen
#endif

static inline int probe_path_is_absolute(const char *path) {
    if (!path || !path[0]) return 0;
#ifdef _WIN32
    if (path[0] == '\\' && path[1] == '\\') return 1;
    return strchr("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ", path[0]) &&
           path[1] == ':' && (path[2] == '\\' || path[2] == '/');
#else
    return path[0] == '/';
#endif
}

#endif
