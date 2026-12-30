#ifndef harmonios_H
#define harmonios_H
#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>
#include "harmonios/runtime.h"

#ifdef __cplusplus
extern "C" {
#endif
typedef struct {
    uint64_t slice_offset;
    uint64_t slice_size;
    uint64_t entry_offset;
} HmProbePlan;
typedef struct HmProcess HmProcess;
struct HMRuntimeContext { HmProcess *process; };
typedef struct {
    int64_t number;
    uint64_t arguments[8];
    uint64_t result[2];
    uint64_t nzcv;
} HmDarwinTrap;
typedef struct {
    uint64_t x[29];
    uint64_t fp;
    uint64_t lr;
    uint64_t sp;
    uint64_t pc;
    uint32_t cpsr;
    uint32_t flags;
} HmDynamicThreadState;
typedef struct {
    uint64_t id;
    uint32_t port;
    uint32_t slot;
    HmDynamicThreadState state;
} HmDynamicThreadStart;
HmProcess *hm_process_create(uint32_t pid, uint32_t parent_pid, uint64_t thread_id);
void hm_process_set_executable(HmProcess *process, const char *path, size_t length);
void hm_process_set_main_stack(HmProcess *process, uint64_t stack_top, uint64_t stack_size);
void hm_process_set_display(HmProcess *process, uint32_t width, uint32_t height,
    float scale, float native_scale);
void hm_process_set_display_refresh_rate(HmProcess *process, uint32_t hz);
float hm_process_display_scale(const HmProcess *process);
uint32_t hm_process_attach_thread(const HmProcess *process, uint64_t thread_id, uint64_t tsd);
void hm_process_detach_thread(const HmProcess *process);
uint64_t hm_process_tsd_base(const HmProcess *process);
size_t hm_process_core_animation_diagnostics(const HmProcess *, uint64_t *, size_t);
uint64_t hm_process_resume_pc(const HmProcess *process, uint64_t pc);
bool hm_process_get_bsdthread_registration(const HmProcess *process, uint64_t *thread_start, uint64_t *wq_thread, uint64_t *tsd_offset, uint64_t *dispatchqueue_offset);
bool hm_process_pthread_layout(const HmProcess *process, uint32_t *size_and_mach_offset);
bool hm_process_pop_root_thread(const HmProcess *process, uint32_t *priority);
void hm_process_finish_workloop(const HmProcess *process, uint64_t workloop);
bool hm_process_pop_workloop_event(const HmProcess *process, uint8_t *event72);
bool hm_process_pop_dynamic_thread(const HmProcess *process, uint32_t slot, HmDynamicThreadStart *out);
uint32_t hm_process_attach_dynamic_thread(const HmProcess *process, uint32_t slot, uint64_t tsd);
void hm_process_finish_dynamic_thread(const HmProcess *process, uint32_t slot);
typedef uint32_t (*HmDynamicThreadValidator)(const void *, uint64_t pc, uint64_t sp, uint32_t flags);
void hm_process_set_dynamic_thread_validator(HmProcess *process, HmDynamicThreadValidator callback);
typedef uint32_t (*HmVmProtect)(const void *, uint64_t, uint64_t, uint32_t, uint32_t);
void hm_process_set_vm_protect(HmProcess *process, HmVmProtect callback, const void *context);
typedef uint32_t (*HmGetEntropy)(const void *, uint64_t, uint64_t);
void hm_process_set_getentropy(HmProcess *process, HmGetEntropy callback);
typedef uint32_t (*HmCopyOut)(const void *, uint64_t, const uint8_t *, size_t);
typedef uint32_t (*HmCopyIn)(const void *, uint64_t, uint8_t *, size_t);
void hm_process_set_memory(HmProcess *process, HmCopyIn read, HmCopyOut write, uint64_t cache_base);
typedef uint32_t (*HmClock)(const void *, uint32_t, uint64_t *);
typedef void (*HmConsole)(const void *, uint32_t, const uint8_t *, size_t);
void hm_process_set_console(HmProcess *process, HmConsole callback);
void hm_process_set_clock(HmProcess *process, HmClock callback);
typedef uint32_t (*HmVmMap)(const void *, uint64_t *, uint64_t, uint64_t, uint32_t, uint32_t);
void hm_process_set_vm_map(HmProcess *process, HmVmMap callback);
typedef uint32_t (*HmMapFile)(const void *, uint64_t *, uint64_t, uint32_t, uint32_t, int32_t, uint64_t);
void hm_process_set_map_file(HmProcess *process, HmMapFile callback);
typedef uint32_t (*HmAotMapFile)(const void *, uint64_t *, uint64_t, uint32_t, uint32_t, int32_t, uint64_t);
void hm_process_set_aot_map_file(HmProcess *process, HmAotMapFile callback);
typedef uint32_t (*HmFcntl)(const void *, int32_t, uint32_t, uint64_t);
void hm_process_set_fcntl(HmProcess *process, HmFcntl callback);
typedef uint32_t (*HmVmRemap)(const void *, uint64_t *, uint64_t, uint64_t, uint32_t,
    uint64_t, uint32_t, uint32_t *, uint32_t *, uint32_t);
void hm_process_set_vm_remap(HmProcess *process, HmVmRemap callback);
typedef uint32_t (*HmVmDeallocate)(const void *, uint64_t, uint64_t);
void hm_process_set_vm_deallocate(HmProcess *process, HmVmDeallocate callback);
typedef uint32_t (*HmOpen)(const void *, int32_t, const uint8_t *, size_t, uint32_t, uint32_t, int32_t *);
typedef uint32_t (*HmClose)(const void *, int32_t);
typedef uint32_t (*HmDuplicate)(const void *, int32_t, int32_t *);
void hm_process_set_files(HmProcess *process, HmOpen open, HmClose close, HmDuplicate duplicate);
typedef uint32_t (*HmReadDirectory)(const void *, int32_t, uint8_t *, size_t, size_t *, int64_t *);
void hm_process_set_directory_reader(HmProcess *process, HmReadDirectory read);
typedef uint32_t (*HmXattr)(const void *, uint32_t, int32_t, const uint8_t *, size_t,
    const uint8_t *, size_t, uint8_t *, size_t, uint32_t, size_t *);
void hm_process_set_xattr(HmProcess *process, HmXattr callback);
// C ABI network address. Port is in host byte order; IPv4 address[0..3]
// contains network-order bytes. family is Darwin AF_INET=2 or AF_INET6=30.
typedef struct {
    uint8_t family;
    uint8_t address[16];
    uint16_t port;
    uint32_t scope_id;
} HmNetAddress;
// Each send/receive callback performs one POSIX operation and sets *count=0
// whenever it returns a nonzero Darwin errno. Socket creation/close/drain uses
// the common HmClose ABI; hm_process_set_files is therefore also required.
typedef uint32_t (*HmNetSocketCreate)(const void *, uint32_t, uint32_t, uint32_t, int32_t *);
typedef uint32_t (*HmNetConnect)(const void *, int32_t, const HmNetAddress *);
typedef uint32_t (*HmNetSend)(const void *, int32_t, const uint8_t *, size_t,
    uint32_t, const HmNetAddress *, size_t *);
typedef uint32_t (*HmNetReceive)(const void *, int32_t, uint8_t *, size_t,
    uint32_t, HmNetAddress *, size_t *);
typedef uint32_t (*HmNetShutdown)(const void *, int32_t, uint32_t);
typedef uint32_t (*HmNetFcntl)(const void *, int32_t, uint32_t, uint64_t, uint64_t *);
void hm_process_set_network(HmProcess *process, HmNetSocketCreate create,
    HmNetConnect connect, HmNetSend send, HmNetReceive receive,
    HmNetShutdown shutdown, HmNetFcntl fcntl);
// Stable readiness record. Event bits use Darwin POLLIN/POLLPRI/POLLOUT and
// POLLERR/POLLHUP/POLLNVAL values; Native translates host poll flags explicitly.
// data is the FIONREAD byte count for read results and a capacity hint for write.
// reserved is zero for regular poll/select. An ordinary kqueue READ probe may
// request a TCP receive shutdown observation; Native returns the distinct
// output marker or zero when unavailable. No guest poll bits are changed.
#define HM_NET_POLL_WANT_TCP_READ_SHUTDOWN 0x484d0001u
#define HM_NET_POLL_TCP_READ_SHUTDOWN 1u
typedef struct {
    int32_t descriptor;
    uint32_t events;
    uint32_t revents;
    uint32_t reserved;
    int64_t data;
} HmNetPollFd;
// socket_error returns the pending SO_ERROR value as a positive Darwin errno.
// A successful read (including a pending socket error) returns outer status 0.
typedef uint32_t (*HmNetSocketError)(const void *, int32_t, int32_t *);
// Poll performs one host wait. It sets ready_count=0 on every error and reports
// the number of entries with nonzero revents on success.
typedef uint32_t (*HmNetPoll)(const void *, HmNetPollFd *, size_t, int32_t, uint32_t *);
void hm_process_set_network_readiness(HmProcess *process,
    HmNetSocketError socket_error, HmNetPoll poll);
typedef uint32_t (*HmFileRead)(const void *, int32_t, uint8_t *, size_t, int64_t, size_t *);
typedef uint32_t (*HmFileReadInto)(const void *, int32_t, uint64_t, size_t, int64_t, size_t *);
typedef uint32_t (*HmFileSeek)(const void *, int32_t, int64_t, uint32_t, int64_t *);
void hm_process_set_file_io(HmProcess *process, HmFileRead read, HmFileSeek seek);
void hm_process_set_file_read_into(HmProcess *process, HmFileReadInto read);
typedef uint32_t (*HmFileWrite)(const void *, int32_t, const uint8_t *, size_t, int64_t, size_t *);
typedef uint32_t (*HmFileMutate)(const void *, uint32_t, const uint8_t *, size_t,
    const uint8_t *, size_t, uint32_t);
typedef uint32_t (*HmFileReadlink)(const void *, const uint8_t *, size_t, uint8_t *, size_t, size_t *);
typedef uint32_t (*HmFileSync)(const void *, int32_t);
typedef uint32_t (*HmFileTruncate)(const void *, int32_t, uint64_t);
void hm_process_set_file_mutation(HmProcess *process, HmFileWrite write, HmFileMutate mutate, HmFileSync sync);
void hm_process_set_file_readlink(HmProcess *process, HmFileReadlink readlink);
void hm_process_set_file_truncate(HmProcess *process, HmFileTruncate truncate);
typedef uint32_t (*HmFileStat)(const void *, int32_t, const uint8_t *, size_t,
    uint32_t, uint8_t *, size_t);
void hm_process_set_file_stat(HmProcess *process, HmFileStat callback);
typedef uint32_t (*HmCodeSignatureBlob)(const void *, uint32_t, uint64_t, uint64_t);
void hm_process_set_code_signature(HmProcess *process, HmCodeSignatureBlob callback);
typedef uint32_t (*HmResolveFileId)(const void *, uint64_t, uint64_t, uint8_t *, size_t *);
void hm_process_set_resolve_file_id(HmProcess *process, HmResolveFileId callback);
void hm_process_set_wait_hooks(HmProcess *process, void (*leave)(void), void (*enter)(void));
void hm_process_save_current_thread_state(const HmProcess *process, const HmDynamicThreadState *state);
void hm_process_stop_threads(const HmProcess *process);
bool hm_process_is_stopping(const HmProcess *process);
// Eight coherent counts: live/queued/granted/tokens/waits/signals/last wait/last signal.
size_t hm_process_semaphore_snapshot(const HmProcess *, uint64_t *, size_t);
bool hm_process_scene_event_generations(const HmProcess *, uint64_t *, size_t);
uint64_t hm_process_timer_arm_count(const HmProcess *);
bool hm_process_timer_probe(uint64_t *, size_t);
bool hm_process_timer_cancels(const HmProcess *, uint64_t *, size_t);
bool hm_process_net_stats(const HmProcess *, uint64_t *, size_t);
uint64_t hm_process_net_stage(const HmProcess *);
void hm_process_destroy(HmProcess *process);
int32_t hm_darwin_dispatch(const HmProcess *process, HmDarwinTrap *frame);
int32_t hm_build_boot_stack(uint8_t *stack, size_t len, uint64_t header,
    const char *executable, uint64_t *stack_pointer);
int32_t hm_build_boot_stack_with_data(uint8_t *stack, size_t len, uint64_t header,
    const char *executable, uint64_t *stack_pointer, bool data_mount);
int32_t hm_build_boot_stack_with_args(uint8_t *stack, size_t len, uint64_t header,
    const char *executable, const char *const *extra_argv, size_t extra_argc,
    uint64_t *stack_pointer, bool data_mount);
int32_t hm_build_boot_stack_full(uint8_t *stack, size_t len, uint64_t header,
    const char *executable, const char *const *argv, size_t argc,
    const char *const *envp, size_t envc, uint64_t *stack_pointer);
typedef uint64_t (*HmSignPointer)(uint64_t pointer, uint64_t storage,
    uint16_t diversity, uint8_t key, uint8_t address_diversity);
int32_t hm_apply_bootstrap_rebases(const uint8_t *original, size_t len,
    uint8_t *mapped, size_t span, HmSignPointer sign, uint64_t *count);
int32_t hm_reset_bootstrap_data(const uint8_t *original, size_t len, uint8_t *mapped, size_t span);
int32_t hm_reset_app_data(const uint8_t *original, size_t len, uint8_t *mapped, size_t span);
const char *hm_runtime_greeting(void);
int32_t hm_probe_plan(const uint8_t *data, size_t len, HmProbePlan *out);
int32_t hm_validate_aot_image(const uint8_t *original, size_t len,
    const uint8_t *mapped, size_t span, uint64_t *entry_offset);
char *hm_inspect_json(const char *executable_path, const char *sysroot_path);
void hm_string_free(char *value);
#ifdef __cplusplus
}
#endif
#endif
