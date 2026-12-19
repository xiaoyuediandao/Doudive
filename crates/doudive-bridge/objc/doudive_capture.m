#import "doudive_bridge.h"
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
static int captureRate(void) { return atomic_load(&gInteractions) ? 30 : 15; }

static SCStreamConfiguration *displayConfiguration(size_t width, size_t height, int rate) {
    SCStreamConfiguration *cfg = [SCStreamConfiguration new];
    cfg.width = width;
    cfg.height = height;
    cfg.pixelFormat = kCVPixelFormatType_32BGRA;
    cfg.minimumFrameInterval = CMTimeMake(1, rate);
    cfg.queueDepth = 3;
    cfg.showsCursor = YES;
    return cfg;
}

@interface DoudiveCaptureManager : NSObject <SCStreamOutput, SCStreamDelegate>
@property (atomic, strong) SCStream *stream;
// Only videoQueue reads or writes the rate state below.
@property (nonatomic, weak) SCStream *running;
@property (nonatomic, assign) int currentRate;
@property (nonatomic, assign) BOOL changingRate;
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

- (instancetype)init {
    if ((self = [super init])) {
        _videoQueue = dispatch_queue_create("com.doudive.capture.video", DISPATCH_QUEUE_SERIAL);
        _writerQueue = dispatch_queue_create("com.doudive.capture.writer", DISPATCH_QUEUE_SERIAL);
    }
    return self;
}

- (void)captureFailed:(uint64_t)captureID {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (captureID != self.captureID) return;
        DoudiveCallbacks cbs=doudive_get_callbacks();
        if (cbs.on_capture_stopped) cbs.on_capture_stopped();
    });
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)error;
    @synchronized(self) {
        if (self.stream==stream) [self captureFailed:self.captureID];
    }
}

// Serialize configuration changes. A stale completion after stop or
// replacement cannot reconfigure the next capture or restart an old one.
- (void)applyDesiredRate {
    SCStream *stream=self.running;
    int desired=captureRate();
    if (!stream || self.stream!=stream || self.changingRate || desired==self.currentRate) return;
    self.changingRate=YES;
    SCStreamConfiguration *cfg=displayConfiguration(self.clipVideoW,self.clipVideoH,desired);
    __weak typeof(self) weakSelf=self;
    [stream updateConfiguration:cfg completionHandler:^(NSError *error) {
        DoudiveCaptureManager *owner=weakSelf;
        if (!owner) return;
        dispatch_async(owner.videoQueue, ^{
            if (owner.running!=stream || owner.stream!=stream) return;
            owner.changingRate=NO;
            if (!error) owner.currentRate=desired;
            // Do not spin on an unavailable rate. Keep the existing stream.
            if (desired!=captureRate()) [owner applyDesiredRate];
        });
    }];
}

- (void)startWithDisplayId:(uint32_t)requestedDisplayId {
    __block uint64_t captureID;
    @synchronized(self) {captureID=++self.captureID;}
    __weak typeof(self) weakSelf = self;
    @try {
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                   onScreenWindowsOnly:YES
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
                size_t pixW = CGDisplayPixelsWide(did);
                double scale = (bounds.size.width > 0 && pixW > 0) ? ((double)pixW / bounds.size.width) : 2.0;

                strong.displayId = did;
                strong.originX = bounds.origin.x;
                strong.originY = bounds.origin.y;
                strong.logicalW = bounds.size.width;
                strong.logicalH = bounds.size.height;
                strong.scaleFactor = scale;

                pid_t selfPid = [[NSProcessInfo processInfo] processIdentifier];
                NSMutableArray<SCRunningApplication *> *excludedApps = [NSMutableArray array];
                for (SCRunningApplication *app in content.applications) {
                    if (app.processID == selfPid) {
                        [excludedApps addObject:app];
                    }
                }

                SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:target
                                                             excludingApplications:excludedApps
                                                                  exceptingWindows:@[]];

                double capScale = (bounds.size.width > 0) ? MIN(scale, 1600.0 / bounds.size.width) : 1.0;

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
                            strong.changingRate=NO;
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
    @synchronized(self) {
        ++self.captureID;
        current=self.stream;
        self.stream=nil;
    }
    if (current) [current stopCaptureWithCompletionHandler:^(NSError *err) { (void)err; }];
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
    if (type != SCStreamOutputTypeScreen || stream != self.stream || !CMSampleBufferIsValid(sampleBuffer)) return;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (attachments && CFArrayGetCount(attachments)) {
        NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(attachments, 0);
        if ([info[SCStreamFrameInfoStatus] integerValue] != SCFrameStatusComplete) return;
    }
    CVPixelBufferRef pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!pixelBuffer) return;

    // Pass the BGRA frame to Rust. The bridge copies it before unlocking.
    CVPixelBufferLockBaseAddress(pixelBuffer, kCVPixelBufferLock_ReadOnly);
    const uint8_t *base = (const uint8_t *)CVPixelBufferGetBaseAddress(pixelBuffer);
    uint32_t w = (uint32_t)CVPixelBufferGetWidth(pixelBuffer);
    uint32_t h = (uint32_t)CVPixelBufferGetHeight(pixelBuffer);
    uint32_t bpr = (uint32_t)CVPixelBufferGetBytesPerRow(pixelBuffer);

    DoudiveCallbacks cbs = doudive_get_callbacks();
    if (base && w > 0 && h > 0 && cbs.on_frame_bgra) {
        cbs.on_frame_bgra(
            base, w, h, bpr,
            self.displayId, self.originX, self.originY,
            self.logicalW, self.logicalH, self.scaleFactor
        );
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
