// Minimal macOS desktop shims so `native/graphics/metal_objc_bridge.cpp`
// links cleanly into `hm-emulator` without any HarmonyOS NDK dependencies.

#include "ca_renderer_state.h"
#include "../platform/execution_probe/session_state.h"

#include <cstdint>
#include <memory>
#include <string>

extern "C" {
uint64_t hm_emulator_resolve_guest_symbol(const char *name);
uint32_t hm_emulator_current_pid(void);

void GuestWaitLeave() {}
void GuestWaitEnter() {}

void hm_emulator_set_metal_process_info(uint32_t pid, const char *argv0) {
    auto &sess = hm::probe::CurrentSession();
    sess.logicalPid = static_cast<int32_t>(pid);
    sess.customArgv.clear();
    if (argv0 && argv0[0]) {
        sess.customArgv.emplace_back(argv0);
    }
}
} // extern "C"

namespace hm::graphics {
struct GuestSurfaceState {};
} // namespace hm::graphics

namespace hm::exec {
class InterpretedCodeRegistry {};
} // namespace hm::exec

namespace hm::probe {

GuestSessionState::GuestSessionState()
    : renderer(std::make_unique<hm::graphics::RendererSessionState>()),
      surface(std::make_unique<hm::graphics::GuestSurfaceState>()),
      interpRegistry(std::make_unique<hm::exec::InterpretedCodeRegistry>()),
      frameSchedule(nullptr) {}

GuestSessionState::~GuestSessionState() = default;

GuestSessionState &CurrentSession() noexcept {
    static GuestSessionState s_session;
    const uint32_t pid = hm_emulator_current_pid();
    if (pid != 0 && s_session.logicalPid == 0) {
        s_session.logicalPid = static_cast<int32_t>(pid);
    }
    return s_session;
}

void SyncCurrentGuestX18() {
    // On macOS arm64 guest TLS uses inline TLS trampolines / tpidrro_el0, not x18.
}

uint64_t GuestObjcRuntimeSymbol(const char *name) {
    return hm_emulator_resolve_guest_symbol(name);
}

} // namespace hm::probe
