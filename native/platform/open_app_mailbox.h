#pragma once

#include <cstdint>
#include <mutex>
#include <string>

namespace harmonios::vpm_sim {

// A single, latest-wins request slot. The sequence and its payload must be
// published and taken in the same critical section. Taking is not a launch ACK.
class OpenAppMailbox {
public:
    uint64_t Publish(const std::string &target)
    {
        std::lock_guard<std::mutex> lock(mutex_);
        target_ = target;
        return ++published_;
    }

    bool HasPending()
    {
        std::lock_guard<std::mutex> lock(mutex_);
        return published_ != taken_;
    }

    bool Take(std::string &target, uint64_t &sequence)
    {
        std::lock_guard<std::mutex> lock(mutex_);
        if (published_ == taken_) return false;
        target = target_;
        sequence = published_;
        taken_ = published_;
        return !target.empty();
    }

private:
    std::mutex mutex_;
    std::string target_;
    uint64_t published_ = 0;
    uint64_t taken_ = 0;
};

} // namespace harmonios::vpm_sim
