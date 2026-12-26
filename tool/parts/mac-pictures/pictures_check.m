// No engine, screen, codec or Rust library. Use Flutter's real method
// channel and Core Video, with a messenger, registry and feed of our own.
#import "LaliaPictures.h"
#import "LaliaTexture.h"

#include <pthread.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../../../backend/screen/feed.h"

#define CHECK(test) do { if (!(test)) { \
  fprintf(stderr, "pictures_check:%d: %s\n", __LINE__, #test); \
  abort(); \
} } while (0)

@interface Engine : NSObject <FlutterBinaryMessenger, FlutterTextureRegistry>
@property(nonatomic, copy) FlutterBinaryMessageHandler handler;
@property(nonatomic, strong) id<FlutterTexture> texture;
@property(nonatomic) int64_t number;
@property(nonatomic) int frames;
@property(nonatomic) int closed;
@end

@implementation Engine
- (void)sendOnChannel:(NSString *)channel message:(NSData *)message {
  abort();
}
- (void)sendOnChannel:(NSString *)channel message:(NSData *)message
          binaryReply:(FlutterBinaryReply)reply {
  abort();
}
- (FlutterBinaryMessengerConnection)setMessageHandlerOnChannel:(NSString *)channel
                                          binaryMessageHandler:(FlutterBinaryMessageHandler)handler {
  CHECK([channel isEqualToString:@"lalia/pictures"]);
  self.handler = handler;
  return 1;
}
- (void)cleanUpConnection:(FlutterBinaryMessengerConnection)connection {
  CHECK(connection == 1);
  self.handler = nil;
}
- (id)call:(NSString *)method with:(id)arguments {
  FlutterStandardMethodCodec *codec = [FlutterStandardMethodCodec sharedInstance];
  FlutterMethodCall *call = [FlutterMethodCall methodCallWithMethodName:method
                                                             arguments:arguments];
  __block int replies = 0;
  __block id result;
  self.handler([codec encodeMethodCall:call], ^(NSData *message) {
    result = message ? [codec decodeEnvelope:message] : FlutterMethodNotImplemented;
    ++replies;
  });
  CHECK(replies == 1);
  return result;
}
- (int64_t)registerTexture:(id<FlutterTexture>)texture {
  CHECK(NSThread.isMainThread && !_texture);
  if (_number >= 0) _texture = texture;
  return _number;
}
- (void)textureFrameAvailable:(int64_t)textureId {
  CHECK(NSThread.isMainThread && _texture && _number == textureId);
  ++_frames;
  CFRunLoopStop(CFRunLoopGetMain());
}
- (void)unregisterTexture:(int64_t)textureId {
  CHECK(NSThread.isMainThread && _texture && _number == textureId);
  _texture = nil;
  ++_closed;
}
- (void)waitForFrame {
  int before = _frames;
  CFRunLoopRun();
  CHECK(_frames == before + 1);
}
@end

// Two handles can refer to one stream, but there is only one listener.
typedef struct {
  pthread_mutex_t lock;
  void (*wake)(void *);
  void *data;
  LaliaPicture next;
  int taken, dropped, released;
} Stream;

typedef struct {
  LaliaFeed feed;
  Stream *stream;
  bool released;
} TestFeed;

static bool Take(const LaliaFeed *feed, LaliaPicture *picture) {
  const TestFeed *handle = (const TestFeed *)feed;
  Stream *s = handle->stream;
  pthread_mutex_lock(&s->lock);
  CHECK(!handle->released && !NSThread.isMainThread);
  *picture = s->next;
  if (picture->owner) ++s->taken;
  s->next = (LaliaPicture){0};
  pthread_mutex_unlock(&s->lock);
  return picture->owner != NULL;
}

static void Drop(LaliaPicture picture) {
  Stream *s = picture.owner;
  pthread_mutex_lock(&s->lock);
  CHECK(++s->dropped <= s->taken);
  pthread_mutex_unlock(&s->lock);
}

static void Listen(const LaliaFeed *feed, void (*wake)(void *), void *data) {
  Stream *s = ((const TestFeed *)feed)->stream;
  pthread_mutex_lock(&s->lock);
  CHECK(!wake || !s->wake);
  s->wake = wake;
  s->data = data;
  if (wake && s->next.owner) wake(data);
  pthread_mutex_unlock(&s->lock);
}

static void Release(const LaliaFeed *feed) {
  TestFeed *handle = (TestFeed *)feed;
  Listen(feed, NULL, NULL);
  CHECK(!handle->released);
  handle->released = true;
  ++handle->stream->released;
}

static void Put(Stream *s, const uint8_t *rgba, uint32_t width, uint32_t height) {
  s->next = (LaliaPicture){rgba, width, height, s};
  if (s->wake) s->wake(s->data);
}

static void CheckPixels(CVPixelBufferRef buffer, size_t width, size_t height,
                        const uint8_t *bgra) {
  CHECK(buffer && CVPixelBufferGetIOSurface(buffer));
  CHECK(CVPixelBufferGetPixelFormatType(buffer) == kCVPixelFormatType_32BGRA);
  CHECK(CVPixelBufferGetWidth(buffer) == width && CVPixelBufferGetHeight(buffer) == height);
  CHECK(CVPixelBufferLockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess);
  const uint8_t *base = CVPixelBufferGetBaseAddress(buffer);
  for (size_t y = 0; y < height; ++y) {
    CHECK(!memcmp(base + y * CVPixelBufferGetBytesPerRow(buffer), bgra + y * width * 4, width * 4));
  }
  CVPixelBufferUnlockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly);
}

static void CheckTexture(CVPixelBufferRef frame, CVPixelBufferRef next) {
  Engine *engine = [Engine new];
  LaliaTexture *texture = [[LaliaTexture alloc] initWithRegistry:engine];
  CHECK(texture && ![texture copyPixelBuffer]);
  [texture publish:frame];
  [texture publish:next];
  [engine waitForFrame];
  CVPixelBufferRef held = [engine.texture copyPixelBuffer];
  CHECK(held == next);
  [texture publish:NULL];
  [engine waitForFrame];
  CHECK(![engine.texture copyPixelBuffer]);
  [texture publish:frame];
  [texture close];  // A wake is already queued.
  [texture publish:next];
  [texture close];
  CHECK(engine.closed == 1 && engine.frames == 2);
  CVPixelBufferRef late = [texture copyPixelBuffer];
  CHECK(late == frame);
  CVPixelBufferRelease(late);
  CVPixelBufferRelease(held);
}

static void CheckPictures(void) {
  Engine *engine = [Engine new];
  LaliaPictures *pictures = [[LaliaPictures alloc] initWithMessenger:engine textures:engine];
  CHECK(![engine call:@"ready" with:nil]);
  for (id invalid in @[@YES, @0, @1.0, @"7"]) {
    CHECK([engine call:@"open" with:invalid] == FlutterMethodNotImplemented);
  }
  CHECK([engine call:@"other" with:@1] == FlutterMethodNotImplemented);

  Stream s = {.lock = PTHREAD_MUTEX_INITIALIZER};
  const LaliaFeed api = {Take, Drop, Listen, Release};
  TestFeed refused = {api, &s, false}, first = {api, &s, false}, second = {api, &s, false};
  engine.number = -1;
  FlutterError *error = [engine call:@"open" with:@((intptr_t)&refused.feed)];
  CHECK([error.code isEqualToString:@"texture"]);
  CHECK(refused.released && !s.wake && !engine.closed);

  engine.number = 7;
  CHECK([[engine call:@"open" with:@((intptr_t)&first.feed)] isEqual:@7]);
  id<FlutterTexture> old = engine.texture;
  CHECK(s.wake && ![old copyPixelBuffer]);
  const uint8_t red[] = {255, 0, 0, 255}, redBGRA[] = {0, 0, 255, 255};
  const uint8_t rgba[] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16};
  const uint8_t bgra[] = {3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16};
  pthread_mutex_lock(&s.lock);
  Put(&s, red, 1, 1);
  Put(&s, rgba, 2, 2);
  pthread_mutex_unlock(&s.lock);
  [engine waitForFrame];
  CVPixelBufferRef held = [old copyPixelBuffer];
  CheckPixels(held, 2, 2, bgra);
  CHECK(s.taken == 1 && s.dropped == 1);

  pthread_mutex_lock(&s.lock);
  Put(&s, red, 1, 1);
  pthread_mutex_unlock(&s.lock);
  [engine waitForFrame];
  CHECK(![engine call:@"close" with:@7]);
  CHECK(![engine call:@"close" with:@7]);
  CHECK(first.released && !s.wake && engine.closed == 1);
  CVPixelBufferRef last = [old copyPixelBuffer];
  CheckPixels(last, 1, 1, redBGRA);
  CheckPixels(held, 2, 2, bgra);
  CheckTexture(held, last);

  // A queued wake of the closed film texture must not reach its registry.
  // This open has a picture before listen, and its id needs 64 bits.
  engine.number = INT64_C(1) << 34;
  Put(&s, rgba, 2, 2);
  NSNumber *key = [engine call:@"open" with:@((intptr_t)&second.feed)];
  CHECK(key.longLongValue == engine.number);
  [engine waitForFrame];
  CVPixelBufferRef late = [old copyPixelBuffer];
  CHECK(late == last);
  CVPixelBufferRelease(late);
  old = nil;
  CHECK(s.wake && s.taken == 3 && s.dropped == 3);
  CVPixelBufferRef current = [engine.texture copyPixelBuffer];
  [pictures close];
  [pictures close];
  CHECK(!engine.handler && engine.closed == 2 && engine.frames == 3);
  CHECK(second.released && !s.wake && s.released == 3);
  CheckPixels(current, 2, 2, bgra);
  CVPixelBufferRelease(current);
  CVPixelBufferRelease(last);
  CVPixelBufferRelease(held);
  pthread_mutex_destroy(&s.lock);
}

int main(void) {
  @autoreleasepool {
    CheckPictures();
  }
  puts("macOS picture channel and textures: passed");
  return 0;
}
