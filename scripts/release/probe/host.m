// Independent, windowless Sparkle host. No desktop, voice, credentials or Doudive runtime.
#import <AppKit/AppKit.h>
#import <Sparkle/Sparkle.h>

static void record(NSString *event) {
    fprintf(stdout, "%s\n", event.UTF8String);
    fflush(stdout);
}

@interface Probe : NSObject <NSApplicationDelegate, SPUUpdaterDelegate>
@property(nonatomic, strong) SPUStandardUpdaterController *controller;
@property(nonatomic, strong) SPUUpdater *targetUpdater;
@end

@implementation Probe
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    NSString *build = [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleVersion"];
    record([@"launch " stringByAppendingString:build]);
    if ([build isEqual:@"2"]) {
        [NSApp terminate:nil];
        return;
    }
    SPUUpdater *updater;
    if (getenv("DD_PROBE_PUBLIC")) {
        // Only target the fixture copied next to this helper, never a running
        // application in /Applications or in the development checkout.
        NSString *base = NSBundle.mainBundle.bundlePath.stringByDeletingLastPathComponent;
        NSString *path = [base stringByAppendingPathComponent:@"Target/Doudive.app"];
        NSBundle *target = [NSBundle bundleWithPath:path];
        if (!target || ![path.stringByResolvingSymlinksInPath isEqualToString:path]) exit(6);
        SPUStandardUserDriver *driver = [[SPUStandardUserDriver alloc] initWithHostBundle:target delegate:nil];
        self.targetUpdater = [[SPUUpdater alloc] initWithHostBundle:target
            applicationBundle:NSBundle.mainBundle userDriver:driver delegate:self];
        updater = self.targetUpdater;
    } else {
        self.controller = [[SPUStandardUpdaterController alloc] initWithStartingUpdater:NO
            updaterDelegate:self userDriverDelegate:nil];
        updater = self.controller.updater;
    }
    NSError *problem = nil;
    if (![updater startUpdater:&problem]) {
        record(problem.description);
        exit(2);
    }
    if (getenv("DD_PROBE_ONLY")) [updater checkForUpdateInformation];
    else [updater checkForUpdatesInBackground];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 90 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        record(@"timeout");
        exit(3);
    });
}
- (void)updater:(SPUUpdater *)updater didFindValidUpdate:(SUAppcastItem *)item {
    record([@"available " stringByAppendingString:item.versionString]);
    if (item.fileURL) record([@"asset " stringByAppendingString:item.fileURL.absoluteString]);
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
    if (getenv("DD_PROBE_CURRENT")) {
        record(@"already current");
        exit(0);
    }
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
