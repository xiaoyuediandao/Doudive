// A read-only local screen signal for canvases and apps without AX text.
// Synchronous on the caller's blocking pool, never on AppKit's main thread.
#import <Foundation/Foundation.h>
#import <Vision/Vision.h>
#import <CoreGraphics/CoreGraphics.h>
#import "doudive_text.h"

bool doudive_read_text(const uint8_t *pixels, uint32_t width, uint32_t height, uint32_t stride,
                       uint8_t mode, DoudiveTextObserver observe, void *context) {
    if (!pixels || !observe || !height || !width || stride < (size_t)width * 4) return false;
    @autoreleasepool {
        CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, pixels, (size_t)height * stride, NULL);
        if (!provider) return false;
        CGColorSpaceRef rgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGImageRef image = CGImageCreate(width, height, 8, 32, stride, rgb,
            kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little, provider, NULL, false,
            kCGRenderingIntentDefault);
        CGColorSpaceRelease(rgb);
        CGDataProviderRelease(provider);
        if (!image) return false;
        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:image options:@{}];
        CGImageRelease(image);
        VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
        // Dense reports and non-interactive label hints. Revision 3 can spend tens of seconds
        // compiling ANE models on a cold launch. Leave control recognition
        // unchanged and use the system default if revision 2 is unavailable.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        if ((mode == DDTextReport || mode == DDTextMarker) && [[VNRecognizeTextRequest supportedRevisions]
                             containsIndex:VNRecognizeTextRequestRevision2]) {
            request.revision = VNRecognizeTextRequestRevision2;
        }
#pragma clang diagnostic pop
        BOOL fast = mode == DDTextLatinMarker;
        request.recognitionLevel = fast ? VNRequestTextRecognitionLevelFast : VNRequestTextRecognitionLevelAccurate;
        request.recognitionLanguages = fast ? @[@"en-US"] : @[@"zh-Hans", @"en-US"];
        // Labels and identifiers can be arbitrary. Never autocorrect codes.
        request.usesLanguageCorrection = NO;
        request.minimumTextHeight = MAX(0.006, 8.0 / height);
        if (![handler performRequests:@[request] error:NULL]) return false;
        for (VNRecognizedTextObservation *line in request.results) {
            VNRecognizedText *text = [line topCandidates:1].firstObject;
            if (!text || !text.string.length) continue;
            CGRect r = line.boundingBox;
            // Convert bottom-left unit coordinates to top-left once.
            observe(context, text.string.UTF8String, text.confidence,
                    CGRectGetMinX(r), 1 - CGRectGetMaxY(r), CGRectGetMaxX(r), 1 - CGRectGetMinY(r));
        }
        return true;
    }
}

// Two short Chinese text labels, never speech samples. Preserve tones.
// Compare caption discrepancies. This cannot grant an action or select a target.
static bool DDCheckReading(const char *left, const char *right, bool allowFinal) {
    if (!left || !right) return false;
    @autoreleasepool {
        NSString *a = [NSString stringWithUTF8String:left];
        NSString *b = [NSString stringWithUTF8String:right];
        if (!a || !b || a.length > 42 || a.length != b.length) return false;
        NSString *x = [a stringByApplyingTransform:NSStringTransformMandarinToLatin reverse:NO];
        NSString *y = [b stringByApplyingTransform:NSStringTransformMandarinToLatin reverse:NO];
        if (!x.length || !y.length) return false;
        if ([x isEqualToString:y]) return true;
        if (!allowFinal) return false;
        // A scope qualifier may suggest *another* independent review.
        // Preserve all tones and initials. At most one syllable may
        // differ in a nasal final. Never use this to pick a UI label.
        NSArray<NSString *> *a1=[x componentsSeparatedByString:@" "];
        NSArray<NSString *> *a2=[y componentsSeparatedByString:@" "];
        if (a1.count!=a2.count || a1.count!=2) return false;
        int delta=0;
        for (int i=0; i<2; ++i) {
            NSString *l=a1[i], *r=a2[i];
            if ([l isEqualToString:r]) continue;
            if (!(([l hasSuffix:@"n"] && [[l stringByAppendingString:@"g"] isEqualToString:r]) ||
                  ([r hasSuffix:@"n"] && [[r stringByAppendingString:@"g"] isEqualToString:l]))) return false;
            delta++;
        }
        return delta==1;
    }
}
bool doudive_same_reading(const char *left, const char *right) {
    return DDCheckReading(left,right,false);
}
bool doudive_review_qualifier(const char *left, const char *right) {
    return DDCheckReading(left,right,true);
}
