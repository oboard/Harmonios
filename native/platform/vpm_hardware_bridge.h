#pragma once

#include <cstddef>
#include <cstdint>
#include <string>

/// Host callback invoked when guest iOS changes display brightness (0.0..=1.0).
using HmVpmBrightnessCallback = void (*)(float brightness);

/// Initialize all VPM hardware bridges (Audio Output via OH_AudioRenderer,
/// Microphone Input via OH_AudioCapturer, Display Brightness, Bluetooth) and
/// register FFI callbacks with Rust `iokit_sim`. Safe to call multiple times.
void hm_vpm_hw_init();

/// Stop and release active OHAudio streams and unregister Rust FFI callbacks.
void hm_vpm_hw_shutdown();

// ---- Screen Brightness ----
void hm_vpm_hw_set_brightness_callback(HmVpmBrightnessCallback cb);
void hm_vpm_hw_set_host_brightness(float brightness);
float hm_vpm_hw_get_brightness(uint64_t *outSeq = nullptr);

// ---- Audio Output (OH_AudioRenderer) ----
int32_t hm_vpm_audio_output_start(uint32_t sampleRate, uint32_t channels);
void hm_vpm_audio_output_stop();
int32_t hm_vpm_audio_output_write(const uint8_t *pcm, size_t byteLen, uint32_t sampleRate, uint32_t channels);
void hm_vpm_audio_output_set_volume(float volume);

// ---- Microphone Input (OH_AudioCapturer) ----
void hm_vpm_hw_set_mic_permission(bool granted);
bool hm_vpm_hw_is_mic_permission_granted();
int32_t hm_vpm_audio_input_start(uint32_t sampleRate, uint32_t channels);
void hm_vpm_audio_input_stop();
int32_t hm_vpm_audio_input_read(uint8_t *outBuf, size_t capBytes);

// ---- Camera (OHOS Camera NDK) ----
void hm_vpm_hw_set_camera_permission(bool granted);
bool hm_vpm_hw_is_camera_permission_granted();

// ---- Bluetooth ----
void hm_vpm_hw_set_bluetooth_state(uint32_t cbManagerState, bool poweredOn);
uint32_t hm_vpm_hw_get_bluetooth_state();
void hm_vpm_hw_bt_add_le_adv(
    const uint8_t *addr6,
    uint8_t addrType,
    bool connectable,
    int32_t rssi,
    const uint8_t *data,
    size_t dataLen);
void hm_vpm_hw_bt_add_classic_device(
    const uint8_t *addr6,
    uint32_t cod,
    int32_t rssi,
    const char *name,
    size_t nameLen);
uint32_t hm_vpm_hw_bt_scan_want_state();

// ---- Wi-Fi ----
void hm_vpm_hw_set_wifi_report(
    bool powered,
    bool associated,
    int32_t rssi,
    uint32_t frequency,
    uint32_t linkSpeed,
    uint8_t security,
    const char *ssid,
    const uint8_t *bssid6);
void hm_vpm_hw_get_wifi_status(bool *outPowered, bool *outAssociated, int32_t *outRssi);
void hm_vpm_hw_set_wifi_scan_lines(const char *lines, size_t len);
uint64_t hm_vpm_hw_wifi_scan_request_seq();

// ---- Battery & Cellular (host status bar passthrough) ----
void hm_vpm_hw_set_battery(uint32_t percent, bool charging, bool external);
void hm_vpm_hw_get_battery(uint32_t *outPercent, bool *outCharging, bool *outExternal);
void hm_vpm_hw_set_cellular(
    bool inService,
    uint32_t bars,
    uint32_t dataNetworkType,
    const char *carrierName);
void hm_vpm_hw_get_cellular(
    bool *outInService,
    uint32_t *outBars,
    uint32_t *outDataNetworkType,
    std::string &outCarrier);

/// Returns a JSON object fragment describing current hardware bridge state.
std::string hm_vpm_hw_status_json();
