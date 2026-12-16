// The file system sandbox of the worker.
#pragma once

#include <string>

namespace sc {

// Denies every file system access that a path would give from now on: no open for reading or
// writing, no directory listing, no execution, no link or rename across directories, no
// truncation and no device ioctl; also no TCP bind or connect, and no abstract unix socket or
// signal outside the sandbox. A file that is already open stays usable. The worker calls this
// after it has read the request and opened its output, so nothing that slang does afterwards
// can read the host.
//
// On Linux it uses Landlock (Linux 5.13 or later); a right that the kernel's Landlock ABI does
// not know is left out, so it runs on ABI 1. On macOS it uses the sandbox of the system
// (`sandbox_init`) with a profile that denies every operation it checks. On any other system it fails.
//
// Returns an empty string on success and the reason otherwise. The caller must not go on when
// it fails.
std::string denyFileAccess();

} // namespace sc
