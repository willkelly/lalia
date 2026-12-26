#import <FlutterMacOS/FlutterMacOS.h>

NS_ASSUME_NONNULL_BEGIN

// Own for the life of the window. Both calls run on the platform thread.
@interface LaliaPictures : NSObject
- (instancetype)init NS_UNAVAILABLE;
- (instancetype)initWithMessenger:(id<FlutterBinaryMessenger>)messenger
                         textures:(id<FlutterTextureRegistry>)textures
    NS_SWIFT_NAME(init(messenger:textures:));
- (void)close;
@end

NS_ASSUME_NONNULL_END
