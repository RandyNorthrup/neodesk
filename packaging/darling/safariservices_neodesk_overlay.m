// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room SafariServices overlay for NeoDesk macOS runtime (#185):
// - SFSafariApplication, SFSafariExtensionManager, SFSafariExtensionState (used by IINA & macOS apps with Safari extensions)

#import <Foundation/Foundation.h>
@class NSRunningApplication;

NSString * const SFErrorDomain = @"SFErrorDomain";

static NSError *nd_safari_extension_error(NSString *detail) {
    return [NSError errorWithDomain:SFErrorDomain
                               code:1 /* SFErrorNoExtensionFound */
                           userInfo:@{ NSLocalizedDescriptionKey: detail }];
}

@interface SFSafariExtensionState : NSObject
@property (nonatomic, readonly, getter=isEnabled) BOOL enabled;
@end

@implementation SFSafariExtensionState
- (BOOL)isEnabled { return NO; }
@end

@interface SFSafariExtensionManager : NSObject
+ (void)getStateOfSafariExtensionWithIdentifier:(NSString *)identifier
                              completionHandler:(void (^)(SFSafariExtensionState *state, NSError *error))completionHandler;
@end

@implementation SFSafariExtensionManager
+ (void)getStateOfSafariExtensionWithIdentifier:(NSString *)identifier
                              completionHandler:(void (^)(SFSafariExtensionState *state, NSError *error))completionHandler {
    (void)identifier;
    if (completionHandler != nil) {
        SFSafariExtensionState *st = [[[SFSafariExtensionState alloc] init] autorelease];
        completionHandler(st, nil);
    }
}
@end

@interface SFSafariApplication : NSObject
+ (void)getActiveWindowWithCompletionHandler:(void (^)(id activeWindow))completionHandler;
+ (void)getAllWindowsWithCompletionHandler:(void (^)(NSArray *windows))completionHandler;
+ (void)openWindowWithURL:(NSURL *)url completionHandler:(void (^)(id window))completionHandler;
+ (void)setToolbarItemsNeedUpdate;
+ (void)showPreferencesForExtensionWithIdentifier:(NSString *)identifier
                                completionHandler:(void (^)(NSError *error))completionHandler;
+ (void)dispatchMessageWithName:(NSString *)messageName
        toExtensionWithIdentifier:(NSString *)identifier
                       userInfo:(NSDictionary<NSString *, id> *)userInfo
              completionHandler:(void (^)(NSError *error))completionHandler;
+ (void)getHostApplicationWithCompletionHandler:(void (^)(NSRunningApplication *hostApplication))completionHandler;
@end

@implementation SFSafariApplication

+ (void)getActiveWindowWithCompletionHandler:(void (^)(id activeWindow))completionHandler {
    if (completionHandler != nil) completionHandler(nil);
}

+ (void)getAllWindowsWithCompletionHandler:(void (^)(NSArray *windows))completionHandler {
    if (completionHandler != nil) completionHandler(@[]);
}

+ (void)openWindowWithURL:(NSURL *)url completionHandler:(void (^)(id window))completionHandler {
    (void)url;
    if (completionHandler != nil) completionHandler(nil);
}

+ (void)setToolbarItemsNeedUpdate {}

+ (void)showPreferencesForExtensionWithIdentifier:(NSString *)identifier
                                completionHandler:(void (^)(NSError *error))completionHandler {
    (void)identifier;
    if (completionHandler != nil) {
        completionHandler(nd_safari_extension_error(@"Safari browser extensions are not installed on this system."));
    }
}

+ (void)dispatchMessageWithName:(NSString *)messageName
        toExtensionWithIdentifier:(NSString *)identifier
                       userInfo:(NSDictionary<NSString *, id> *)userInfo
              completionHandler:(void (^)(NSError *error))completionHandler {
    (void)messageName;
    (void)identifier;
    (void)userInfo;
    if (completionHandler != nil) {
        completionHandler(nd_safari_extension_error(@"Safari browser extension host is not installed on this system."));
    }
}

+ (void)getHostApplicationWithCompletionHandler:(void (^)(NSRunningApplication *hostApplication))completionHandler {
    if (completionHandler != nil) completionHandler(nil);
}

@end
