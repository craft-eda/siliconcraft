// The file system sandbox of the worker.
#pragma once

#include <string>

namespace sc {

// Denies every file system access that a path would give from now on: no open for reading or
// writing, no directory listing, no execution. A file that is already open stays usable. The
// worker calls this after it has read the request and opened its output, so nothing that slang
// does afterwards can read the host. Uses Landlock (Linux 5.13 or later).
//
// Returns an empty string on success and the reason otherwise. The caller must not go on when
// it fails.
std::string denyFileAccess();

} // namespace sc
