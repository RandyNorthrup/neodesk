// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room AppKit overlay for NeoDesk macOS runtime (#185):
// - -[NSScreen supportedWindowDepths] (required by Firefox / Gecko Cocoa widget layer)
// - -[NSWindow setDepthLimit:] / depthLimit / dynamicDepthLimit (used by LibreOffice AquaSalFrame)

#import <AppKit/AppKit.h>
#import <objc/runtime.h>

static const void *kNeoDeskWindowDepthLimitKey = &kNeoDeskWindowDepthLimitKey;
static const void *kNeoDeskWindowDynamicDepthLimitKey = &kNeoDeskWindowDynamicDepthLimitKey;

@implementation NSScreen (NeoDeskSupportedWindowDepths)

- (const NSWindowDepth *)supportedWindowDepths {
    static NSWindowDepth depths[3];
    NSWindowDepth current = [self depth];
    NSWindowDepth rgb24 = NSBestDepth(NSDeviceRGBColorSpace, 8, 24, NO, NULL);
    NSWindowDepth rgb32 = NSBestDepth(NSDeviceRGBColorSpace, 8, 32, NO, NULL);
    NSUInteger count = 0;

    if (current != 0) {
        depths[count++] = current;
    }
    if (rgb24 != 0 && (count == 0 || depths[0] != rgb24)) {
        depths[count++] = rgb24;
    }
    if (rgb32 != 0 && count < 2 && (count == 0 || depths[0] != rgb32)) {
        depths[count++] = rgb32;
    }
    if (count == 0) {
        depths[count++] = NSWindowDepthTwentyfourBitRGB;
    }
    depths[count] = 0;
    return depths;
}

@end

@implementation NSWindow (NeoDeskDepthLimit)

- (void)setDepthLimit:(NSWindowDepth)limit {
    objc_setAssociatedObject(self, kNeoDeskWindowDepthLimitKey, @(limit), OBJC_ASSOCIATION_COPY_NONATOMIC);
}

- (NSWindowDepth)depthLimit {
    NSNumber *val = objc_getAssociatedObject(self, kNeoDeskWindowDepthLimitKey);
    if (val != nil) {
        return (NSWindowDepth)[val intValue];
    }
    NSScreen *scr = [self screen] ?: [NSScreen mainScreen];
    return scr ? [scr depth] : NSWindowDepthTwentyfourBitRGB;
}

- (BOOL)hasDynamicDepthLimit {
    NSNumber *val = objc_getAssociatedObject(self, kNeoDeskWindowDynamicDepthLimitKey);
    return val ? [val boolValue] : NO;
}

- (void)setDynamicDepthLimit:(BOOL)flag {
    objc_setAssociatedObject(self, kNeoDeskWindowDynamicDepthLimitKey, @(flag), OBJC_ASSOCIATION_COPY_NONATOMIC);
}

@end
