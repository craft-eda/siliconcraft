#include "sandbox.h"

#include <cerrno>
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

// The first field of `struct landlock_ruleset_attr`: the rights that the ruleset handles. A
// right that is handled and has no rule is denied.
struct RulesetAttr {
    uint64_t handledAccessFs;
};

// The 13 rights of the first version of the interface: execute, write a file, read a file,
// read a directory, remove a directory or file, and make a character device, directory,
// regular file, socket, fifo, block device or symbolic link.
constexpr uint64_t kAllFsRights = (1ull << 13) - 1;

} // namespace

std::string denyFileAccess() {
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0)
        return std::string("PR_SET_NO_NEW_PRIVS failed: ") + std::strerror(errno);
    RulesetAttr attr{kAllFsRights};
    long fd = syscall(__NR_landlock_create_ruleset, &attr, sizeof(attr), 0);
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
