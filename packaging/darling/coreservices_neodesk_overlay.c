// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room CoreServices overlay for NeoDesk macOS runtime (#185):
// - CSDiskSpaceGetRecoveryEstimate (required by Stats and disk monitoring utilities)

#include <CoreFoundation/CoreFoundation.h>
#include <stdint.h>
#include <sys/mount.h>
#include <sys/param.h>

__attribute__((visibility("default")))
uint64_t CSDiskSpaceGetRecoveryEstimate(CFURLRef volumeURL) {
    if (volumeURL == NULL) {
        return 0;
    }
    char path[4096];
    if (!CFURLGetFileSystemRepresentation(volumeURL, true, (UInt8 *)path, (CFIndex)sizeof(path))) {
        return 0;
    }
    struct statfs st;
    if (statfs(path, &st) != 0) {
        return 0;
    }
    /* Linux filesystems have no APFS local Time Machine purgeable snapshots. */
    return 0;
}
