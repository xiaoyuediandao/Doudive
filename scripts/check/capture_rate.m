// Build only as a dedicated signed check. Use the real capture delegate,
// queue and rate update mechanism. Never start a display or audio capture.
#import "../../crates/doudive-bridge/objc/doudive_capture.m"

static _Atomic(unsigned) frames;
static NSWindow *window;
static double rates[3];

static void frame(const uint8_t *pixels, uint32_t w, uint32_t h, uint32_t bytes,
                  uint32_t display, double x, double y, double lw, double lh, double scale) {
    (void)display; (void)x; (void)y; (void)lw; (void)lh; (void)scale;
    if (pixels && w && h && bytes >= w*4) atomic_fetch_add(&frames, 1);
}

static void finish(BOOL success) {
    doudive_capture_stop();
    puts(success ? "CHECK PASS" : "CHECK FAILED capture frequency");
    fflush(stdout);
    [NSApp terminate:nil];
}

DoudiveCallbacks doudive_get_callbacks(void) {
    return (DoudiveCallbacks){.on_frame_bgra = frame};
}

static void measure(int phase) {
    if (phase==1) {
        doudive_capture_interaction(true);
        doudive_capture_interaction(true);
        doudive_capture_interaction(false);
    }
    if (phase==2) doudive_capture_interaction(false);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 650*NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
        atomic_store(&frames, 0);
        double origin = NSProcessInfo.processInfo.systemUptime;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2400*NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
            unsigned n = atomic_load(&frames);
            double elapsed = NSProcessInfo.processInfo.systemUptime - origin;
            rates[phase] = (double)n/elapsed;
            printf("CAPTURE phase=%d requested=%d frames=%u seconds=%.3f fps=%.2f\n",
                   phase, captureRate(), n, elapsed, rates[phase]);
            if (phase<2) measure(phase+1);
            else finish(rates[0]>3 && rates[0]<7 && rates[1]>11 && rates[1]>2.0*rates[0]
                        && rates[2]>3 && rates[2]<7 && captureRate()==5);
        });
    });
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        window = [[NSWindow alloc] initWithContentRect:NSMakeRect(110,140,460,160)
                    styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
        window.backgroundColor = [NSColor colorWithSRGBRed:.08 green:.14 blue:.23 alpha:1];
        NSProgressIndicator *bar = [[NSProgressIndicator alloc] initWithFrame:NSMakeRect(32,48,396,20)];
        bar.indeterminate=NO;
        [window.contentView addSubview:bar];
        NSTextField *note=[NSTextField labelWithString:@"Doudive   ·   检测本地画面刷新率"];
        note.textColor=NSColor.whiteColor;
        note.frame=NSMakeRect(32,92,396,24);
        [window.contentView addSubview:note];
        [window orderFrontRegardless];
        [NSTimer scheduledTimerWithTimeInterval:1./60. repeats:YES block:^(NSTimer *t){
            (void)t;
            bar.doubleValue=fmod(bar.doubleValue+0.53,100.);
        }];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 16*NSEC_PER_SEC), dispatch_get_main_queue(), ^{ finish(NO); });
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 450*NSEC_PER_MSEC),dispatch_get_main_queue(),^{
        CGWindowID ident = (CGWindowID)window.windowNumber;
        if (@available(macOS 14.4, *)) {
            [SCShareableContent getCurrentProcessShareableContentWithCompletionHandler:^(SCShareableContent *content,NSError *error) {
                if(error){printf("CAPTURE share error=%ld\n",(long)error.code);return;}
                for (SCWindow *w in content.windows) {
                    if (w.windowID!=ident) continue;
                    // The current-process API may redact the application.
                    if (w.owningApplication.processID>0 && w.owningApplication.processID!=getpid()) return;
                    SCContentFilter *only = [[SCContentFilter alloc] initWithDesktopIndependentWindow:w];
                    gCapture = [DoudiveCaptureManager new];
                    gCapture.clipVideoW=460;
                    gCapture.clipVideoH=160;
                    SCStream *stream=[[SCStream alloc] initWithFilter:only
                         configuration:displayConfiguration(460,160,captureRate()) delegate:gCapture];
                    gCapture.stream=stream;
                    NSError *err=nil;
                    if (![stream addStreamOutput:gCapture type:SCStreamOutputTypeScreen
                              sampleHandlerQueue:gCapture.videoQueue error:&err]) {printf("CAPTURE output error=%ld\n",(long)err.code);return;}
                    [stream startCaptureWithCompletionHandler:^(NSError *startErr){
                        if (startErr) {printf("CAPTURE startup error=%ld\n",(long)startErr.code);return;}
                        dispatch_async(gCapture.videoQueue,^{
                            gCapture.running=stream;
                            gCapture.currentRate=captureRate();
                            dispatch_async(dispatch_get_main_queue(),^{ measure(0); });
                        });
                    }];
                    return;
                }
                puts("CAPTURE own window unpublished");
            }];
        } else {
            puts("SKIP requires macOS 14.4 to restrict enumeration to this process");
            finish(NO);
        }
        });
        [NSApp run];
    }
    return 0;
}
