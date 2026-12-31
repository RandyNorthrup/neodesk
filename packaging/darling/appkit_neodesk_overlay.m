// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room AppKit overlay for NeoDesk macOS runtime (#185):
// - -[NSScreen supportedWindowDepths] (required by Firefox / Gecko Cocoa widget layer)
// - -[NSWindow setDepthLimit:] / depthLimit / hasDynamicDepthLimit / setDynamicDepthLimit: (LibreOffice)
// - NSTouchBar / NSTouchBarItem / subclass NSCoding support (fixes MacDown & all Touch Bar nibs)
// - Clean-room CoreGraphics vector template glyphs for missing SF Symbols (Transmission toolbar & common symbols)
// - Clean open/save fallback dialog polish: hide LinuxHome, show symlinked XDG folders as "Folder",
//   and list mounted USB/removable drives in the sidebar

#import <AppKit/AppKit.h>
#import <AppKit/NSButtonTouchBarItem.h>
#import <AppKit/NSCandidateListTouchBarItem.h>
#import <AppKit/NSCustomTouchBarItem.h>
#import <AppKit/NSGroupTouchBarItem.h>
#import <AppKit/NSPopoverTouchBarItem.h>
#import <AppKit/NSSpaceTouchBarItem.h>
#import <AppKit/NSStepperTouchBarItem.h>
#import <AppKit/NSTouchBar.h>
#import <AppKit/NSTouchBarItem.h>
#import <objc/message.h>
#import <objc/runtime.h>
#include <dispatch/dispatch.h>
#include <math.h>
#include <sys/stat.h>

static const void *kNeoDeskWindowDepthLimitKey = &kNeoDeskWindowDepthLimitKey;
static const void *kNeoDeskWindowDynamicDepthLimitKey = &kNeoDeskWindowDynamicDepthLimitKey;

static const void *kNeoDeskTouchBarTemplateItemsKey = &kNeoDeskTouchBarTemplateItemsKey;
static const void *kNeoDeskTouchBarCustomizationIDKey = &kNeoDeskTouchBarCustomizationIDKey;
static const void *kNeoDeskTouchBarPrincipalIDKey = &kNeoDeskTouchBarPrincipalIDKey;
static const void *kNeoDeskTouchBarAllowedIDsKey = &kNeoDeskTouchBarAllowedIDsKey;
static const void *kNeoDeskTouchBarRequiredIDsKey = &kNeoDeskTouchBarRequiredIDsKey;
static const void *kNeoDeskTouchBarEscapeIDKey = &kNeoDeskTouchBarEscapeIDKey;
static const void *kNeoDeskCustomTouchBarVCKey = &kNeoDeskCustomTouchBarVCKey;
static const void *kNeoDeskTouchBarLabelKey = &kNeoDeskTouchBarLabelKey;

// ---------------------------------------------------------------------------
// 1. NSScreen & NSWindow depth compatibility (Firefox / LibreOffice)
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// 2. NSTouchBar & NSTouchBarItem NSCoding support (fixes MacDown & Touch Bar nibs)
// ---------------------------------------------------------------------------

static void nd_touchbar_store_template_items(NSTouchBar *bar, NSSet *items) {
    if (bar == nil) return;
    objc_setAssociatedObject(bar, kNeoDeskTouchBarTemplateItemsKey, items, OBJC_ASSOCIATION_COPY_NONATOMIC);
    Ivar itemsIvar = class_getInstanceVariable([NSTouchBar class], "_items");
    if (itemsIvar == NULL || items == nil) return;
    NSMutableDictionary *dict = (NSMutableDictionary *)object_getIvar(bar, itemsIvar);
    if (dict == nil) {
        dict = [[NSMutableDictionary alloc] init];
        object_setIvar(bar, itemsIvar, dict);
    }
    for (id obj in items) {
        if ([obj isKindOfClass:[NSTouchBarItem class]]) {
            NSString *ident = [(NSTouchBarItem *)obj identifier];
            if ([ident length] > 0) {
                [dict setObject:obj forKey:ident];
            }
        }
    }
}

@implementation NSTouchBar (NeoDeskCoding)

+ (BOOL)supportsSecureCoding {
    return YES;
}

- (NSSet<NSTouchBarItem *> *)templateItems {
    NSSet *items = objc_getAssociatedObject(self, kNeoDeskTouchBarTemplateItemsKey);
    return items ?: [NSSet set];
}

- (void)setTemplateItems:(NSSet<NSTouchBarItem *> *)items {
    nd_touchbar_store_template_items(self, items);
}

- (NSString *)customizationIdentifier {
    return objc_getAssociatedObject(self, kNeoDeskTouchBarCustomizationIDKey);
}

- (void)setCustomizationIdentifier:(NSString *)ident {
    objc_setAssociatedObject(self, kNeoDeskTouchBarCustomizationIDKey, ident, OBJC_ASSOCIATION_COPY_NONATOMIC);
}

- (NSTouchBarItemIdentifier)principalItemIdentifier {
    return objc_getAssociatedObject(self, kNeoDeskTouchBarPrincipalIDKey);
}

- (void)setPrincipalItemIdentifier:(NSTouchBarItemIdentifier)ident {
    objc_setAssociatedObject(self, kNeoDeskTouchBarPrincipalIDKey, ident, OBJC_ASSOCIATION_COPY_NONATOMIC);
}

- (NSArray<NSTouchBarItemIdentifier> *)customizationAllowedItemIdentifiers {
    return objc_getAssociatedObject(self, kNeoDeskTouchBarAllowedIDsKey) ?: [NSArray array];
}

- (void)setCustomizationAllowedItemIdentifiers:(NSArray<NSTouchBarItemIdentifier> *)ids {
    objc_setAssociatedObject(self, kNeoDeskTouchBarAllowedIDsKey, ids, OBJC_ASSOCIATION_COPY_NONATOMIC);
}

- (NSArray<NSTouchBarItemIdentifier> *)customizationRequiredItemIdentifiers {
    return objc_getAssociatedObject(self, kNeoDeskTouchBarRequiredIDsKey) ?: [NSArray array];
}

- (void)setCustomizationRequiredItemIdentifiers:(NSArray<NSTouchBarItemIdentifier> *)ids {
    objc_setAssociatedObject(self, kNeoDeskTouchBarRequiredIDsKey, ids, OBJC_ASSOCIATION_COPY_NONATOMIC);
}

- (NSTouchBarItemIdentifier)escapeKeyReplacementItemIdentifier {
    return objc_getAssociatedObject(self, kNeoDeskTouchBarEscapeIDKey);
}

- (void)setEscapeKeyReplacementItemIdentifier:(NSTouchBarItemIdentifier)ident {
    objc_setAssociatedObject(self, kNeoDeskTouchBarEscapeIDKey, ident, OBJC_ASSOCIATION_COPY_NONATOMIC);
}

- (instancetype)initWithCoder:(NSCoder *)coder {
    self = [self init];
    if (self == nil) return nil;
    if ([coder allowsKeyedCoding]) {
        id delegate = [coder decodeObjectForKey:@"NSTouchBarDelegate"];
        if (delegate != nil) {
            [self setDelegate:delegate];
        }
        id defaults = [coder decodeObjectForKey:@"NSTouchBarDefaultItemIdentifiers"];
        if ([defaults isKindOfClass:[NSArray class]]) {
            [self setDefaultItemIdentifiers:defaults];
        }
        id templates = [coder decodeObjectForKey:@"NSTouchBarTemplateItems"];
        if ([templates isKindOfClass:[NSSet class]]) {
            nd_touchbar_store_template_items(self, templates);
        } else if ([templates isKindOfClass:[NSArray class]]) {
            nd_touchbar_store_template_items(self, [NSSet setWithArray:templates]);
        }
        id custID = [coder decodeObjectForKey:@"NSTouchBarCustomizationIdentifier"];
        if ([custID isKindOfClass:[NSString class]]) {
            [self setCustomizationIdentifier:custID];
        }
        id principal = [coder decodeObjectForKey:@"NSTouchBarPrincipalItemIdentifier"];
        if ([principal isKindOfClass:[NSString class]]) {
            [self setPrincipalItemIdentifier:principal];
        }
        id allowed = [coder decodeObjectForKey:@"NSTouchBarCustomizationAllowedItemIdentifiers"];
        if ([allowed isKindOfClass:[NSArray class]]) {
            [self setCustomizationAllowedItemIdentifiers:allowed];
        }
        id required = [coder decodeObjectForKey:@"NSTouchBarCustomizationRequiredItemIdentifiers"];
        if ([required isKindOfClass:[NSArray class]]) {
            [self setCustomizationRequiredItemIdentifiers:required];
        }
        id escapeID = [coder decodeObjectForKey:@"NSTouchBarEscapeKeyReplacementItemIdentifier"];
        if ([escapeID isKindOfClass:[NSString class]]) {
            [self setEscapeKeyReplacementItemIdentifier:escapeID];
        }
    }
    return self;
}

- (void)encodeWithCoder:(NSCoder *)coder {
    if (![coder allowsKeyedCoding]) return;
    if ([self defaultItemIdentifiers] != nil) {
        [coder encodeObject:[self defaultItemIdentifiers] forKey:@"NSTouchBarDefaultItemIdentifiers"];
    }
    NSSet *templates = objc_getAssociatedObject(self, kNeoDeskTouchBarTemplateItemsKey);
    if (templates != nil) {
        [coder encodeObject:templates forKey:@"NSTouchBarTemplateItems"];
    }
    NSString *custID = [self customizationIdentifier];
    if (custID != nil) {
        [coder encodeObject:custID forKey:@"NSTouchBarCustomizationIdentifier"];
    }
}

@end

@implementation NSTouchBarItem (NeoDeskCoding)

+ (BOOL)supportsSecureCoding {
    return YES;
}

- (instancetype)initWithCoder:(NSCoder *)coder {
    NSString *ident = @"";
    if ([coder allowsKeyedCoding]) {
        id decoded = [coder decodeObjectForKey:@"NSTouchBarItemIdentifier"];
        if (![decoded isKindOfClass:[NSString class]]) {
            decoded = [coder decodeObjectForKey:@"NSIdentifier"];
        }
        if ([decoded isKindOfClass:[NSString class]]) {
            ident = decoded;
        }
    }
    self = [self initWithIdentifier:ident];
    if (self == nil) return nil;
    if ([coder allowsKeyedCoding]) {
        if ([coder containsValueForKey:@"NSTouchBarItemVisibilityPriority"]) {
            [self setVisibilityPriority:[coder decodeFloatForKey:@"NSTouchBarItemVisibilityPriority"]];
        }
        id label = [coder decodeObjectForKey:@"NSTouchBarItemCustomizationLabel"];
        if ([label isKindOfClass:[NSString class]]) {
            objc_setAssociatedObject(self, kNeoDeskTouchBarLabelKey, label, OBJC_ASSOCIATION_COPY_NONATOMIC);
        }
    }
    return self;
}

- (void)encodeWithCoder:(NSCoder *)coder {
    if (![coder allowsKeyedCoding]) return;
    if ([self identifier] != nil) {
        [coder encodeObject:[self identifier] forKey:@"NSTouchBarItemIdentifier"];
    }
    [coder encodeFloat:[self visibilityPriority] forKey:@"NSTouchBarItemVisibilityPriority"];
}

@end

@implementation NSCustomTouchBarItem (NeoDeskCoding)

- (NSViewController *)viewController {
    return objc_getAssociatedObject(self, kNeoDeskCustomTouchBarVCKey);
}

- (void)setViewController:(NSViewController *)vc {
    objc_setAssociatedObject(self, kNeoDeskCustomTouchBarVCKey, vc, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

- (instancetype)initWithCoder:(NSCoder *)coder {
    self = [super initWithCoder:coder];
    if (self == nil) return nil;
    if ([coder allowsKeyedCoding]) {
        id vc = [coder decodeObjectForKey:@"NSCustomTouchBarItemViewController"];
        if (vc != nil) {
            [self setViewController:vc];
        }
        id view = [coder decodeObjectForKey:@"NSCustomTouchBarItemView"];
        if ([view isKindOfClass:[NSView class]]) {
            [self setView:view];
        }
        id label = [coder decodeObjectForKey:@"NSTouchBarItemCustomizationLabel"];
        if ([label isKindOfClass:[NSString class]]) {
            [self setCustomizationLabel:label];
        }
    }
    return self;
}

@end

@implementation NSGroupTouchBarItem (NeoDeskCoding)

- (instancetype)initWithCoder:(NSCoder *)coder {
    self = [super initWithCoder:coder];
    if (self == nil) return nil;
    if ([coder allowsKeyedCoding]) {
        id bar = [coder decodeObjectForKey:@"NSGroupTouchBar"];
        if ([bar isKindOfClass:[NSTouchBar class]]) {
            [self setGroupTouchBar:bar];
        }
    }
    return self;
}

@end

@implementation NSPopoverTouchBarItem (NeoDeskCoding)

- (instancetype)initWithCoder:(NSCoder *)coder {
    self = [super initWithCoder:coder];
    if (self == nil) return nil;
    if ([coder allowsKeyedCoding]) {
        id bar = [coder decodeObjectForKey:@"NSPopoverTouchBar"];
        if (bar != nil && [self respondsToSelector:@selector(setPopoverTouchBar:)]) {
            [self setPopoverTouchBar:bar];
        }
        id label = [coder decodeObjectForKey:@"NSCollapsedRepresentationLabel"];
        if ([label isKindOfClass:[NSString class]] &&
            [self respondsToSelector:@selector(setCollapsedRepresentationLabel:)]) {
            [self setCollapsedRepresentationLabel:label];
        }
        id img = [coder decodeObjectForKey:@"NSCollapsedRepresentationImage"];
        if ([img isKindOfClass:[NSImage class]] &&
            [self respondsToSelector:@selector(setCollapsedRepresentationImage:)]) {
            [self setCollapsedRepresentationImage:img];
        }
        id view = [coder decodeObjectForKey:@"NSCollapsedRepresentation"];
        if ([view isKindOfClass:[NSView class]] &&
            [self respondsToSelector:@selector(setCollapsedRepresentation:)]) {
            [self setCollapsedRepresentation:view];
        }
    }
    return self;
}

@end

@implementation NSButtonTouchBarItem (NeoDeskCoding)

- (instancetype)initWithCoder:(NSCoder *)coder {
    self = [super initWithCoder:coder];
    if (self == nil) return nil;
    if ([coder allowsKeyedCoding]) {
        id title = [coder decodeObjectForKey:@"NSTitle"];
        if ([title isKindOfClass:[NSString class]]) {
            [self setTitle:title];
        }
        id img = [coder decodeObjectForKey:@"NSImage"];
        if ([img isKindOfClass:[NSImage class]]) {
            [self setImage:img];
        }
        id color = [coder decodeObjectForKey:@"NSBezelColor"];
        if ([color isKindOfClass:[NSColor class]]) {
            [self setBezelColor:color];
        }
        if ([coder containsValueForKey:@"NSEnabled"]) {
            [self setEnabled:[coder decodeBoolForKey:@"NSEnabled"]];
        }
        id label = [coder decodeObjectForKey:@"NSTouchBarItemCustomizationLabel"];
        if ([label isKindOfClass:[NSString class]]) {
            [self setCustomizationLabel:label];
        }
    }
    return self;
}

@end

@implementation NSCandidateListTouchBarItem (NeoDeskCoding)
- (instancetype)initWithCoder:(NSCoder *)coder {
    return [super initWithCoder:coder];
}
@end

@implementation NSSpaceTouchBarItem (NeoDeskCoding)
- (instancetype)initWithCoder:(NSCoder *)coder {
    return [super initWithCoder:coder];
}
@end

@implementation NSStepperTouchBarItem (NeoDeskCoding)
- (instancetype)initWithCoder:(NSCoder *)coder {
    return [super initWithCoder:coder];
}
@end

// ---------------------------------------------------------------------------
// 3. Clean-room vector template SF Symbols missing from upstream AppKitCore
// ---------------------------------------------------------------------------

typedef void (*NeoDeskSymbolDrawer)(NSRect box, CGFloat line);

static NSPoint nd_pt(NSRect box, CGFloat x, CGFloat y) {
    return NSMakePoint(NSMinX(box) + x * NSWidth(box), NSMinY(box) + y * NSHeight(box));
}

static NSBezierPath *nd_stroke(CGFloat line) {
    NSBezierPath *p = [NSBezierPath bezierPath];
    [p setLineWidth:line];
    [p setLineCapStyle:NSRoundLineCapStyle];
    [p setLineJoinStyle:NSRoundLineJoinStyle];
    return p;
}

static void nd_draw_nosign(NSRect box, CGFloat line) {
    NSBezierPath *circle = [NSBezierPath bezierPathWithOvalInRect:box];
    [circle setLineWidth:line * 1.1];
    [circle stroke];
    NSBezierPath *slash = nd_stroke(line * 1.1);
    [slash moveToPoint:nd_pt(box, 0.16, 0.84)];
    [slash lineToPoint:nd_pt(box, 0.84, 0.16)];
    [slash stroke];
}

static void nd_draw_pause_inner(NSRect box, CGFloat line, BOOL clearCutout) {
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    }
    CGFloat barW = NSWidth(box) * 0.14;
    CGFloat barH = NSHeight(box) * 0.42;
    CGFloat y = NSMinY(box) + (NSHeight(box) - barH) * 0.5;
    CGFloat r = MAX(0.5, line * 0.35);
    NSRect leftBar = NSMakeRect(NSMinX(box) + NSWidth(box) * 0.31, y, barW, barH);
    NSRect rightBar = NSMakeRect(NSMinX(box) + NSWidth(box) * 0.55, y, barW, barH);
    [[NSBezierPath bezierPathWithRoundedRect:leftBar xRadius:r yRadius:r] fill];
    [[NSBezierPath bezierPathWithRoundedRect:rightBar xRadius:r yRadius:r] fill];
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_pause_circle(NSRect box, CGFloat line) {
    NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
    [c setLineWidth:line];
    [c stroke];
    nd_draw_pause_inner(box, line, NO);
}

static void nd_draw_pause_circle_fill(NSRect box, CGFloat line) {
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    nd_draw_pause_inner(box, line, YES);
}

static void nd_draw_play_inner(NSRect box, BOOL clearCutout) {
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    }
    NSBezierPath *tri = [NSBezierPath bezierPath];
    [tri moveToPoint:nd_pt(box, 0.39, 0.72)];
    [tri lineToPoint:nd_pt(box, 0.74, 0.50)];
    [tri lineToPoint:nd_pt(box, 0.39, 0.28)];
    [tri closePath];
    [tri fill];
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_play_circle(NSRect box, CGFloat line) {
    NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
    [c setLineWidth:line];
    [c stroke];
    nd_draw_play_inner(box, NO);
}

static void nd_draw_play_circle_fill(NSRect box, CGFloat line) {
    (void)line;
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    nd_draw_play_inner(box, YES);
}

static void nd_draw_stop_inner(NSRect box, CGFloat line, BOOL clearCutout) {
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    }
    CGFloat s = NSWidth(box) * 0.36;
    NSRect sq = NSMakeRect(NSMidX(box) - s * 0.5, NSMidY(box) - s * 0.5, s, s);
    [[NSBezierPath bezierPathWithRoundedRect:sq xRadius:MAX(0.5, line * 0.4) yRadius:MAX(0.5, line * 0.4)] fill];
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_stop_circle(NSRect box, CGFloat line) {
    NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
    [c setLineWidth:line];
    [c stroke];
    nd_draw_stop_inner(box, line, NO);
}

static void nd_draw_stop_circle_fill(NSRect box, CGFloat line) {
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    nd_draw_stop_inner(box, line, YES);
}

static void nd_draw_cw_arrow_inner(NSRect box, CGFloat line, BOOL clearCutout) {
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    }
    NSPoint center = NSMakePoint(NSMidX(box), NSMidY(box));
    CGFloat radius = NSWidth(box) * 0.25;
    NSBezierPath *arc = nd_stroke(MAX(1.0, line * 0.95));
    // Clockwise circular arrow from ~45 deg around 280 deg.
    [arc appendBezierPathWithArcWithCenter:center radius:radius startAngle:45.0 endAngle:115.0 clockwise:YES];
    [arc stroke];
    // Arrowhead at the top-right end of the arc.
    NSBezierPath *head = nd_stroke(MAX(1.0, line * 0.95));
    [head moveToPoint:nd_pt(box, 0.58, 0.78)];
    [head lineToPoint:nd_pt(box, 0.70, 0.68)];
    [head lineToPoint:nd_pt(box, 0.55, 0.62)];
    [head stroke];
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_arrow_cw_circle(NSRect box, CGFloat line) {
    NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
    [c setLineWidth:line];
    [c stroke];
    nd_draw_cw_arrow_inner(box, line, NO);
}

static void nd_draw_arrow_cw_circle_fill(NSRect box, CGFloat line) {
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    nd_draw_cw_arrow_inner(box, line, YES);
}

static void nd_draw_plus_inner(NSRect box, CGFloat line, BOOL clearCutout) {
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    }
    NSBezierPath *p = nd_stroke(line);
    [p moveToPoint:nd_pt(box, 0.5, 0.28)];
    [p lineToPoint:nd_pt(box, 0.5, 0.72)];
    [p moveToPoint:nd_pt(box, 0.28, 0.5)];
    [p lineToPoint:nd_pt(box, 0.72, 0.5)];
    [p stroke];
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_plus_circle(NSRect box, CGFloat line) {
    NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
    [c setLineWidth:line];
    [c stroke];
    nd_draw_plus_inner(box, line, NO);
}

static void nd_draw_plus_circle_fill(NSRect box, CGFloat line) {
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    nd_draw_plus_inner(box, line, YES);
}

static void nd_draw_minus_inner(NSRect box, CGFloat line, BOOL clearCutout) {
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    }
    NSBezierPath *p = nd_stroke(line);
    [p moveToPoint:nd_pt(box, 0.28, 0.5)];
    [p lineToPoint:nd_pt(box, 0.72, 0.5)];
    [p stroke];
    if (clearCutout) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_minus_circle(NSRect box, CGFloat line) {
    NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
    [c setLineWidth:line];
    [c stroke];
    nd_draw_minus_inner(box, line, NO);
}

static void nd_draw_minus_circle_fill(NSRect box, CGFloat line) {
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    nd_draw_minus_inner(box, line, YES);
}

static void nd_draw_xmark_circle_fill(NSRect box, CGFloat line) {
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    NSBezierPath *x = nd_stroke(line);
    [x moveToPoint:nd_pt(box, 0.33, 0.33)];
    [x lineToPoint:nd_pt(box, 0.67, 0.67)];
    [x moveToPoint:nd_pt(box, 0.67, 0.33)];
    [x lineToPoint:nd_pt(box, 0.33, 0.67)];
    [x stroke];
    [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
}

static void nd_draw_checkmark_circle(NSRect box, CGFloat line, BOOL filled) {
    if (filled) {
        [[NSBezierPath bezierPathWithOvalInRect:box] fill];
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    } else {
        NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
        [c setLineWidth:line];
        [c stroke];
    }
    NSBezierPath *chk = nd_stroke(line);
    [chk moveToPoint:nd_pt(box, 0.28, 0.50)];
    [chk lineToPoint:nd_pt(box, 0.44, 0.34)];
    [chk lineToPoint:nd_pt(box, 0.74, 0.68)];
    [chk stroke];
    if (filled) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_checkmark_circle_outline(NSRect box, CGFloat line) { nd_draw_checkmark_circle(box, line, NO); }
static void nd_draw_checkmark_circle_fill(NSRect box, CGFloat line) { nd_draw_checkmark_circle(box, line, YES); }

static void nd_draw_info_circle_fill(NSRect box, CGFloat line) {
    [[NSBezierPath bezierPathWithOvalInRect:box] fill];
    [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    NSBezierPath *stem = nd_stroke(line * 1.1);
    [stem moveToPoint:nd_pt(box, 0.50, 0.26)];
    [stem lineToPoint:nd_pt(box, 0.50, 0.54)];
    [stem stroke];
    CGFloat dot = MAX(1.5, line * 1.2);
    NSRect dotR = NSMakeRect(NSMidX(box) - dot * 0.5, NSMinY(box) + NSHeight(box) * 0.68 - dot * 0.5, dot, dot);
    [[NSBezierPath bezierPathWithOvalInRect:dotR] fill];
    [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
}

static void nd_draw_exclamation_circle(NSRect box, CGFloat line, BOOL filled) {
    if (filled) {
        [[NSBezierPath bezierPathWithOvalInRect:box] fill];
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    } else {
        NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
        [c setLineWidth:line];
        [c stroke];
    }
    NSBezierPath *stem = nd_stroke(line * 1.1);
    [stem moveToPoint:nd_pt(box, 0.50, 0.74)];
    [stem lineToPoint:nd_pt(box, 0.50, 0.44)];
    [stem stroke];
    CGFloat dot = MAX(1.5, line * 1.2);
    NSRect dotR = NSMakeRect(NSMidX(box) - dot * 0.5, NSMinY(box) + NSHeight(box) * 0.28 - dot * 0.5, dot, dot);
    [[NSBezierPath bezierPathWithOvalInRect:dotR] fill];
    if (filled) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_exclamation_circle_outline(NSRect box, CGFloat line) { nd_draw_exclamation_circle(box, line, NO); }
static void nd_draw_exclamation_circle_fill(NSRect box, CGFloat line) { nd_draw_exclamation_circle(box, line, YES); }

static void nd_draw_ellipsis_circle(NSRect box, CGFloat line, BOOL filled) {
    if (filled) {
        [[NSBezierPath bezierPathWithOvalInRect:box] fill];
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    } else {
        NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
        [c setLineWidth:line];
        [c stroke];
    }
    CGFloat d = MAX(1.6, NSWidth(box) * 0.11);
    CGFloat xs[3] = { 0.30, 0.50, 0.70 };
    for (int i = 0; i < 3; i++) {
        NSRect r = NSMakeRect(NSMinX(box) + xs[i] * NSWidth(box) - d * 0.5, NSMidY(box) - d * 0.5, d, d);
        [[NSBezierPath bezierPathWithOvalInRect:r] fill];
    }
    if (filled) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_ellipsis_circle_outline(NSRect box, CGFloat line) { nd_draw_ellipsis_circle(box, line, NO); }
static void nd_draw_ellipsis_circle_fill(NSRect box, CGFloat line) { nd_draw_ellipsis_circle(box, line, YES); }

static void nd_draw_arrow_vert_circle(NSRect box, CGFloat line, BOOL up, BOOL filled) {
    if (filled) {
        [[NSBezierPath bezierPathWithOvalInRect:box] fill];
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationClear];
    } else {
        NSBezierPath *c = [NSBezierPath bezierPathWithOvalInRect:box];
        [c setLineWidth:line];
        [c stroke];
    }
    NSBezierPath *a = nd_stroke(line);
    [a moveToPoint:nd_pt(box, 0.50, 0.28)];
    [a lineToPoint:nd_pt(box, 0.50, 0.72)];
    if (up) {
        [a moveToPoint:nd_pt(box, 0.33, 0.55)];
        [a lineToPoint:nd_pt(box, 0.50, 0.72)];
        [a lineToPoint:nd_pt(box, 0.67, 0.55)];
    } else {
        [a moveToPoint:nd_pt(box, 0.33, 0.45)];
        [a lineToPoint:nd_pt(box, 0.50, 0.28)];
        [a lineToPoint:nd_pt(box, 0.67, 0.45)];
    }
    [a stroke];
    if (filled) {
        [[NSGraphicsContext currentContext] setCompositingOperation:NSCompositingOperationSourceOver];
    }
}

static void nd_draw_arrow_up_circle(NSRect box, CGFloat line) { nd_draw_arrow_vert_circle(box, line, YES, NO); }
static void nd_draw_arrow_up_circle_fill(NSRect box, CGFloat line) { nd_draw_arrow_vert_circle(box, line, YES, YES); }
static void nd_draw_arrow_down_circle(NSRect box, CGFloat line) { nd_draw_arrow_vert_circle(box, line, NO, NO); }
static void nd_draw_arrow_down_circle_fill(NSRect box, CGFloat line) { nd_draw_arrow_vert_circle(box, line, NO, YES); }

static void nd_draw_lock(NSRect box, CGFloat line, BOOL filled, BOOL unlocked) {
    NSBezierPath *shackle = nd_stroke(line);
    CGFloat cx = NSMidX(box) + (unlocked ? NSWidth(box) * 0.14 : 0.0);
    CGFloat r = NSWidth(box) * 0.20;
    CGFloat baseY = NSMinY(box) + NSHeight(box) * 0.54;
    [shackle moveToPoint:NSMakePoint(cx - r, baseY)];
    [shackle lineToPoint:NSMakePoint(cx - r, baseY + r * 0.75)];
    [shackle appendBezierPathWithArcWithCenter:NSMakePoint(cx, baseY + r * 0.75)
                                        radius:r
                                    startAngle:180.0
                                      endAngle:0.0
                                     clockwise:YES];
    if (!unlocked) {
        [shackle lineToPoint:NSMakePoint(cx + r, baseY)];
    }
    [shackle stroke];

    NSRect body = NSMakeRect(NSMinX(box) + NSWidth(box) * 0.16, NSMinY(box) + NSHeight(box) * 0.08,
                             NSWidth(box) * 0.68, NSHeight(box) * 0.48);
    NSBezierPath *bp = [NSBezierPath bezierPathWithRoundedRect:body xRadius:line yRadius:line];
    if (filled) {
        [bp fill];
    } else {
        [bp setLineWidth:line];
        [bp stroke];
    }
}

static void nd_draw_lock_fill(NSRect box, CGFloat line) { nd_draw_lock(box, line, YES, NO); }
static void nd_draw_lock_open(NSRect box, CGFloat line) { nd_draw_lock(box, line, NO, YES); }
static void nd_draw_lock_open_fill(NSRect box, CGFloat line) { nd_draw_lock(box, line, YES, YES); }

static void nd_draw_speedometer(NSRect box, CGFloat line) {
    NSPoint center = NSMakePoint(NSMidX(box), NSMinY(box) + NSHeight(box) * 0.36);
    CGFloat r = NSWidth(box) * 0.42;
    NSBezierPath *arc = nd_stroke(line);
    [arc appendBezierPathWithArcWithCenter:center radius:r startAngle:205.0 endAngle:-25.0 clockwise:YES];
    [arc stroke];
    NSBezierPath *needle = nd_stroke(line * 1.1);
    [needle moveToPoint:center];
    [needle lineToPoint:NSMakePoint(center.x + r * 0.62, center.y + r * 0.56)];
    [needle stroke];
    CGFloat hub = MAX(2.0, line * 1.5);
    [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(center.x - hub * 0.5, center.y - hub * 0.5, hub, hub)] fill];
}

static void nd_draw_grid_square(NSRect box, CGFloat line) {
    NSBezierPath *outer = [NSBezierPath bezierPathWithRoundedRect:box xRadius:line * 1.2 yRadius:line * 1.2];
    [outer setLineWidth:line];
    [outer stroke];
    CGFloat pad = NSWidth(box) * 0.22;
    CGFloat span = NSWidth(box) - 2.0 * pad;
    CGFloat cell = span * 0.22;
    CGFloat step = (span - cell) * 0.5;
    for (int r = 0; r < 3; r++) {
        for (int c = 0; c < 3; c++) {
            NSRect dot = NSMakeRect(NSMinX(box) + pad + c * step, NSMinY(box) + pad + r * step, cell, cell);
            [[NSBezierPath bezierPathWithRoundedRect:dot xRadius:0.5 yRadius:0.5] fill];
        }
    }
}

static void nd_draw_tortoise(NSRect box, CGFloat line, BOOL filled) {
    // Clean stylized turtle silhouette (speed-limit indicator in Transmission).
    NSBezierPath *shell = nd_stroke(line);
    NSPoint center = NSMakePoint(NSMinX(box) + NSWidth(box) * 0.44, NSMinY(box) + NSHeight(box) * 0.36);
    CGFloat r = NSWidth(box) * 0.28;
    [shell appendBezierPathWithArcWithCenter:center radius:r startAngle:180.0 endAngle:0.0 clockwise:YES];
    [shell closePath];
    if (filled) {
        [shell fill];
    } else {
        [shell stroke];
    }
    // Head
    NSRect head = NSMakeRect(NSMinX(box) + NSWidth(box) * 0.72, NSMinY(box) + NSHeight(box) * 0.34,
                             NSWidth(box) * 0.22, NSHeight(box) * 0.18);
    NSBezierPath *hp = [NSBezierPath bezierPathWithOvalInRect:head];
    if (filled) {
        [hp fill];
    } else {
        [hp setLineWidth:line];
        [hp stroke];
    }
    // Legs
    NSBezierPath *legs = nd_stroke(line * 1.1);
    [legs moveToPoint:nd_pt(box, 0.26, 0.36)];
    [legs lineToPoint:nd_pt(box, 0.22, 0.20)];
    [legs moveToPoint:nd_pt(box, 0.62, 0.36)];
    [legs lineToPoint:nd_pt(box, 0.66, 0.20)];
    [legs stroke];
}

static void nd_draw_tortoise_outline(NSRect box, CGFloat line) { nd_draw_tortoise(box, line, NO); }
static void nd_draw_tortoise_fill(NSRect box, CGFloat line) { nd_draw_tortoise(box, line, YES); }

static void nd_draw_eye_slash(NSRect box, CGFloat line) {
    NSBezierPath *eye = nd_stroke(line);
    [eye moveToPoint:nd_pt(box, 0.08, 0.50)];
    [eye curveToPoint:nd_pt(box, 0.92, 0.50) controlPoint1:nd_pt(box, 0.30, 0.80) controlPoint2:nd_pt(box, 0.70, 0.80)];
    [eye curveToPoint:nd_pt(box, 0.08, 0.50) controlPoint1:nd_pt(box, 0.70, 0.20) controlPoint2:nd_pt(box, 0.30, 0.20)];
    [eye stroke];
    CGFloat p = NSWidth(box) * 0.20;
    [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(NSMidX(box) - p * 0.5, NSMidY(box) - p * 0.5, p, p)] fill];
    NSBezierPath *slash = nd_stroke(line * 1.1);
    [slash moveToPoint:nd_pt(box, 0.16, 0.16)];
    [slash lineToPoint:nd_pt(box, 0.84, 0.84)];
    [slash stroke];
}

static NeoDeskSymbolDrawer nd_drawer_for_symbol(NSString *name) {
    static const struct {
        const char *name;
        NeoDeskSymbolDrawer draw;
    } table[] = {
        { "nosign", nd_draw_nosign },
        { "pause.circle", nd_draw_pause_circle },
        { "pause.circle.fill", nd_draw_pause_circle_fill },
        { "play.circle", nd_draw_play_circle },
        { "play.circle.fill", nd_draw_play_circle_fill },
        { "stop.circle", nd_draw_stop_circle },
        { "stop.circle.fill", nd_draw_stop_circle_fill },
        { "arrow.clockwise.circle", nd_draw_arrow_cw_circle },
        { "arrow.clockwise.circle.fill", nd_draw_arrow_cw_circle_fill },
        { "plus.circle", nd_draw_plus_circle },
        { "plus.circle.fill", nd_draw_plus_circle_fill },
        { "minus.circle", nd_draw_minus_circle },
        { "minus.circle.fill", nd_draw_minus_circle_fill },
        { "xmark.circle.fill", nd_draw_xmark_circle_fill },
        { "checkmark.circle", nd_draw_checkmark_circle_outline },
        { "checkmark.circle.fill", nd_draw_checkmark_circle_fill },
        { "info.circle.fill", nd_draw_info_circle_fill },
        { "exclamationmark.circle", nd_draw_exclamation_circle_outline },
        { "exclamationmark.circle.fill", nd_draw_exclamation_circle_fill },
        { "ellipsis.circle", nd_draw_ellipsis_circle_outline },
        { "ellipsis.circle.fill", nd_draw_ellipsis_circle_fill },
        { "arrow.up.circle", nd_draw_arrow_up_circle },
        { "arrow.up.circle.fill", nd_draw_arrow_up_circle_fill },
        { "arrow.down.circle", nd_draw_arrow_down_circle },
        { "arrow.down.circle.fill", nd_draw_arrow_down_circle_fill },
        { "lock.fill", nd_draw_lock_fill },
        { "lock.open", nd_draw_lock_open },
        { "lock.open.fill", nd_draw_lock_open_fill },
        { "speedometer", nd_draw_speedometer },
        { "square.grid.3x3.fill.square", nd_draw_grid_square },
        { "tortoise", nd_draw_tortoise_outline },
        { "tortoise.fill", nd_draw_tortoise_fill },
        { "turtle", nd_draw_tortoise_outline },
        { "turtle.fill", nd_draw_tortoise_fill },
        { "eye.slash", nd_draw_eye_slash },
        { "eye.slash.fill", nd_draw_eye_slash },
    };
    const char *utf8 = [name UTF8String];
    if (utf8 == NULL) return NULL;
    for (size_t i = 0; i < sizeof(table) / sizeof(table[0]); i++) {
        if (strcmp(table[i].name, utf8) == 0) {
            return table[i].draw;
        }
    }
    return NULL;
}

typedef NSImage *(*SystemSymbolIMP)(id, SEL, NSString *, NSString *, NSImageSymbolConfiguration *);
static SystemSymbolIMP gOrigSystemSymbolIMP = NULL;

static NSImage *nd_systemSymbolImageNamed(
    id self,
    SEL _cmd,
    NSString *name,
    NSString *description,
    NSImageSymbolConfiguration *configuration
) {
    if (gOrigSystemSymbolIMP != NULL) {
        NSImage *orig = gOrigSystemSymbolIMP(self, _cmd, name, description, configuration);
        if (orig != nil) {
            return orig;
        }
    }
    if ([name length] == 0) {
        return nil;
    }
    NeoDeskSymbolDrawer draw = nd_drawer_for_symbol(name);
    if (draw == NULL) {
        return nil;
    }
    CGFloat side = 16.0;
    if (configuration != nil && [configuration respondsToSelector:@selector(_placeholderSide)]) {
        CGFloat (*sideFn)(id, SEL) = (CGFloat (*)(id, SEL))objc_msgSend;
        CGFloat configured = sideFn(configuration, @selector(_placeholderSide));
        if (configured >= 8.0 && configured <= 128.0) {
            side = configured;
        }
    }
    NSSize size = NSMakeSize(side, side);
    NSImage *image = [[[NSImage alloc] initWithSize:size] autorelease];
    NSCustomImageRep *rep = [[NSCustomImageRep alloc]
        initWithSize:size
             flipped:NO
      drawingHandler:^BOOL(NSRect rect) {
          CGFloat line = MAX(1.1, floor(NSWidth(rect) / 11.5));
          NSRect box = NSInsetRect(rect, line * 1.15, line * 1.15);
          [[NSColor blackColor] set];
          draw(box, line);
          return YES;
      }];
    [image addRepresentation:rep];
    [rep release];
    [image setTemplate:YES];
    if (description != nil && [image respondsToSelector:@selector(setAccessibilityDescription:)]) {
        [image setAccessibilityDescription:description];
    }
    return image;
}

// ---------------------------------------------------------------------------
// 4. Clean open/save fallback panel (hide LinuxHome, folder symlinks, USB drives)
// ---------------------------------------------------------------------------

typedef void (*VoidIMP)(id, SEL);
typedef NSString *(*KindLookupIMP)(id, SEL, NSURL *);
typedef NSArray *(*FavoritePlacesIMP)(id, SEL);

static VoidIMP gOrigFSReloadIMP = NULL;
static KindLookupIMP gOrigFSLookupKindIMP = NULL;
static FavoritePlacesIMP gOrigFavoritePlacesIMP = NULL;

static void nd_fsDataSourceReload(id self, SEL _cmd) {
    if (gOrigFSReloadIMP != NULL) {
        gOrigFSReloadIMP(self, _cmd);
    }
    if (![self respondsToSelector:@selector(rootURL)]) return;
    NSURL *rootURL = [self performSelector:@selector(rootURL)];
    NSString *rootPath = [[rootURL path] stringByStandardizingPath];
    NSString *homePath = [NSHomeDirectory() stringByStandardizingPath];
    if (![rootPath isEqualToString:homePath]) return;

    Class cls = object_getClass(self);
    Ivar entriesIvar = class_getInstanceVariable(cls, "_entries");
    Ivar dirFlagsIvar = class_getInstanceVariable(cls, "_directoryFlags");
    Ivar enabledFlagsIvar = class_getInstanceVariable(cls, "_enabledFlags");
    if (entriesIvar == NULL) return;

    NSMutableArray *entries = (NSMutableArray *)object_getIvar(self, entriesIvar);
    NSMutableArray *dirFlags = dirFlagsIvar ? (NSMutableArray *)object_getIvar(self, dirFlagsIvar) : nil;
    NSMutableArray *enabledFlags = enabledFlagsIvar ? (NSMutableArray *)object_getIvar(self, enabledFlagsIvar) : nil;
    if (![entries isKindOfClass:[NSMutableArray class]]) return;

    for (NSInteger i = (NSInteger)[entries count] - 1; i >= 0; i--) {
        NSURL *u = [entries objectAtIndex:(NSUInteger)i];
        if ([[u lastPathComponent] isEqualToString:@"LinuxHome"]) {
            [entries removeObjectAtIndex:(NSUInteger)i];
            if ([dirFlags isKindOfClass:[NSMutableArray class]] && (NSUInteger)i < [dirFlags count]) {
                [dirFlags removeObjectAtIndex:(NSUInteger)i];
            }
            if ([enabledFlags isKindOfClass:[NSMutableArray class]] && (NSUInteger)i < [enabledFlags count]) {
                [enabledFlags removeObjectAtIndex:(NSUInteger)i];
            }
        }
    }
}

static NSString *nd_fsDataSourceLookupKind(id self, SEL _cmd, NSURL *url) {
    NSString *path = [url path];
    if ([path length] > 0) {
        const char *fsPath = [path fileSystemRepresentation];
        struct stat lst, st;
        if (lstat(fsPath, &lst) == 0 && S_ISLNK(lst.st_mode) && stat(fsPath, &st) == 0 && S_ISDIR(st.st_mode)) {
            if ([[[path pathExtension] lowercaseString] isEqualToString:@"app"]) {
                return @"Application";
            }
            return @"Folder";
        }
    }
    if (gOrigFSLookupKindIMP != NULL) {
        return gOrigFSLookupKindIMP(self, _cmd, url);
    }
    return @"Document";
}

static NSArray *nd_savePanelFavoritePlaces(id self, SEL _cmd) {
    NSArray *orig = gOrigFavoritePlacesIMP ? gOrigFavoritePlacesIMP(self, _cmd) : [NSArray array];
    NSMutableArray *places = [NSMutableArray arrayWithArray:orig ?: [NSArray array]];
    NSFileManager *fm = [NSFileManager defaultManager];
    NSString *user = NSUserName();
    if ([user length] == 0) return places;

    NSArray *mediaRoots = [NSArray arrayWithObjects:
        [NSString stringWithFormat:@"/Volumes/SystemRoot/run/media/%@", user],
        [NSString stringWithFormat:@"/Volumes/SystemRoot/media/%@", user],
        nil];
    NSMutableSet *seenPaths = [NSMutableSet set];
    for (NSDictionary *p in places) {
        NSString *existing = [p objectForKey:@"path"];
        if (existing != nil) [seenPaths addObject:existing];
    }
    for (NSString *root in mediaRoots) {
        BOOL isDir = NO;
        if (![fm fileExistsAtPath:root isDirectory:&isDir] || !isDir) continue;
        NSArray *mounts = [fm contentsOfDirectoryAtPath:root error:nil];
        for (NSString *mountName in mounts) {
            if ([mountName hasPrefix:@"."]) continue;
            NSString *fullPath = [root stringByAppendingPathComponent:mountName];
            BOOL mDir = NO;
            if (![fm fileExistsAtPath:fullPath isDirectory:&mDir] || !mDir) continue;
            if ([seenPaths containsObject:fullPath]) continue;
            [seenPaths addObject:fullPath];
            [places addObject:[NSDictionary dictionaryWithObjectsAndKeys:
                mountName, @"title",
                fullPath, @"path",
                nil]];
        }
    }
    return places;
}

// ---------------------------------------------------------------------------
// 5. Legacy WebKit1 WebFrame main-thread marshaling (fixes MacDown background render)
// ---------------------------------------------------------------------------

typedef void (*WFVoidIMP)(id, SEL);
typedef void (*WFObjIMP)(id, SEL, id);
typedef void (*WFObj2IMP)(id, SEL, id, id);
typedef void (*WFObj3IMP)(id, SEL, id, id, id);
typedef void (*WFObj4IMP)(id, SEL, id, id, id, id);

static VoidIMP gOrigAppFinishLaunchingIMP = NULL;
static WFObj2IMP gOrigWFLoadHTML = NULL;
static WFObjIMP gOrigWFLoadRequest = NULL;
static WFObj4IMP gOrigWFLoadData = NULL;
static WFObj3IMP gOrigWFLoadAltHTML = NULL;
static WFObjIMP gOrigWFLoadArchive = NULL;
static WFVoidIMP gOrigWFStopLoading = NULL;
static WFVoidIMP gOrigWFReload = NULL;
static WFVoidIMP gOrigWFReloadFromOrigin = NULL;

static void nd_wf_loadHTML(id self, SEL _cmd, id html, id baseURL) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        id a1 = [html copy];
        id a2 = [baseURL retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFLoadHTML != NULL) gOrigWFLoadHTML(s, _cmd, a1, a2);
            [a2 release];
            [a1 release];
            [s release];
        });
        return;
    }
    if (gOrigWFLoadHTML != NULL) gOrigWFLoadHTML(self, _cmd, html, baseURL);
}

static void nd_wf_loadRequest(id self, SEL _cmd, id req) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        id a1 = [req retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFLoadRequest != NULL) gOrigWFLoadRequest(s, _cmd, a1);
            [a1 release];
            [s release];
        });
        return;
    }
    if (gOrigWFLoadRequest != NULL) gOrigWFLoadRequest(self, _cmd, req);
}

static void nd_wf_loadData(id self, SEL _cmd, id data, id mime, id enc, id baseURL) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        id a1 = [data retain];
        id a2 = [mime copy];
        id a3 = [enc copy];
        id a4 = [baseURL retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFLoadData != NULL) gOrigWFLoadData(s, _cmd, a1, a2, a3, a4);
            [a4 release];
            [a3 release];
            [a2 release];
            [a1 release];
            [s release];
        });
        return;
    }
    if (gOrigWFLoadData != NULL) gOrigWFLoadData(self, _cmd, data, mime, enc, baseURL);
}

static void nd_wf_loadAltHTML(id self, SEL _cmd, id html, id baseURL, id unreachURL) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        id a1 = [html copy];
        id a2 = [baseURL retain];
        id a3 = [unreachURL retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFLoadAltHTML != NULL) gOrigWFLoadAltHTML(s, _cmd, a1, a2, a3);
            [a3 release];
            [a2 release];
            [a1 release];
            [s release];
        });
        return;
    }
    if (gOrigWFLoadAltHTML != NULL) gOrigWFLoadAltHTML(self, _cmd, html, baseURL, unreachURL);
}

static void nd_wf_loadArchive(id self, SEL _cmd, id archive) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        id a1 = [archive retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFLoadArchive != NULL) gOrigWFLoadArchive(s, _cmd, a1);
            [a1 release];
            [s release];
        });
        return;
    }
    if (gOrigWFLoadArchive != NULL) gOrigWFLoadArchive(self, _cmd, archive);
}

static void nd_wf_stopLoading(id self, SEL _cmd) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFStopLoading != NULL) gOrigWFStopLoading(s, _cmd);
            [s release];
        });
        return;
    }
    if (gOrigWFStopLoading != NULL) gOrigWFStopLoading(self, _cmd);
}

static void nd_wf_reload(id self, SEL _cmd) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFReload != NULL) gOrigWFReload(s, _cmd);
            [s release];
        });
        return;
    }
    if (gOrigWFReload != NULL) gOrigWFReload(self, _cmd);
}

static void nd_wf_reloadFromOrigin(id self, SEL _cmd) {
    if (![NSThread isMainThread]) {
        id s = [self retain];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (gOrigWFReloadFromOrigin != NULL) gOrigWFReloadFromOrigin(s, _cmd);
            [s release];
        });
        return;
    }
    if (gOrigWFReloadFromOrigin != NULL) gOrigWFReloadFromOrigin(self, _cmd);
}

static void nd_install_webframe_thread_guard(void) {
    static BOOL installed = NO;
    if (installed) return;
    Class wfClass = NSClassFromString(@"WebFrame");
    if (wfClass == Nil) return;
    installed = YES;

    Method m;
    if ((m = class_getInstanceMethod(wfClass, @selector(loadHTMLString:baseURL:))) != NULL)
        gOrigWFLoadHTML = (WFObj2IMP)method_setImplementation(m, (IMP)nd_wf_loadHTML);
    if ((m = class_getInstanceMethod(wfClass, @selector(loadRequest:))) != NULL)
        gOrigWFLoadRequest = (WFObjIMP)method_setImplementation(m, (IMP)nd_wf_loadRequest);
    if ((m = class_getInstanceMethod(wfClass, @selector(loadData:MIMEType:textEncodingName:baseURL:))) != NULL)
        gOrigWFLoadData = (WFObj4IMP)method_setImplementation(m, (IMP)nd_wf_loadData);
    if ((m = class_getInstanceMethod(wfClass, @selector(loadAlternateHTMLString:baseURL:forUnreachableURL:))) != NULL)
        gOrigWFLoadAltHTML = (WFObj3IMP)method_setImplementation(m, (IMP)nd_wf_loadAltHTML);
    if ((m = class_getInstanceMethod(wfClass, @selector(loadArchive:))) != NULL)
        gOrigWFLoadArchive = (WFObjIMP)method_setImplementation(m, (IMP)nd_wf_loadArchive);
    if ((m = class_getInstanceMethod(wfClass, @selector(stopLoading))) != NULL)
        gOrigWFStopLoading = (WFVoidIMP)method_setImplementation(m, (IMP)nd_wf_stopLoading);
    if ((m = class_getInstanceMethod(wfClass, @selector(reload))) != NULL)
        gOrigWFReload = (WFVoidIMP)method_setImplementation(m, (IMP)nd_wf_reload);
    if ((m = class_getInstanceMethod(wfClass, @selector(reloadFromOrigin))) != NULL)
        gOrigWFReloadFromOrigin = (WFVoidIMP)method_setImplementation(m, (IMP)nd_wf_reloadFromOrigin);
}

static void nd_appFinishLaunching(id self, SEL _cmd) {
    nd_install_webframe_thread_guard();
    if (gOrigAppFinishLaunchingIMP != NULL) {
        gOrigAppFinishLaunchingIMP(self, _cmd);
    }
}

typedef BOOL (*HasMainMenuForStyleIMP)(id, SEL, NSWindowStyleMask);
typedef BOOL (*BoolIMP)(id, SEL);
static HasMainMenuForStyleIMP gOrigHasMainMenuForStyleIMP = NULL;
static BoolIMP gOrigHasMainMenuIMP = NULL;

static BOOL nd_windowHasMainMenuForStyleMask(id self, SEL _cmd, NSWindowStyleMask styleMask) {
    // Alerts and simple dialog windows are neither resizable nor miniaturizable and never carry
    // a macOS application menu strip (`#185`).
    if ((styleMask & (NSWindowStyleMaskResizable | NSWindowStyleMaskMiniaturizable)) == 0) {
        return NO;
    }
    return gOrigHasMainMenuForStyleIMP ? gOrigHasMainMenuForStyleIMP(self, _cmd, styleMask) : NO;
}

static BOOL nd_windowHasMainMenu(id self, SEL _cmd) {
    if ([self isKindOfClass:[NSPanel class]] || [(NSWindow *)self isSheet] || [NSApp modalWindow] == self) {
        return NO;
    }
    return gOrigHasMainMenuIMP ? gOrigHasMainMenuIMP(self, _cmd) : NO;
}

__attribute__((constructor))
static void neodesk_appkit_overlay_init(void) {
    // 0. Exclude alerts, sheets, panels, and modal dialogs from carrying an in-window menu bar.
    Class winMeta = object_getClass([NSWindow class]);
    Method styleMenuMethod = class_getInstanceMethod(winMeta, @selector(hasMainMenuForStyleMask:));
    if (styleMenuMethod != NULL) {
        gOrigHasMainMenuForStyleIMP =
            (HasMainMenuForStyleIMP)method_setImplementation(styleMenuMethod, (IMP)nd_windowHasMainMenuForStyleMask);
    }
    Method hasMenuMethod = class_getInstanceMethod([NSWindow class], @selector(hasMainMenu));
    if (hasMenuMethod != NULL) {
        gOrigHasMainMenuIMP = (BoolIMP)method_setImplementation(hasMenuMethod, (IMP)nd_windowHasMainMenu);
    }

    // 1. Install missing SF Symbols vector fallback on +[NSImage _systemSymbolImageNamed:description:configuration:]
    Class imgMeta = object_getClass([NSImage class]);
    SEL symSel = @selector(_systemSymbolImageNamed:description:configuration:);
    Method symMethod = class_getInstanceMethod(imgMeta, symSel);
    if (symMethod != NULL) {
        gOrigSystemSymbolIMP = (SystemSymbolIMP)method_setImplementation(symMethod, (IMP)nd_systemSymbolImageNamed);
    }

    // 2. Clean open/save fallback dialog (hide LinuxHome, show folder symlinks as "Folder")
    Class dsClass = NSClassFromString(@"_NSFileSystemDataSource");
    if (dsClass != Nil) {
        Method reloadMethod = class_getInstanceMethod(dsClass, @selector(reload));
        if (reloadMethod != NULL) {
            gOrigFSReloadIMP = (VoidIMP)method_setImplementation(reloadMethod, (IMP)nd_fsDataSourceReload);
        }
        Method kindMethod = class_getInstanceMethod(dsClass, @selector(_lookUpKindOfEntry:));
        if (kindMethod != NULL) {
            gOrigFSLookupKindIMP = (KindLookupIMP)method_setImplementation(kindMethod, (IMP)nd_fsDataSourceLookupKind);
        }
    }

    // 3. Add mounted USB/removable drives to open/save fallback sidebar
    Class navClass = NSClassFromString(@"_NSSavePanelNavigation");
    if (navClass != Nil) {
        Method favMethod = class_getInstanceMethod(navClass, @selector(_favoritePlaces));
        if (favMethod != NULL) {
            gOrigFavoritePlacesIMP =
                (FavoritePlacesIMP)method_setImplementation(favMethod, (IMP)nd_savePanelFavoritePlaces);
        }
    }

    // 4. Marshal legacy WebKit1 WebFrame load/control calls from background threads to the main
    //    queue (prevents secondary-thread NSException in MacDown and legacy WebKit apps).
    Method finishLaunchingMethod = class_getInstanceMethod([NSApplication class], @selector(finishLaunching));
    if (finishLaunchingMethod != NULL) {
        gOrigAppFinishLaunchingIMP =
            (VoidIMP)method_setImplementation(finishLaunchingMethod, (IMP)nd_appFinishLaunching);
    }
    nd_install_webframe_thread_guard();
}
