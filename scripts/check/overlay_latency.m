// Measure from a production overlay call to the first matching composited
// frame. Use ScreenCaptureKit only for the test process's own window.
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <mach/mach_time.h>
#import "doudive_guide.m"
#import "doudive_overlay.m"

static const int cycles = 12;
static const char *names[] = {"circle", "box", "arrow", "spotlight", "tip"};
static SCStream *stream;
// Capture callbacks run on a single serial queue. Only the main-queue
// probe crosses queues. Both clocks use mach absolute time.
static double issued, secondsPerTick;
static _Atomic double dequeued;
static double timestamp(void) { return mach_absolute_time()*secondsPerTick; }
static void pushProbe(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ atomic_store(&dequeued,timestamp()); });
}
static int indexOfCue = -1;
static BOOL clearing, finished;

static void fail(NSString *msg) {
    fprintf(stderr, "CHECK FAILED %s\n", msg.UTF8String);
    exit(1);
}

static void showNext(void) {
    indexOfCue++;
    clearing = NO;
    issued = timestamp();
    pushProbe();
    switch (indexOfCue % 5) {
        case 0: doudive_overlay_add_circle(330, 300, 24, "点这里"); break;
        case 1: doudive_overlay_add_box(304, 281, 356, 319, "点这里", false); break;
        case 2: doudive_overlay_add_arrow(259, 321, 330, 300, "点这里"); break;
        case 3: doudive_overlay_add_spotlight(304, 281, 356, 319, "点这里"); break;
        case 4: doudive_overlay_tip("点这里"); break;
    }
}

@interface Monitor : NSObject <SCStreamOutput,SCStreamDelegate>
@end
@implementation Monitor
- (void)stream:(SCStream *)sender didStopWithError:(NSError *)error {
    fail(error.localizedDescription);
}
- (void)stream:(SCStream *)sender didOutputSampleBuffer:(CMSampleBufferRef)sample
       ofType:(SCStreamOutputType)type {
    if (finished || type != SCStreamOutputTypeScreen || !CMSampleBufferIsValid(sample)) return;
    NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,false);
    NSDictionary *metadata = attachments.firstObject;
    if (!metadata || [metadata[SCStreamFrameInfoStatus] integerValue]!=SCFrameStatusComplete) return;
    double displayed = [metadata[SCStreamFrameInfoDisplayTime] unsignedLongLongValue]*secondsPerTick;
    if (!displayed || displayed<issued) return;
    CVPixelBufferRef image = CMSampleBufferGetImageBuffer(sample);
    if (!image) return;
    double arrived = timestamp();
    if (CVPixelBufferGetWidth(image)!=640 || CVPixelBufferGetHeight(image)!=420 ||
        CVPixelBufferGetPixelFormatType(image)!=kCVPixelFormatType_32BGRA) fail(@"bad pixel layout");
    if (CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly)!=kCVReturnSuccess)
        fail(@"cannot read the test frame");
    const uint8_t *base = CVPixelBufferGetBaseAddress(image);
    if (!base) fail(@"empty test frame");
    size_t stride = CVPixelBufferGetBytesPerRow(image);
    int blue = 0, white = 0;
    // Also cover vertically mirrored cues when comparing old builds.
    for (int y=0; y<420; ++y) {
        const uint8_t *p = base + stride*y + 4*165;
        for (int x=165; x<510; ++x, p+=4) {
            if (p[3]<100) continue;
            if (p[0]>170 && p[1]>110 && p[2]<100) blue++;
            if (p[0]>170 && p[1]>170 && p[2]>170) white++;
        }
    }
    CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
    if (indexOfCue<0) {
        if (blue==0 && white==0) showNext();
        return;
    }
    int kind = indexOfCue%5;
    if (clearing ? (blue || white) : (white<250 || (kind!=4 && blue<30))) return;
    printf("OVERLAY cycle=%d kind=%s phase=%s queue_ms=%.2f display_ms=%.2f received_ms=%.2f\n",
           indexOfCue/5+1, names[kind], clearing?(indexOfCue==cycles*5-1?"expire":"clear"):"show",
           (atomic_load(&dequeued)-issued)*1000.,(displayed-issued)*1000.,(arrived-issued)*1000.);
    fflush(stdout);
    if (!clearing) {
        clearing = YES;
        issued = timestamp();
        pushProbe();
        // The last short tip should disappear by itself after 2.6 s.
        if (indexOfCue<cycles*5-1) doudive_overlay_clear();
    } else if (indexOfCue<cycles*5-1) {
        showNext();
    } else {
        if (displayed-issued<2.3 || displayed-issued>4.5) fail(@"unexpected tip lifetime");
        finished = YES;
        [sender stopCaptureWithCompletionHandler:^(NSError *error){
            if (error) fail(error.localizedDescription);
            puts("CHECK PASS");
            exit(0);
        }];
    }
}
@end
static Monitor *sink;
int main(void) {
    @autoreleasepool {
        mach_timebase_info_data_t info;
        mach_timebase_info(&info);
        secondsPerTick=1e-9*(double)info.numer/info.denom;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        NSRect bounds = NSMakeRect(0,0,640,420);
        gOverlayWin = [[NSWindow alloc] initWithContentRect:bounds styleMask:NSWindowStyleMaskBorderless
                                                   backing:NSBackingStoreBuffered defer:NO];
        gOverlayWin.ignoresMouseEvents = YES;
        gOverlayWin.hasShadow = NO;
        gOverlayWin.backgroundColor = [NSColor colorWithWhite:.18 alpha:1];
        gOverlayView = [[DoudiveOverlayView alloc] initWithFrame:bounds];
        gOverlayWin.contentView = gOverlayView;
        doudive_overlay_set_theme("ffffff","101010","00bfff");
        [gOverlayWin center];
        [gOverlayWin orderFrontRegardless];
        CGWindowID ident = (CGWindowID)gOverlayWin.windowNumber;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 40*NSEC_PER_SEC),dispatch_get_main_queue(),^{
            fail(@"timed out waiting for a complete frame");
        });
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 350*NSEC_PER_MSEC),dispatch_get_main_queue(),^{
            if (@available(macOS 14.4,*)) {
                [SCShareableContent getCurrentProcessShareableContentWithCompletionHandler:^(SCShareableContent *content,NSError *err) {
                    if (err) fail(err.localizedDescription);
                    for (SCWindow *w in content.windows) {
                        if (w.windowID!=ident) continue;
                        if (w.owningApplication.processID>0 && w.owningApplication.processID!=getpid()) fail(@"wrong owner");
                        SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:w];
                        SCStreamConfiguration *cfg = [SCStreamConfiguration new];
                        cfg.width = 640;
                        cfg.height = 420;
                        cfg.pixelFormat = kCVPixelFormatType_32BGRA;
                        cfg.showsCursor = NO;
                        cfg.ignoreShadowsSingleWindow = YES;
                        cfg.minimumFrameInterval = CMTimeMake(1,60);
                        cfg.queueDepth = 3;
                        sink = [Monitor new];
                        stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:sink];
                        NSError *error = nil;
                        dispatch_queue_t queue = dispatch_queue_create("overlay.monitor", DISPATCH_QUEUE_SERIAL);
                        if (![stream addStreamOutput:sink type:SCStreamOutputTypeScreen sampleHandlerQueue:queue error:&error])
                            fail(error.localizedDescription);
                        [stream startCaptureWithCompletionHandler:^(NSError *error) {
                            if (error) fail(error.localizedDescription);
                        }];
                        return;
                    }
                    fail(@"missing test window");
                }];
            } else fail(@"own-window capture requires macOS 14.4");
        });
        [NSApp run];
    }
    return 0;
}
