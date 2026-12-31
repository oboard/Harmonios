#pragma once
#include <cstdint>
#include <string>

struct HmIosSimulatorConfig {
    std::string iosRoot;
    std::string hostFilesDir;
    uint32_t width = 1284;
    uint32_t height = 2778;
    uint32_t ppi = 458;
    uint32_t refreshHz = 120;
};

bool hm_ios_simulator_start(const HmIosSimulatorConfig &config, std::string &error);
void hm_ios_simulator_stop();
void hm_ios_simulator_touch(uint32_t finger, uint32_t phase, float normX, float normY, uint64_t timeNs);
void hm_ios_simulator_button(uint32_t usagePage, uint32_t usage, bool down, uint64_t timeNs);
void hm_ios_simulator_scroll(float dx, float dy, uint64_t timeNs);
void hm_ios_simulator_orientation(uint32_t orientation, uint64_t timeNs);
void hm_ios_simulator_motion(double ax, double ay, double az, double gx, double gy, double gz, uint64_t timeNs);
void hm_ios_simulator_set_battery(uint32_t percent, bool charging, bool external);
bool hm_ios_simulator_attach_app_window(uint32_t pid, uint64_t sessionHandle, const std::string &bundleId);
bool hm_ios_simulator_detach_app_window(uint32_t pid);
void hm_ios_simulator_set_active_projected_window(uint64_t sessionHandle);
void hm_ios_simulator_clear_active_projected_window(uint64_t sessionHandle);
bool hm_ios_simulator_open_app(const std::string &bundleId);
bool hm_ios_simulator_has_pending_open_app();
bool hm_ios_simulator_take_pending_open_app(std::string &outBundleId, uint64_t &outSequence);
std::string hm_ios_simulator_status_json();
std::string hm_ios_simulator_perf_json();
bool hm_ios_simulator_is_landscape();
