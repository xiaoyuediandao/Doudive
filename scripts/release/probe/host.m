// Independent, windowless Sparkle host. No desktop, voice, credentials or Doudive runtime.
#import <AppKit/AppKit.h>
#import <Sparkle/Sparkle.h>

static void record(NSString *event) {
    fprintf(stdout, "%s\n", event.UTF8String);
    fflush(stdout);
}

@interface Probe : NSObject <NSApplicationDelegate, SPUUpdaterDelegate>
@property(nonatomic, strong) SPUStandardUpdaterController *controller;
@end

@implementation Probe
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    NSString *build = [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleVersion"];
    record([@"launch " stringByAppendingString:build]);
    if ([build isEqual:@"2"]) {
        [NSApp terminate:nil];
        return;
    }
    self.controller = [[SPUStandardUpdaterController alloc] initWithStartingUpdater:NO
                                                                    updaterDelegate:self
                                                                 userDriverDelegate:nil];
    SPUUpdater *updater = self.controller.updater;
    NSError *problem = nil;
    if (![updater startUpdater:&problem]) {
        record(problem.description);
        exit(2);
    }
    if (getenv("DD_PROBE_ONLY")) [updater checkForUpdateInformation];
    else [updater checkForUpdatesInBackground];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 45 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        record(@"timeout");
        exit(3);
    });
}
- (void)updater:(SPUUpdater *)updater didFindValidUpdate:(SUAppcastItem *)item {
    record([@"available " stringByAppendingString:item.versionString]);
    if (getenv("DD_PROBE_ONLY")) exit(0);
}
- (void)updater:(SPUUpdater *)updater didDownloadUpdate:(SUAppcastItem *)item {
    record(@"downloaded");
}
- (void)updater:(SPUUpdater *)updater didExtractUpdate:(SUAppcastItem *)item {
    record(@"extracted");
}
- (BOOL)updater:(SPUUpdater *)updater willInstallUpdateOnQuit:(SUAppcastItem *)item
                                     immediateInstallationBlock:(void (^)(void))install {
    record(@"ready on quit");
    dispatch_async(dispatch_get_main_queue(), ^{ [NSApp terminate:nil]; });
    return YES;
}
- (void)updater:(SPUUpdater *)updater didAbortWithError:(NSError *)error {
    record(error.description);
    exit(4);
}
- (void)updaterDidNotFindUpdate:(SPUUpdater *)updater error:(NSError *)error {
    record(error.description);
    exit(5);
}
@end

int main(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        Probe *probe = [Probe new];
        app.delegate = probe;
        [app run];
        (void)probe.controller;
    }
    return 0;
}
