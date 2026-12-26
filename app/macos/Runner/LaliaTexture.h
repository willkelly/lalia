#import <CoreVideo/CoreVideo.h>
#import <FlutterMacOS/FlutterMacOS.h>

NS_ASSUME_NONNULL_BEGIN

// A film or a shared screen. Register and close on the platform thread.
@interface LaliaTexture : NSObject <FlutterTexture>
- (instancetype)init NS_UNAVAILABLE;
- (nullable instancetype)initWithRegistry:(id<FlutterTextureRegistry>)registry;
@property(nonatomic, readonly) int64_t textureId;

// Any thread. Retains the buffer without copying it. It must be suitable
// for Flutter's Metal renderer and stay immutable. NULL clears the frame.
- (void)publish:(CVPixelBufferRef _Nullable)buffer;

// Call before the engine goes away. Ignores any further publications.
- (void)close;
@end

NS_ASSUME_NONNULL_END
