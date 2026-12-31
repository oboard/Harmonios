#include "open_app_mailbox.h"

#include <atomic>
#include <cassert>
#include <iostream>
#include <thread>
#include <unordered_map>
#include <vector>

using harmonios::vpm_sim::OpenAppMailbox;

int main()
{
    OpenAppMailbox mailbox;
    std::string target;
    uint64_t seq = 0;
    assert(!mailbox.HasPending() && !mailbox.Take(target, seq));
    assert(mailbox.Publish("fixture.A") == 1);
    assert(mailbox.Publish("fixture.B") == 2);
    assert(mailbox.HasPending() && mailbox.Take(target, seq));
    assert(target == "fixture.B" && seq == 2);
    assert(!mailbox.HasPending() && !mailbox.Take(target, seq));
    // Same target must still dispatch for a later distinct request.
    assert(mailbox.Publish("fixture.B") == 3);
    assert(mailbox.Take(target, seq) && target == "fixture.B" && seq == 3);
    assert(!mailbox.Take(target, seq));

    // Producers may log after releasing the slot; join exact publication
    // receipts with the taken sequence, rather than assuming log order.
    constexpr int producers = 4;
    constexpr int perProducer = 10000;
    std::atomic<bool> start{false};
    std::atomic<int> finished{0};
    using Receipt = std::pair<uint64_t, std::string>;
    std::vector<std::vector<Receipt>> publications(producers);
    std::vector<Receipt> takes;
    std::vector<std::thread> threads;
    for (int i = 0; i < producers; ++i) {
        threads.emplace_back([&, i] {
            while (!start.load(std::memory_order_acquire)) std::this_thread::yield();
            for (int j = 0; j < perProducer; ++j) {
                auto payload = std::to_string(i) + ":" + std::to_string(j);
                const auto published = mailbox.Publish(payload);
                publications[i].emplace_back(published, payload);
                if (j % 7 == 0) std::this_thread::yield();
            }
            finished.fetch_add(1, std::memory_order_release);
        });
    }
    std::thread reader([&] {
        start.store(true, std::memory_order_release);
        while (finished.load(std::memory_order_acquire) != producers || mailbox.HasPending()) {
            if (mailbox.Take(target, seq)) takes.emplace_back(seq, target);
            else std::this_thread::yield();
        }
    });
    for (auto &thread : threads) thread.join();
    reader.join();
    std::unordered_map<uint64_t, std::string> bySequence;
    for (const auto &receipts : publications)
        for (const auto &r : receipts) assert(bySequence.emplace(r).second);
    assert(bySequence.size() == producers * perProducer);
    uint64_t previous = 3;
    for (const auto &r : takes) {
        assert(r.first > previous);
        assert(bySequence.at(r.first) == r.second);
        previous = r.first;
    }
    assert(previous == 3 + producers * perProducer);
    assert(!mailbox.HasPending() && !mailbox.Take(target, seq));
    std::cout << "Open app mailbox: latest wins, same-target reopen, coherent concurrent sequence passed\n";
}
