// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room Foundation overlay for NeoDesk macOS runtime (#185):
// - Implements NSKeyedUnarchiver `$classhints` fallback for both XML and binary archives so
//   archives carrying non-resident classes with fallback hints (e.g. `OC_PythonString` with
//   `$classhints = [NSString]` in MacDown's `treats.map`) decode cleanly while preserving
//   explicit `setClass:forClassName:` mappings, real classes, delegate hooks, and secure coding.

#import <Foundation/Foundation.h>
#import <objc/runtime.h>
#include <string.h>

static const void *kNDClassHintsAssocKey = &kNDClassHintsAssocKey;

static id (*g_orig_initForReadingWithData)(id, SEL, NSData *) = NULL;
static id (*g_orig_initForReadingFromDataError)(id, SEL, NSData *, NSError **) = NULL;
static Class (*g_orig_classForClassName)(id, SEL, NSString *) = NULL;

static BOOL nd_data_mentions_classhints(NSData *data) {
    if (data == nil || ![data isKindOfClass:[NSData class]] || [data length] < 11) {
        return NO;
    }
    return memmem([data bytes], [data length], "$classhints", 11) != NULL;
}

static void nd_attach_classhints_from_data(id unarchiver, NSData *data) {
    if (unarchiver == nil || !nd_data_mentions_classhints(data)) {
        return;
    }
    if (objc_getAssociatedObject(unarchiver, kNDClassHintsAssocKey) != nil) {
        return;
    }
    @autoreleasepool {
        NSPropertyListFormat fmt = NSPropertyListBinaryFormat_v1_0;
        id plist = [NSPropertyListSerialization propertyListWithData:data
                                                             options:NSPropertyListImmutable
                                                              format:&fmt
                                                               error:NULL];
        if (![plist isKindOfClass:[NSDictionary class]]) {
            return;
        }
        id objects = [(NSDictionary *)plist objectForKey:@"$objects"];
        if (![objects isKindOfClass:[NSArray class]]) {
            return;
        }
        NSMutableDictionary *map = nil;
        for (id entry in (NSArray *)objects) {
            if (![entry isKindOfClass:[NSDictionary class]]) {
                continue;
            }
            NSDictionary *dict = (NSDictionary *)entry;
            id className = [dict objectForKey:@"$classname"];
            id hints = [dict objectForKey:@"$classhints"];
            if (![className isKindOfClass:[NSString class]] || [(NSString *)className length] == 0) {
                continue;
            }
            NSMutableArray *cleanHints = [NSMutableArray array];
            if ([hints isKindOfClass:[NSArray class]]) {
                for (id h in (NSArray *)hints) {
                    if ([h isKindOfClass:[NSString class]] && [(NSString *)h length] > 0) {
                        [cleanHints addObject:h];
                    }
                }
            } else if ([hints isKindOfClass:[NSString class]] && [(NSString *)hints length] > 0) {
                [cleanHints addObject:hints];
            }
            if ([cleanHints count] > 0) {
                if (map == nil) {
                    map = [NSMutableDictionary dictionary];
                }
                if ([map objectForKey:className] == nil) {
                    [map setObject:cleanHints forKey:className];
                }
            }
        }
        if (map != nil && [map count] > 0) {
            objc_setAssociatedObject(unarchiver, kNDClassHintsAssocKey, map, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        }
    }
}

static id nd_initForReadingWithData(id self, SEL _cmd, NSData *data) {
    id res = g_orig_initForReadingWithData(self, _cmd, data);
    if (res != nil) {
        nd_attach_classhints_from_data(res, data);
    }
    return res;
}

static id nd_initForReadingFromDataError(id self, SEL _cmd, NSData *data, NSError **error) {
    id res = g_orig_initForReadingFromDataError(self, _cmd, data, error);
    if (res != nil) {
        nd_attach_classhints_from_data(res, data);
    }
    return res;
}

static Class nd_classForClassName(id self, SEL _cmd, NSString *codedName) {
    Class mapped = g_orig_classForClassName(self, _cmd, codedName);
    if (mapped != Nil || codedName == nil) {
        return mapped;
    }
    // Preserve standard resolution order: class-level mapping and real runtime classes always take
    // precedence over `$classhints`.
    if ([[self class] classForClassName:codedName] != Nil || NSClassFromString(codedName) != Nil) {
        return Nil;
    }
    NSDictionary *map = (NSDictionary *)objc_getAssociatedObject(self, kNDClassHintsAssocKey);
    if (map == nil) {
        return Nil;
    }
    NSArray *hints = [map objectForKey:codedName];
    if (hints == nil) {
        return Nil;
    }
    for (NSString *hintName in hints) {
        Class hintCls = g_orig_classForClassName(self, _cmd, hintName);
        if (hintCls == Nil) {
            hintCls = [[self class] classForClassName:hintName];
        }
        if (hintCls == Nil) {
            hintCls = NSClassFromString(hintName);
        }
        if (hintCls != Nil) {
            return hintCls;
        }
    }
    return Nil;
}

__attribute__((constructor))
static void nd_foundation_overlay_init(void) {
    Class cls = objc_getClass("NSKeyedUnarchiver");
    if (cls == Nil) {
        return;
    }
    Method m1 = class_getInstanceMethod(cls, @selector(initForReadingWithData:));
    if (m1 != NULL) {
        g_orig_initForReadingWithData = (id (*)(id, SEL, NSData *))method_setImplementation(
            m1, (IMP)nd_initForReadingWithData);
    }
    Method m2 = class_getInstanceMethod(cls, @selector(initForReadingFromData:error:));
    if (m2 != NULL) {
        g_orig_initForReadingFromDataError = (id (*)(id, SEL, NSData *, NSError **))method_setImplementation(
            m2, (IMP)nd_initForReadingFromDataError);
    }
    Method m3 = class_getInstanceMethod(cls, @selector(classForClassName:));
    if (m3 != NULL) {
        g_orig_classForClassName = (Class (*)(id, SEL, NSString *))method_setImplementation(
            m3, (IMP)nd_classForClassName);
    }
}
