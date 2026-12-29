#import "doudive_bridge.h"
#import <Accelerate/Accelerate.h>
#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#import <stdatomic.h>

// This is only demand, never permission to start or extend a stream.
static _Atomic(unsigned) gInteractions = 0;
// Atomic frame delivery gate: prevents ~6MB BGRA copies during stopped/idle teardown.
static _Atomic(bool) gCapturing = false;
static int captureRate(void) { return atomic_load_explicit(&gInteractions, memory_order_acquire) ? 15 : 5; }

static SCStreamConfiguration *displayConfiguration(size_t width, size_t height, int rate) {
    SCStreamConfiguration *cfg = [SCStreamConfiguration new];
    cfg.width = width;
    cfg.height = height;
    cfg.pixelFormat = kCVPixelFormatType_32BGRA;
    cfg.minimumFrameInterval = CMTimeMake(1, rate);
    cfg.queueDepth = 3;
    // Exclude OS cursor so stale/moving pointers never pollute AI visual grounding.
    cfg.showsCursor = NO;
    return cfg;
}

@interface DoudiveCaptureManager : NSObject <SCStreamOutput, SCStreamDelegate> {
    SCStream *_stream;
}
@property (atomic, strong) SCStream *stream;
// Only videoQueue reads or writes the rate/config state below.
@property (nonatomic, weak) SCStream *running;
@property (nonatomic, assign) int currentRate;
@property (nonatomic, assign) BOOL currentShowsCursor;
@property (nonatomic, assign) size_t currentWidth;
@property (nonatomic, assign) size_t currentHeight;
@property (nonatomic, assign) BOOL changingRate;
@property (nonatomic, assign) BOOL hasDeliveredFrame;
@property (nonatomic, assign) uint32_t lastFrameW;
@property (nonatomic, assign) uint32_t lastFrameH;
- (void)applyDesiredRate;
@property (atomic, assign) uint64_t captureID;
@property (nonatomic, strong) dispatch_queue_t videoQueue;
@property (nonatomic, strong) dispatch_queue_t writerQueue;
@property (nonatomic, assign) uint32_t displayId;
@property (nonatomic, assign) double originX;
@property (nonatomic, assign) double originY;
@property (nonatomic, assign) double logicalW;
@property (nonatomic, assign) double logicalH;
@property (nonatomic, assign) double scaleFactor;
// Doudive content windows (camera_stage / screen_canvas) explicitly excepted from self-exclusion
// so AI vision sees frozen exam papers and human-drawn whiteboard strokes in real time.
@property (nonatomic, strong) NSMutableSet<NSNumber *> *includedContentWindowIDs;

// VideoToolbox H.264 + AAC micro-clip writer
@property (nonatomic, strong) AVAssetWriter *writer;
@property (nonatomic, strong) AVAssetWriterInput *videoInput;
@property (nonatomic, strong) AVAssetWriterInputPixelBufferAdaptor *pixelAdaptor;
@property (nonatomic, strong) AVAssetWriterInput *audioInput;
@property (nonatomic, strong) NSURL *clipURL;
@property (nonatomic, assign) BOOL recordingClip;
@property (nonatomic, assign) BOOL sessionStarted;
@property (nonatomic, assign) CMTime clipStartTime;
@property (nonatomic, assign) int64_t audioSampleOffset;
@property (nonatomic, assign) int32_t clipVideoW;
@property (nonatomic, assign) int32_t clipVideoH;
@end

static DoudiveCaptureManager *gCapture = nil;

@implementation DoudiveCaptureManager

- (SCStream *)stream {
    @synchronized(self) { return _stream; }
}

- (void)setStream:(SCStream *)stream {
    @synchronized(self) {
        _stream = stream;
        atomic_store_explicit(&gCapturing, stream != nil, memory_order_release);
    }
}

- (instancetype)init {
    if ((self = [super init])) {
        _videoQueue = dispatch_queue_create("com.doudive.capture.video", DISPATCH_QUEUE_SERIAL);
        _writerQueue = dispatch_queue_create("com.doudive.capture.writer", DISPATCH_QUEUE_SERIAL);
        _includedContentWindowIDs = [NSMutableSet set];
        _currentShowsCursor = NO;
    }
    return self;
}

- (SCContentFilter *)buildFilterForDisplay:(SCDisplay *)target content:(SCShareableContent *)content {
    pid_t selfPid = [[NSProcessInfo processInfo] processIdentifier];
    NSMutableArray<SCRunningApplication *> *excludedApps = [NSMutableArray array];
    for (SCRunningApplication *app in content.applications) {
        if (app.processID == selfPid) {
            [excludedApps addObject:app];
        }
    }
    NSSet<NSNumber *> *wantedIds = nil;
    @synchronized(self) {
        wantedIds = [self.includedContentWindowIDs copy];
    }
    NSMutableArray<SCWindow *> *exceptedWindows = [NSMutableArray array];
    if (wantedIds.count > 0) {
        for (SCWindow *w in content.windows) {
            if ([wantedIds containsObject:@(w.windowID)]) {
                [exceptedWindows addObject:w];
            }
        }
    }
    return [[SCContentFilter alloc] initWithDisplay:target
                              excludingApplications:excludedApps
                                   exceptingWindows:exceptedWindows];
}

- (void)refreshContentFilter {
    SCStream *activeStream = self.stream;
    uint32_t activeDisplayId = self.displayId;
    if (!activeStream) return;
    __weak typeof(self) weakSelf = self;
    [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *err) {
        __strong typeof(self) strong = weakSelf;
        if (!strong || err || !content || content.displays.count == 0) return;
        SCStream *cur = strong.stream;
        if (!cur || cur != activeStream) return;
        SCDisplay *target = content.displays.firstObject;
        for (SCDisplay *d in content.displays) {
            if (d.displayID == activeDisplayId) { target = d; break; }
        }
        SCContentFilter *filter = [strong buildFilterForDisplay:target content:content];
        [cur updateContentFilter:filter completionHandler:^(NSError *uerr) {
            (void)uerr;
        }];
    }];
}

- (void)captureFailed:(uint64_t)captureID {
    atomic_store_explicit(&gCapturing, false, memory_order_release);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (captureID != self.captureID) return;
        DoudiveCallbacks cbs=doudive_get_callbacks();
        if (cbs.on_capture_stopped) cbs.on_capture_stopped();
    });
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)error;
    @synchronized(self) {
        if (self.stream==stream && atomic_load_explicit(&gCapturing, memory_order_acquire)) {
            [self captureFailed:self.captureID];
        }
    }
}

// Serialize configuration changes. Skip redundant updateConfiguration: calls
// when rate, cursor visibility, and dimensions are unchanged.
- (void)applyDesiredRate {
    if (!atomic_load_explicit(&gCapturing, memory_order_acquire)) return;
    SCStream *stream=self.running;
    int desired=captureRate();
    BOOL desiredCursor=NO;
    size_t desiredW=self.clipVideoW > 0 ? (size_t)self.clipVideoW : 1280;
    size_t desiredH=self.clipVideoH > 0 ? (size_t)self.clipVideoH : 800;
    if (!stream || self.stream!=stream || self.changingRate) return;
    BOOL sizeMatches = (self.currentWidth == 0 || self.currentWidth == desiredW)
                    && (self.currentHeight == 0 || self.currentHeight == desiredH);
    if (desired==self.currentRate && desiredCursor==self.currentShowsCursor && sizeMatches) return;
    self.changingRate=YES;
    SCStreamConfiguration *cfg=displayConfiguration(desiredW,desiredH,desired);
    __weak typeof(self) weakSelf=self;
    [stream updateConfiguration:cfg completionHandler:^(NSError *error) {
        DoudiveCaptureManager *owner=weakSelf;
        if (!owner) return;
        dispatch_async(owner.videoQueue, ^{
            if (owner.running!=stream || owner.stream!=stream) return;
            owner.changingRate=NO;
            if (!error) {
                owner.currentRate=desired;
                owner.currentShowsCursor=desiredCursor;
                owner.currentWidth=desiredW;
                owner.currentHeight=desiredH;
            }
            // Do not spin on an unavailable rate. Keep the existing stream.
            if (atomic_load_explicit(&gCapturing, memory_order_acquire) && desired!=captureRate()) {
                [owner applyDesiredRate];
            }
        });
    }];
}

- (void)startWithDisplayId:(uint32_t)requestedDisplayId {
    __block uint64_t captureID;
    @synchronized(self) {captureID=++self.captureID;}
    __weak typeof(self) weakSelf = self;
    @try {
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                   onScreenWindowsOnly:NO
                                                     completionHandler:^(SCShareableContent *content, NSError *error) {
            if (error || !content || content.displays.count == 0) {
                [weakSelf captureFailed:captureID];
                return;
            }
            @try {
                DoudiveCaptureManager *strong = weakSelf;
                if (!strong || strong.captureID!=captureID) return;

                SCDisplay *target = content.displays.firstObject;
                uint32_t preferredDisplay = requestedDisplayId ?: CGMainDisplayID();
                if (preferredDisplay != 0) {
                    for (SCDisplay *d in content.displays) {
                        if (d.displayID == preferredDisplay) {
                            target = d;
                            break;
                        }
                    }
                }

                CGDirectDisplayID did = target.displayID;
                CGRect bounds = CGDisplayBounds(did);
                // Use CGDisplayModeGetPixelWidth (matches input.rs::display_geometry) so Retina
                // displays report the real backing scaleFactor instead of 1.0 from CGDisplayPixelsWide.
                CGDisplayModeRef mode = CGDisplayCopyDisplayMode(did);
                size_t pixW = 0;
                if (mode) {
                    pixW = CGDisplayModeGetPixelWidth(mode);
                    CGDisplayModeRelease(mode);
                } else {
                    pixW = CGDisplayPixelsWide(did);
                }
                double scale = (bounds.size.width > 0 && pixW > 0)
                    ? fmin(4.0, fmax(1.0, (double)pixW / bounds.size.width))
                    : 2.0;

                strong.displayId = did;
                strong.originX = bounds.origin.x;
                strong.originY = bounds.origin.y;
                strong.logicalW = bounds.size.width;
                strong.logicalH = bounds.size.height;
                strong.scaleFactor = scale;

                SCContentFilter *filter = [strong buildFilterForDisplay:target content:content];

                // Capture up to 2560px wide directly on GPU: preserves Retina CJK & tiny UI
                // icons while matching Ark Seed 2.2 high-detail budget with 0ms CPU downscale.
                double capScale = (bounds.size.width > 0) ? MIN(scale, 2560.0 / bounds.size.width) : 1.0;

                size_t outW = ((size_t)(bounds.size.width * capScale)) & ~1;
                size_t outH = ((size_t)(bounds.size.height * capScale)) & ~1;
                int initialRate=captureRate();
                SCStreamConfiguration *cfg=displayConfiguration(outW ?: 1280,outH ?: 800,initialRate);

                strong.clipVideoW = (int32_t)cfg.width;
                strong.clipVideoH = (int32_t)cfg.height;

                SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:strong];
                NSError *addErr = nil;
                [stream addStreamOutput:strong type:SCStreamOutputTypeScreen sampleHandlerQueue:strong.videoQueue error:&addErr];
                if (addErr) { [strong captureFailed:captureID];return; }
                @synchronized(strong) {
                    if (strong.captureID!=captureID) return;
                    strong.stream = stream;
                    [stream startCaptureWithCompletionHandler:^(NSError *startErr) {
                        if (startErr) { [weakSelf captureFailed:captureID]; return; }
                        dispatch_async(strong.videoQueue, ^{
                            if (strong.stream!=stream || strong.captureID!=captureID) return;
                            strong.running=stream;
                            strong.currentRate=initialRate;
                            strong.currentShowsCursor=cfg.showsCursor;
                            strong.currentWidth=cfg.width;
                            strong.currentHeight=cfg.height;
                            strong.changingRate=NO;
                            strong.hasDeliveredFrame=NO;
                            strong.lastFrameW=0;
                            strong.lastFrameH=0;
                            [strong applyDesiredRate];
                        });
                    }];
                }
            } @catch (NSException *ex) {
                (void)ex;
                [weakSelf captureFailed:captureID];
            }
        }];
    } @catch (NSException *ex) {
        (void)ex;
        [self captureFailed:captureID];
    }
}

- (void)stopCapture {
    SCStream *current;
    atomic_store_explicit(&gCapturing, false, memory_order_release);
    @synchronized(self) {
        ++self.captureID;
        current=self.stream;
        self.stream=nil;
    }
    if (current) [current stopCaptureWithCompletionHandler:^(NSError *err) { (void)err; }];
    dispatch_async(self.videoQueue, ^{
        self.hasDeliveredFrame = NO;
        self.lastFrameW = 0;
        self.lastFrameH = 0;
    });
}

- (BOOL)startClipRecording {
    __block BOOL ok = NO;
    dispatch_sync(self.writerQueue, ^{
        if (self.recordingClip) {
            ok = YES;
            return;
        }
        int32_t vw = self.clipVideoW > 0 ? self.clipVideoW : 1280;
        int32_t vh = self.clipVideoH > 0 ? self.clipVideoH : 800;
        // Scale down clip video slightly to <= 1280px wide for tiny 30-150KB MP4 uploads
        if (vw > 1280) {
            double ratio = 1280.0 / (double)vw;
            vw = 1280;
            vh = ((int32_t)((double)vh * ratio)) & ~1;
        }

        NSString *tmpPath = [NSTemporaryDirectory() stringByAppendingPathComponent:
            [NSString stringWithFormat:@"doudive_clip_%@.mp4", [[NSUUID UUID] UUIDString]]];
        NSURL *url = [NSURL fileURLWithPath:tmpPath];
        [[NSFileManager defaultManager] removeItemAtURL:url error:nil];

        NSError *err = nil;
        AVAssetWriter *writer = [[AVAssetWriter alloc] initWithURL:url fileType:AVFileTypeMPEG4 error:&err];
        if (err || !writer) {
            ok = NO;
            return;
        }

        // Hardware VideoToolbox H.264 with frame reordering disabled (zero B-frame delay, like Skydive!)
        NSDictionary *videoSettings = @{
            AVVideoCodecKey: AVVideoCodecTypeH264,
            AVVideoWidthKey: @(vw),
            AVVideoHeightKey: @(vh),
            AVVideoCompressionPropertiesKey: @{
                AVVideoAverageBitRateKey: @(900000),
                AVVideoAllowFrameReorderingKey: @NO,
                AVVideoMaxKeyFrameIntervalKey: @(16),
                AVVideoProfileLevelKey: AVVideoProfileLevelH264BaselineAutoLevel,
            }
        };
        AVAssetWriterInput *vInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
                                                                        outputSettings:videoSettings];
        vInput.expectsMediaDataInRealTime = YES;

        NSDictionary *pixAttrs = @{
            (NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA),
            (NSString *)kCVPixelBufferWidthKey: @(vw),
            (NSString *)kCVPixelBufferHeightKey: @(vh),
        };
        AVAssetWriterInputPixelBufferAdaptor *adaptor =
            [AVAssetWriterInputPixelBufferAdaptor assetWriterInputPixelBufferAdaptorWithAssetWriterInput:vInput
                                                                             sourcePixelBufferAttributes:pixAttrs];

        NSDictionary *audioSettings = @{
            AVFormatIDKey: @(kAudioFormatMPEG4AAC),
            AVSampleRateKey: @(16000),
            AVNumberOfChannelsKey: @(1),
            AVEncoderBitRateKey: @(48000),
        };
        AVAssetWriterInput *aInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                                        outputSettings:audioSettings];
        aInput.expectsMediaDataInRealTime = YES;

        if ([writer canAddInput:vInput]) [writer addInput:vInput];
        if ([writer canAddInput:aInput]) [writer addInput:aInput];

        if ([writer startWriting]) {
            self.writer = writer;
            self.videoInput = vInput;
            self.pixelAdaptor = adaptor;
            self.audioInput = aInput;
            self.clipURL = url;
            self.sessionStarted = NO;
            self.audioSampleOffset = 0;
            self.recordingClip = YES;
            ok = YES;
        }
    });
    return ok;
}

- (void)stopClipRecording {
    dispatch_async(self.writerQueue, ^{
        if (!self.recordingClip || !self.writer) return;
        self.recordingClip = NO;

        AVAssetWriter *writer = self.writer;
        NSURL *url = self.clipURL;
        BOOL hadSession = self.sessionStarted;

        [self.videoInput markAsFinished];
        [self.audioInput markAsFinished];

        self.writer = nil;
        self.videoInput = nil;
        self.pixelAdaptor = nil;
        self.audioInput = nil;
        self.clipURL = nil;
        self.sessionStarted = NO;

        if (!hadSession) {
            [writer cancelWriting];
            [[NSFileManager defaultManager] removeItemAtURL:url error:nil];
            DoudiveCallbacks cbs = doudive_get_callbacks();
            if (cbs.on_clip_ready) cbs.on_clip_ready(NULL, 0);
            return;
        }

        [writer finishWritingWithCompletionHandler:^{
            NSData *data = [NSData dataWithContentsOfURL:url];
            [[NSFileManager defaultManager] removeItemAtURL:url error:nil];
            DoudiveCallbacks cbs = doudive_get_callbacks();
            if (cbs.on_clip_ready) {
                if (data && data.length > 0) {
                    cbs.on_clip_ready((const uint8_t *)data.bytes, (uint32_t)data.length);
                } else {
                    cbs.on_clip_ready(NULL, 0);
                }
            }
        }];
    });
}

- (void)appendAudioPCM16:(const int16_t *)samples count:(uint32_t)count {
    if (!samples || count == 0) return;
    NSData *pcmCopy = [NSData dataWithBytes:samples length:count * sizeof(int16_t)];
    dispatch_async(self.writerQueue, ^{
        if (!self.recordingClip || !self.sessionStarted || !self.audioInput.isReadyForMoreMediaData) {
            return;
        }
        AudioStreamBasicDescription asbd = {0};
        asbd.mSampleRate = 16000.0;
        asbd.mFormatID = kAudioFormatLinearPCM;
        asbd.mFormatFlags = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked;
        asbd.mBytesPerPacket = 2;
        asbd.mFramesPerPacket = 1;
        asbd.mBytesPerFrame = 2;
        asbd.mChannelsPerFrame = 1;
        asbd.mBitsPerChannel = 16;

        CMAudioFormatDescriptionRef fmt = NULL;
        if (CMAudioFormatDescriptionCreate(kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &fmt) != noErr) {
            return;
        }

        CMBlockBufferRef blockBuf = NULL;
        size_t byteLen = pcmCopy.length;
        if (CMBlockBufferCreateWithMemoryBlock(kCFAllocatorDefault, NULL, byteLen, kCFAllocatorDefault, NULL, 0, byteLen, 0, &blockBuf) != noErr) {
            CFRelease(fmt);
            return;
        }
        CMBlockBufferReplaceDataBytes(pcmCopy.bytes, blockBuf, 0, byteLen);

        CMTime pts = CMTimeAdd(self.clipStartTime, CMTimeMake(self.audioSampleOffset, 16000));
        self.audioSampleOffset += count;

        CMSampleTimingInfo timing = {
            .duration = CMTimeMake(1, 16000),
            .presentationTimeStamp = pts,
            .decodeTimeStamp = kCMTimeInvalid,
        };
        CMSampleBufferRef sb = NULL;
        if (CMSampleBufferCreate(kCFAllocatorDefault, blockBuf, true, NULL, NULL, fmt, count, 1, &timing, 0, NULL, &sb) == noErr && sb) {
            [self.audioInput appendSampleBuffer:sb];
            CFRelease(sb);
        }
        CFRelease(blockBuf);
        CFRelease(fmt);
    });
}

- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer ofType:(SCStreamOutputType)type {
    // Fast lock-free gate: skip pixel lock & ~6MB Rust copy when capture is stopped/paused.
    if (!atomic_load_explicit(&gCapturing, memory_order_acquire)) return;
    if (type != SCStreamOutputTypeScreen || stream != self.stream || !CMSampleBufferIsValid(sampleBuffer)) return;
    NSArray *dirtyRects = nil;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (attachments && CFArrayGetCount(attachments)) {
        NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(attachments, 0);
        NSNumber *status = info[SCStreamFrameInfoStatus];
        if (status) {
            SCFrameStatus st = (SCFrameStatus)[status integerValue];
            // Idle frame: refresh FrameHub timestamp with zero pixel lock & zero BGRA copy.
            if (st == SCFrameStatusIdle) {
                DoudiveCallbacks cbs = doudive_get_callbacks();
                if (self.hasDeliveredFrame && cbs.on_frame_unchanged) {
                    cbs.on_frame_unchanged();
                }
                return;
            }
            if (st != SCFrameStatusComplete) return;
        }
        id rectsObj = info[SCStreamFrameInfoDirtyRects];
        if ([rectsObj isKindOfClass:[NSArray class]]) {
            dirtyRects = (NSArray *)rectsObj;
        }
    }
    CVPixelBufferRef pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!pixelBuffer) return;

    uint32_t w = (uint32_t)CVPixelBufferGetWidth(pixelBuffer);
    uint32_t h = (uint32_t)CVPixelBufferGetHeight(pixelBuffer);
    // Zero-copy unchanged-frame fast path when ScreenCaptureKit explicitly reports 0 dirty rects.
    if (dirtyRects && dirtyRects.count == 0 && !self.recordingClip
        && self.hasDeliveredFrame && w == self.lastFrameW && h == self.lastFrameH) {
        DoudiveCallbacks cbs = doudive_get_callbacks();
        if (cbs.on_frame_unchanged) {
            cbs.on_frame_unchanged();
            return;
        }
    }

    // Pass the BGRA frame to Rust. The bridge copies it before unlocking.
    CVPixelBufferLockBaseAddress(pixelBuffer, kCVPixelBufferLock_ReadOnly);
    const uint8_t *base = (const uint8_t *)CVPixelBufferGetBaseAddress(pixelBuffer);
    uint32_t bpr = (uint32_t)CVPixelBufferGetBytesPerRow(pixelBuffer);

    DoudiveCallbacks cbs = doudive_get_callbacks();
    if (base && w > 0 && h > 0 && cbs.on_frame_bgra) {
        cbs.on_frame_bgra(
            base, w, h, bpr,
            self.displayId, self.originX, self.originY,
            self.logicalW, self.logicalH, self.scaleFactor
        );
        self.hasDeliveredFrame = YES;
        self.lastFrameW = w;
        self.lastFrameH = h;
    }
    CVPixelBufferUnlockBaseAddress(pixelBuffer, kCVPixelBufferLock_ReadOnly);

    // 2. If micro-clip recording is active, feed pixel buffer into VideoToolbox H.264 writer
    if (self.recordingClip) {
        CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
        CVPixelBufferRetain(pixelBuffer);
        dispatch_async(self.writerQueue, ^{
            if (self.recordingClip && self.writer && self.videoInput.isReadyForMoreMediaData) {
                if (!self.sessionStarted) {
                    [self.writer startSessionAtSourceTime:pts];
                    self.clipStartTime = pts;
                    self.sessionStarted = YES;
                }
                [self.pixelAdaptor appendPixelBuffer:pixelBuffer withPresentationTime:pts];
            }
            CVPixelBufferRelease(pixelBuffer);
        });
    }
}

@end

bool doudive_capture_start(uint32_t display_id) {
    @synchronized([DoudiveCaptureManager class]) {
        if (!gCapture) gCapture = [[DoudiveCaptureManager alloc] init];
    }
    [gCapture startWithDisplayId:display_id];
    return true;
}

void doudive_capture_interaction(bool entering) {
    // Only first and last holders need to notify the capture queue.
    if (entering ? atomic_fetch_add(&gInteractions,1)!=0 : atomic_fetch_sub(&gInteractions,1)!=1) return;
    if (!atomic_load_explicit(&gCapturing, memory_order_acquire)) return;
    // gCapture is constructed under the runtime capture lock. Serialize
    // reads with its publication on first startup.
    DoudiveCaptureManager *owner;
    @synchronized([DoudiveCaptureManager class]) { owner=gCapture; }
    if (owner) dispatch_async(owner.videoQueue, ^{ [owner applyDesiredRate]; });
}

void doudive_capture_stop(void) {
    [gCapture stopCapture];
}

bool doudive_clip_start(void) {
    if (!gCapture) return false;
    return [gCapture startClipRecording];
}

void doudive_clip_stop(void) {
    [gCapture stopClipRecording];
}

void doudive_capture_append_audio_pcm16(const int16_t *samples, uint32_t count) {
    if (gCapture && gCapture.recordingClip) {
        [gCapture appendAudioPCM16:samples count:count];
    }
}

typedef struct {
    VTCompressionSessionRef session;
    uint32_t width;
    uint32_t height;
    int64_t frameIndex;
} DDH264Encoder;

void *doudive_h264_enc_create(uint32_t width, uint32_t height, uint32_t bitrate_bps) {
    uint32_t w = (width < 64 ? 64 : (width > 1920 ? 1920 : width)) & ~1u;
    uint32_t h = (height < 64 ? 64 : (height > 1200 ? 1200 : height)) & ~1u;
    uint32_t bps = bitrate_bps < 120000 ? 120000 : (bitrate_bps > 4000000 ? 4000000 : bitrate_bps);

    NSDictionary *pixAttrs = @{
        (NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA),
        (NSString *)kCVPixelBufferWidthKey: @(w),
        (NSString *)kCVPixelBufferHeightKey: @(h),
    };
    VTCompressionSessionRef session = NULL;
    OSStatus status = VTCompressionSessionCreate(
        kCFAllocatorDefault,
        (int32_t)w,
        (int32_t)h,
        kCMVideoCodecType_H264,
        NULL,
        (__bridge CFDictionaryRef)pixAttrs,
        kCFAllocatorDefault,
        NULL,
        NULL,
        &session
    );
    if (status != noErr || !session) {
        return NULL;
    }

    VTSessionSetProperty(session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
    VTSessionSetProperty(session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
    VTSessionSetProperty(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Baseline_AutoLevel);
    VTSessionSetProperty(session, kVTCompressionPropertyKey_AverageBitRate, (__bridge CFNumberRef)@(bps));
    VTSessionSetProperty(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, (__bridge CFNumberRef)@(24));
    VTSessionSetProperty(session, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, (__bridge CFNumberRef)@(2.0));
    VTCompressionSessionPrepareToEncodeFrames(session);

    DDH264Encoder *enc = (DDH264Encoder *)calloc(1, sizeof(DDH264Encoder));
    if (!enc) {
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
        return NULL;
    }
    enc->session = session;
    enc->width = w;
    enc->height = h;
    enc->frameIndex = 0;
    return enc;
}

static bool dd_append_annexb(uint8_t *dst, uint32_t cap, uint32_t *offset, const uint8_t *nalu, size_t len) {
    if (!nalu || len == 0 || *offset + 4 + len > cap) return false;
    uint32_t pos = *offset;
    dst[pos] = 0x00;
    dst[pos + 1] = 0x00;
    dst[pos + 2] = 0x00;
    dst[pos + 3] = 0x01;
    memcpy(dst + pos + 4, nalu, len);
    *offset = pos + 4 + (uint32_t)len;
    return true;
}

uint32_t doudive_h264_enc_encode_bgra(void *encoder,
                                      const uint8_t *bgra,
                                      uint32_t src_width,
                                      uint32_t src_height,
                                      uint32_t src_bytes_per_row,
                                      bool force_keyframe,
                                      uint8_t *output,
                                      uint32_t capacity,
                                      bool *out_is_keyframe) {
    if (out_is_keyframe) *out_is_keyframe = false;
    if (!encoder || !bgra || !output || capacity < 64 || src_width == 0 || src_height == 0) {
        return 0;
    }
    if ((uint64_t)src_bytes_per_row < (uint64_t)src_width * 4) {
        return 0;
    }
    DDH264Encoder *enc = (DDH264Encoder *)encoder;
    if (!enc->session) return 0;

    CVPixelBufferPoolRef pool = VTCompressionSessionGetPixelBufferPool(enc->session);
    CVPixelBufferRef pix = NULL;
    OSStatus st = noErr;
    if (pool) {
        st = CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &pix);
    } else {
        st = CVPixelBufferCreate(kCFAllocatorDefault, enc->width, enc->height,
                                 kCVPixelFormatType_32BGRA, NULL, &pix);
    }
    if (st != noErr || !pix) return 0;

    CVPixelBufferLockBaseAddress(pix, 0);
    uint8_t *dstBase = (uint8_t *)CVPixelBufferGetBaseAddress(pix);
    size_t dstBpr = CVPixelBufferGetBytesPerRow(pix);
    if (!dstBase || dstBpr < (size_t)enc->width * 4) {
        CVPixelBufferUnlockBaseAddress(pix, 0);
        CVPixelBufferRelease(pix);
        return 0;
    }

    if (src_width == enc->width && src_height == enc->height) {
        size_t rowBytes = (size_t)enc->width * 4;
        for (uint32_t y = 0; y < enc->height; y++) {
            memcpy(dstBase + (size_t)y * dstBpr, bgra + (size_t)y * src_bytes_per_row, rowBytes);
        }
    } else {
        // Hardware-vectorized Lanczos5 anti-aliased scaling (replaces blurry scalar nearest-neighbor).
        vImage_Buffer srcBuf = {
            .data = (void *)bgra,
            .height = (vImagePixelCount)src_height,
            .width = (vImagePixelCount)src_width,
            .rowBytes = (size_t)src_bytes_per_row,
        };
        vImage_Buffer dstBuf = {
            .data = (void *)dstBase,
            .height = (vImagePixelCount)enc->height,
            .width = (vImagePixelCount)enc->width,
            .rowBytes = dstBpr,
        };
        if (vImageScale_ARGB8888(&srcBuf, &dstBuf, NULL, kvImageHighQualityResampling) != kvImageNoError) {
            for (uint32_t y = 0; y < enc->height; y++) {
                uint32_t sy = (uint32_t)(((uint64_t)y * src_height) / enc->height);
                const uint8_t *srcRow = bgra + (size_t)sy * src_bytes_per_row;
                uint8_t *dstRow = dstBase + (size_t)y * dstBpr;
                for (uint32_t x = 0; x < enc->width; x++) {
                    uint32_t sx = (uint32_t)(((uint64_t)x * src_width) / enc->width);
                    memcpy(dstRow + (size_t)x * 4, srcRow + (size_t)sx * 4, 4);
                }
            }
        }
    }
    CVPixelBufferUnlockBaseAddress(pix, 0);

    int64_t idx = enc->frameIndex++;
    CMTime pts = CMTimeMake(idx, 15);
    CMTime dur = CMTimeMake(1, 15);
    NSDictionary *frameProps = (force_keyframe || idx == 0)
        ? @{ (NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES }
        : nil;

    __block uint32_t written = 0;
    __block bool keyframe = false;
    VTEncodeInfoFlags infoFlags = 0;
    st = VTCompressionSessionEncodeFrameWithOutputHandler(
        enc->session,
        pix,
        pts,
        dur,
        (__bridge CFDictionaryRef)frameProps,
        &infoFlags,
        ^(OSStatus encodeStatus, VTEncodeInfoFlags flags, CMSampleBufferRef sbuf) {
            (void)flags;
            if (encodeStatus != noErr || !sbuf || !CMSampleBufferDataIsReady(sbuf)) return;
            bool notSync = false;
            CFArrayRef atts = CMSampleBufferGetSampleAttachmentsArray(sbuf, false);
            if (atts && CFArrayGetCount(atts) > 0) {
                CFDictionaryRef dict = (CFDictionaryRef)CFArrayGetValueAtIndex(atts, 0);
                CFBooleanRef ns = (CFBooleanRef)CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync);
                if (ns && CFBooleanGetValue(ns)) notSync = true;
            }
            keyframe = !notSync;
            uint32_t offset = 0;
            CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sbuf);
            size_t paramCount = 0;
            int nalHeaderLen = 4;
            if (fmt) {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmt, 0, NULL, NULL, &paramCount, &nalHeaderLen);
            }
            if (keyframe && fmt && paramCount > 0) {
                for (size_t i = 0; i < paramCount; i++) {
                    const uint8_t *psPtr = NULL;
                    size_t psLen = 0;
                    if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                            fmt, i, &psPtr, &psLen, NULL, NULL) == noErr && psPtr && psLen > 0) {
                        if (!dd_append_annexb(output, capacity, &offset, psPtr, psLen)) {
                            written = 0;
                            return;
                        }
                    }
                }
            }
            CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sbuf);
            if (!block) return;
            size_t totalLen = 0;
            char *dataPtr = NULL;
            if (CMBlockBufferGetDataPointer(block, 0, NULL, &totalLen, &dataPtr) != noErr || !dataPtr) {
                return;
            }
            size_t cursor = 0;
            size_t hdr = (nalHeaderLen >= 1 && nalHeaderLen <= 4) ? (size_t)nalHeaderLen : 4;
            while (cursor + hdr <= totalLen) {
                uint32_t naluLen = 0;
                for (size_t b = 0; b < hdr; b++) {
                    naluLen = (naluLen << 8) | (uint8_t)dataPtr[cursor + b];
                }
                cursor += hdr;
                if (naluLen == 0 || cursor + naluLen > totalLen) break;
                if (!dd_append_annexb(output, capacity, &offset, (const uint8_t *)(dataPtr + cursor), naluLen)) {
                    written = 0;
                    return;
                }
                cursor += naluLen;
            }
            written = offset;
        }
    );
    CVPixelBufferRelease(pix);
    if (st != noErr) return 0;
    VTCompressionSessionCompleteFrames(enc->session, pts);
    if (written > 0 && out_is_keyframe) {
        *out_is_keyframe = keyframe;
    }
    return written;
}

void doudive_h264_enc_destroy(void *encoder) {
    if (!encoder) return;
    DDH264Encoder *enc = (DDH264Encoder *)encoder;
    if (enc->session) {
        VTCompressionSessionInvalidate(enc->session);
        CFRelease(enc->session);
        enc->session = NULL;
    }
    free(enc);
}

void doudive_capture_include_window(uint32_t window_id) {
    if (window_id == 0) return;
    if (!gCapture) gCapture = [DoudiveCaptureManager new];
    BOOL changed = NO;
    @synchronized(gCapture) {
        NSNumber *key = @(window_id);
        if (![gCapture.includedContentWindowIDs containsObject:key]) {
            [gCapture.includedContentWindowIDs addObject:key];
            changed = YES;
        }
    }
    if (changed) {
        [gCapture refreshContentFilter];
    }
}

void doudive_capture_exclude_window(uint32_t window_id) {
    if (window_id == 0 || !gCapture) return;
    BOOL changed = NO;
    @synchronized(gCapture) {
        NSNumber *key = @(window_id);
        if ([gCapture.includedContentWindowIDs containsObject:key]) {
            [gCapture.includedContentWindowIDs removeObject:key];
            changed = YES;
        }
    }
    if (changed) {
        [gCapture refreshContentFilter];
    }
}
