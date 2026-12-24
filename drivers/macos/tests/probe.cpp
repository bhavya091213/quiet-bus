#include "probe.hpp"

#include <os/lock.h>
#include <pthread.h>
#include <syslog.h>

#include <cstdarg>

namespace probe {

std::atomic<bool> countLocks{false};
std::atomic<int> locks{0};
std::atomic<int> logMessages{0};

} // namespace probe

namespace {

void CountLock()
{
    if (probe::countLocks.load()) {
        probe::locks.fetch_add(1);
    }
}

int MutexLock(pthread_mutex_t* mutex)
{
    CountLock();
    return pthread_mutex_lock(mutex);
}
int MutexTryLock(pthread_mutex_t* mutex)
{
    CountLock();
    return pthread_mutex_trylock(mutex);
}
int ReadLock(pthread_rwlock_t* lock)
{
    CountLock();
    return pthread_rwlock_rdlock(lock);
}
int WriteLock(pthread_rwlock_t* lock)
{
    CountLock();
    return pthread_rwlock_wrlock(lock);
}
void UnfairLock(os_unfair_lock_t lock)
{
    CountLock();
    os_unfair_lock_lock(lock);
}

// Counted but not passed on, so tests never write to the real system log.
void Log(int, const char*, ...)
{
    probe::logMessages.fetch_add(1);
}
void LogList(int, const char*, va_list)
{
    probe::logMessages.fetch_add(1);
}

struct Replacement {
    const void* with;
    const void* original;
};

template <class Function>
const void* Address(Function* function)
{
    return reinterpret_cast<const void*>(function);
}

__attribute__((used, section("__DATA,__interpose"))) const Replacement replacements[] = {
    {Address(MutexLock), Address(pthread_mutex_lock)},
    {Address(MutexTryLock), Address(pthread_mutex_trylock)},
    {Address(ReadLock), Address(pthread_rwlock_rdlock)},
    {Address(WriteLock), Address(pthread_rwlock_wrlock)},
    {Address(UnfairLock), Address(os_unfair_lock_lock)},
    {Address(Log), Address(syslog)},
    {Address(LogList), Address(vsyslog)},
};

} // namespace
