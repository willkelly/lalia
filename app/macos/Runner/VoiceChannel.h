#pragma once

#import <FlutterMacOS/FlutterMacOS.h>

#ifdef __cplusplus
#include <memory>
class MediaBus;
#endif

NS_ASSUME_NONNULL_BEGIN

// One per window. All calls, including teardown, belong to the main thread.
@interface LaliaVoiceChannel : NSObject
- (instancetype)init NS_UNAVAILABLE;
- (instancetype)initWithMessenger:(id<FlutterBinaryMessenger>)messenger
    NS_SWIFT_NAME(init(messenger:));

// A failed close can bring the window back. Only finish waits for the worker.
- (void)drain;
- (void)show;
- (void)finish;

#ifdef __cplusplus
- (std::shared_ptr<MediaBus>)mediaBus;
#endif

// Attach only in the film trial. The window has one mixer, even between calls.
- (void)attachFilms:(id<FlutterBinaryMessenger>)messenger
           textures:(id<FlutterTextureRegistry>)textures
    NS_SWIFT_NAME(attachFilms(messenger:textures:));
- (void)setFilmAwake:(BOOL)awake NS_SWIFT_NAME(setFilmAwake(_:));
@end

NS_ASSUME_NONNULL_END
