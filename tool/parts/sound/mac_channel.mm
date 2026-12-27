// The real codec, channel, panel and join queue. No Flutter engine or window.
#import "VoiceChannel.h"

#include <cstdio>
#include <cstdlib>

#include "coreaudio_sound.h"
#include "voice_runner.h"
#include "voice_worker.h"

extern "C" bool offer_returned();

namespace {
void check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "Mac voice channel: %s\n", what);
  std::exit(1);
}

std::shared_ptr<MediaBus> expected;
unsigned calls = 0;
}  // namespace

// Stop at the worker boundary. The port must never connect in this check.
void voice_run(const VoiceLines& lines, std::shared_ptr<MediaBus> bus,
               std::shared_ptr<VoicePanel>, SoundSystem& sound) {
  check(bus == expected && lines[0].end != lines[1].end &&
            sound.link() == SoundSystem::Link::kNone,
        "wrong window bus, lines or port");
  ++calls;
}

@interface Messenger : NSObject <FlutterBinaryMessenger>
@property(nonatomic, copy) FlutterBinaryMessageHandler handler;
@end

@implementation Messenger
- (void)sendOnChannel:(NSString*)channel message:(NSData*)message {
  std::abort();
}
- (void)sendOnChannel:(NSString*)channel message:(NSData*)message
          binaryReply:(FlutterBinaryReply)reply {
  std::abort();
}
- (FlutterBinaryMessengerConnection)setMessageHandlerOnChannel:(NSString*)channel
                                          binaryMessageHandler:(FlutterBinaryMessageHandler)handler {
  check([channel isEqualToString:@"lalia/voice"], "wrong channel");
  self.handler = handler;
  return 1;
}
- (void)cleanUpConnection:(FlutterBinaryMessengerConnection)connection {
  check(connection == 1, "wrong connection");
  self.handler = nil;
}
- (id)call:(NSString*)method arguments:(id)args {
  auto* codec = [FlutterStandardMethodCodec sharedInstance];
  auto* call = [FlutterMethodCall methodCallWithMethodName:method arguments:args];
  __block NSData* reply;
  self.handler([codec encodeMethodCall:call], ^(NSData* data) {
    check(data && !reply, "missing envelope or second reply");
    reply = data;
  });
  check(reply != nil, "missing reply");
  return [codec decodeEnvelope:reply];
}
- (void)invalid:(NSString*)method arguments:(id)args {
  FlutterError* error = [self call:method arguments:args];
  check([error isKindOfClass:FlutterError.class] && [error.code isEqualToString:@"invalid"],
        "expected invalid arguments");
}
- (BOOL)joined:(NSArray*)pair {
  NSNumber* answer = [self call:@"joined" arguments:pair];
  check(answer && CFGetTypeID((__bridge CFTypeRef)answer) == CFBooleanGetTypeID(),
        "missing or non-boolean reply");
  return answer.boolValue;
}
@end

int main() {
  @autoreleasepool {
    check(!setenv("LALIA_API_LIB", MAC_OFFER, 1), "offer path");
    Messenger* messenger = [Messenger new];
    auto* channel = [[LaliaVoiceChannel alloc] initWithMessenger:messenger];
    expected = [channel mediaBus];
    NSArray* legacy = @[ @YES, @YES, @NO, @YES ];
    check(![messenger call:@"effects" arguments:[legacy arrayByAddingObject:@NO]],
          "five switches");
    [messenger invalid:@"effects" arguments:legacy];
    [messenger invalid:@"effects" arguments:nil];
    [messenger invalid:@"effects" arguments:@[ @YES, @YES, @NO ]];
    [messenger invalid:@"effects" arguments:@[ @YES, @1, @NO, @YES, @NO ]];
    [messenger invalid:@"effects" arguments:[legacy arrayByAddingObject:@0]];
    [messenger invalid:@"effects" arguments:@[ @YES, @YES, @NO, @YES, @NO, @YES ]];
    [messenger invalid:@"tryStrong" arguments:@NO];
    [messenger invalid:@"tryStrong" arguments:@[]];
    check(![messenger call:@"tryStrong" arguments:nil], "retry strong");
    [channel drain];
    check(![messenger joined:@[ @42, @7 ]], "joined while draining");
    [channel show];
    check(![messenger joined:@[ @42 ]] && ![messenger joined:@[ @YES, @7 ]] &&
              ![messenger joined:@[ @42.0, @7 ]] && ![messenger joined:@[ @43, @7 ]],
          "invalid offer");
    check([messenger joined:@[ @42, @7 ]] && ![messenger joined:@[ @42, @7 ]],
          "one take per join");
    [channel finish];
    [channel finish];
    check(!messenger.handler && calls == 1 && offer_returned(), "shutdown or ownership");
    std::puts("Mac voice channel: one take, one worker, both lines returned");
  }
}
