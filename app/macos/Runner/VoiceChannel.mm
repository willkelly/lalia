#if defined(LALIA_MAC_VOICE) && LALIA_MAC_VOICE

#import "VoiceChannel.h"
#import "LaliaFilms.h"
#ifdef LALIA_MAC_FILMS
#import <AppKit/AppKit.h>
#include "PickedSound.h"
#endif

#include <dispatch/dispatch.h>
#include <dlfcn.h>

#include <array>
#include <cstdlib>
#include <utility>

#include "coreaudio_sound.h"
#include "media_bus.h"
#include "voice_devices.h"
#include "voice_runner.h"
#include "voice_worker.h"

namespace {
using TakeVoice = bool (*)(uint64_t, uint64_t, LaliaLine*);

void* loadedCore() {
  // Follow frb_core.dart. Never load a second core or search its dependencies.
  // Keep the handle for the lifetime of all the streams' callbacks.
  constexpr int flags = RTLD_NOLOAD | RTLD_LAZY | RTLD_LOCAL | RTLD_FIRST;
  void* core = nullptr;
  if (const char* path = std::getenv("LALIA_API_LIB"))
    core = dlopen(path, flags);
  if (!core) {
    NSBundle* bundle = NSBundle.mainBundle;
    NSString* folders[] = {
        bundle.privateFrameworksPath, bundle.executablePath.stringByDeletingLastPathComponent,
        @"../target/debug", @"../target/release", @"target/debug"};
    for (NSString* folder : folders) {
      if (!folder) continue;
      NSString* path = [folder stringByAppendingPathComponent:@"liblalia_api.dylib"];
      core = dlopen(path.fileSystemRepresentation, flags);
      if (core) break;
    }
  }
  return core;
}

// The window is made before Dart loads the core. Look up the endpoints
// lazily, on the first request for a stream, and keep a single handle.
void* endpoint(const char* name) {
  static void* const core = loadedCore();
  return core ? dlsym(core, name) : nullptr;
}

#ifdef LALIA_MAC_FILMS
LaliaFilmStream takeFilm(uint64_t session, uint32_t film) {
  static const auto take =
      reinterpret_cast<LaliaTakeFilmStream>(endpoint("lalia_take_film_stream"));
  return take ? take(session, film) : LaliaFilmStream{};
}
#endif

// StandardMessageCodec boxes booleans, integers and doubles as NSNumber.
bool boolean(id value) {
  return [value isKindOfClass:NSNumber.class] &&
         CFGetTypeID((__bridge CFTypeRef)value) == CFBooleanGetTypeID();
}

bool number(id value, uint64_t& field) {
  if (![value isKindOfClass:NSNumber.class] || boolean(value) ||
      CFNumberIsFloatType((__bridge CFNumberRef)value))
    return false;
  const auto signedValue = [value longLongValue];
  if (signedValue < 0) return false;
  field = static_cast<uint64_t>(signedValue);
  return true;
}

NSArray* list(id args, size_t count) {
  return [args isKindOfClass:NSArray.class] && [args count] == count ? args : nil;
}

template <size_t N>
bool numbers(id args, std::array<uint64_t, N>& fields) {
  NSArray* items = list(args, N);
  if (!items) return false;
  for (size_t i = 0; i < N; ++i)
    if (!number(items[i], fields[i])) return false;
  return true;
}

NSNumber* integer(uint64_t value) {
  // In particular, keep the two reserved device indices positive.
  return @(static_cast<int64_t>(value));
}

NSString* text(const std::string& value) {
  return [[NSString alloc] initWithBytes:value.data()
                                 length:value.size()
                               encoding:NSUTF8StringEncoding] ?: @"";
}

NSArray* devices(const VoiceDevices& all) {
  NSMutableArray* rows = [NSMutableArray array];
  for (const auto& [index, device] : all) {
    if (!device.monitor)
      [rows addObject:@[ integer(index), text(device.label), text(device.port_label) ]];
  }
  return rows;
}

NSArray* menu(const VoiceMenu& current) {
  if (!current.generation) return @[ integer(current.revision) ];
  const auto& e = current.effects;
  const auto speaker = current.outputs.find(current.plays);
  const bool waits = current.plays == kNoDevice && !current.read_failed;
  const bool mono = speaker != current.outputs.end() && !speaker->second.stereo;
  return @[
    integer(current.revision), integer(current.generation), integer(current.output),
    integer(current.input), @[ @(e.echo), @(e.noise), @(e.level), @(e.positional), @(e.strong) ],
    @(waits ? 0 : mono ? 1 : 2), devices(current.outputs), devices(current.inputs),
    text(current.gone_output), text(current.gone_input), @(current.missing),
    @(current.read_failed), @(current.fallback)
  ];
}

NSArray* speaking(const VoiceSigns& signs) {
  NSMutableArray* ids = [NSMutableArray array];
  for (const auto& account : signs.speaking) {
    std::string hex;
    for (const unsigned char byte : account) {
      constexpr char digits[] = "0123456789abcdef";
      hex += digits[byte >> 4];
      hex += digits[byte & 15];
    }
    [ids addObject:text(hex)];
  }
  return @[ integer(signs.generation), ids ];
}

FlutterError* invalid() {
  return [FlutterError errorWithCode:@"invalid" message:nil details:nil];
}
}  // namespace

@implementation LaliaVoiceChannel {
  FlutterMethodChannel* _methods;
  dispatch_source_t _changes;
  std::shared_ptr<VoicePanel> _panel;
  std::shared_ptr<MediaBus> _bus;
#ifdef LALIA_MAC_FILMS
  LaliaFilms* _films;
  FlutterMethodChannel* _appSound;
  std::unique_ptr<PickedSound> _picked;
  bool _sleeping;
#endif
  std::unique_ptr<VoiceRunner> _runner;
  bool _draining;
  VoiceEar _ear;
  uint64_t _revision;
  VoiceEffects _effects;
  VoiceSigns _told;
}

- (instancetype)initWithMessenger:(id<FlutterBinaryMessenger>)messenger {
  self = [super init];
  if (!self) return nil;
  auto panel = _panel = std::make_shared<VoicePanel>();
  auto bus = _bus = std::make_shared<MediaBus>([panel] { panel->wake(); });
  _runner = std::make_unique<VoiceRunner>([panel, bus](const VoiceLines& lines) {
    @autoreleasepool {
      if (auto sound = coreaudio_sound()) voice_run(lines, bus, panel, *sound);
      panel->sign({});
    }
  });

  // Coalesce notices without waiting or reading the panel under its lock.
  // Neither the worker nor a queued notice keeps the window alive.
  __weak LaliaVoiceChannel* weakSelf = self;
  dispatch_source_t changes = _changes =
      dispatch_source_create(DISPATCH_SOURCE_TYPE_DATA_OR, 0, 0, dispatch_get_main_queue());
  dispatch_source_set_event_handler(changes, ^{
    [weakSelf changed];
  });
  dispatch_activate(changes);
  panel->tells([changes] { dispatch_source_merge_data(changes, 1); });

  _methods = [FlutterMethodChannel methodChannelWithName:@"lalia/voice"
                                        binaryMessenger:messenger];
  [_methods setMethodCallHandler:^(FlutterMethodCall* call, FlutterResult result) {
    LaliaVoiceChannel* channel = weakSelf;
    if (channel && channel->_methods)
      [channel handle:call result:result];
    else
      result(FlutterMethodNotImplemented);
  }];
  return self;
}

- (std::shared_ptr<MediaBus>)mediaBus {
  return _bus;
}

- (void)attachFilms:(id<FlutterBinaryMessenger>)messenger
           textures:(id<FlutterTextureRegistry>)textures {
#ifdef LALIA_MAC_FILMS
  if (!_methods || _appSound) return;
  NSString* plugins = [NSBundle.mainBundle.privateFrameworksPath
      stringByAppendingPathComponent:@"LaliaPlayer/plugins"];
  _films = [[LaliaFilms alloc] initWithMessenger:messenger
                                       registry:textures
                                          audio:[self mediaBus]
                                           take:takeFilm
                                       endpoint:endpoint
                                        plugins:plugins];
  _picked = std::make_unique<PickedSound>();
  _appSound = [FlutterMethodChannel methodChannelWithName:@"lalia/app_sound"
                                         binaryMessenger:messenger];
  __weak LaliaVoiceChannel* weakSelf = self;
  [_appSound setMethodCallHandler:^(FlutterMethodCall* call, FlutterResult result) {
    LaliaVoiceChannel* channel = weakSelf;
    if (!channel || !channel->_appSound || ![call.method isEqualToString:@"record"]) {
      result(FlutterMethodNotImplemented);
      return;
    }
    // Dart displays the name and key. Only the core can match this
    // number to the selected owner and hand out the two endpoints.
    NSArray* items = list(call.arguments, 4);
    uint64_t session = 0, sound = 0;
    if (!items || !number(items[0], session) || !session ||
        !number(items[1], sound) || !sound ||
        ![items[2] isKindOfClass:NSString.class] || ![items[3] isKindOfClass:NSString.class]) {
      result(invalid());
      return;
    }
    static const auto take =
        reinterpret_cast<decltype(&lalia_take_picked_sound)>(endpoint("lalia_take_picked_sound"));
    if (channel->_draining || channel->_sleeping ||
        !channel->_picked->record(take, session, sound)) {
      result([FlutterError errorWithCode:@"refused" message:nil details:nil]);
      return;
    }
    result(nil);
  }];
  auto center = NSWorkspace.sharedWorkspace.notificationCenter;
  [center addObserver:self selector:@selector(sleep:)
                 name:NSWorkspaceWillSleepNotification object:nil];
  [center addObserver:self selector:@selector(wake:)
                 name:NSWorkspaceDidWakeNotification object:nil];
#endif
}

#ifdef LALIA_MAC_FILMS
- (void)sleep:(NSNotification*)notification {
  _sleeping = true;
  if (_picked) _picked->stop();
}

- (void)wake:(NSNotification*)notification {
  _sleeping = false;
}
#endif

- (void)setFilmAwake:(BOOL)awake {
#ifdef LALIA_MAC_FILMS
  [_films setAwake:awake && !_draining];
#endif
}

- (void)drain {
  _draining = true;
#ifdef LALIA_MAC_FILMS
  if (_picked) _picked->stop();
#endif
  [self setFilmAwake:NO];
  if (_runner) _runner->stop();
}

- (void)show {
  _draining = false;
}

- (void)finish {
  if (!_methods) return;
#ifdef LALIA_MAC_FILMS
  [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
  [_appSound setMethodCallHandler:nil];
  _appSound = nil;
  _picked.reset();
  [_films close];
  _films = nil;
#endif
  [_methods setMethodCallHandler:nil];
  _methods = nil;
  _panel->tells(nullptr);
  dispatch_source_cancel(_changes);
  _runner.reset();  // Stops and joins before the engine goes away.
}

- (void)dealloc {
  [self finish];
}

- (bool)join:(id)args {
  std::array<uint64_t, 2> ids;
  if (_draining || !numbers(args, ids) || !ids[0] || !ids[1]) return false;
  static const auto take = reinterpret_cast<TakeVoice>(endpoint("lalia_take_voice"));
  VoiceLines lines;
  if (!take || !take(ids[0], ids[1], lines.data())) return false;
  _panel->await_effects();
  _runner->start(lines);  // Owns both ends now, even if its thread cannot start.
  return true;
}

- (void)handle:(FlutterMethodCall*)call result:(FlutterResult)result {
  NSString* method = call.method;
  id args = call.arguments;
  if ([method isEqualToString:@"joined"]) {
    result(@([self join:args]));
    return;
  }
  if ([method isEqualToString:@"devices"]) {
    result(menu(_panel->read()));
    return;
  }
  if ([method isEqualToString:@"applyAudio"]) {
    std::array<uint64_t, 4> fields;
    const bool applied = numbers(args, fields) && fields[2] <= UINT32_MAX &&
                         fields[3] <= UINT32_MAX &&
                         _panel->apply(fields[0], fields[1], static_cast<uint32_t>(fields[2]),
                                       static_cast<uint32_t>(fields[3]));
    result(@(applied));
    return;
  }
  if ([method isEqualToString:@"signs"]) {
    _told = {};
    [self tellSigns];
  } else if ([method isEqualToString:@"effects"]) {
    NSArray<NSNumber*>* switches = list(args, 5);
    if (!switches || !boolean(switches[0]) || !boolean(switches[1]) ||
        !boolean(switches[2]) || !boolean(switches[3]) ||
        !boolean(switches[4])) {
      result(invalid());
      return;
    }
    _panel->choose({switches[0].boolValue != NO, switches[1].boolValue != NO,
                    switches[2].boolValue != NO, switches[3].boolValue != NO,
                    switches[4].boolValue != NO});
  } else if ([method isEqualToString:@"tryStrong"]) {
    if (args && args != NSNull.null) {
      result(invalid());
      return;
    }
    _panel->retry_strong();
  } else if ([method isEqualToString:@"threshold"]) {
    uint64_t sure = VoiceEar{}.sure;
    if (args && args != NSNull.null && (!number(args, sure) || sure > 100)) {
      result(invalid());
      return;
    }
    _ear.sure = static_cast<int>(sure);
    _panel->listen(_ear);
  } else if ([method isEqualToString:@"levels"]) {
    _ear.levels = boolean(args) && [args boolValue];
    _panel->listen(_ear);
  } else {
    result(FlutterMethodNotImplemented);
    return;
  }
  result(nil);
}

- (void)changed {
  if (!_methods) return;
  const auto current = _panel->read();
  if (_revision != current.revision || !(_effects == current.effects)) {
    _revision = current.revision;
    _effects = current.effects;
    [_methods invokeMethod:@"devices" arguments:menu(current)];
  }
  [self tellSigns];
}

- (void)tellSigns {
  const auto now = _panel->signs();
  const auto before = std::exchange(_told, now);
  const bool joined = now.generation != before.generation;
  if (joined || now.speaking != before.speaking)
    [_methods invokeMethod:@"speaking" arguments:speaking(now)];
  if (now.request != before.request || now.sending != before.sending)
    [_methods invokeMethod:@"sending" arguments:@[ integer(now.request), @(now.sending) ]];
  if (joined || now.noise != before.noise)
    [_methods invokeMethod:@"noise" arguments:@[ @(now.noise) ]];
  if (!now.microphone.empty() && (joined || now.microphone != before.microphone))
    [_methods invokeMethod:@"microphone" arguments:@[ text(now.microphone) ]];
  if (now.level >= 0)
    [_methods invokeMethod:@"level"
                 arguments:@[ integer(now.request), @(now.level), @(now.sure) ]];
}
@end

#endif
