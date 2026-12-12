// The C entry points Rust calls (src/sys.rs). Each wraps one call of the RandomX C API and catches every C++
// exception, so none unwinds into Rust; failures come back as a status or a null pointer.
//
// The pipelined hash calls (randomx_calculate_hash_first/next/last) set the floating-point rounding mode and, unlike
// randomx_calculate_hash, do not put it back: the wrappers here save the floating-point environment and restore it.
//
// ltr_rx_jit_probe tells whether this process may make memory executable at all. RandomX's own mprotect calls ignore
// failures (virtual_memory.c), so where a policy refuses executable memory (SELinux deny_execmem, some Android
// configurations) the JIT would crash at its first program instead of failing: the Rust side asks first and uses the
// interpreter when the answer is no.

#include <cfenv>
#include <cstddef>
#include <cstdint>
#include <cstring>

#include "randomx.h"

#if defined(__linux__)
#include <sys/mman.h>
#include <unistd.h>
#endif

namespace {

enum Status : int {
    kOk = 0,
    kFailed = 1,
};

// Saves the floating-point environment and restores it when it goes out of scope.
class FpGuard {
public:
    FpGuard() { std::fegetenv(&env_); }
    ~FpGuard() { std::fesetenv(&env_); }
    FpGuard(const FpGuard&) = delete;
    FpGuard& operator=(const FpGuard&) = delete;

private:
    std::fenv_t env_;
};

}  // namespace

extern "C" {

unsigned ltr_rx_recommended_flags(void) noexcept {
    try {
        return static_cast<unsigned>(randomx_get_flags());
    } catch (...) {
        return 0;
    }
}

int ltr_rx_jit_probe(void) noexcept {
#if defined(__linux__) && !defined(__APPLE__)
    try {
        const long page = sysconf(_SC_PAGESIZE);
        if (page <= 0) {
            return 0;
        }
        const size_t size = static_cast<size_t>(page);
        void* mem = mmap(nullptr, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (mem == MAP_FAILED) {
            return 0;
        }
        std::memset(mem, 0, size);
        const int executable = mprotect(mem, size, PROT_READ | PROT_EXEC) == 0 ? 1 : 0;
        munmap(mem, size);
        return executable;
    } catch (...) {
        return 0;
    }
#else
    // Windows lets a process make its own pages executable; macOS refuses the allocation itself when the JIT is not
    // allowed (MAP_JIT without the entitlement), and RandomX reports that as a failed allocation.
    return 1;
#endif
}

randomx_cache* ltr_rx_alloc_cache(unsigned flags) noexcept {
    try {
        return randomx_alloc_cache(static_cast<randomx_flags>(flags));
    } catch (...) {
        return nullptr;
    }
}

int ltr_rx_init_cache(randomx_cache* cache, const void* key, size_t key_len) noexcept {
    try {
        randomx_init_cache(cache, key, key_len);
        return kOk;
    } catch (...) {
        return kFailed;
    }
}

void ltr_rx_release_cache(randomx_cache* cache) noexcept {
    try {
        randomx_release_cache(cache);
    } catch (...) {
    }
}

randomx_dataset* ltr_rx_alloc_dataset(unsigned flags) noexcept {
    try {
        return randomx_alloc_dataset(static_cast<randomx_flags>(flags));
    } catch (...) {
        return nullptr;
    }
}

unsigned long ltr_rx_dataset_item_count(void) noexcept {
    try {
        return randomx_dataset_item_count();
    } catch (...) {
        return 0;
    }
}

int ltr_rx_init_dataset(randomx_dataset* dataset, randomx_cache* cache, unsigned long start,
                        unsigned long count) noexcept {
    try {
        randomx_init_dataset(dataset, cache, start, count);
        return kOk;
    } catch (...) {
        return kFailed;
    }
}

void ltr_rx_release_dataset(randomx_dataset* dataset) noexcept {
    try {
        randomx_release_dataset(dataset);
    } catch (...) {
    }
}

randomx_vm* ltr_rx_create_vm(unsigned flags, randomx_cache* cache, randomx_dataset* dataset) noexcept {
    try {
        return randomx_create_vm(static_cast<randomx_flags>(flags), cache, dataset);
    } catch (...) {
        return nullptr;
    }
}

int ltr_rx_vm_set_cache(randomx_vm* vm, randomx_cache* cache) noexcept {
    try {
        randomx_vm_set_cache(vm, cache);
        return kOk;
    } catch (...) {
        return kFailed;
    }
}

void ltr_rx_destroy_vm(randomx_vm* vm) noexcept {
    try {
        randomx_destroy_vm(vm);
    } catch (...) {
    }
}

int ltr_rx_hash(randomx_vm* vm, const void* input, size_t len, void* out) noexcept {
    try {
        FpGuard guard;
        randomx_calculate_hash(vm, input, len, out);
        return kOk;
    } catch (...) {
        return kFailed;
    }
}

int ltr_rx_hash_first(randomx_vm* vm, const void* input, size_t len) noexcept {
    try {
        FpGuard guard;
        randomx_calculate_hash_first(vm, input, len);
        return kOk;
    } catch (...) {
        return kFailed;
    }
}

int ltr_rx_hash_next(randomx_vm* vm, const void* next, size_t len, void* out) noexcept {
    try {
        FpGuard guard;
        randomx_calculate_hash_next(vm, next, len, out);
        return kOk;
    } catch (...) {
        return kFailed;
    }
}

int ltr_rx_hash_last(randomx_vm* vm, void* out) noexcept {
    try {
        FpGuard guard;
        randomx_calculate_hash_last(vm, out);
        return kOk;
    } catch (...) {
        return kFailed;
    }
}

}  // extern "C"
