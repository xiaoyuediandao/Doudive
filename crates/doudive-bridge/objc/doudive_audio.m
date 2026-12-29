#import "doudive_bridge.h"
#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <Foundation/Foundation.h>
#import <AudioToolbox/AudioToolbox.h>

#include <stdatomic.h>
#include <stdlib.h>
#import <CoreAudio/CoreAudio.h>
#import <Security/Security.h>
#include <unistd.h>
#include "doudive_mic_stats.inc"
// Optional bandwidth reduction for an already completed utterance. This
// converter never runs in the input tap and never opens a stream or file.
typedef struct {
    const int16_t *samples;
    UInt32 left;
} ReviewPCM;

static OSStatus reviewFeed(AudioConverterRef converter, UInt32 *packets,
                           AudioBufferList *buffers,
                           AudioStreamPacketDescription **desc, void *context) {
    (void)converter;
    ReviewPCM *input = context;
    UInt32 n = MIN(input->left, *packets);
    buffers->mNumberBuffers = 1;
    buffers->mBuffers[0] = (AudioBuffer){1, n * 2, (void *)input->samples};
    *packets = n; // noErr + zero input drains the encoder, including the tail.
    if (desc) *desc = NULL;
    input->samples += n;
    input->left -= n;
    return noErr;
}

uint32_t doudive_encode_aac(const int16_t *samples, uint32_t count,
                           uint8_t *output, uint32_t capacity) {
    if (!samples || !output || !count || count > 16000 * 90) return 0;
    AudioStreamBasicDescription src = {
        .mSampleRate = 16000, .mFormatID = kAudioFormatLinearPCM,
        .mFormatFlags = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
        .mBitsPerChannel = 16, .mChannelsPerFrame = 1, .mFramesPerPacket = 1,
        .mBytesPerFrame = 2, .mBytesPerPacket = 2
    };
    AudioStreamBasicDescription dst = {
        .mFormatID = kAudioFormatMPEG4AAC, .mChannelsPerFrame = 1, .mSampleRate = 16000
    };
    UInt32 size = sizeof(dst);
    if (AudioFormatGetProperty(kAudioFormatProperty_FormatInfo, 0, NULL, &size, &dst)
          || dst.mFramesPerPacket != 1024 || dst.mSampleRate != 16000
          || dst.mChannelsPerFrame != 1) return 0;
    AudioConverterRef encoder = NULL;
    if (AudioConverterNew(&src, &dst, &encoder)) return 0;
    UInt32 bitrate = 48000, used = 0, result = 0;
    uint8_t packet[8192];
    ReviewPCM feed = {samples, count};
    if (AudioConverterSetProperty(encoder, kAudioConverterEncodeBitRate, sizeof(bitrate), &bitrate))
        goto finish;

    for (UInt32 i = 0; i < count / 1024 + 8; i++) {
        AudioBufferList out = {1, {{1, sizeof(packet), packet}}};
        AudioStreamPacketDescription range = {0};
        UInt32 packets = 1;
        if (AudioConverterFillComplexBuffer(encoder, reviewFeed, &feed, &packets, &out, &range))
            break;
        if (!packets) {
            if (!feed.left && i * 1024 >= count) result = used;
            break;
        }
        UInt32 n = range.mDataByteSize;
        if (packets != 1 || range.mStartOffset || !n || n > 8191 - 7 ||
            n > out.mBuffers[0].mDataByteSize || n + 7 > capacity - used) break;
        // ADTS: MPEG-4 AAC LC, 16 kHz (index 8), mono, no CRC, one frame.
        UInt32 length = n + 7;
        const uint8_t header[] = {
            0xff, 0xf1, 0x60, 0x40 | (length >> 11),
            (length >> 3) & 0xff, ((length & 7) << 5) | 0x1f, 0xfc
        };
        memcpy(output + used, header, sizeof(header));
        memcpy(output + used + sizeof(header), packet, n);
        used += length;
    }
finish:
    AudioConverterDispose(encoder);
    return result;
}

// Persistent streaming 48 kHz mono 20 ms (960-sample) Opus encoder backed by macOS AudioToolbox.
typedef struct {
    AudioConverterRef converter;
    UInt32 maxPacketSize;
} DDOpusEncoder;

typedef struct {
    const float *pcm;
    UInt32 framesLeft;
} DDOpusFeedCtx;

static const OSStatus kDDOpusNeedMoreData = 0x64646D64; // 'ddmd'

static OSStatus opusFeedCallback(AudioConverterRef converter, UInt32 *ioPackets,
                                 AudioBufferList *ioData,
                                 AudioStreamPacketDescription **outDesc, void *userData) {
    (void)converter;
    DDOpusFeedCtx *ctx = (DDOpusFeedCtx *)userData;
    if (outDesc) *outDesc = NULL;
    if (ctx->framesLeft == 0) {
        *ioPackets = 0;
        return kDDOpusNeedMoreData;
    }
    UInt32 take = MIN(ctx->framesLeft, *ioPackets);
    ioData->mNumberBuffers = 1;
    ioData->mBuffers[0].mNumberChannels = 1;
    ioData->mBuffers[0].mData = (void *)ctx->pcm;
    ioData->mBuffers[0].mDataByteSize = take * sizeof(float);
    *ioPackets = take;
    ctx->pcm += take;
    ctx->framesLeft -= take;
    return noErr;
}

// Accepts 16 kHz mono float PCM directly: AudioConverter's built-in band-limited sample-rate
// converter upsamples to Opus' 48 kHz internally (no aliasing linear interpolation in Rust).
void *doudive_opus_enc_create(uint32_t bitrate_bps) {
    AudioStreamBasicDescription src = {
        .mSampleRate = 16000.0,
        .mFormatID = kAudioFormatLinearPCM,
        .mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        .mBytesPerPacket = sizeof(float),
        .mFramesPerPacket = 1,
        .mBytesPerFrame = sizeof(float),
        .mChannelsPerFrame = 1,
        .mBitsPerChannel = 32,
        .mReserved = 0,
    };
    AudioStreamBasicDescription dst = {
        .mSampleRate = 48000.0,
        .mFormatID = kAudioFormatOpus,
        .mFormatFlags = 0,
        .mBytesPerPacket = 0,
        .mFramesPerPacket = 960, // 20 ms at 48 kHz
        .mBytesPerFrame = 0,
        .mChannelsPerFrame = 1,
        .mBitsPerChannel = 0,
        .mReserved = 0,
    };
    AudioConverterRef conv = NULL;
    if (AudioConverterNew(&src, &dst, &conv) != noErr || !conv) {
        return NULL;
    }
    UInt32 br = (bitrate_bps >= 12000 && bitrate_bps <= 96000) ? bitrate_bps : 24000;
    (void)AudioConverterSetProperty(conv, kAudioConverterEncodeBitRate, sizeof(br), &br);
    UInt32 srcQuality = kAudioConverterQuality_High;
    (void)AudioConverterSetProperty(conv, kAudioConverterSampleRateConverterQuality, sizeof(srcQuality), &srcQuality);
    UInt32 maxPkt = 0;
    UInt32 sz = sizeof(maxPkt);
    if (AudioConverterGetProperty(conv, kAudioConverterPropertyMaximumOutputPacketSize, &sz, &maxPkt) != noErr || maxPkt == 0) {
        maxPkt = 1275;
    }
    DDOpusEncoder *enc = (DDOpusEncoder *)calloc(1, sizeof(DDOpusEncoder));
    if (!enc) {
        AudioConverterDispose(conv);
        return NULL;
    }
    enc->converter = conv;
    enc->maxPacketSize = maxPkt;
    return enc;
}

uint32_t doudive_opus_enc_encode(void *encoder_ptr, const float *pcm16k_320,
                                 uint8_t *output, uint32_t capacity) {
    if (!encoder_ptr || !pcm16k_320 || !output || capacity < 64) return 0;
    DDOpusEncoder *enc = (DDOpusEncoder *)encoder_ptr;
    DDOpusFeedCtx ctx = { .pcm = pcm16k_320, .framesLeft = 320 };
    AudioBufferList abl = {
        .mNumberBuffers = 1,
        .mBuffers = {{ .mNumberChannels = 1, .mDataByteSize = capacity, .mData = output }},
    };
    AudioStreamPacketDescription pktDesc = {0};
    UInt32 outPackets = 1;
    OSStatus st = AudioConverterFillComplexBuffer(
        enc->converter, opusFeedCallback, &ctx, &outPackets, &abl, &pktDesc);
    if ((st != noErr && st != kDDOpusNeedMoreData) || outPackets != 1) {
        return 0;
    }
    UInt32 bytes = pktDesc.mDataByteSize;
    if (bytes == 0 || bytes > capacity) return 0;
    if (pktDesc.mStartOffset > 0 && pktDesc.mStartOffset + bytes <= capacity) {
        memmove(output, output + pktDesc.mStartOffset, bytes);
    }
    return bytes;
}

void doudive_opus_enc_destroy(void *encoder_ptr) {
    if (!encoder_ptr) return;
    DDOpusEncoder *enc = (DDOpusEncoder *)encoder_ptr;
    if (enc->converter) {
        AudioConverterDispose(enc->converter);
    }
    free(enc);
}

// A private playback tap can set IsRunningInput even during silent output.
// Exempt only the signed system speech service, only while HAL explicitly
// reports an empty input route. Do not exempt other clients with hidden
// devices. Recheck the route every sample; the service can later use a mic.
static bool speechPlaybackOnly(AudioObjectID object, pid_t pid) {
    const AudioObjectPropertyAddress devices = {
        kAudioProcessPropertyDevices, kAudioObjectPropertyScopeInput, kAudioObjectPropertyElementMain
    };
    UInt32 bytes=0;
    if (!AudioObjectHasProperty(object,&devices) ||
        AudioObjectGetPropertyDataSize(object,&devices,0,NULL,&bytes)!=noErr || bytes!=0) return false;

    static SecRequirementRef speech;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        SecRequirementCreateWithString(CFSTR("identifier \"com.apple.corespeechd\" and anchor apple"),
                                       kSecCSDefaultFlags, &speech);
    });
    if (!speech) return false;
    NSDictionary *attributes=@{(__bridge NSString *)kSecGuestAttributePid:@(pid)};
    SecCodeRef guest=NULL;
    if (SecCodeCopyGuestWithAttributes(NULL,(__bridge CFDictionaryRef)attributes,
                                       kSecCSDefaultFlags,&guest)!=errSecSuccess || !guest) return false;
    bool match=SecCodeCheckValidity(guest,kSecCSDefaultFlags,speech)==errSecSuccess;
    CFRelease(guest);
    return match;
}

// Return only volatile Core Audio object IDs for other processes with active
// input streams. Never open an input, query process names, or tap audio.
// Called off the audio callback. Return -1 on a partial/unavailable read.
int32_t doudive_other_mic_inputs(uint32_t *active, uint32_t capacity) {
    if (!active || !capacity) return -1;
    @autoreleasepool {
        AudioObjectPropertyAddress list = {
            kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain
        };
        UInt32 bytes=0;
        const AudioObjectID system=kAudioObjectSystemObject;
        if (!AudioObjectHasProperty(system,&list) ||
            AudioObjectGetPropertyDataSize(system,&list,0,NULL,&bytes)!=noErr) return -1;
        AudioObjectID objects[512];
        if (bytes>sizeof(objects)) return -1;
        if (!bytes) return 0;
        bytes=sizeof(objects);
        if (AudioObjectGetPropertyData(system,&list,0,NULL,&bytes,objects)!=noErr ||
            bytes>sizeof(objects) || bytes%sizeof(AudioObjectID)) return -1;
        const AudioObjectPropertyAddress running = {
            kAudioProcessPropertyIsRunningInput, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain
        };
        const AudioObjectPropertyAddress identity = {
            kAudioProcessPropertyPID, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain
        };
        const pid_t me=getpid();
        uint32_t count=0;
        for (uint32_t i=0;i<bytes/sizeof(AudioObjectID);i++) {
            UInt32 value=0, size=sizeof(value);
            if (AudioObjectGetPropertyData(objects[i],&running,0,NULL,&size,&value)!=noErr ||
                size!=sizeof(value)) return -1;
            if (!value) continue;
            pid_t pid=0;
            size=sizeof(pid);
            if (AudioObjectGetPropertyData(objects[i],&identity,0,NULL,&size,&pid)!=noErr ||
                size!=sizeof(pid)) return -1;
            if (pid<=0 || pid==me || speechPlaybackOnly(objects[i],pid)) continue;
            if (count>=capacity) return -1;
            active[count++]=objects[i];
        }
        return (int32_t)count;
    }
    return -1;
}

// One hardware producer, one serial conversion worker. The device callback
// only copies native samples. It never calls Rust, allocates or takes a lock.
#define DD_RING_SIZE 32768
typedef struct {
    atomic_uint_fast64_t read;
    atomic_uint_fast64_t write;
    float data[DD_RING_SIZE];
} DDAudioRing;

static AudioDeviceID defaultInputDeviceID(void) {
    AudioDeviceID device = kAudioObjectUnknown;
    UInt32 size = sizeof(device);
    AudioObjectPropertyAddress addr = {
        kAudioHardwarePropertyDefaultInputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    if (AudioObjectHasProperty(kAudioObjectSystemObject, &addr) &&
        AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, 0, NULL, &size, &device) == noErr &&
        size == sizeof(device)) {
        return device;
    }
    return kAudioObjectUnknown;
}

// Do not set up a headset route or disturb another app recording audio.
// A route change while preparing invalidates the graph before it can be used.
static BOOL canPrepareBuiltIn(AudioDeviceID input) {
    AudioDeviceID output = kAudioObjectUnknown;
    UInt32 kind = 0, busy = 1;
    const AudioObjectPropertyScope scope = kAudioObjectPropertyScopeGlobal;
    return input != kAudioObjectUnknown &&
        micProperty(input, kAudioDevicePropertyTransportType, scope, &kind, sizeof(kind)) &&
        kind == kAudioDeviceTransportTypeBuiltIn &&
        micProperty(input, kAudioDevicePropertyDeviceIsRunningSomewhere, scope, &busy, sizeof(busy)) && !busy &&
        micProperty(kAudioObjectSystemObject, kAudioHardwarePropertyDefaultOutputDevice, scope, &output, sizeof(output)) &&
        micProperty(output, kAudioDevicePropertyTransportType, scope, &kind, sizeof(kind)) &&
        kind == kAudioDeviceTransportTypeBuiltIn;
}

static void playMicStartCue(void) {
#ifndef DOUDIVE_DESKTOP_CHECK
    if (getenv("DOUDIVE_DESKTOP_CHECK") != NULL) return;
    if (!NSApp || !NSApp.isRunning) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        static NSSound *cue = nil;
        if (!cue) {
            NSSound *named = [NSSound soundNamed:@"Tink"];
            cue = named ? [named copy] : nil;
            if (cue) cue.volume = 0.15f;
        }
        if (!cue) return;
        if (cue.isPlaying) [cue stop];
        [cue play];
    });
#endif
}

static OSStatus copyNative(DDAudioRing *ring, UInt32 count, const AudioBufferList *input, bool voiceProcessing) {
    micFrames(count);
    if (!input || !input->mNumberBuffers || !count) {
        micCount(&micDrops,1);
        return noErr;
    }
    uint64_t w=atomic_load_explicit(&ring->write,memory_order_relaxed);
    uint64_t r=atomic_load_explicit(&ring->read,memory_order_acquire);
    if (count > DD_RING_SIZE || w-r>DD_RING_SIZE-count) {
        micCount(&micDrops,1);
        return noErr;
    }
    UInt32 offset=(UInt32)(w%DD_RING_SIZE);
    UInt32 head=MIN(count,DD_RING_SIZE-offset);
    UInt32 tail=count-head;

    if (input->mNumberBuffers == 1) {
        const AudioBuffer *buf = &input->mBuffers[0];
        UInt32 channels = buf->mNumberChannels ? buf->mNumberChannels : 1;
        if (!buf->mData || buf->mDataByteSize < count * channels * sizeof(float)) {
            micCount(&micDrops,1);
            return noErr;
        }
        const float *in = (const float *)buf->mData;
        if (channels == 1) {
            memcpy(ring->data+offset, in, head*sizeof(float));
            if (tail) memcpy(ring->data, in+head, tail*sizeof(float));
        } else if (voiceProcessing) {
            // VPIO duplicates the identical mono AEC stream across channels; read channel 0 directly.
            for (UInt32 i = 0; i < head; i++) {
                ring->data[offset + i] = in[i * channels];
            }
            for (UInt32 i = 0; i < tail; i++) {
                ring->data[i] = in[(head + i) * channels];
            }
        } else {
            // Interleaved multi-channel downmix to mono float32 without allocation.
            float inv = 1.0f / (float)channels;
            for (UInt32 i = 0; i < head; i++) {
                float acc = 0.0f;
                const float *frame = in + i * channels;
                for (UInt32 c = 0; c < channels; c++) acc += frame[c];
                ring->data[offset + i] = acc * inv;
            }
            for (UInt32 i = 0; i < tail; i++) {
                float acc = 0.0f;
                const float *frame = in + (head + i) * channels;
                for (UInt32 c = 0; c < channels; c++) acc += frame[c];
                ring->data[i] = acc * inv;
            }
        }
    } else if (voiceProcessing) {
        // VPIO exposes identical mono AEC audio on all planar channels; copy ptrs[0] directly (9x less callback work).
        const float *src = NULL;
        UInt32 maxBufs = MIN(input->mNumberBuffers, (UInt32)32);
        for (UInt32 b = 0; b < maxBufs; b++) {
            const AudioBuffer *buf = &input->mBuffers[b];
            if (buf->mData && buf->mDataByteSize >= count * sizeof(float)) {
                src = (const float *)buf->mData;
                break;
            }
        }
        if (!src) {
            micCount(&micDrops,1);
            return noErr;
        }
        memcpy(ring->data+offset, src, head*sizeof(float));
        if (tail) memcpy(ring->data, src+head, tail*sizeof(float));
    } else {
        // Non-interleaved (planar) multi-channel downmix to mono float32.
        const float *ptrs[32];
        UInt32 valid = 0;
        UInt32 maxBufs = MIN(input->mNumberBuffers, (UInt32)32);
        for (UInt32 b = 0; b < maxBufs; b++) {
            const AudioBuffer *buf = &input->mBuffers[b];
            if (buf->mData && buf->mDataByteSize >= count * sizeof(float)) {
                ptrs[valid++] = (const float *)buf->mData;
            }
        }
        if (!valid) {
            micCount(&micDrops,1);
            return noErr;
        }
        if (valid == 1) {
            memcpy(ring->data+offset, ptrs[0], head*sizeof(float));
            if (tail) memcpy(ring->data, ptrs[0]+head, tail*sizeof(float));
        } else {
            float inv = 1.0f / (float)valid;
            for (UInt32 i = 0; i < head; i++) {
                float acc = 0.0f;
                for (UInt32 c = 0; c < valid; c++) acc += ptrs[c][i];
                ring->data[offset + i] = acc * inv;
            }
            for (UInt32 i = 0; i < tail; i++) {
                float acc = 0.0f;
                UInt32 idx = head + i;
                for (UInt32 c = 0; c < valid; c++) acc += ptrs[c][idx];
                ring->data[i] = acc * inv;
            }
        }
    }
    atomic_store_explicit(&ring->write,w+count,memory_order_release);
    return noErr;
}

@interface DoudiveAudioManager : NSObject
@property (nonatomic, assign) AudioQueueRef inputQueue;
@property (nonatomic, strong) AVAudioEngine *engine;
@property (nonatomic, strong) AVAudioSinkNode *sink;
@property (nonatomic, strong) NSMutableData *nativeStorage;
@property (nonatomic, strong) AVAudioConverter *converter;
@property (nonatomic, strong) AVAudioPCMBuffer *chunkBuffer;
@property (nonatomic, strong) AVAudioPCMBuffer *monoBuffer;
@property (nonatomic, assign) UInt32 chunkFrames;
@property (nonatomic, assign) int preparedRate;
@property (nonatomic, assign) int preparedChannels;
@property (nonatomic, assign) AudioDeviceID preparedDevice;
@property (nonatomic, assign) BOOL enginePrepared;
@property (nonatomic, assign) BOOL engineUsesVP;
@property (atomic, assign) BOOL engineNeedsRebuild;
@property (nonatomic, strong) id configObserver;
@property (nonatomic, strong) dispatch_queue_t conversionQueue;
@property (nonatomic, strong) dispatch_source_t pump;
@property (nonatomic, strong) AVAudioFormat *targetFormat;
@property (atomic, assign) BOOL running;
@end

static DoudiveAudioManager *gAudio = nil;

// Keep the same 16 kHz mono PCM contract for both drivers. No audio output
// queue or player is created. AudioQueue handles alternative device formats.
static void receiveAudio(void *context, AudioQueueRef queue, AudioQueueBufferRef buffer,
                         const AudioTimeStamp *time, UInt32 count, const AudioStreamPacketDescription *desc) {
    (void)time; (void)count; (void)desc;
    @autoreleasepool {
        DoudiveAudioManager *owner=(__bridge DoudiveAudioManager *)context;
        if (!owner.running) return;
        const int16_t *pcm=buffer->mAudioData;
        UInt32 n=MIN(320, buffer->mAudioDataByteSize/sizeof(int16_t));
        micFrames(n);
        if (n>0) {
            float samples[320];
            for (UInt32 i=0;i<n;i++) samples[i]=pcm[i]/32768.f;
            DoudiveCallbacks cbs=doudive_get_callbacks();
            if (cbs.on_audio_pcm) cbs.on_audio_pcm(samples,n);
            doudive_capture_append_audio_pcm16(pcm,n);
        }
        if (owner.running) AudioQueueEnqueueBuffer(queue,buffer,0,NULL);
    }
}

@implementation DoudiveAudioManager

- (BOOL)startQueue {
    AudioStreamBasicDescription format={
        .mSampleRate=16000, .mFormatID=kAudioFormatLinearPCM,
        .mFormatFlags=kLinearPCMFormatFlagIsSignedInteger|kAudioFormatFlagIsPacked|kAudioFormatFlagsNativeEndian,
        .mBytesPerPacket=2, .mFramesPerPacket=1, .mBytesPerFrame=2, .mChannelsPerFrame=1, .mBitsPerChannel=16
    };
    AudioQueueRef queue=NULL;
    OSStatus status=AudioQueueNewInput(&format,receiveAudio,(__bridge void *)self,NULL,NULL,0,&queue);
    if (status!=noErr) { micQueueStatus=status; return NO; }
    for (int i=0;i<5;i++){
        AudioQueueBufferRef buffer=NULL;
        status=AudioQueueAllocateBuffer(queue,640,&buffer);
        if (status==noErr) status=AudioQueueEnqueueBuffer(queue,buffer,0,NULL);
        if (status!=noErr) {
            micQueueStatus=status;
            AudioQueueDispose(queue,true);
            return NO;
        }
    }
    self.inputQueue=queue;
    self.running=YES;
    status=AudioQueueStart(queue,NULL);
    micQueueStatus=status;
    if (status==noErr) micDriver=2;
    if (status==noErr) return YES;
    self.running=NO;
    self.inputQueue=NULL;
    AudioQueueDispose(queue,true);
    return NO;
}

- (instancetype)init {
    if ((self = [super init])) {
        _conversionQueue = dispatch_queue_create("com.doudive.mic.converter",
            dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL,QOS_CLASS_USER_INITIATED,0));
        _targetFormat = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32
                                                         sampleRate:16000.0
                                                           channels:1
                                                        interleaved:NO];
    }
    return self;
}

- (void)dealloc {
    if (_configObserver) {
        [NSNotificationCenter.defaultCenter removeObserver:_configObserver];
    }
}

- (BOOL)startMic {
    @synchronized(self) {
        if (self.running) return YES;

        AVAuthorizationStatus auth = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
        if (auth == AVAuthorizationStatusDenied || auth == AVAuthorizationStatusRestricted) {
            return NO;
        }
        if (auth == AVAuthorizationStatusNotDetermined) {
            // Permission can arrive after Stop. Require a fresh mic gesture.
            doudive_mic_request_permission();
            return NO;
        }

        // Fast warm path: reuse the prepared VPIO engine across stop/start toggles
        // unless configuration or the default input device changed.
        AudioDeviceID currentDev = defaultInputDeviceID();
        if (self.enginePrepared && !self.engineNeedsRebuild &&
            currentDev != kAudioObjectUnknown && currentDev == self.preparedDevice) {
            @try {
                if ([self startPreparedSink]) {
                    playMicStartCue();
                    return YES;
                }
            } @catch (NSException *exception) {
                (void)exception;
                micSinkStatus = -2;
            }
            [self teardownSink];
        } else if (self.enginePrepared) {
            [self teardownSink];
        }

        @try {
            if ([self prepareSinkWithVoiceProcessing:YES] && [self startPreparedSink]) {
                playMicStartCue();
                return YES;
            }
        } @catch (NSException *exception) {
            (void)exception;
            micSinkStatus = -2;
        }
        [self teardownSink];

        @try {
            if ([self prepareSinkWithVoiceProcessing:NO] && [self startPreparedSink]) {
                playMicStartCue();
                return YES;
            }
        } @catch (NSException *exception) {
            (void)exception;
            micSinkStatus = -2;
        }
        [self teardownSink];

        if ([self startQueue]) {
            playMicStartCue();
            return YES;
        }
        return NO;
    }
}

- (BOOL)prepareSinkWithVoiceProcessing:(BOOL)enableVP {
    [self teardownSink];
    AudioDeviceID dev = defaultInputDeviceID();
    AVAudioEngine *engine = [AVAudioEngine new];
    AVAudioInputNode *input = engine.inputNode;
    if (enableVP) {
        NSError *vpErr = nil;
        BOOL vpOK = [input setVoiceProcessingEnabled:YES error:&vpErr];
        if (!vpOK || vpErr) {
            micSinkStatus = vpErr ? (int)vpErr.code : -3;
            return NO;
        }
        if (@available(macOS 14.0, *)) {
            @try {
                AVAudioVoiceProcessingOtherAudioDuckingConfiguration ducking = {
                    .enableAdvancedDucking = NO,
                    .duckingLevel = AVAudioVoiceProcessingOtherAudioDuckingLevelMin,
                };
                input.voiceProcessingOtherAudioDuckingConfiguration = ducking;
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
    }
    // Always query the input format AFTER enabling Voice Processing (VPIO may
    // change sample rate and expose multi-channel mic-array layouts).
    AVAudioFormat *format = [input outputFormatForBus:0];
    micRate = (int)format.sampleRate;
    micChannels = (int)format.channelCount;
    if (!format || format.channelCount < 1 || format.channelCount > 32 ||
        format.commonFormat != AVAudioPCMFormatFloat32 ||
        format.sampleRate < 8000 || format.sampleRate > 192000) return NO;
    // copyNative writes mono float32 at native sampleRate into DDAudioRing.
    AVAudioFormat *monoInputFormat = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32
                                                                      sampleRate:format.sampleRate
                                                                        channels:1
                                                                     interleaved:NO];
    if (!monoInputFormat) return NO;
    AVAudioConverter *converter = [[AVAudioConverter alloc] initFromFormat:monoInputFormat toFormat:self.targetFormat];
    if (!converter) return NO;
    converter.primeMethod = AVAudioConverterPrimeMethod_None;
    converter.sampleRateConverterQuality = AVAudioQualityMedium;
    UInt32 count = (UInt32)round(format.sampleRate * 0.010);
    if (!count || count > DD_RING_SIZE / 2) return NO;
    AVAudioPCMBuffer *chunk = [[AVAudioPCMBuffer alloc] initWithPCMFormat:monoInputFormat frameCapacity:count];
    AVAudioPCMBuffer *mono = [[AVAudioPCMBuffer alloc] initWithPCMFormat:self.targetFormat frameCapacity:192];
    if (!chunk || !mono) return NO;
    // Keep storage alive for as long as either the sink or the pump can use it.
    NSMutableData *storage = [NSMutableData dataWithLength:sizeof(DDAudioRing)];
    DDAudioRing *ring = (DDAudioRing *)storage.mutableBytes;
    atomic_init(&ring->write, 0);
    atomic_init(&ring->read, 0);
    bool vpFastMono = enableVP ? true : false;
    AVAudioSinkNode *sink = [[AVAudioSinkNode alloc] initWithReceiverBlock:^OSStatus(
        const AudioTimeStamp *time, AVAudioFrameCount n, const AudioBufferList *buffers) {
        (void)time;
        return copyNative(ring, n, buffers, vpFastMono);
    }];
    [engine attachNode:sink];
    [engine connect:input to:sink format:format];
    [engine prepare];

    __weak DoudiveAudioManager *weakSelf = self;
    self.configObserver = [NSNotificationCenter.defaultCenter
        addObserverForName:AVAudioEngineConfigurationChangeNotification
                    object:engine
                     queue:nil
                usingBlock:^(NSNotification *note) {
                    (void)note;
                    DoudiveAudioManager *owner = weakSelf;
                    if (owner) owner.engineNeedsRebuild = YES;
                }];
    self.engine = engine;
    self.sink = sink;
    self.nativeStorage = storage;
    self.converter = converter;
    self.chunkBuffer = chunk;
    self.monoBuffer = mono;
    self.chunkFrames = count;
    self.preparedRate = (int)format.sampleRate;
    self.preparedChannels = (int)format.channelCount;
    self.preparedDevice = dev;
    self.engineUsesVP = enableVP;
    self.engineNeedsRebuild = NO;
    self.enginePrepared = YES;
    return YES;
}

- (BOOL)startPreparedSink {
    if (!self.enginePrepared || !self.engine || !self.nativeStorage ||
        !self.converter || !self.chunkBuffer || !self.monoBuffer || !self.chunkFrames) {
        return NO;
    }
    AVAudioFormat *currentFmt = [self.engine.inputNode outputFormatForBus:0];
    if (!currentFmt || (int)currentFmt.sampleRate != self.preparedRate ||
        (int)currentFmt.channelCount != self.preparedChannels) {
        return NO;
    }
    DDAudioRing *ring = (DDAudioRing *)self.nativeStorage.mutableBytes;
    atomic_store_explicit(&ring->write, 0, memory_order_relaxed);
    atomic_store_explicit(&ring->read, 0, memory_order_relaxed);
    [self.converter reset];

    micRate = self.preparedRate;
    micChannels = self.preparedChannels;
    NSError *error = nil;
    BOOL started = [self.engine startAndReturnError:&error];
    micSinkStatus = (int)error.code;
    if (!started) return NO;
    micDriver = 1;
    self.running = YES;

    NSMutableData *storage = self.nativeStorage;
    AVAudioConverter *converter = self.converter;
    AVAudioPCMBuffer *chunk = self.chunkBuffer;
    AVAudioPCMBuffer *mono = self.monoBuffer;
    UInt32 count = self.chunkFrames;
    self.pump = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, self.conversionQueue);
    __weak DoudiveAudioManager *weakSelf = self;
    dispatch_source_set_event_handler(self.pump, ^{
        @autoreleasepool {
            DoudiveAudioManager *owner = weakSelf;
            if (!owner || !owner.running) return;
            DDAudioRing *buf = (DDAudioRing *)storage.mutableBytes;
            uint64_t r = atomic_load_explicit(&buf->read, memory_order_relaxed);
            uint64_t w = atomic_load_explicit(&buf->write, memory_order_acquire);
            while (w - r >= count && owner.running) {
                UInt32 pos = (UInt32)(r % DD_RING_SIZE);
                UInt32 first = MIN(count, DD_RING_SIZE - pos);
                float *out = chunk.floatChannelData[0];
                memcpy(out, buf->data + pos, first * sizeof(float));
                if (first < count) memcpy(out + first, buf->data, (count - first) * sizeof(float));
                chunk.frameLength = count;
                r += count;
                atomic_store_explicit(&buf->read, r, memory_order_release);
                __block BOOL supplied = NO;
                NSError *err = nil;
                mono.frameLength = 0;
                [converter convertToBuffer:mono error:&err withInputFromBlock:^AVAudioBuffer *(AVAudioPacketCount packets, AVAudioConverterInputStatus *status) {
                    (void)packets;
                    if (supplied) { *status = AVAudioConverterInputStatus_NoDataNow; return nil; }
                    *status = AVAudioConverterInputStatus_HaveData;
                    supplied = YES;
                    return chunk;
                }];
                if (err || !mono.frameLength || !owner.running) {
                    if (owner.running) micCount(&micErrors, 1);
                    continue;
                }
                const float *pcm = mono.floatChannelData[0];
                UInt32 n = MIN(mono.frameLength, (AVAudioFrameCount)192);
                DoudiveCallbacks callbacks = doudive_get_callbacks();
                if (callbacks.on_audio_pcm) callbacks.on_audio_pcm(pcm, n);
                int16_t raw[192];
                for (UInt32 i = 0; i < n; i++) raw[i] = (int16_t)(fminf(1, fmaxf(-1, pcm[i])) * 32767.f);
                doudive_capture_append_audio_pcm16(raw, n);
            }
        }
    });
    dispatch_source_set_timer(self.pump, dispatch_time(DISPATCH_TIME_NOW, 0), 5 * NSEC_PER_MSEC, 1 * NSEC_PER_MSEC);
    dispatch_resume(self.pump);
    return YES;
}

- (void)stopPumpAndEngine {
    self.running = NO;
    if (self.engine) {
        // Calling [engine stop] halts the VPIO I/O unit so macOS turns OFF the orange
        // mic indicator completely, while keeping the VPIO graph prepared for warm start.
        [self.engine stop];
    }
    if (self.pump) {
        dispatch_source_cancel(self.pump);
        dispatch_sync(self.conversionQueue, ^{});
        self.pump = nil;
    }
}

- (void)teardownSink {
    [self stopPumpAndEngine];
    if (self.configObserver) {
        [NSNotificationCenter.defaultCenter removeObserver:self.configObserver];
        self.configObserver = nil;
    }
    if (self.engine) {
        if (self.sink) {
            [self.engine detachNode:self.sink];
        }
        [self.engine reset];
    }
    self.engine = nil;
    self.sink = nil;
    self.converter = nil;
    self.chunkBuffer = nil;
    self.monoBuffer = nil;
    self.nativeStorage = nil;
    self.chunkFrames = 0;
    self.preparedRate = 0;
    self.preparedChannels = 0;
    self.preparedDevice = kAudioObjectUnknown;
    self.enginePrepared = NO;
    self.engineUsesVP = NO;
    self.engineNeedsRebuild = NO;
}

- (void)stopMic {
    @synchronized(self) {
        if (!self.running) return;
        self.running = NO;
        if (self.inputQueue) {
            AudioQueueRef queue = self.inputQueue;
            self.inputQueue = NULL;
            AudioQueueStop(queue, true);
            AudioQueueDispose(queue, true);
            return;
        }
        if (self.engineNeedsRebuild) {
            [self teardownSink];
        } else {
            [self stopPumpAndEngine];
        }
    }
}

@end

static DoudiveAudioManager *ensureAudio(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        gAudio = [[DoudiveAudioManager alloc] init];
    });
    return gAudio;
}

bool doudive_audio_prepare_idle(void) {
    @autoreleasepool {
        if (doudive_mic_permission_status() != 2) return false;
        DoudiveAudioManager *audio = ensureAudio();
        @synchronized(audio) {
            if (audio.running || audio.enginePrepared) return false;
            AudioDeviceID dev = defaultInputDeviceID();
            if (!canPrepareBuiltIn(dev)) return false;
            @try {
                // AVAudioEngine.prepare allocates the graph. Only a user gesture
                // may reach startPreparedSink or the fallback AudioQueue.
                if ([audio prepareSinkWithVoiceProcessing:YES] &&
                    !audio.engine.isRunning && !audio.engineNeedsRebuild &&
                    audio.preparedDevice == dev && defaultInputDeviceID() == dev &&
                    canPrepareBuiltIn(dev)) return true;
            } @catch (NSException *exception) {
                (void)exception;
            }
            [audio teardownSink];
            return false;
        }
    }
}

bool doudive_audio_start(void) {
    micDriver=micRate=micChannels=micQueueStatus=0;
    micSinkStatus=-1;
    return [ensureAudio() startMic];
}

void doudive_audio_stop(void) {
    [ensureAudio() stopMic];
}

int32_t doudive_mic_permission_status(void) {
    AVAuthorizationStatus st = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    if (st == AVAuthorizationStatusAuthorized) return 2;
    if (st == AVAuthorizationStatusDenied || st == AVAuthorizationStatusRestricted) return 1;
    return 0;
}

void doudive_mic_request_permission(void) {
    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
        (void)granted;
        DoudiveCallbacks cbs = doudive_get_callbacks();
        if (cbs.on_refresh_permissions) cbs.on_refresh_permissions();
    }];
}

static AVAudioPlayer *gTtsPlayer = nil;

bool doudive_tts_play_bytes(const uint8_t *bytes, size_t len) {
#ifdef DOUDIVE_DESKTOP_CHECK
    (void)bytes; (void)len;
    return false;
#else
    if (!bytes || len == 0 || len > 8 * 1024 * 1024) return false;
    if (getenv("DOUDIVE_DESKTOP_CHECK") != NULL) return false;
    if (!NSApp || !NSApp.isRunning) return false;
    NSData *audioData = [NSData dataWithBytes:bytes length:len];
    if (!audioData.length) return false;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gTtsPlayer) {
            [gTtsPlayer stop];
            gTtsPlayer = nil;
        }
        NSError *err = nil;
        AVAudioPlayer *player = [[AVAudioPlayer alloc] initWithData:audioData error:&err];
        if (!player || err) return;
        player.volume = 0.92f;
        [player prepareToPlay];
        if ([player play]) {
            gTtsPlayer = player;
        }
    });
    return true;
#endif
}

void doudive_tts_stop(void) {
#ifndef DOUDIVE_DESKTOP_CHECK
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gTtsPlayer) {
            [gTtsPlayer stop];
            gTtsPlayer = nil;
        }
    });
#endif
}

// ============================================================================
// Synthesized 48 kHz Stereo Spatial Micro-Cues (Skydive VoiceSounds parity)
// 0 = mic_start (soft rising chime), 1 = mic_stop (warm descending tap),
// 2 = ink_tick (subtle nib touch), 3 = done_chime (glass harmonic).
// Generated lazily in memory as tiny PCM WAV blobs — zero binary assets on disk.
// ============================================================================
#ifndef DOUDIVE_DESKTOP_CHECK
static NSData *DDSynthesizeCueWav48k(int32_t kind) {
    const uint32_t sr = 48000;
    double dur = (kind == 2) ? 0.045 : ((kind == 3) ? 0.14 : 0.085);
    uint32_t frames = (uint32_t)(sr * dur);
    uint32_t dataBytes = frames * 4; // stereo 16-bit PCM
    NSMutableData *wav = [NSMutableData dataWithLength:44 + dataBytes];
    uint8_t *hdr = (uint8_t *)wav.mutableBytes;
    memcpy(hdr, "RIFF", 4);
    uint32_t riffSize = 36 + dataBytes;
    memcpy(hdr + 4, &riffSize, 4);
    memcpy(hdr + 8, "WAVEfmt ", 8);
    uint32_t fmtSize = 16; uint16_t pcm = 1, ch = 2, blockAlign = 4, bits = 16;
    uint32_t byteRate = sr * 4;
    memcpy(hdr + 16, &fmtSize, 4); memcpy(hdr + 20, &pcm, 2); memcpy(hdr + 22, &ch, 2);
    memcpy(hdr + 24, &sr, 4); memcpy(hdr + 28, &byteRate, 4);
    memcpy(hdr + 32, &blockAlign, 2); memcpy(hdr + 34, &bits, 2);
    memcpy(hdr + 36, "data", 4); memcpy(hdr + 40, &dataBytes, 4);

    int16_t *out = (int16_t *)(hdr + 44);
    double f0 = (kind == 0) ? 587.33 : ((kind == 1) ? 493.88 : ((kind == 2) ? 1046.5 : 659.25));
    double f1 = (kind == 0) ? 880.00 : ((kind == 1) ? 349.23 : ((kind == 2) ? 1318.5 : 987.77));
    double amp = (kind == 2) ? 0.065 : 0.11;
    double phaseL = 0.0, phaseR = 0.0;
    for (uint32_t i = 0; i < frames; i++) {
        double u = (double)i / (double)frames;
        double env = sin(M_PI * u) * exp(-2.4 * u);
        double freq = f0 + (f1 - f0) * (u * u);
        phaseL += 2.0 * M_PI * freq / (double)sr;
        phaseR += 2.0 * M_PI * (freq * 1.003) / (double)sr; // subtle spatial stereo shimmer
        double sL = (sin(phaseL) + 0.25 * sin(phaseL * 2.0)) * env * amp;
        double sR = (sin(phaseR) + 0.25 * sin(phaseR * 2.0)) * env * amp;
        out[i * 2]     = (int16_t)fmax(-32767.0, fmin(32767.0, sL * 32767.0));
        out[i * 2 + 1] = (int16_t)fmax(-32767.0, fmin(32767.0, sR * 32767.0));
    }
    return wav;
}

static AVAudioPlayer *gCuePlayer = nil;
#endif

void doudive_audio_play_cue(int32_t cue_kind) {
#ifdef DOUDIVE_DESKTOP_CHECK
    (void)cue_kind;
#else
    if (getenv("DOUDIVE_DESKTOP_CHECK") != NULL) return;
    if (!NSApp || !NSApp.isRunning) return;
    if ([NSUserDefaults.standardUserDefaults boolForKey:@"DoudiveMuteCues"]) return;
    if (cue_kind < 0 || cue_kind > 3) return;
    static NSData *cached[4] = {nil, nil, nil, nil};
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!cached[cue_kind]) cached[cue_kind] = DDSynthesizeCueWav48k(cue_kind);
        if (!cached[cue_kind]) return;
        NSError *err = nil;
        AVAudioPlayer *p = [[AVAudioPlayer alloc] initWithData:cached[cue_kind] error:&err];
        if (!p || err) return;
        p.volume = 0.55f;
        [p prepareToPlay];
        if ([p play]) gCuePlayer = p;
    });
#endif
}
