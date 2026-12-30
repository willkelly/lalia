#pragma once

#ifdef LALIA_MAC_FILMS
#import <FlutterMacOS/FlutterMacOS.h>

#ifdef __cplusplus
#include <memory>

#include "../../../backend/api/film.h"
class MediaBus;
using FilmEndpoint = void* (*)(const char*);
#endif

// Main thread. The window keeps one of these and closes it before detaching
// the engine. Pass the bus shared with voice and the already loaded core's
// lalia_take_film_stream. Keep that dylib loaded for the life of the
// process: shutdown interrupts reads but never blocks the platform thread
// joining a late header read. The plug-in folder must be absolute.
@interface LaliaFilms : NSObject
#ifdef __cplusplus
- (instancetype)initWithMessenger:(id<FlutterBinaryMessenger>)messenger
                         registry:(id<FlutterTextureRegistry>)registry
                            audio:(std::shared_ptr<MediaBus>)audio
                             take:(LaliaTakeFilmStream)take
                         endpoint:(FilmEndpoint)endpoint
                          plugins:(NSString*)plugins;
#endif
// Forward the Boolean argument of lalia/window's "awake" here.
- (void)setAwake:(BOOL)on;
- (void)close;
@end
#endif
