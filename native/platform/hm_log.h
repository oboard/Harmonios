#pragma once

#if defined(__OHOS__)
#include <hilog/log.h>
#endif

// Unified Harmonios structured logging domain & category tags.
// Usage: HM_LOGI(HM_TAG_IPC, "xpc_wait pid=%{public}u port=0x%{public}x svc=%{public}s", pid, port, svc);
// Keep messages compact, single-line, and key=value formatted for grep/parsing.

#define HM_LOG_DOMAIN 0x484d

#define HM_TAG_BOOT  "HM/BOOT"
#define HM_TAG_VPM   "HM/VPM"
#define HM_TAG_IPC   "HM/IPC"
#define HM_TAG_DISP  "HM/DISP"
#define HM_TAG_NET   "HM/NET"
#define HM_TAG_AUDIO "HM/AUDIO"
#define HM_TAG_MEM   "HM/MEM"
#define HM_TAG_UI    "HM/UI"
#define HM_TAG_INPUT "HM/INPUT"
#define HM_TAG_KITS  "HM/KITS"
#define HM_TAG_CRASH "HM/CRASH"
#define HM_TAG_IOKIT "HM/IOKIT"

#if defined(__OHOS__)
#define HM_LOGD(tag, fmt, ...) OH_LOG_Print(LOG_APP, LOG_DEBUG, HM_LOG_DOMAIN, tag, fmt, ##__VA_ARGS__)
#define HM_LOGI(tag, fmt, ...) OH_LOG_Print(LOG_APP, LOG_INFO,  HM_LOG_DOMAIN, tag, fmt, ##__VA_ARGS__)
#define HM_LOGW(tag, fmt, ...) OH_LOG_Print(LOG_APP, LOG_WARN,  HM_LOG_DOMAIN, tag, fmt, ##__VA_ARGS__)
#define HM_LOGE(tag, fmt, ...) OH_LOG_Print(LOG_APP, LOG_ERROR, HM_LOG_DOMAIN, tag, fmt, ##__VA_ARGS__)
#else
#include <cstdio>
#define HM_LOGD(tag, fmt, ...) std::fprintf(stderr, "[D][%s] " fmt "\n", tag, ##__VA_ARGS__)
#define HM_LOGI(tag, fmt, ...) std::fprintf(stderr, "[I][%s] " fmt "\n", tag, ##__VA_ARGS__)
#define HM_LOGW(tag, fmt, ...) std::fprintf(stderr, "[W][%s] " fmt "\n", tag, ##__VA_ARGS__)
#define HM_LOGE(tag, fmt, ...) std::fprintf(stderr, "[E][%s] " fmt "\n", tag, ##__VA_ARGS__)
#endif
