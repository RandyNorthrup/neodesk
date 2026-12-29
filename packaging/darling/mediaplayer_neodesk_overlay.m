// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room MediaPlayer overlay for NeoDesk macOS runtime (#185):
// - MPChangePlaybackRateCommandEvent (required by IINA and media players supporting rate controls)

#import <Foundation/Foundation.h>
#import <MediaPlayer/MediaPlayer.h>

@interface MPRemoteCommandEvent (NeoDeskInit)
- (instancetype)initWithCommand:(MPRemoteCommand *)command timestamp:(NSTimeInterval)timestamp;
@end

@interface MPChangePlaybackRateCommandEvent : MPRemoteCommandEvent {
    float _playbackRate;
}

@property (nonatomic, readonly) float playbackRate;

- (instancetype)initWithCommand:(MPRemoteCommand *)command
                      timestamp:(NSTimeInterval)timestamp
                   playbackRate:(float)playbackRate;

@end

@implementation MPChangePlaybackRateCommandEvent

@synthesize playbackRate = _playbackRate;

- (instancetype)initWithCommand:(MPRemoteCommand *)command
                      timestamp:(NSTimeInterval)timestamp
                   playbackRate:(float)playbackRate {
    self = [super initWithCommand:command timestamp:timestamp];
    if (self != nil) {
        _playbackRate = playbackRate;
    }
    return self;
}

- (instancetype)init {
    return [self initWithCommand:nil timestamp:0.0 playbackRate:1.0f];
}

@end
