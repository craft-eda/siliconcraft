#include "sandbox.h"

#if defined(__linux__)

#include <cerrno>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <fcntl.h>
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <ostream>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <vector>

#ifndef __NR_landlock_create_ruleset
#define __NR_landlock_create_ruleset 444
#endif
#ifndef __NR_landlock_restrict_self
#define __NR_landlock_restrict_self 446
#endif
#ifndef __NR_statx
#if defined(__x86_64__)
#define __NR_statx 332
#elif defined(__aarch64__)
#define __NR_statx 291
#endif
#endif
#ifndef __NR_seccomp
#if defined(__x86_64__)
#define __NR_seccomp 317
#elif defined(__aarch64__)
#define __NR_seccomp 277
#endif
#endif

namespace sc {

namespace {

// ---------------------------------------------------------------------------------------
// Landlock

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

// Applies the empty ruleset for the Landlock ABI `abi` (1 or later).
std::string landlock(long abi) {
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
    if (fd < 0) return std::string("landlock_create_ruleset failed: ") + std::strerror(errno);
    long rc = syscall(__NR_landlock_restrict_self, static_cast<int>(fd), 0);
    int err = errno;
    close(static_cast<int>(fd));
    if (rc != 0) return std::string("landlock_restrict_self failed: ") + std::strerror(err);
    return {};
}

// ---------------------------------------------------------------------------------------
// Seccomp

#if defined(__x86_64__)
constexpr uint32_t kArch = AUDIT_ARCH_X86_64;
// The x32 ABI enters the same table with this bit set in the number.
constexpr uint32_t kX32Bit = 0x40000000u;
#elif defined(__aarch64__)
constexpr uint32_t kArch = AUDIT_ARCH_AARCH64;
#endif

// The numbers from 424 on are the same on every architecture (`scripts/syscall.tbl` of Linux).
// The C library headers of an older system may lack them.
constexpr long kOpenTree = 428, kMoveMount = 429, kFsopen = 430, kFsconfig = 431, kFsmount = 432,
               kFspick = 433, kOpenat2 = 437, kFaccessat2 = 439, kMountSetattr = 442,
               kFchmodat2 = 452, kStatmount = 457, kListmount = 458, kSetxattrat = 463,
               kGetxattrat = 464, kListxattrat = 465, kRemovexattrat = 466, kOpenTreeAttr = 467;
constexpr long kIoUringSetup = 425, kIoUringEnter = 426, kIoUringRegister = 427,
               kPidfdGetfd = 438;
// The last number this filter knows. A larger one is a system call of a later kernel, which
// the filter cannot judge: it fails with `ENOSYS`, as on a kernel without it.
constexpr long kLastKnown = 467;

// `AT_EMPTY_PATH` of `<fcntl.h>`: the call works on the descriptor, as `fstat` does.
constexpr uint32_t kAtEmptyPath = 0x1000;

// The system calls that fail with `EACCES`: every call that opens, creates, executes, removes,
// links, renames, truncates, changes or probes a path, mounts, watches a path, opens a file by
// handle, runs `io_uring` (whose operations open files without a system call), opens a pinned
// BPF object by path (`bpf`), takes a descriptor or memory of another process (`ptrace`,
// `process_vm_readv`, `process_vm_writev`, `pidfd_getfd`; Landlock scopes these itself), and
// every socket. The calls that work on a descriptor (`read`, `write`, `fstat`, `ftruncate`,
// `fchmod`, ...) stay.
std::vector<long> deniedCalls() {
    std::vector<long> v = {
        __NR_openat, kOpenat2, __NR_execve, __NR_execveat, __NR_faccessat, kFaccessat2,
        __NR_readlinkat, __NR_mkdirat, __NR_mknodat, __NR_unlinkat, __NR_symlinkat,
        __NR_linkat, __NR_renameat2, __NR_truncate, __NR_chdir, __NR_chroot, __NR_statfs,
        __NR_fchmodat, kFchmodat2, __NR_fchownat, __NR_utimensat, __NR_setxattr,
        __NR_lsetxattr, __NR_getxattr, __NR_lgetxattr, __NR_listxattr, __NR_llistxattr,
        __NR_removexattr, __NR_lremovexattr, kSetxattrat, kGetxattrat, kListxattrat,
        kRemovexattrat, __NR_mount, __NR_umount2, __NR_pivot_root, __NR_swapon,
        __NR_swapoff, __NR_acct, __NR_quotactl, kOpenTree, kMoveMount, kFsopen, kFsconfig,
        kFsmount, kFspick, kMountSetattr, kStatmount, kListmount, kOpenTreeAttr,
        __NR_name_to_handle_at, __NR_open_by_handle_at, __NR_inotify_add_watch,
        __NR_fanotify_mark, kIoUringSetup, kIoUringEnter, kIoUringRegister, __NR_bpf,
        __NR_ptrace, __NR_process_vm_readv, __NR_process_vm_writev, kPidfdGetfd, __NR_socket,
        __NR_connect, __NR_bind,
    };
    // The older calls that only some architectures have (aarch64 has none of them).
#ifdef __NR_open
    v.push_back(__NR_open);
#endif
#ifdef __NR_creat
    v.push_back(__NR_creat);
#endif
#ifdef __NR_stat
    v.push_back(__NR_stat);
#endif
#ifdef __NR_lstat
    v.push_back(__NR_lstat);
#endif
#ifdef __NR_access
    v.push_back(__NR_access);
#endif
#ifdef __NR_readlink
    v.push_back(__NR_readlink);
#endif
#ifdef __NR_mkdir
    v.push_back(__NR_mkdir);
#endif
#ifdef __NR_mknod
    v.push_back(__NR_mknod);
#endif
#ifdef __NR_unlink
    v.push_back(__NR_unlink);
#endif
#ifdef __NR_rmdir
    v.push_back(__NR_rmdir);
#endif
#ifdef __NR_symlink
    v.push_back(__NR_symlink);
#endif
#ifdef __NR_link
    v.push_back(__NR_link);
#endif
#ifdef __NR_rename
    v.push_back(__NR_rename);
#endif
#ifdef __NR_renameat
    v.push_back(__NR_renameat);
#endif
#ifdef __NR_chmod
    v.push_back(__NR_chmod);
#endif
#ifdef __NR_chown
    v.push_back(__NR_chown);
#endif
#ifdef __NR_lchown
    v.push_back(__NR_lchown);
#endif
#ifdef __NR_utime
    v.push_back(__NR_utime);
#endif
#ifdef __NR_utimes
    v.push_back(__NR_utimes);
#endif
#ifdef __NR_futimesat
    v.push_back(__NR_futimesat);
#endif
#ifdef __NR_uselib
    v.push_back(__NR_uselib);
#endif
    return v;
}

// The calls that are allowed only with `AT_EMPTY_PATH` in their flags (the argument index):
// with it they read the descriptor, as `fstat` of the C library does. The filter cannot read
// the path, so a call with the flag and a path that is not empty passes; only code of the
// worker could make it, never the RTL, and the worker makes none.
struct FlagCall {
    long nr;
    unsigned flagsArg;
};

std::vector<FlagCall> emptyPathCalls() { return {{__NR_newfstatat, 3}, {__NR_statx, 2}}; }

sock_filter stmt(uint16_t code, uint32_t k) { return BPF_STMT(code, k); }
sock_filter jump(uint16_t code, uint32_t k, uint8_t jt, uint8_t jf) {
    return BPF_JUMP(code, k, jt, jf);
}

// The filter program. Every branch is a test of the number followed by its return, so no jump
// is longer than three instructions.
std::vector<sock_filter> program() {
    const uint32_t deny = SECCOMP_RET_ERRNO | (EACCES & SECCOMP_RET_DATA);
    const uint32_t unknown = SECCOMP_RET_ERRNO | (ENOSYS & SECCOMP_RET_DATA);
    std::vector<sock_filter> p;
    // A call of another architecture (the 32-bit entry of x86_64 among them) ends the process.
    p.push_back(stmt(BPF_LD | BPF_W | BPF_ABS, offsetof(seccomp_data, arch)));
    p.push_back(jump(BPF_JMP | BPF_JEQ | BPF_K, kArch, 1, 0));
    p.push_back(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
    p.push_back(stmt(BPF_LD | BPF_W | BPF_ABS, offsetof(seccomp_data, nr)));
#if defined(__x86_64__)
    p.push_back(jump(BPF_JMP | BPF_JGE | BPF_K, kX32Bit, 0, 1));
    p.push_back(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
#endif
    for (long nr : deniedCalls()) {
        p.push_back(jump(BPF_JMP | BPF_JEQ | BPF_K, static_cast<uint32_t>(nr), 0, 1));
        p.push_back(stmt(BPF_RET | BPF_K, deny));
    }
    for (FlagCall c : emptyPathCalls()) {
        // The low word of the flags (an `int`; both architectures are little endian).
        p.push_back(jump(BPF_JMP | BPF_JEQ | BPF_K, static_cast<uint32_t>(c.nr), 0, 4));
        p.push_back(stmt(BPF_LD | BPF_W | BPF_ABS,
                         static_cast<uint32_t>(offsetof(seccomp_data, args) + 8 * c.flagsArg)));
        p.push_back(jump(BPF_JMP | BPF_JSET | BPF_K, kAtEmptyPath, 0, 1));
        p.push_back(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
        p.push_back(stmt(BPF_RET | BPF_K, deny));
    }
    p.push_back(jump(BPF_JMP | BPF_JGT | BPF_K, static_cast<uint32_t>(kLastKnown), 0, 1));
    p.push_back(stmt(BPF_RET | BPF_K, unknown));
    p.push_back(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    return p;
}

// Installs the filter on every thread of the process. `PR_SET_NO_NEW_PRIVS` is set already.
std::string seccomp() {
#if defined(__x86_64__) || defined(__aarch64__)
    std::vector<sock_filter> p = program();
    sock_fprog prog{static_cast<unsigned short>(p.size()), p.data()};
    if (syscall(__NR_seccomp, SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, &prog) != 0)
        return std::string("seccomp failed: ") + std::strerror(errno);
    return {};
#else
    return "the seccomp filter knows only x86_64 and aarch64";
#endif
}

} // namespace

std::string denyFileAccess(SandboxChoice choice, std::string& used) {
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0)
        return std::string("PR_SET_NO_NEW_PRIVS failed: ") + std::strerror(errno);
    std::string landlockWhy = "seccomp only was asked for";
    if (choice == SandboxChoice::LandlockFirst) {
        long abi = syscall(__NR_landlock_create_ruleset, nullptr, 0, kCreateRulesetVersion);
        if (abi >= 1) {
            // Landlock exists: a failure to apply it is an error, never a reason for seccomp.
            std::string why = landlock(abi);
            if (why.empty()) used = "landlock";
            return why;
        }
        landlockWhy = std::string("Landlock is not available: ") + std::strerror(errno);
    }
    if (std::string why = seccomp(); !why.empty()) return landlockWhy + "; " + why;
    used = "seccomp";
    return {};
}


namespace {

// One probe: `rc` is the result of the call and `err` its `errno`.
void expectDenied(std::ostream& out, int& failed, const char* name, long rc, int err) {
    if (rc < 0 && err == EACCES) {
        out << "ok " << name << "\n";
        return;
    }
    failed++;
    out << "FAIL " << name << ": ";
    if (rc < 0) out << "failed with " << std::strerror(err) << ", not EACCES\n";
    else out << "succeeded\n";
}

void expectAllowed(std::ostream& out, int& failed, const char* name, long rc, int err) {
    if (rc >= 0) {
        out << "ok " << name << "\n";
        return;
    }
    failed++;
    out << "FAIL " << name << ": failed with " << std::strerror(err) << "\n";
}

} // namespace

int sandboxProbe(SandboxChoice choice, std::ostream& out) {
    std::string used;
    if (std::string why = denyFileAccess(choice, used); !why.empty()) {
        out << "no sandbox: " << why << "\n";
        out.flush();
        return 4;
    }
    out << "sandbox " << used << "\n";
    int failed = 0;
    long rc;
    struct stat st;
    // Calls on an open descriptor work under every mechanism.
    rc = fstat(1, &st);
    expectAllowed(out, failed, "fstat", rc, errno);
    rc = fstatat(1, "", &st, AT_EMPTY_PATH);
    expectAllowed(out, failed, "fstatat-empty-path", rc, errno);
    unsigned char statxBuf[256];
    rc = syscall(__NR_statx, 1, "", AT_EMPTY_PATH, 0x7ffu, statxBuf);
    expectAllowed(out, failed, "statx-empty-path", rc, errno);
    rc = write(1, "", 0);
    expectAllowed(out, failed, "write", rc, errno);
    // Opening a directory to read it is denied under every mechanism.
    rc = openat(AT_FDCWD, "/", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    expectDenied(out, failed, "openat", rc, errno);
    if (rc >= 0) close(static_cast<int>(rc));
    if (used != "seccomp") return failed ? 1 : 0;
    // The calls that only the seccomp filter fails (Landlock does not check them, or limits
    // them to its own domain).
    rc = fstatat(AT_FDCWD, "/", &st, 0);
    expectDenied(out, failed, "newfstatat", rc, errno);
    rc = syscall(__NR_statx, AT_FDCWD, "/", 0, 0x7ffu, statxBuf);
    expectDenied(out, failed, "statx", rc, errno);
    rc = faccessat(AT_FDCWD, "/", F_OK, 0);
    expectDenied(out, failed, "faccessat", rc, errno);
    char link[64];
    rc = readlinkat(AT_FDCWD, "/proc/self/exe", link, sizeof link);
    expectDenied(out, failed, "readlinkat", rc, errno);
    rc = chdir("/");
    expectDenied(out, failed, "chdir", rc, errno);
    rc = mkdirat(AT_FDCWD, "sc-sandbox-probe", 0700);
    expectDenied(out, failed, "mkdirat", rc, errno);
    // A path that does not exist: if the call passed the filter it would fail with `ENOENT`.
    char* const argv[] = {nullptr};
    rc = execve("/sc-sandbox-probe-missing", argv, argv);
    expectDenied(out, failed, "execve", rc, errno);
    rc = socket(AF_UNIX, SOCK_STREAM, 0);
    expectDenied(out, failed, "socket", rc, errno);
    if (rc >= 0) close(static_cast<int>(rc));
    rc = syscall(__NR_process_vm_readv, getpid(), nullptr, 0, nullptr, 0, 0);
    expectDenied(out, failed, "process_vm_readv", rc, errno);
    rc = syscall(__NR_bpf, -1, nullptr, 0);
    expectDenied(out, failed, "bpf", rc, errno);
    return failed ? 1 : 0;
}

} // namespace sc

#elif defined(__APPLE__)

#include <cstdint>
#include <fcntl.h>
#include <ostream>
#include <unistd.h>

// The two entry points of the macOS sandbox, as sandbox(7) and the header `sandbox.h` of the SDK
// declare them. They are declared here because this folder is on the include path of the
// workers and its own `sandbox.h` hides the one of the SDK.
extern "C" {
int sandbox_init(const char* profile, uint64_t flags, char** errorbuf);
void sandbox_free_error(char* errorbuf);
}

namespace sc {

namespace {

// A profile of the macOS sandbox that allows nothing: every operation that the kernel checks
// against the profile (opening, creating, removing or listing a path, executing, forking,
// signalling another process, network, IPC lookups) is denied from now on. Reads, writes and
// truncation of a descriptor that is already open are not checked again, so the output stays
// usable.
constexpr const char* kDenyAll = "(version 1)(deny default)";

} // namespace

std::string denyFileAccess(SandboxChoice choice, std::string& used) {
    if (choice == SandboxChoice::SeccompOnly) return "seccomp exists only on Linux";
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
    used = "macos";
    return {};
}

int sandboxProbe(SandboxChoice choice, std::ostream& out) {
    std::string used;
    if (std::string why = denyFileAccess(choice, used); !why.empty()) {
        out << "no sandbox: " << why << "\n";
        return 4;
    }
    out << "sandbox " << used << "\n";
    int fd = open("/", O_RDONLY | O_DIRECTORY);
    if (fd >= 0) {
        close(fd);
        out << "FAIL open: succeeded\n";
        return 1;
    }
    out << "ok open\n";
    return 0;
}

} // namespace sc

#else

#include <ostream>

namespace sc {

std::string denyFileAccess(SandboxChoice, std::string&) {
    return "no file system sandbox on this system";
}

int sandboxProbe(SandboxChoice, std::ostream& out) {
    out << "no sandbox: no file system sandbox on this system\n";
    return 4;
}

} // namespace sc

#endif
