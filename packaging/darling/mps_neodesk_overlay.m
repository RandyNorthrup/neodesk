// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// Clean-room MetalPerformanceShaders overlay for NeoDesk macOS runtime (#185):
// - MPSImageDescriptor, MPSImage backing methods, and MPSTemporaryImage (required by WhatsApp & MPS clients)

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <MetalPerformanceShaders/MetalPerformanceShaders.h>
#import <objc/runtime.h>

typedef NS_ENUM(NSUInteger, MPSImageFeatureChannelFormat) {
    MPSImageFeatureChannelFormatNone = 0,
    MPSImageFeatureChannelFormatUnorm8 = 1,
    MPSImageFeatureChannelFormatUnorm16 = 2,
    MPSImageFeatureChannelFormatFloat16 = 3,
    MPSImageFeatureChannelFormatFloat32 = 4,
};

static MTLPixelFormat neodesk_mps_pixel_format(MPSImageFeatureChannelFormat fmt, NSUInteger channels) {
    switch (fmt) {
    case MPSImageFeatureChannelFormatUnorm8:
        if (channels <= 1) return MTLPixelFormatR8Unorm;
        if (channels <= 2) return MTLPixelFormatRG8Unorm;
        return MTLPixelFormatRGBA8Unorm;
    case MPSImageFeatureChannelFormatUnorm16:
        if (channels <= 1) return MTLPixelFormatR16Unorm;
        if (channels <= 2) return MTLPixelFormatRG16Unorm;
        return MTLPixelFormatRGBA16Unorm;
    case MPSImageFeatureChannelFormatFloat16:
        if (channels <= 1) return MTLPixelFormatR16Float;
        if (channels <= 2) return MTLPixelFormatRG16Float;
        return MTLPixelFormatRGBA16Float;
    case MPSImageFeatureChannelFormatFloat32:
        if (channels <= 1) return MTLPixelFormatR32Float;
        if (channels <= 2) return MTLPixelFormatRG32Float;
        return MTLPixelFormatRGBA32Float;
    case MPSImageFeatureChannelFormatNone:
    default:
        return MTLPixelFormatRGBA8Unorm;
    }
}

static NSUInteger neodesk_mps_precision(MPSImageFeatureChannelFormat fmt) {
    switch (fmt) {
    case MPSImageFeatureChannelFormatUnorm8: return 1;
    case MPSImageFeatureChannelFormatUnorm16:
    case MPSImageFeatureChannelFormatFloat16: return 2;
    case MPSImageFeatureChannelFormatFloat32: return 4;
    case MPSImageFeatureChannelFormatNone:
    default: return 1;
    }
}

@interface MPSImageDescriptor : NSObject <NSCopying> {
    NSUInteger _width;
    NSUInteger _height;
    NSUInteger _featureChannels;
    NSUInteger _numberOfImages;
    MPSImageFeatureChannelFormat _channelFormat;
    MTLCPUCacheMode _cpuCacheMode;
    MTLStorageMode _storageMode;
    MTLTextureUsage _usage;
}

@property (nonatomic) NSUInteger width;
@property (nonatomic) NSUInteger height;
@property (nonatomic) NSUInteger featureChannels;
@property (nonatomic) NSUInteger numberOfImages;
@property (nonatomic, readonly) MTLPixelFormat pixelFormat;
@property (nonatomic) MPSImageFeatureChannelFormat channelFormat;
@property (nonatomic) MTLCPUCacheMode cpuCacheMode;
@property (nonatomic) MTLStorageMode storageMode;
@property (nonatomic) MTLTextureUsage usage;

+ (instancetype)imageDescriptorWithChannelFormat:(MPSImageFeatureChannelFormat)channelFormat
                                           width:(NSUInteger)width
                                          height:(NSUInteger)height
                                 featureChannels:(NSUInteger)featureChannels;

+ (instancetype)imageDescriptorWithChannelFormat:(MPSImageFeatureChannelFormat)channelFormat
                                           width:(NSUInteger)width
                                          height:(NSUInteger)height
                                 featureChannels:(NSUInteger)featureChannels
                                  numberOfImages:(NSUInteger)numberOfImages
                                           usage:(MTLTextureUsage)usage;

@end

@implementation MPSImageDescriptor

@synthesize width = _width;
@synthesize height = _height;
@synthesize featureChannels = _featureChannels;
@synthesize numberOfImages = _numberOfImages;
@synthesize channelFormat = _channelFormat;
@synthesize cpuCacheMode = _cpuCacheMode;
@synthesize storageMode = _storageMode;
@synthesize usage = _usage;

+ (instancetype)imageDescriptorWithChannelFormat:(MPSImageFeatureChannelFormat)channelFormat
                                           width:(NSUInteger)width
                                          height:(NSUInteger)height
                                 featureChannels:(NSUInteger)featureChannels {
    return [self imageDescriptorWithChannelFormat:channelFormat
                                            width:width
                                           height:height
                                  featureChannels:featureChannels
                                   numberOfImages:1
                                            usage:(MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite)];
}

+ (instancetype)imageDescriptorWithChannelFormat:(MPSImageFeatureChannelFormat)channelFormat
                                           width:(NSUInteger)width
                                          height:(NSUInteger)height
                                 featureChannels:(NSUInteger)featureChannels
                                  numberOfImages:(NSUInteger)numberOfImages
                                           usage:(MTLTextureUsage)usage {
    MPSImageDescriptor *desc = [[[self alloc] init] autorelease];
    if (desc != nil) {
        desc->_channelFormat = channelFormat;
        desc->_width = width > 0 ? width : 1;
        desc->_height = height > 0 ? height : 1;
        desc->_featureChannels = featureChannels > 0 ? featureChannels : 1;
        desc->_numberOfImages = numberOfImages > 0 ? numberOfImages : 1;
        desc->_cpuCacheMode = MTLCPUCacheModeDefaultCache;
        desc->_storageMode = MTLStorageModePrivate;
        desc->_usage = usage;
    }
    return desc;
}

- (MTLPixelFormat)pixelFormat {
    return neodesk_mps_pixel_format(_channelFormat, _featureChannels);
}

- (id)copyWithZone:(NSZone *)zone {
    MPSImageDescriptor *copy = [[[self class] allocWithZone:zone] init];
    if (copy != nil) {
        copy->_width = _width;
        copy->_height = _height;
        copy->_featureChannels = _featureChannels;
        copy->_numberOfImages = _numberOfImages;
        copy->_channelFormat = _channelFormat;
        copy->_cpuCacheMode = _cpuCacheMode;
        copy->_storageMode = _storageMode;
        copy->_usage = _usage;
    }
    return copy;
}

@end

/* Existing MPSImage class declared in MetalPerformanceShaders binary */
@interface MPSImage : NSObject
@end

static const void *kMPSImageTextureKey = &kMPSImageTextureKey;
static const void *kMPSImageDeviceKey = &kMPSImageDeviceKey;
static const void *kMPSImageLabelKey = &kMPSImageLabelKey;
static const void *kMPSImageMetaKey = &kMPSImageMetaKey;

@interface _NeoDeskMPSImageMeta : NSObject {
@public
    NSUInteger width;
    NSUInteger height;
    NSUInteger featureChannels;
    NSUInteger numberOfImages;
    MTLTextureType textureType;
    MTLPixelFormat pixelFormat;
    NSUInteger precision;
    MTLTextureUsage usage;
    MPSImageFeatureChannelFormat channelFormat;
}
@end

@implementation _NeoDeskMPSImageMeta
@end

@implementation MPSImage (NeoDeskMPSImage)

- (_NeoDeskMPSImageMeta *)_neodeskMeta {
    _NeoDeskMPSImageMeta *meta = objc_getAssociatedObject(self, kMPSImageMetaKey);
    if (meta == nil) {
        meta = [[[_NeoDeskMPSImageMeta alloc] init] autorelease];
        meta->width = 1;
        meta->height = 1;
        meta->featureChannels = 4;
        meta->numberOfImages = 1;
        meta->textureType = MTLTextureType2D;
        meta->pixelFormat = MTLPixelFormatRGBA8Unorm;
        meta->precision = 1;
        meta->usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        meta->channelFormat = MPSImageFeatureChannelFormatUnorm8;
        objc_setAssociatedObject(self, kMPSImageMetaKey, meta, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    return meta;
}

- (instancetype)initWithTexture:(id<MTLTexture>)texture featureChannels:(NSUInteger)featureChannels {
    self = [super init];
    if (self != nil) {
        objc_setAssociatedObject(self, kMPSImageTextureKey, texture, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        if (texture != nil) {
            objc_setAssociatedObject(self, kMPSImageDeviceKey, [texture device], OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        }
        _NeoDeskMPSImageMeta *meta = [self _neodeskMeta];
        meta->width = texture ? [texture width] : 1;
        meta->height = texture ? [texture height] : 1;
        meta->featureChannels = featureChannels > 0 ? featureChannels : 4;
        meta->numberOfImages = 1;
        meta->textureType = texture ? [texture textureType] : MTLTextureType2D;
        meta->pixelFormat = texture ? [texture pixelFormat] : MTLPixelFormatRGBA8Unorm;
        meta->usage = texture ? [texture usage] : (MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite);
    }
    return self;
}

- (instancetype)initWithDevice:(id<MTLDevice>)device imageDescriptor:(MPSImageDescriptor *)imageDescriptor {
    if (device == nil || imageDescriptor == nil) {
        [self release];
        return nil;
    }
    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:[imageDescriptor pixelFormat]
                                                                                  width:[imageDescriptor width]
                                                                                 height:[imageDescriptor height]
                                                                              mipmapped:NO];
    NSUInteger slices = (([imageDescriptor featureChannels] + 3) / 4) * [imageDescriptor numberOfImages];
    if (slices > 1) {
        [td setTextureType:MTLTextureType2DArray];
        [td setArrayLength:slices];
    }
    [td setUsage:[imageDescriptor usage]];
    [td setStorageMode:[imageDescriptor storageMode]];
    [td setCpuCacheMode:[imageDescriptor cpuCacheMode]];

    id<MTLTexture> tex = [[device newTextureWithDescriptor:td] autorelease];
    self = [self initWithTexture:tex featureChannels:[imageDescriptor featureChannels]];
    if (self != nil) {
        objc_setAssociatedObject(self, kMPSImageDeviceKey, device, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        _NeoDeskMPSImageMeta *meta = [self _neodeskMeta];
        meta->width = [imageDescriptor width];
        meta->height = [imageDescriptor height];
        meta->featureChannels = [imageDescriptor featureChannels];
        meta->numberOfImages = [imageDescriptor numberOfImages];
        meta->pixelFormat = [imageDescriptor pixelFormat];
        meta->precision = neodesk_mps_precision([imageDescriptor channelFormat]);
        meta->usage = [imageDescriptor usage];
        meta->channelFormat = [imageDescriptor channelFormat];
    }
    return self;
}

- (id<MTLDevice>)device { return objc_getAssociatedObject(self, kMPSImageDeviceKey); }
- (id<MTLTexture>)texture { return objc_getAssociatedObject(self, kMPSImageTextureKey); }
- (NSUInteger)width { return [self _neodeskMeta]->width; }
- (NSUInteger)height { return [self _neodeskMeta]->height; }
- (NSUInteger)featureChannels { return [self _neodeskMeta]->featureChannels; }
- (NSUInteger)numberOfImages { return [self _neodeskMeta]->numberOfImages; }
- (MTLTextureType)textureType { return [self _neodeskMeta]->textureType; }
- (MTLPixelFormat)pixelFormat { return [self _neodeskMeta]->pixelFormat; }
- (NSUInteger)precision { return [self _neodeskMeta]->precision; }
- (MTLTextureUsage)usage { return [self _neodeskMeta]->usage; }
- (MPSImageFeatureChannelFormat)featureChannelFormat { return [self _neodeskMeta]->channelFormat; }
- (NSUInteger)pixelSize { return [self _neodeskMeta]->precision * [self _neodeskMeta]->featureChannels; }
- (NSString *)label { return objc_getAssociatedObject(self, kMPSImageLabelKey); }
- (void)setLabel:(NSString *)label {
    objc_setAssociatedObject(self, kMPSImageLabelKey, label, OBJC_ASSOCIATION_COPY_NONATOMIC);
}

@end

@protocol MPSImageAllocator <NSObject>
- (MPSImage *)imageForCommandBuffer:(id<MTLCommandBuffer>)cmdBuf
                    imageDescriptor:(MPSImageDescriptor *)descriptor
                             kernel:(MPSKernel *)kernel;
@end

@interface MPSTemporaryImage : MPSImage {
    NSUInteger _readCount;
}

@property (nonatomic) NSUInteger readCount;

+ (id<MPSImageAllocator>)defaultAllocator;

+ (instancetype)temporaryImageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                                imageDescriptor:(MPSImageDescriptor *)imageDescriptor;

+ (instancetype)temporaryImageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                              textureDescriptor:(MTLTextureDescriptor *)textureDescriptor;

+ (instancetype)temporaryImageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                              textureDescriptor:(MTLTextureDescriptor *)textureDescriptor
                                featureChannels:(NSUInteger)featureChannels;

+ (void)prefetchStorageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                     imageDescriptorList:(NSArray<MPSImageDescriptor *> *)descriptorList;

@end

@interface _NeoDeskMPSTemporaryImageAllocator : NSObject <MPSImageAllocator>
@end

@implementation _NeoDeskMPSTemporaryImageAllocator

- (MPSImage *)imageForCommandBuffer:(id<MTLCommandBuffer>)cmdBuf
                    imageDescriptor:(MPSImageDescriptor *)descriptor
                             kernel:(MPSKernel *)kernel {
    (void)kernel;
    return [MPSTemporaryImage temporaryImageWithCommandBuffer:cmdBuf imageDescriptor:descriptor];
}

@end

@implementation MPSTemporaryImage

@synthesize readCount = _readCount;

+ (id<MPSImageAllocator>)defaultAllocator {
    static _NeoDeskMPSTemporaryImageAllocator *alloc = nil;
    if (alloc == nil) {
        alloc = [[_NeoDeskMPSTemporaryImageAllocator alloc] init];
    }
    return alloc;
}

+ (instancetype)temporaryImageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                                imageDescriptor:(MPSImageDescriptor *)imageDescriptor {
    id<MTLDevice> dev = [commandBuffer device];
    MPSTemporaryImage *img = [[[self alloc] initWithDevice:dev imageDescriptor:imageDescriptor] autorelease];
    if (img != nil) {
        img->_readCount = 1;
    }
    return img;
}

+ (instancetype)temporaryImageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                              textureDescriptor:(MTLTextureDescriptor *)textureDescriptor {
    return [self temporaryImageWithCommandBuffer:commandBuffer
                               textureDescriptor:textureDescriptor
                                 featureChannels:4];
}

+ (instancetype)temporaryImageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                              textureDescriptor:(MTLTextureDescriptor *)textureDescriptor
                                featureChannels:(NSUInteger)featureChannels {
    id<MTLDevice> dev = [commandBuffer device];
    id<MTLTexture> tex = (dev != nil && textureDescriptor != nil)
                             ? [[dev newTextureWithDescriptor:textureDescriptor] autorelease]
                             : nil;
    MPSTemporaryImage *img = [[[self alloc] initWithTexture:tex featureChannels:featureChannels] autorelease];
    if (img != nil) {
        img->_readCount = 1;
    }
    return img;
}

+ (void)prefetchStorageWithCommandBuffer:(id<MTLCommandBuffer>)commandBuffer
                     imageDescriptorList:(NSArray<MPSImageDescriptor *> *)descriptorList {
    (void)commandBuffer;
    (void)descriptorList;
}

@end
