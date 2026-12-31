// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room host bridge replacing Darling's built-in `System Preferences.app` (#185):
// Routes `x-apple.systempreferences:` URLs and `com.apple.systempreferences` launches directly
// to NeoDesk Settings via the resident `$XDG_RUNTIME_DIR/neodesk-warm.sock` IPC protocol
// (falling back to the host XDG OpenURI portal) without ever opening a duplicate Darling
// System Preferences window.

#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#include <arpa/inet.h>
#include <ctype.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/un.h>
#include <unistd.h>

static const char *map_system_preferences_page(NSString *rawURL) {
    if (rawURL == nil || [rawURL length] == 0) {
        return "";
    }
    NSString *lower = [rawURL lowercaseString];
    if ([lower rangeOfString:@"accessibility"].location != NSNotFound) return "accessibility";
    if ([lower rangeOfString:@"display"].location != NSNotFound ||
        [lower rangeOfString:@"monitor"].location != NSNotFound) return "display";
    if ([lower rangeOfString:@"sound"].location != NSNotFound ||
        [lower rangeOfString:@"audio"].location != NSNotFound) return "sound";
    if ([lower rangeOfString:@"bluetooth"].location != NSNotFound) return "bluetooth";
    if ([lower rangeOfString:@"network"].location != NSNotFound ||
        [lower rangeOfString:@"wifi"].location != NSNotFound ||
        [lower rangeOfString:@"wi-fi"].location != NSNotFound) return "network";
    if ([lower rangeOfString:@"keyboard"].location != NSNotFound ||
        [lower rangeOfString:@"mouse"].location != NSNotFound ||
        [lower rangeOfString:@"trackpad"].location != NSNotFound) return "keyboard";
    if ([lower rangeOfString:@"notification"].location != NSNotFound) return "notifications";
    if ([lower rangeOfString:@"battery"].location != NSNotFound ||
        [lower rangeOfString:@"energysaver"].location != NSNotFound ||
        [lower rangeOfString:@"power"].location != NSNotFound) return "power";
    if ([lower rangeOfString:@"datetime"].location != NSNotFound ||
        [lower rangeOfString:@"dateandtime"].location != NSNotFound) return "datetime";
    if ([lower rangeOfString:@"print"].location != NSNotFound ||
        [lower rangeOfString:@"scan"].location != NSNotFound) return "printers";
    if ([lower rangeOfString:@"screensaver"].location != NSNotFound ||
        [lower rangeOfString:@"lock"].location != NSNotFound) return "lock";
    if ([lower rangeOfString:@"softwareupdate"].location != NSNotFound ||
        [lower rangeOfString:@"update"].location != NSNotFound) return "updates";
    if ([lower rangeOfString:@"account"].location != NSNotFound ||
        [lower rangeOfString:@"user"].location != NSNotFound ||
        [lower rangeOfString:@"security"].location != NSNotFound ||
        [lower rangeOfString:@"privacy"].location != NSNotFound) return "users";
    if ([lower rangeOfString:@"appearance"].location != NSNotFound ||
        [lower rangeOfString:@"general"].location != NSNotFound ||
        [lower rangeOfString:@"dock"].location != NSNotFound) return "appearance";
    return "";
}

static BOOL open_neodesk_settings_via_warm_socket(const char *page) {
    char sock_path[sizeof(((struct sockaddr_un *)0)->sun_path)];
    const char *xdg_runtime = getenv("XDG_RUNTIME_DIR");
    int n;
    if (xdg_runtime != NULL && xdg_runtime[0] == '/') {
        n = snprintf(sock_path, sizeof(sock_path), "/Volumes/SystemRoot%s/neodesk-warm.sock", xdg_runtime);
    } else {
        n = snprintf(sock_path, sizeof(sock_path), "/Volumes/SystemRoot/run/user/%u/neodesk-warm.sock", (unsigned)getuid());
    }
    if (n <= 0 || (size_t)n >= sizeof(sock_path)) {
        return NO;
    }

    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return NO;
    }
    struct timeval tv = { .tv_sec = 2, .tv_usec = 0 };
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));

    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    strncpy(addr.sun_path, sock_path, sizeof(addr.sun_path) - 1);

    if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        close(fd);
        return NO;
    }

    char payload[256];
    int body_len = snprintf(payload, sizeof(payload), "{\"v\":1,\"cmd\":\"settings\",\"args\":{\"page\":\"%s\"}}", page ? page : "");
    if (body_len <= 0 || (size_t)body_len >= sizeof(payload)) {
        close(fd);
        return NO;
    }
    uint32_t net_len = htonl((uint32_t)body_len);
    ssize_t w1 = write(fd, &net_len, sizeof(net_len));
    ssize_t w2 = write(fd, payload, (size_t)body_len);
    if (w1 != (ssize_t)sizeof(net_len) || w2 != (ssize_t)body_len) {
        close(fd);
        return NO;
    }
    // Wait briefly for the resident shell's acknowledgement header so the request is committed.
    uint8_t reply_hdr[4];
    (void)read(fd, reply_hdr, sizeof(reply_hdr));
    close(fd);
    return YES;
}

@interface NeoDeskSettingsBridgeDelegate : NSObject <NSApplicationDelegate> {
    BOOL _handledURL;
}
@end

@implementation NeoDeskSettingsBridgeDelegate

- (void)terminateSoon {
    [NSObject cancelPreviousPerformRequestsWithTarget:NSApp selector:@selector(terminate:) object:nil];
    [NSApp performSelector:@selector(terminate:) withObject:nil afterDelay:0.25];
}

- (void)application:(NSApplication *)application openURLs:(NSArray<NSURL *> *)urls {
    (void)application;
    _handledURL = YES;
    for (NSURL *url in urls) {
        const char *page = map_system_preferences_page([url absoluteString]);
        (void)open_neodesk_settings_via_warm_socket(page);
    }
    [self terminateSoon];
}

- (BOOL)application:(NSApplication *)sender openFile:(NSString *)filename {
    (void)sender;
    _handledURL = YES;
    const char *page = map_system_preferences_page(filename);
    (void)open_neodesk_settings_via_warm_socket(page);
    [self terminateSoon];
    return YES;
}

- (void)openDefaultIfNeeded {
    if (!_handledURL) {
        (void)open_neodesk_settings_via_warm_socket("");
    }
    [self terminateSoon];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    (void)notification;
    // Allow any initial openURLs: Apple Event to arrive before falling back to Settings home.
    [self performSelector:@selector(openDefaultIfNeeded) withObject:nil afterDelay:0.15];
}

@end

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        // Direct CLI invocation with a URL argument works without spinning up AppKit.
        if (argc >= 2 && argv[1] != NULL && argv[1][0] != '-') {
            NSString *arg = [NSString stringWithUTF8String:argv[1]];
            const char *page = map_system_preferences_page(arg);
            if (open_neodesk_settings_via_warm_socket(page)) {
                return 0;
            }
        }
        NSApplication *app = [NSApplication sharedApplication];
        NeoDeskSettingsBridgeDelegate *delegate = [[NeoDeskSettingsBridgeDelegate alloc] init];
        [app setDelegate:delegate];
        [app run];
    }
    return 0;
}
