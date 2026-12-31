#pragma once

#if defined(__OHOS__)
#include <hilog/log.h>
#elif defined(__ANDROID__)
#include <android/log.h>
#include <cstdarg>
#include <cstddef>
#include <cstdio>
#include <cstring>

#ifndef LOG_APP
#define LOG_APP 0
#endif
#ifndef LOG_DEBUG
#define LOG_DEBUG ANDROID_LOG_DEBUG
#endif
#ifndef LOG_INFO
#define LOG_INFO ANDROID_LOG_INFO
#endif
#ifndef LOG_WARN
#define LOG_WARN ANDROID_LOG_WARN
#endif
#ifndef LOG_ERROR
#define LOG_ERROR ANDROID_LOG_ERROR
#endif
#ifndef LOG_FATAL
#define LOG_FATAL ANDROID_LOG_FATAL
#endif

static inline int OH_LOG_Print(int /*type*/, int level, unsigned int /*domain*/,
    const char *tag, const char *fmt, ...)
{
    if (!fmt) return 0;
    va_list ap;
    va_start(ap, fmt);
    const char *effectiveTag = (tag && tag[0]) ? tag : "Harmonios";
    int rc = 0;
    if (!std::strstr(fmt, "%{")) {
        rc = __android_log_vprint(level, effectiveTag, fmt, ap);
    } else {
        char sanitized[1024];
        size_t out = 0;
        for (const char *p = fmt; *p && out + 1 < sizeof(sanitized); ) {
            if (p[0] == '%' && p[1] == '{') {
                const char *close = std::strchr(p + 2, '}');
                if (close && (close - p) <= 12) {
                    sanitized[out++] = '%';
                    p = close + 1;
                    continue;
                }
            }
            sanitized[out++] = *p++;
        }
        sanitized[out] = '\0';
        rc = __android_log_vprint(level, effectiveTag, sanitized, ap);
    }
    va_end(ap);
    return rc;
}

#ifndef OH_LOG_DEBUG
#define OH_LOG_DEBUG(type, ...) OH_LOG_Print((type), LOG_DEBUG, LOG_DOMAIN, LOG_TAG, __VA_ARGS__)
#endif
#ifndef OH_LOG_INFO
#define OH_LOG_INFO(type, ...) OH_LOG_Print((type), LOG_INFO, LOG_DOMAIN, LOG_TAG, __VA_ARGS__)
#endif
#ifndef OH_LOG_WARN
#define OH_LOG_WARN(type, ...) OH_LOG_Print((type), LOG_WARN, LOG_DOMAIN, LOG_TAG, __VA_ARGS__)
#endif
#ifndef OH_LOG_ERROR
#define OH_LOG_ERROR(type, ...) OH_LOG_Print((type), LOG_ERROR, LOG_DOMAIN, LOG_TAG, __VA_ARGS__)
#endif
#ifndef OH_LOG_FATAL
#define OH_LOG_FATAL(type, ...) OH_LOG_Print((type), LOG_FATAL, LOG_DOMAIN, LOG_TAG, __VA_ARGS__)
#endif
#else
#include <cstdarg>
#include <cstdio>

#ifndef LOG_APP
#define LOG_APP 0
#endif
#ifndef LOG_DEBUG
#define LOG_DEBUG 3
#endif
#ifndef LOG_INFO
#define LOG_INFO 4
#endif
#ifndef LOG_WARN
#define LOG_WARN 5
#endif
#ifndef LOG_ERROR
#define LOG_ERROR 6
#endif
#ifndef LOG_FATAL
#define LOG_FATAL 7
#endif

static inline int OH_LOG_Print(int /*type*/, int /*level*/, unsigned int /*domain*/,
    const char *tag, const char *fmt, ...)
{
    if (!fmt) return 0;
    // Strip HarmonyOS hilog `{public}` / `{private}` format qualifiers on desktop.
    char clean[1024];
    size_t out = 0;
    for (size_t i = 0; fmt[i] != '\0' && out + 1 < sizeof(clean);) {
        if (fmt[i] == '%') {
            clean[out++] = fmt[i++];
            if (fmt[i] == '{') {
                size_t j = i + 1;
                while (fmt[j] != '\0' && fmt[j] != '}') ++j;
                if (fmt[j] == '}') {
                    i = j + 1;
                }
            }
        } else {
            clean[out++] = fmt[i++];
        }
    }
    clean[out] = '\0';
    va_list ap;
    va_start(ap, fmt);
    std::fprintf(stderr, "[%s] ", (tag && tag[0]) ? tag : "Harmonios");
    int rc = std::vfprintf(stderr, clean, ap);
    std::fprintf(stderr, "\n");
    va_end(ap);
    return rc;
}
#endif
