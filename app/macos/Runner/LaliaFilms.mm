#ifdef LALIA_MAC_FILMS
#import "LaliaFilms.h"

#import <AppKit/AppKit.h>

#import "LaliaTexture.h"
#include "FilmPixels.h"
#include "../../player/memory_film.h"
#include "../../player/subtitle_module.h"
#include "../../player/subtitle_surface.h"

// Only the main queue touches Flutter, the subscription and the sleep
// assertion. Detach all textures before the window gives up the engine,
// even if a seek is being torn down on a worker.
@interface LaliaFilmWindow : NSObject
@property(nonatomic, strong) id<FlutterTextureRegistry> registry;
@property(nonatomic, strong) NSMutableSet<LaliaTexture*>* textures;
@property(nonatomic, copy) FlutterEventSink sink;
@property(nonatomic) NSUInteger subscription;
@property(nonatomic, strong) id activity;
- (void)setAwake:(BOOL)on;
@end

@implementation LaliaFilmWindow
- (void)setAwake:(BOOL)on {
  if (on && !_activity && _registry) {
    _activity = [NSProcessInfo.processInfo
        beginActivityWithOptions:NSActivityIdleDisplaySleepDisabled |
                                 NSActivityIdleSystemSleepDisabled
                          reason:@"Watching a film"];
  } else if (!on && _activity) {
    [NSProcessInfo.processInfo endActivity:_activity];
    _activity = nil;
  }
}
@end

namespace {
std::string text(NSString* value) {
  const char* utf8 = value.UTF8String;
  return utf8 ? std::string(utf8, [value lengthOfBytesUsingEncoding:NSUTF8StringEncoding])
              : std::string();
}

PlayerMap read_map(id args) {
  PlayerMap map;
  if (![args isKindOfClass:NSDictionary.class]) return map;
  for (id key in args) {
    if (![key isKindOfClass:NSString.class]) continue;
    auto& slot = map[text(key)];
    id value = [args objectForKey:key];
    if ([value isKindOfClass:NSString.class]) {
      slot = text(value);
    } else if ([value isKindOfClass:NSNumber.class]) {
      if (CFGetTypeID((__bridge CFTypeRef)value) == CFBooleanGetTypeID())
        slot = bool([value boolValue]);
      else if (!CFNumberIsFloatType((__bridge CFNumberRef)value))
        slot = int64_t([value longLongValue]);
    }
  }
  return map;
}

struct Written {
  id operator()(std::monostate) const { return NSNull.null; }
  id operator()(bool value) const { return value ? @YES : @NO; }
  id operator()(int64_t value) const { return @(value); }
  id operator()(const std::string& value) const {
    return [NSString stringWithUTF8String:value.c_str()];
  }
};

NSDictionary* write_map(const PlayerMap& map) {
  NSMutableDictionary* result = [NSMutableDictionary dictionary];
  for (const auto& [key, value] : map)
    result[@(key.c_str())] = std::visit(Written{}, value);
  return result;
}

LaliaTexture* register_texture(LaliaFilmWindow* window) {
  __block LaliaTexture* texture = nil;
  dispatch_sync(dispatch_get_main_queue(), ^{
    if (!window.registry) return;
    texture = [[LaliaTexture alloc] initWithRegistry:window.registry];
    if (texture) [window.textures addObject:texture];
  });
  return texture;
}

class Screen final : public PlayerScreen {
 public:
  Screen(LaliaFilmWindow* window, LaliaTexture* texture)
      : window_(window), texture_(texture) {}
  ~Screen() override {
    if (blank_) CVPixelBufferRelease(blank_);
    auto window = window_;
    auto texture = texture_;
    auto overlay = overlay_;
    dispatch_async(dispatch_get_main_queue(), ^{
      if (overlay && [window.textures containsObject:overlay]) {
        [overlay close];
        [window.textures removeObject:overlay];
      }
      if ([window.textures containsObject:texture]) {
        [texture close];
        [window.textures removeObject:texture];
      }
    });
  }

  int64_t id() override { return texture_.textureId; }
  bool show(GstSample* sample) override {
    auto pixels = sample ? pixels_.frame(sample) : nullptr;
    if (sample && !pixels) return false;
    [texture_ publish:pixels];
    if (pixels) CVPixelBufferRelease(pixels);
    return true;
  }

  int64_t subtitle_id() override {
    // A null frame can leave Flutter displaying its previous texture.
    // Reserve a transparent pixel before advertising the layer.
    g_autoptr(GstSample) clear = nullptr;
    if (!subtitles::surface(1, 1, 0, clear, [](guint8*) { return true; }))
      return -1;
    blank_ = captions_.frame(clear);
    if (!blank_) return -1;
    overlay_ = register_texture(window_);
    if (!overlay_) return -1;
    [overlay_ publish:blank_];
    return overlay_.textureId;
  }

  bool subtitle(GstSample* sample, std::function<void()>) override {
    if (!overlay_) return !sample;
    auto pixels = sample ? captions_.frame(sample) : nullptr;
    [overlay_ publish:pixels ?: blank_];
    if (pixels) CVPixelBufferRelease(pixels);
    return !sample || pixels;
  }

 private:
  LaliaFilmWindow* window_;
  LaliaTexture* texture_;
  LaliaTexture* overlay_ = nil;
  CVPixelBufferRef blank_ = nullptr;
  FilmPixels pixels_, captions_;
};

class Control final : public PlayerSystem {
 public:
  Control(LaliaFilmWindow* window, LaliaTakeFilmStream take, FilmEndpoint endpoint)
      : window_(window), take_(take), endpoint_(endpoint) {
    reading({});
  }
  ~Control() override { g_main_context_unref(context_); }

  void run(std::shared_ptr<MediaBus> audio) {
    g_main_context_push_thread_default(context_);
    players_ = make_players(*this, std::move(audio));
    while (!stopping_) {
      @autoreleasepool {
        g_main_context_iteration(context_, TRUE);
      }
    }
    players_.reset();
    g_main_context_pop_thread_default(context_);
  }

  // Submitted only by the window, in order, with stop last.
  using Command = std::function<void(Control&, Players&)>;
  void post(Command command) {
    auto* run = new std::function<void()>(
        [this, command = std::move(command)] { command(*this, *players_); });
    g_autoptr(GSource) source = g_idle_source_new();
    g_source_set_priority(source, G_PRIORITY_DEFAULT);
    g_source_set_callback(
        source,
        [](gpointer data) -> gboolean {
          (*static_cast<std::function<void()>*>(data))();
          return G_SOURCE_REMOVE;
        },
        run, [](gpointer data) { delete static_cast<std::function<void()>*>(data); });
    g_source_attach(source, context_);
  }

  void stop() { stopping_ = true; }
  void listen(NSUInteger number) { subscription_ = number; }

  std::unique_ptr<PlayerScreen> screen() override {
    auto texture = register_texture(window_);
    if (!texture) return nullptr;
    return std::make_unique<Screen>(window_, texture);
  }

  bool tell(PlayerMap event) override {
    auto window = window_;
    auto number = subscription_;
    auto message = write_map(event);
    dispatch_async(dispatch_get_main_queue(), ^{
      if (number == window.subscription && window.sink) window.sink(message);
    });
    return true;
  }

  void hold(bool on) override {
    // The window listens for sleep throughout its lifetime, including
    // while waiting for a header. A failed last open also releases idle.
    auto window = window_;
    if (!on) dispatch_async(dispatch_get_main_queue(), ^{ [window setAwake:NO]; });
  }

  std::unique_ptr<FilmStream> take(int64_t session, int64_t film) override {
    return MemoryFilm::take(take_, session, film);
  }

  void reading(std::vector<std::string> files) {
    auto fonts = std::make_shared<subtitles::Fonts>();
    fonts->fallback = text([NSBundle.mainBundle.privateFrameworksPath
        stringByAppendingPathComponent:@"App.framework/Resources/flutter_assets/fonts/DejaVuSans.ttf"]);
    if (!files.empty()) subtitles::module().reading(*fonts, std::move(files));
    fonts_ = std::move(fonts);
  }

  void subtitle_source(subtitles::Source& source) override {
    source.fonts = fonts_;
    if (!source.session) return;
    source.lookup = reinterpret_cast<decltype(source.lookup)>(endpoint_("lalia_film_subtitles_through"));
    source.file = reinterpret_cast<decltype(source.file)>(endpoint_("lalia_subtitle_file"));
    source.dvd = reinterpret_cast<decltype(source.dvd)>(endpoint_("lalia_subtitle_dvd"));
  }

 private:
  LaliaFilmWindow* window_;
  const LaliaTakeFilmStream take_;
  const FilmEndpoint endpoint_;
  std::shared_ptr<const subtitles::Fonts> fonts_;
  GMainContext* const context_ = g_main_context_new();
  std::unique_ptr<Players, void (*)(Players*)> players_{nullptr, nullptr};
  bool stopping_ = false;
  NSUInteger subscription_ = 0;
};
}  // namespace

@interface LaliaFilms () <FlutterStreamHandler>
@end

@implementation LaliaFilms {
  LaliaFilmWindow* _window;
  FlutterMethodChannel* _methods;
  FlutterEventChannel* _events;
  std::shared_ptr<Control> _control;
}

- (instancetype)initWithMessenger:(id<FlutterBinaryMessenger>)messenger
                         registry:(id<FlutterTextureRegistry>)registry
                            audio:(std::shared_ptr<MediaBus>)audio
                             take:(LaliaTakeFilmStream)take
                         endpoint:(FilmEndpoint)endpoint
                          plugins:(NSString*)plugins {
  self = [super init];
  if (!self || !messenger || !registry || !audio || !take || !endpoint || !plugins.isAbsolutePath)
    return nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{ init_player(plugins.fileSystemRepresentation); });
  _window = [[LaliaFilmWindow alloc] init];
  _window.textures = [NSMutableSet set];
  _window.registry = registry;
  auto control = _control = std::make_shared<Control>(_window, take, endpoint);
  [NSThread detachNewThreadWithBlock:^{ control->run(audio); }];
  _methods = [FlutterMethodChannel methodChannelWithName:@"lalia/player"
                                        binaryMessenger:messenger];
  _events = [FlutterEventChannel eventChannelWithName:@"lalia/player/events"
                                     binaryMessenger:messenger];
  [_events setStreamHandler:self];
  __weak LaliaFilms* weak = self;
  [_methods setMethodCallHandler:^(FlutterMethodCall* call, FlutterResult result) {
    LaliaFilms* films = weak;
    auto method = text(call.method);
    if (films && films->_control && method == "readingFaces") {
      if (![call.arguments isKindOfClass:NSArray.class]) return result(nil);
      auto files = std::make_shared<std::vector<std::string>>();
      size_t room = 16 << 20;
      for (id item in call.arguments) {
        if (![item isKindOfClass:FlutterStandardTypedData.class]) return result(nil);
        FlutterStandardTypedData* face = item;
        if (face.type != FlutterStandardDataTypeUInt8 || !face.data.length ||
            face.data.length > room) return result(nil);
        room -= face.data.length;
        files->emplace_back(static_cast<const char*>(face.data.bytes), face.data.length);
      }
      films->_control->post([files](Control& loop, Players&) {
        loop.reading(std::move(*files));
      });
      return result(nil);
    }
    if (!films || !films->_control || !knows_method(method)) {
      result(FlutterMethodNotImplemented);
      return;
    }
    auto args = read_map(call.arguments);
    auto window = films->_window;
    films->_control->post([method, args, result, window](Control&, Players& players) {
      call_players(players, method, args, [result, window](const char* code, PlayerMap map) {
        if (auto it = map.find("subtitle_texture"); it != map.end() &&
            std::get<int64_t>(it->second) < 0)
          map = {{"subtitles", int64_t(0)}, {"subtitle_texture", int64_t(-1)}};
        NSDictionary* answer = map.empty() ? nil : write_map(map);
        id value = answer;
        if (code) value = [FlutterError errorWithCode:@(code)
                                              message:nil
                                              details:answer[@"sound"] ?: answer[@"format"]];
        dispatch_async(dispatch_get_main_queue(), ^{
          if (window.registry) result(value);
        });
      });
    });
  }];
  [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self
      selector:@selector(sleep:) name:NSWorkspaceWillSleepNotification object:nil];
  return self;
}

- (FlutterError*)onListenWithArguments:(id)arguments eventSink:(FlutterEventSink)sink {
  _window.sink = sink;
  auto number = ++_window.subscription;
  if (_control) _control->post([number](Control& loop, Players& players) {
    loop.listen(number);
    listen_to_players(players, true);
  });
  return nil;
}

- (FlutterError*)onCancelWithArguments:(id)arguments {
  ++_window.subscription;
  _window.sink = nil;
  [_window setAwake:NO];
  if (_control) _control->post([](Control&, Players& players) {
    listen_to_players(players, false);
  });
  return nil;
}

- (void)sleep:(NSNotification*)notification {
  [_window setAwake:NO];
  if (_control) _control->post([](Control&, Players& players) {
    sleep_players(players);
  });
}

- (void)setAwake:(BOOL)on {
  [_window setAwake:on];
}

- (void)close {
  if (!_control) return;
  [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
  [_methods setMethodCallHandler:nil];
  [_events setStreamHandler:nil];
  _window.sink = nil;
  [_window setAwake:NO];
  for (LaliaTexture* texture in _window.textures) [texture close];
  [_window.textures removeAllObjects];
  _window.registry = nil;
  _control->post([](Control& loop, Players& players) {
    listen_to_players(players, false);
    loop.stop();
  });
  _control.reset();
}
@end
#endif
