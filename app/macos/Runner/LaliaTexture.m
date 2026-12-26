#import "LaliaTexture.h"

@implementation LaliaTexture {
  id<FlutterTextureRegistry> _registry;
  CVPixelBufferRef _frame;
  BOOL _pending;
}

- (instancetype)initWithRegistry:(id<FlutterTextureRegistry>)registry {
  self = [super init];
  if (self) {
    _registry = registry;
    _textureId = [registry registerTexture:self];
    if (_textureId < 0) return nil;
  }
  return self;
}

- (void)publish:(CVPixelBufferRef)buffer {
  CVPixelBufferRef old;
  BOOL notify;
  @synchronized(self) {
    if (!_registry) return;
    old = _frame;
    _frame = CVPixelBufferRetain(buffer);
    notify = !_pending;
    _pending = YES;
  }
  CVPixelBufferRelease(old);

  // A slow platform thread needs one wake for the newest frame. Never
  // call the engine under the lock that its raster thread needs.
  if (notify) {
    dispatch_async(dispatch_get_main_queue(), ^{
      @synchronized(self) {
        self->_pending = NO;
      }
      [self->_registry textureFrameAvailable:self->_textureId];
    });
  }
}

- (CVPixelBufferRef)copyPixelBuffer {
  @synchronized(self) {
    return CVPixelBufferRetain(_frame);
  }
}

- (void)close {
  id<FlutterTextureRegistry> registry;
  @synchronized(self) {
    registry = _registry;
    _registry = nil;
  }
  [registry unregisterTexture:_textureId];
}

- (void)dealloc {
  // Flutter may draw again after unregisterTexture:.
  CVPixelBufferRelease(_frame);
}
@end
