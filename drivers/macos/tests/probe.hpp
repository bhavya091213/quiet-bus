// Counts lock and system log calls made anywhere in the process, including by
// system libraries. Works by linking a library that dyld uses to replace them.
#pragma once

#include <atomic>

namespace probe {

extern std::atomic<bool> countLocks;
extern std::atomic<int> locks;
extern std::atomic<int> logMessages;

} // namespace probe
