#include "sandbox.h"

#if defined(__linux__)

#include <cerrno>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef __NR_landlock_create_ruleset
#define __NR_landlock_create_ruleset 444
#endif
#ifndef __NR_landlock_restrict_self
#define __NR_landlock_restrict_self 446
#endif

namespace sc {

namespace {

// `struct landlock_ruleset_attr` of the Linux UAPI (`include/uapi/linux/landlock.h`). A right
// that is handled and has no rule is denied; a scope that is set is denied outside the
// sandbox. The kernel reads the first `size` bytes, so an older interface gets only the fields
// it knows.
struct RulesetAttr {
    uint64_t handledAccessFs;  // ABI 1
    uint64_t handledAccessNet; // ABI 4
    uint64_t scoped;           // ABI 6
};

// `LANDLOCK_CREATE_RULESET_VERSION`: with a null attribute, the call returns the ABI version.
constexpr uint32_t kCreateRulesetVersion = 1u << 0;

// File rights, by the ABI that adds them. ABI 1: execute, write a file, read a file, read a
// directory, remove a directory or file, and make a character device, directory, regular file,
// socket, fifo, block device or symbolic link (bits 0 to 12). ABI 2: link or rename a file
// into another directory (`REFER`, bit 13). ABI 3: truncate a file (`TRUNCATE`, bit 14). ABI 5:
// ioctl on a device (`IOCTL_DEV`, bit 15).
constexpr uint64_t kFsAbi1 = (1ull << 13) - 1;
constexpr uint64_t kFsRefer = 1ull << 13;
constexpr uint64_t kFsTruncate = 1ull << 14;
constexpr uint64_t kFsIoctlDev = 1ull << 15;

// Network rights of ABI 4: bind a TCP port (bit 0) and connect to one (bit 1).
constexpr uint64_t kNetAbi4 = (1ull << 2) - 1;

// Scopes of ABI 6: connect to an abstract unix socket (bit 0) and send a signal (bit 1)
// outside the sandbox.
constexpr uint64_t kScopeAbi6 = (1ull << 2) - 1;

} // namespace

std::string denyFileAccess() {
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0)
        return std::string("PR_SET_NO_NEW_PRIVS failed: ") + std::strerror(errno);
    long abi = syscall(__NR_landlock_create_ruleset, nullptr, 0, kCreateRulesetVersion);
    if (abi < 1)
        return std::string("Landlock is not available: ") + std::strerror(errno);
    RulesetAttr attr{kFsAbi1, 0, 0};
    std::size_t size = offsetof(RulesetAttr, handledAccessNet);
    if (abi >= 2) attr.handledAccessFs |= kFsRefer;
    if (abi >= 3) attr.handledAccessFs |= kFsTruncate;
    if (abi >= 4) {
        attr.handledAccessNet = kNetAbi4;
        size = offsetof(RulesetAttr, scoped);
    }
    if (abi >= 5) attr.handledAccessFs |= kFsIoctlDev;
    if (abi >= 6) {
        attr.scoped = kScopeAbi6;
        size = sizeof(RulesetAttr);
    }
    long fd = syscall(__NR_landlock_create_ruleset, &attr, size, 0);
    if (fd < 0)
        return std::string("landlock_create_ruleset failed: ") + std::strerror(errno);
    long rc = syscall(__NR_landlock_restrict_self, static_cast<int>(fd), 0);
    int err = errno;
    close(static_cast<int>(fd));
    if (rc != 0)
        return std::string("landlock_restrict_self failed: ") + std::strerror(err);
    return {};
}

} // namespace sc

#elif defined(__APPLE__)

#include <sandbox.h>

namespace sc {

namespace {

// A profile of the macOS sandbox that allows nothing: every operation that the kernel checks
// against the profile (opening, creating, removing or listing a path, executing, forking,
// signalling another process, network, IPC lookups) is denied from now on. Reads, writes and
// truncation of a descriptor that is already open are not checked again, so the output stays
// usable.
constexpr const char* kDenyAll = "(version 1)(deny default)";

} // namespace

std::string denyFileAccess() {
    char* error = nullptr;
    // `sandbox_init` is marked deprecated in the SDK but is the public entry point of the
    // macOS sandbox (sandbox(7)); no replacement takes a profile.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    int rc = sandbox_init(kDenyAll, 0, &error);
    if (rc != 0) {
        std::string why = std::string("sandbox_init failed: ") + (error ? error : "unknown");
        sandbox_free_error(error);
        return why;
    }
#pragma clang diagnostic pop
    return {};
}

} // namespace sc

#else

namespace sc {

std::string denyFileAccess() { return "no file system sandbox on this system"; }

} // namespace sc

#endif
