// Puts up Apple's picker and says which windows of others came with it.
//
//     picker accessory|prohibited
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
    if (argc != 2) return 2;
    const BOOL accessory = !strcmp(argv[1], "accessory");
    NSApplication *app = NSApplication.sharedApplication;
    app.activationPolicy = accessory ? NSApplicationActivationPolicyAccessory
                                     : NSApplicationActivationPolicyProhibited;
    printf("== %s\n  permission \"Screen Recording\": %s\n", argv[1],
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
    dispatch_async(dispatch_get_main_queue(), ^{
      [picker present];
    });
    __block int new = 0;
    // The system tells nobody that the picker is there, so this looks once,
    // long after it should have come.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
      NSDictionary *after = windows();
      for (NSNumber *number in after) {
        if (before[number]) continue;
        printf("  new window: %s\n", [after[number] UTF8String]);
        ++new;
      }
      printf("  %lu windows before, %lu after\n", (unsigned long)before.count,
             (unsigned long)after.count);
      picker.active = NO;
      [app stop:nil];
      // It stops after the next event.
      [app postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                        location:NSZeroPoint
                                   modifierFlags:0
                                       timestamp:0
                                    windowNumber:0
                                         context:nil
                                         subtype:0
                                           data1:0
                                           data2:0]
             atStart:YES];
    });
    [app run];
    printf(new ? "  IT CAME UP\n" : "  NOTHING CAME UP\n");
    return new ? 0 : 1;
  }
}
