// Puts up Apple's picker, says which windows of others came with it, and
// whether they go away again.
//
//     picker accessory|prohibited PICTURE   closes the picker before it ends
//     picker accessory|prohibited PICTURE killed   ends without that, as a stop does
#import <AppKit/AppKit.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

// The windows on the screen, by number: who has them, at which level and how large.
static NSDictionary<NSNumber *, NSString *> *windows(void) {
  NSArray *all = CFBridgingRelease(
      CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID));
  NSMutableDictionary *found = [NSMutableDictionary new];
  for (NSDictionary *window in all) {
    NSDictionary *bounds = window[(id)kCGWindowBounds];
    found[window[(id)kCGWindowNumber]] =
        [NSString stringWithFormat:@"%@, level %@, %@x%@", window[(id)kCGWindowOwnerName],
                                   window[(id)kCGWindowLayer], bounds[@"Width"], bounds[@"Height"]];
  }
  return found;
}

@interface Watcher : NSObject <SCContentSharingPickerObserver>
@end

@implementation Watcher
- (void)contentSharingPicker:(SCContentSharingPicker *)picker
         didUpdateWithFilter:(SCContentFilter *)filter
                   forStream:(SCStream *)stream {
  printf("  it says: chosen, style %ld\n", (long)filter.style);
}
- (void)contentSharingPicker:(SCContentSharingPicker *)picker didCancelForStream:(SCStream *)stream {
  printf("  it says: cancelled\n");
}
- (void)contentSharingPickerStartDidFailWithError:(NSError *)error {
  printf("  it says: failed, %s %ld: %s\n", error.domain.UTF8String, (long)error.code,
         error.localizedDescription.UTF8String);
}
@end

int main(int argc, char **argv) {
  @autoreleasepool {
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc < 3) return 2;
    const BOOL accessory = !strcmp(argv[1], "accessory");
    const BOOL killed = argc > 3;
    NSString *picture = @(argv[2]);
    NSApplication *app = NSApplication.sharedApplication;
    app.activationPolicy = accessory ? NSApplicationActivationPolicyAccessory
                                     : NSApplicationActivationPolicyProhibited;
    printf("  permission \"Screen Recording\": %s\n",
           CGPreflightScreenCaptureAccess() ? "yes" : "no");
    Watcher *watcher = [Watcher new];
    SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
    SCContentSharingPickerConfiguration *configuration = [SCContentSharingPickerConfiguration new];
    configuration.allowedPickerModes =
        SCContentSharingPickerModeSingleWindow | SCContentSharingPickerModeSingleDisplay;
    configuration.allowsChangingSelectedContent = NO;
    picker.defaultConfiguration = configuration;
    [picker addObserver:watcher];
    picker.active = YES;
    NSDictionary *before = windows();
    printf("  %lu windows before\n", (unsigned long)before.count);
    dispatch_async(dispatch_get_main_queue(), ^{
      [picker present];
    });
    // The system tells nobody that the picker came or went, so this looks
    // twice, each time long after it should have happened.
    __block int looks = 0;
    __block int came = 0;
    dispatch_source_t look =
        dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
    dispatch_source_set_timer(look, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC),
                              10 * NSEC_PER_SEC, 0);
    dispatch_source_set_event_handler(look, ^{
      NSDictionary *now = windows();
      int new = 0;
      for (NSNumber *number in now) {
        if (before[number]) continue;
        ++new;
        if (!looks) printf("  new window: %s\n", [now[number] UTF8String]);
      }
      printf("  %lu windows, %d of them new\n", (unsigned long)now.count, new);
      if (looks++ == 0) {
        came = new;
        NSTask *shot =
            [NSTask launchedTaskWithLaunchPath:@"/usr/sbin/screencapture"
                                     arguments:@[ @"-x", @"-t", @"jpg", picture ]];
        [shot waitUntilExit];
        if (!killed) return;
      }
      printf(came ? "  IT CAME UP%s\n" : "  NOTHING CAME UP%s\n",
             killed ? ", and the program ends" : new ? ", AND STAYS" : ", and went away");
      _Exit(came ? 0 : 1);
    });
    dispatch_resume(look);
    if (!killed)
      dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 15 * NSEC_PER_SEC),
                     dispatch_get_main_queue(), ^{
                       [picker removeObserver:watcher];
                       picker.active = NO;
                     });
    [app run];
  }
}
