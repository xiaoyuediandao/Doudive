// Native Camera Homework & Tutoring Stage (`doudive_camera_stage.m`).
// Surpasses Skydive by providing a built-in low-latency AVCaptureSession stage:
// - Auto-discovers Mac built-in camera, external USB document cameras, and iPhone Continuity Camera / Desk View
// - One-click Freeze & Enhance (Vision VNDetectDocumentSegmentationRequest + CoreImage deskew/denoise/paper balance)
// - Embedded 1:1 pixel-locked DDInkView (canvas_id = "camera_stage") for bidirectional AI + student ink
// - 4-button minimal Liquid Glass toolbar: Switch Camera / Freeze-Retake / Circle Question / Export Annotated PNG

#import "doudive_bridge.h"
#import "doudive_glass.h"
#import "doudive_ink.h"
#import "doudive_theme.h"
#import <AVFoundation/AVFoundation.h>
#import <AppKit/AppKit.h>
#import <CoreImage/CoreImage.h>
#import <CoreVideo/CoreVideo.h>
#import <QuartzCore/QuartzCore.h>
#import <Vision/Vision.h>

@interface DDCameraStagePanel : NSPanel
@property (nonatomic, copy) void (^onSpaceKey)(void);
@end

@implementation DDCameraStagePanel
- (void)keyDown:(NSEvent *)event {
    if (event.keyCode == 49 && (event.modifierFlags & (NSEventModifierFlagCommand | NSEventModifierFlagControl | NSEventModifierFlagOption)) == 0) {
        if (self.onSpaceKey) {
            self.onSpaceKey();
            return;
        }
    }
    [super keyDown:event];
}
@end

@interface DDCameraStageController : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate, NSWindowDelegate>
@property (nonatomic, strong) NSPanel *panel;
@property (nonatomic, strong) NSView *stageHost;
@property (nonatomic, strong) AVCaptureSession *session;
@property (nonatomic, strong) AVCaptureVideoPreviewLayer *previewLayer;
@property (nonatomic, strong) dispatch_queue_t captureQueue;
@property (nonatomic, strong) NSArray<AVCaptureDevice *> *cameras;
@property (nonatomic, assign) NSUInteger cameraIndex;
@property (nonatomic, strong) NSImageView *frozenView;
@property (nonatomic, strong) DDInkView *inkView;
@property (nonatomic, strong) NSTextField *statusLabel;
@property (nonatomic, strong) NSButton *freezeBtn;
@property (nonatomic, strong) NSButton *drawBtn;
@property (nonatomic, assign) BOOL frozen;
@property (nonatomic, strong) CIImage *latestLiveCI;
@property (nonatomic, strong) CIContext *ciCtx;
@property (nonatomic, strong) NSImage *frozenImage;
@end

static DDCameraStageController *gCameraStage = nil;

@implementation DDCameraStageController
- (instancetype)init {
    if ((self = [super init])) {
        _captureQueue = dispatch_queue_create("com.doudive.camera.stage", DISPATCH_QUEUE_SERIAL);
        _ciCtx = [CIContext contextWithOptions:@{ kCIContextUseSoftwareRenderer: @NO }];
        [self buildWindow];
        [self refreshCameras];
    }
    return self;
}

- (void)buildWindow {
    NSScreen *scr = NSScreen.mainScreen ?: NSScreen.screens.firstObject;
    NSRect vf = scr ? scr.visibleFrame : NSMakeRect(0, 0, 1440, 900);
    CGFloat w = MIN(820.0, NSWidth(vf) - 80.0);
    CGFloat h = MIN(620.0, NSHeight(vf) - 100.0);
    NSRect frame = NSMakeRect(round(NSMidX(vf) - w * 0.5), round(NSMidY(vf) - h * 0.5), round(w), round(h));

    DDCameraStagePanel *p = [[DDCameraStagePanel alloc] initWithContentRect:frame
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable
                  | NSWindowStyleMaskFullSizeContentView | NSWindowStyleMaskNonactivatingPanel
          backing:NSBackingStoreBuffered defer:NO];
    __weak typeof(self) weakSelf = self;
    p.onSpaceKey = ^{ [weakSelf onToggleFreeze:nil]; };
    p.title = @"Doudive 拍卷辅导舞台";
    p.titleVisibility = NSWindowTitleHidden;
    p.titlebarAppearsTransparent = YES;
    p.movableByWindowBackground = YES;
    p.hidesOnDeactivate = NO;
    p.level = NSFloatingWindowLevel + 1;
    p.minSize = NSMakeSize(440, 340);
    p.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary;
    p.delegate = self;
    self.panel = p;

    NSView *root = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, w, h)];
    root.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    root.wantsLayer = YES;
    root.layer.backgroundColor = [NSColor colorWithSRGBRed:0.06 green:0.07 blue:0.09 alpha:1.0].CGColor;
    p.contentView = root;

    CGFloat barH = 44.0;
    NSView *host = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, w, h - barH)];
    host.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    host.wantsLayer = YES;
    host.layer.backgroundColor = NSColor.blackColor.CGColor;
    [root addSubview:host];
    self.stageHost = host;

    NSImageView *fv = [[NSImageView alloc] initWithFrame:host.bounds];
    fv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    fv.imageScaling = NSImageScaleProportionallyUpOrDown;
    fv.hidden = YES;
    [host addSubview:fv];
    self.frozenView = fv;

    DDInkView *ink = [[DDInkView alloc] initWithFrame:host.bounds];
    ink.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    ink.darkBackdrop = NO;
    ink.userDrawingEnabled = YES;
    ink.userTool = @"pen4";
    ink.userColorHex = @"#EF4444";
    ink.onFeedback = ^(NSString *msg) { DDInkEmitFeedback(msg); };
    [host addSubview:ink];
    self.inkView = ink;

    NSView *bar = [[NSView alloc] initWithFrame:NSMakeRect(0, h - barH, w, barH)];
    bar.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    bar.wantsLayer = YES;
    bar.layer.backgroundColor = [NSColor colorWithSRGBRed:0.09 green:0.10 blue:0.14 alpha:0.94].CGColor;
    [root addSubview:bar];

    NSTextField *lbl = [NSTextField labelWithString:@"拍卷辅导 · 实时预览（空格定格增强）"];
    lbl.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold];
    lbl.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.92];
    lbl.frame = NSMakeRect(78, 12, w - 260, 18);
    lbl.autoresizingMask = NSViewWidthSizable;
    [bar addSubview:lbl];
    self.statusLabel = lbl;

    CGFloat rx = w - 12.0;
    NSButton *expBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 28, 8, 28, 28), @"square.and.arrow.up",
        @"导出高清批改图", NSColor.whiteColor, YES, 0.16, self, @selector(onExport:));
    expBtn.autoresizingMask = NSViewMinXMargin;
    [bar addSubview:expBtn];

    NSButton *drawBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 62, 8, 28, 28), @"pencil.tip.crop.circle",
        @"自己圈画提问开关", NSColor.whiteColor, YES, 0.24, self, @selector(onToggleDraw:));
    drawBtn.autoresizingMask = NSViewMinXMargin;
    [bar addSubview:drawBtn];
    self.drawBtn = drawBtn;

    NSButton *frzBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 96, 8, 28, 28), @"camera.shutter.button",
        @"定格并拉正增强 / 重新拍摄", NSColor.whiteColor, YES, 0.28, self, @selector(onToggleFreeze:));
    frzBtn.autoresizingMask = NSViewMinXMargin;
    [bar addSubview:frzBtn];
    self.freezeBtn = frzBtn;

    NSButton *swBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 130, 8, 28, 28), @"arrow.triangle.2.circlepath.camera",
        @"切换摄像头（内置 / USB / iPhone 连续互通）", NSColor.whiteColor, YES, 0.16, self, @selector(onSwitchCamera:));
    swBtn.autoresizingMask = NSViewMinXMargin;
    [bar addSubview:swBtn];
}

- (void)refreshCameras {
    NSMutableArray<AVCaptureDeviceType> *types = [NSMutableArray arrayWithObject:AVCaptureDeviceTypeBuiltInWideAngleCamera];
    if (@available(macOS 14.0, *)) {
        [types addObject:AVCaptureDeviceTypeExternal];
        [types addObject:AVCaptureDeviceTypeContinuityCamera];
    }
    AVCaptureDeviceDiscoverySession *disc = [AVCaptureDeviceDiscoverySession
        discoverySessionWithDeviceTypes:types mediaType:AVMediaTypeVideo position:AVCaptureDevicePositionUnspecified];
    self.cameras = disc.devices ?: @[];
    if (self.cameraIndex >= self.cameras.count) self.cameraIndex = 0;
}

- (void)startCameraAtIndex:(NSUInteger)idx {
    [self refreshCameras];
    if (!self.cameras.count) {
        self.statusLabel.stringValue = @"未检测到可用摄像头（可连接 iPhone 连续互通相机）";
        return;
    }
    self.cameraIndex = idx % self.cameras.count;
    AVCaptureDevice *dev = self.cameras[self.cameraIndex];

    AVAuthorizationStatus auth = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
    if (auth == AVAuthorizationStatusNotDetermined) {
        __weak typeof(self) weakSelf = self;
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL granted) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (granted) [weakSelf startCameraAtIndex:weakSelf.cameraIndex];
                else weakSelf.statusLabel.stringValue = @"请在系统设置 → 隐私与安全性 → 相机中授权 Doudive";
            });
        }];
        return;
    }
    if (auth != AVAuthorizationStatusAuthorized) {
        self.statusLabel.stringValue = @"相机未授权 · 请在系统设置中开启 Doudive 相机权限";
        return;
    }

    if (self.session) {
        [self.session stopRunning];
    }
    AVCaptureSession *sess = [[AVCaptureSession alloc] init];
    sess.sessionPreset = AVCaptureSessionPresetHigh;
    NSError *err = nil;
    AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:dev error:&err];
    if (err || !input || ![sess canAddInput:input]) {
        self.statusLabel.stringValue = [NSString stringWithFormat:@"无法打开摄像头：%@", dev.localizedName ?: @""];
        return;
    }
    [sess addInput:input];

    AVCaptureVideoDataOutput *vout = [[AVCaptureVideoDataOutput alloc] init];
    vout.videoSettings = @{ (NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA) };
    vout.alwaysDiscardsLateVideoFrames = YES;
    [vout setSampleBufferDelegate:self queue:self.captureQueue];
    if ([sess canAddOutput:vout]) [sess addOutput:vout];

    self.session = sess;
    if (!self.previewLayer) {
        AVCaptureVideoPreviewLayer *pl = [AVCaptureVideoPreviewLayer layerWithSession:sess];
        pl.videoGravity = AVLayerVideoGravityResizeAspectFill;
        pl.frame = self.stageHost.bounds;
        pl.autoresizingMask = kCALayerWidthSizable | kCALayerHeightSizable;
        [self.stageHost.layer insertSublayer:pl atIndex:0];
        self.previewLayer = pl;
    } else {
        self.previewLayer.session = sess;
    }
    self.previewLayer.hidden = NO;
    self.frozenView.hidden = YES;
    self.frozen = NO;
    self.statusLabel.stringValue = [NSString stringWithFormat:@"拍卷预览 · %@（点击定格增强）", dev.localizedName ?: @"摄像头"];
    dispatch_async(self.captureQueue, ^{ [sess startRunning]; });
}

- (void)captureOutput:(AVCaptureOutput *)output didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer fromConnection:(AVCaptureConnection *)connection {
    (void)output; (void)connection;
    if (self.frozen) return;
    CVPixelBufferRef pb = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!pb) return;
    CIImage *ci = [CIImage imageWithCVPixelBuffer:pb];
    @synchronized(self) {
        self.latestLiveCI = ci;
    }
}

// Vision VNDetectDocumentSegmentationRequest + CoreImage perspective deskew, shadow lift & paper clarity.
- (NSImage *)enhancePaperFromCI:(CIImage *)src {
    if (!src) return nil;
    CIImage *img = src;
    CGRect extent = img.extent;

    // 1. Perspective deskew via Apple Vision document segmentation.
    VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCIImage:img options:@{}];
    VNDetectDocumentSegmentationRequest *docReq = [[VNDetectDocumentSegmentationRequest alloc] init];
    if ([handler performRequests:@[docReq] error:nil] && docReq.results.firstObject) {
        VNRectangleObservation *obs = docReq.results.firstObject;
        CGFloat w = extent.size.width, h = extent.size.height;
        CGPoint tl = CGPointMake(extent.origin.x + obs.topLeft.x * w, extent.origin.y + obs.topLeft.y * h);
        CGPoint tr = CGPointMake(extent.origin.x + obs.topRight.x * w, extent.origin.y + obs.topRight.y * h);
        CGPoint bl = CGPointMake(extent.origin.x + obs.bottomLeft.x * w, extent.origin.y + obs.bottomLeft.y * h);
        CGPoint br = CGPointMake(extent.origin.x + obs.bottomRight.x * w, extent.origin.y + obs.bottomRight.y * h);
        CIFilter *persp = [CIFilter filterWithName:@"CIPerspectiveCorrection"];
        [persp setValue:img forKey:kCIInputImageKey];
        [persp setValue:[CIVector vectorWithCGPoint:tl] forKey:@"inputTopLeft"];
        [persp setValue:[CIVector vectorWithCGPoint:tr] forKey:@"inputTopRight"];
        [persp setValue:[CIVector vectorWithCGPoint:bl] forKey:@"inputBottomLeft"];
        [persp setValue:[CIVector vectorWithCGPoint:br] forKey:@"inputBottomRight"];
        if (persp.outputImage) img = persp.outputImage;
    }

    // 2. Lift hand/desk shadows, clean white paper balance & crisp handwriting sharpen.
    CIFilter *hs = [CIFilter filterWithName:@"CIHighlightShadowAdjust"];
    [hs setValue:img forKey:kCIInputImageKey];
    [hs setValue:@(0.45) forKey:@"inputShadowAmount"];
    [hs setValue:@(1.0) forKey:@"inputHighlightAmount"];
    if (hs.outputImage) img = hs.outputImage;

    CIFilter *cc = [CIFilter filterWithName:@"CIColorControls"];
    [cc setValue:img forKey:kCIInputImageKey];
    [cc setValue:@(1.16) forKey:kCIInputContrastKey];
    [cc setValue:@(0.04) forKey:kCIInputBrightnessKey];
    [cc setValue:@(0.88) forKey:kCIInputSaturationKey];
    if (cc.outputImage) img = cc.outputImage;

    CIFilter *sh = [CIFilter filterWithName:@"CISharpenLuminance"];
    [sh setValue:img forKey:kCIInputImageKey];
    [sh setValue:@(0.55) forKey:kCIInputSharpnessKey];
    if (sh.outputImage) img = sh.outputImage;

    CGImageRef cg = [self.ciCtx createCGImage:img fromRect:img.extent];
    if (!cg) return nil;
    NSImage *out = [[NSImage alloc] initWithCGImage:cg size:NSMakeSize(CGImageGetWidth(cg), CGImageGetHeight(cg))];
    CGImageRelease(cg);
    return out;
}

- (void)layoutStageFrames {
    NSRect b = self.stageHost.bounds;
    if (self.frozen && self.frozenImage && self.frozenImage.size.width > 1 && self.frozenImage.size.height > 1) {
        CGRect fitted = AVMakeRectWithAspectRatioInsideRect(self.frozenImage.size, b);
        self.frozenView.frame = fitted;
        self.inkView.frame = fitted;
    } else {
        self.frozenView.frame = b;
        self.inkView.frame = b;
    }
    if (self.previewLayer) {
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        self.previewLayer.frame = b;
        [CATransaction commit];
    }
}

- (void)windowDidResize:(NSNotification *)notification {
    (void)notification;
    [self layoutStageFrames];
}

- (void)freezeAndEnhance {
    CIImage *snap = nil;
    @synchronized(self) {
        snap = self.latestLiveCI;
        self.latestLiveCI = nil; // Release CVPixelBuffer back to AVFoundation pool immediately
    }
    if (!snap) {
        self.statusLabel.stringValue = @"等待摄像头画面就绪…";
        return;
    }
    self.frozen = YES;
    self.statusLabel.stringValue = @"正在智能拉正、去阴影并增强卷面…";
    __weak typeof(self) weakSelf = self;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSImage *enhanced = [weakSelf enhancePaperFromCI:snap];
        dispatch_async(dispatch_get_main_queue(), ^{
            __strong typeof(self) s = weakSelf;
            if (!s) return;
            if (enhanced) {
                s.frozenImage = enhanced;
                s.frozenView.image = enhanced;
                [s layoutStageFrames];
                s.frozenView.hidden = NO;
                s.previewLayer.hidden = YES;
                s.statusLabel.stringValue = @"卷面已定格增强（1:1 锁定墨水层 · 可直接圈画提问或语音辅导）";
                DDInkEmitFeedback(@"Camera homework stage frozen and enhanced (canvas_id=camera_stage).");
            } else {
                s.frozen = NO;
                s.statusLabel.stringValue = @"定格失败，已保持实时预览";
            }
        });
    });
}

- (void)retakeLive {
    self.frozen = NO;
    self.frozenView.hidden = YES;
    self.frozenImage = nil;
    self.previewLayer.hidden = NO;
    [self layoutStageFrames];
    [self.inkView clearAllInk:NO];
    self.statusLabel.stringValue = @"拍卷预览 · 对准卷子后点击定格增强";
    if (self.session && !self.session.isRunning) {
        AVCaptureSession *sess = self.session;
        dispatch_async(self.captureQueue, ^{ [sess startRunning]; });
    }
}

- (void)onToggleFreeze:(id)sender {
    (void)sender;
    if (self.frozen) [self retakeLive];
    else [self freezeAndEnhance];
}

- (void)onSwitchCamera:(id)sender {
    (void)sender;
    [self startCameraAtIndex:self.cameraIndex + 1];
}

- (void)onToggleDraw:(id)sender {
    (void)sender;
    self.inkView.userDrawingEnabled = !self.inkView.userDrawingEnabled;
    self.drawBtn.alphaValue = self.inkView.userDrawingEnabled ? 1.0 : 0.45;
}

- (NSString *)exportAnnotatedPNG {
    NSImage *comp = [self.inkView renderCompositeImageWithBackdrop:self.frozenImage];
    if (!comp) return nil;
    NSData *tiff = [comp TIFFRepresentation];
    NSBitmapImageRep *rep = tiff ? [NSBitmapImageRep imageRepWithData:tiff] : nil;
    NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    if (!png.length) return nil;
    NSURL *desk = [NSFileManager.defaultManager URLsForDirectory:NSDesktopDirectory inDomains:NSUserDomainMask].firstObject;
    NSString *name = [NSString stringWithFormat:@"Doudive-拍卷批改-%lld.png", (long long)NSDate.date.timeIntervalSince1970];
    NSURL *out = [desk URLByAppendingPathComponent:name];
    return [png writeToURL:out atomically:YES] ? out.path : nil;
}

- (void)onExport:(id)sender {
    (void)sender;
    NSString *p = [self exportAnnotatedPNG];
    if (p.length) {
        doudive_overlay_tip([NSString stringWithFormat:@"批改卷面已保存至桌面：%@", p.lastPathComponent].UTF8String);
    }
}

- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    if (self.panel.windowNumber > 0) {
        doudive_capture_exclude_window((uint32_t)self.panel.windowNumber);
    }
    @synchronized(self) { self.latestLiveCI = nil; }
    [self.inkView clearAllInk:NO];
    AVCaptureSession *sess = self.session;
    self.session = nil;
    if (sess) dispatch_async(self.captureQueue, ^{ [sess stopRunning]; });
    if (gCameraStage == self) gCameraStage = nil;
}
@end

DDInkView *DDCameraStageFindInkView(NSString *canvasId) {
    if (!gCameraStage || !canvasId.length) return nil;
    NSString *low = canvasId.lowercaseString;
    if ([low isEqualToString:@"camera_stage"] || [low isEqualToString:@"camera"] || [low isEqualToString:@"homework"]) {
        return gCameraStage.inkView;
    }
    return nil;
}

bool doudive_camera_stage_apply_json(const char *json_utf8, char *out_buf, size_t out_len) {
    if (!json_utf8) return false;
    NSData *data = [NSData dataWithBytes:json_utf8 length:strlen(json_utf8)];
    NSDictionary *req = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![req isKindOfClass:NSDictionary.class]) return false;

    __block NSString *reply = @"ok";
    __block BOOL ok = YES;
    void (^work)(void) = ^{
        NSString *action = [req[@"action"] isKindOfClass:NSString.class] ? [req[@"action"] lowercaseString] : @"open";
        if ([action isEqualToString:@"close"]) {
            if (gCameraStage) {
                [gCameraStage.panel close];
                gCameraStage = nil;
            }
            reply = @"Closed camera tutoring stage";
            return;
        }
        if (!gCameraStage) {
            gCameraStage = [[DDCameraStageController alloc] init];
        }
        if ([action isEqualToString:@"open"] || [action isEqualToString:@"focus"]) {
            [gCameraStage.panel orderFrontRegardless];
            if (gCameraStage.panel.windowNumber > 0) {
                doudive_capture_include_window((uint32_t)gCameraStage.panel.windowNumber);
            }
            if (!gCameraStage.session || !gCameraStage.session.isRunning) {
                [gCameraStage startCameraAtIndex:gCameraStage.cameraIndex];
            }
            reply = @"Opened camera tutoring stage (canvas_id=camera_stage)";
        } else if ([action isEqualToString:@"freeze"]) {
            [gCameraStage.panel orderFrontRegardless];
            if (gCameraStage.panel.windowNumber > 0) {
                doudive_capture_include_window((uint32_t)gCameraStage.panel.windowNumber);
            }
            [gCameraStage freezeAndEnhance];
            reply = @"Freezing and enhancing camera paper (canvas_id=camera_stage)";
        } else if ([action isEqualToString:@"retake"]) {
            [gCameraStage retakeLive];
            reply = @"Returned camera stage to live preview";
        } else if ([action isEqualToString:@"switch_camera"]) {
            [gCameraStage onSwitchCamera:nil];
            reply = @"Switched camera source";
        } else if ([action isEqualToString:@"clear"]) {
            [gCameraStage.inkView clearAllInk:NO];
            reply = @"Cleared camera stage ink";
        } else if ([action isEqualToString:@"export"]) {
            NSString *p = [gCameraStage exportAnnotatedPNG];
            if (p.length) reply = [NSString stringWithFormat:@"Exported annotated exam to %@", p];
            else { ok = NO; reply = @"Export failed (freeze a frame first)"; }
        }
    };

    if (NSThread.isMainThread) work();
    else dispatch_sync(dispatch_get_main_queue(), work);

    if (out_buf && out_len > 0) {
        strlcpy(out_buf, reply.UTF8String ?: "", out_len);
    }
    return ok;
}
