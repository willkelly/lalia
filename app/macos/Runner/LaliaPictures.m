#import "LaliaPictures.h"
#import "LaliaTexture.h"

#include <stdbool.h>
#include "../../../backend/screen/feed.h"

// The decoder calls this with the feed locked, also when a picture is
// already waiting at open. Coalesce wakes without calling back into it.
static void Wake(void *data) {
  dispatch_source_merge_data((__bridge dispatch_source_t)data, 1);
}

@interface LaliaPictureStream : NSObject
@property(nonatomic, readonly) LaliaTexture *texture;
- (instancetype)initWithFeed:(const LaliaFeed *)feed
                    textures:(id<FlutterTextureRegistry>)textures;
- (void)close;
@end

@implementation LaliaPictureStream {
  const LaliaFeed *_feed;
  dispatch_source_t _wakes;
  CVPixelBufferPoolRef _pool;
  size_t _width, _height;
}

- (instancetype)initWithFeed:(const LaliaFeed *)feed
                    textures:(id<FlutterTextureRegistry>)textures {
  self = [super init];
  if (self) {
    _texture = [[LaliaTexture alloc] initWithRegistry:textures];
    if (!_texture) {
      feed->release(feed);
      return nil;
    }
    _feed = feed;
    _wakes = dispatch_source_create(DISPATCH_SOURCE_TYPE_DATA_ADD, 0, 0,
                                    dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0));
    __weak LaliaPictureStream *stream = self;
    dispatch_source_set_event_handler(_wakes, ^{
      @autoreleasepool {
        [stream draw];
      }
    });
    dispatch_activate(_wakes);
    feed->listen(feed, Wake, (__bridge void *)_wakes);
  }
  return self;
}

// A dispatch source runs only one handler at a time. The pool belongs
// to that handler. Flutter can keep buffers from an earlier pool.
- (CVPixelBufferRef)copyFrame:(LaliaPicture)picture {
  size_t width = picture.width, height = picture.height;
  // Same bound as live::shows in the decoder.
  if (!picture.rgba || !width || !height || width > 4096 || height > 4096) return NULL;
  if (!_pool || width != _width || height != _height) {
    NSDictionary *attributes = @{
      (__bridge NSString *)kCVPixelBufferWidthKey : @(width),
      (__bridge NSString *)kCVPixelBufferHeightKey : @(height),
      (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA),
      (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey : @{},
      (__bridge NSString *)kCVPixelBufferMetalCompatibilityKey : @YES,
    };
    CVPixelBufferPoolRef pool = NULL;
    if (CVPixelBufferPoolCreate(NULL, NULL, (__bridge CFDictionaryRef)attributes,
                                &pool) != kCVReturnSuccess) return NULL;
    if (_pool) CVPixelBufferPoolRelease(_pool);
    _pool = pool;
    _width = width;
    _height = height;
  }

  CVPixelBufferRef buffer = NULL;
  if (CVPixelBufferPoolCreatePixelBuffer(NULL, _pool, &buffer) != kCVReturnSuccess) return NULL;
  if (CVPixelBufferLockBaseAddress(buffer, 0) != kCVReturnSuccess) {
    CVPixelBufferRelease(buffer);
    return NULL;
  }
  // The core gives packed RGBA. Flutter takes BGRA and Core Video can
  // pad each row. Do the exchange on the way into the Metal surface.
  const uint8_t *src = picture.rgba;
  uint8_t *base = CVPixelBufferGetBaseAddress(buffer);
  size_t stride = CVPixelBufferGetBytesPerRow(buffer);
  for (size_t y = 0; y < height; ++y) {
    uint8_t *restrict dst = base + y * stride;
    for (size_t x = 0; x < width; ++x, src += 4, dst += 4) {
      dst[0] = src[2];
      dst[1] = src[1];
      dst[2] = src[0];
      dst[3] = src[3];
    }
  }
  CVPixelBufferUnlockBaseAddress(buffer, 0);
  return buffer;
}

- (void)draw {
  LaliaPicture picture;
  void (*drop)(LaliaPicture);
  @synchronized(self) {
    if (!_feed || !_feed->take(_feed, &picture)) return;
    drop = _feed->drop;
  }
  // Close can release the feed during the conversion. A taken picture
  // stays valid and needs only its drop function.
  CVPixelBufferRef buffer = [self copyFrame:picture];
  drop(picture);
  if (buffer) {
    [_texture publish:buffer];
    CVPixelBufferRelease(buffer);
  }
}

- (void)close {
  // End listening before another open can install its listener. Release
  // waits out any Wake, so its unretained source is safe until then.
  const LaliaFeed *feed;
  @synchronized(self) {
    feed = _feed;
    _feed = NULL;
  }
  if (!feed) return;
  feed->release(feed);
  dispatch_source_cancel(_wakes);
  [_texture close];
}

- (void)dealloc {
  if (_pool) CVPixelBufferPoolRelease(_pool);
}
@end

@implementation LaliaPictures {
  FlutterMethodChannel *_channel;
  id<FlutterTextureRegistry> _textures;
  NSMutableDictionary<NSNumber *, LaliaPictureStream *> *_open;
}

- (instancetype)initWithMessenger:(id<FlutterBinaryMessenger>)messenger
                         textures:(id<FlutterTextureRegistry>)textures {
  self = [super init];
  if (self) {
    _textures = textures;
    _open = [NSMutableDictionary dictionary];
    _channel = [FlutterMethodChannel methodChannelWithName:@"lalia/pictures"
                                          binaryMessenger:messenger];
    __weak LaliaPictures *pictures = self;
    [_channel setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {
      [pictures handle:call result:result];
    }];
  }
  return self;
}

- (void)handle:(FlutterMethodCall *)call result:(FlutterResult)result {
  if ([call.method isEqualToString:@"ready"]) {
    result(nil);
    return;
  }
  NSNumber *number = call.arguments;
  if (![number isKindOfClass:NSNumber.class] ||
      CFGetTypeID((__bridge CFTypeRef)number) != CFNumberGetTypeID() ||
      CFNumberIsFloatType((__bridge CFNumberRef)number)) {
    result(FlutterMethodNotImplemented);
    return;
  }
  if ([call.method isEqualToString:@"open"]) {
    // Only streamFeed in this process supplies this address. From here
    // the runner owns it, including when registration fails.
    intptr_t address = number.longLongValue;
    if (address <= 0 || address % _Alignof(LaliaFeed)) {
      result(FlutterMethodNotImplemented);
      return;
    }
    LaliaPictureStream *stream = [[LaliaPictureStream alloc]
        initWithFeed:(const LaliaFeed *)address textures:_textures];
    if (!stream) {
      result([FlutterError errorWithCode:@"texture" message:nil details:nil]);
      return;
    }
    NSNumber *key = @(stream.texture.textureId);
    _open[key] = stream;
    result(key);
  } else if ([call.method isEqualToString:@"close"]) {
    [_open[number] close];
    [_open removeObjectForKey:number];
    result(nil);
  } else {
    result(FlutterMethodNotImplemented);
  }
}

- (void)close {
  [_channel setMethodCallHandler:nil];
  _channel = nil;
  for (LaliaPictureStream *stream in _open.allValues) [stream close];
  [_open removeAllObjects];
  _textures = nil;
}

- (void)dealloc {
  [self close];
}
@end
