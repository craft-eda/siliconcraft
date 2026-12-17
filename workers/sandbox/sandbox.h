// The file system sandbox of the workers (`sc-slang-worker` and `sc-ghdl-worker` build this
// one file).
#pragma once

#include <ostream>
#include <string>

namespace sc {

// Which mechanisms the worker may use.
enum class SandboxChoice {
    // Landlock where the kernel has it, else seccomp (on Linux).
    LandlockFirst,
    // Seccomp only, also where Landlock exists: the tests use it to run the path of an old kernel.
    SeccompOnly,
};

// Denies every file system access that a path would give from now on. A file that is already
// open stays usable. The worker calls this after it has read the request and opened its output,
// so nothing that slang or GHDL does afterwards can read the host.
//
// On Linux it uses Landlock (Linux 5.13 or later): no open for reading or writing, no directory
// listing, no execution, no link or rename across directories, no truncation and no device
// ioctl; also no TCP bind or connect, and no abstract unix socket or signal outside the sandbox.
// A right that the kernel's Landlock ABI does not know is left out, so it runs on ABI 1. Where
// the kernel has no Landlock, or with `SeccompOnly`, it installs a seccomp filter that fails
// every system call that opens, creates, executes, removes, links, renames, truncates or probes a
// path, and every socket, with `EACCES` (see `sandbox.cpp`). On macOS it uses the sandbox of the
// system (`sandbox_init`) with a profile that denies every operation it checks, and
// `SeccompOnly` fails. On any other system it fails.
//
// Returns an empty string on success, with `used` set to `landlock`, `seccomp` or `macos`, and
// the reason otherwise. The caller must not go on when it fails.
std::string denyFileAccess(SandboxChoice choice, std::string& used);

// The mode `--sandbox-probe` of both workers, for the tests only: applies the sandbox, writes
// `sandbox <used>` and then one line per probe, `ok <probe>` or `FAIL <probe>: <what happened>`,
// to `out`. The probes are system calls that the sandbox in force must fail with `EACCES` (a
// path opened, probed, executed or made, a socket, another process) and calls on an open
// descriptor that must work (`fstat`, `fstatat` and `statx` with `AT_EMPTY_PATH`, a write).
// Returns 0 when every probe passes, 1 when one fails, 4 when there is no sandbox.
int sandboxProbe(SandboxChoice choice, std::ostream& out);

} // namespace sc
