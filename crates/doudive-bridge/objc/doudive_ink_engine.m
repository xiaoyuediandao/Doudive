// Skydive-grade 120Hz physical ink engine (`DDInkView` + transparent desktop overlay).
// Shared by Desktop Ink Overlay, Floating Whiteboard Windows, and Camera Homework Stage:
// - 11 tools: pen..pen7, marker/bg, eraser, selection (marching ants + move/copy/paste), text1
// - Catmull-Rom tangent smoothing + velocity-mapped pressure tapering + lift-off sharpening
// - 120Hz CADisplayLink live stroke playback (@1..@10000, default 4x) + glowing nib cursor
// - Zero-Hz idle (CADisplayLink invalidates immediately when animations settle)
// - Window-anchored tracking + spatial clustering + per-cluster hover Liquid Glass close button
// - Bidirectional human + AI co-drawing

#import "doudive_bridge.h"
#import "doudive_glass.h"
#import "doudive_ink.h"
#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stdatomic.h>

typedef struct {
    CGFloat x;
    CGFloat y;
    CGFloat w;
    CGFloat cumLen;
} DDInkSample;

@interface DDInkStroke : NSObject
@property (nonatomic, copy) NSString *strokeId;
@property (nonatomic, copy) NSString *tool; // pen..pen7, marker, bg, text1
@property (nonatomic, strong) NSColor *color;
@property (nonatomic, assign) CGFloat baseWidth;
@property (nonatomic, assign) CGFloat alpha;
@property (nonatomic, assign) BOOL isHighlighter;
@property (nonatomic, assign) BOOL isPencil;
@property (nonatomic, assign) BOOL isText;
@property (nonatomic, copy) NSString *text;
@property (nonatomic, assign) CGFloat fontSize;
@property (nonatomic, assign) NSPoint textOrigin;
@property (nonatomic, assign) CGFloat playbackSpeed; // @1..@10000, default 4.0
@property (nonatomic, assign) CGFloat drawnLength;
@property (nonatomic, assign) CGFloat totalLength;
@property (nonatomic, assign) BOOL complete;
@property (nonatomic, assign) BOOL byUser;
@property (nonatomic, assign) CGRect bounds;
@property (nonatomic, strong) NSMutableData *rawPoints; // CGPoint[]
@property (nonatomic, strong) NSMutableData *samples;   // DDInkSample[]
@end

@implementation DDInkStroke
- (instancetype)init {
    if ((self = [super init])) {
        _rawPoints = [NSMutableData data];
        _samples = [NSMutableData data];
        _playbackSpeed = 4.0;
        _alpha = 1.0;
        _baseWidth = 2.8;
        _bounds = CGRectNull;
    }
    return self;
}

- (void)rebuildSamples {
    NSUInteger count = self.rawPoints.length / sizeof(CGPoint);
    self.samples.length = 0;
    self.totalLength = 0.0;
    self.bounds = CGRectNull;
    if (count == 0) return;

    const CGPoint *pts = (const CGPoint *)self.rawPoints.bytes;
    if (count == 1) {
        DDInkSample s = { pts[0].x, pts[0].y, self.baseWidth, 0.0 };
        [self.samples appendBytes:&s length:sizeof(s)];
        self.bounds = CGRectInset(CGRectMake(pts[0].x, pts[0].y, 1, 1), -self.baseWidth, -self.baseWidth);
        return;
    }

    // Catmull-Rom spline upsampling for silky pen curves + velocity-sensitive pressure taper.
    CGFloat cum = 0.0;
    CGPoint prev = pts[0];
    CGRect bb = CGRectMake(prev.x, prev.y, 0, 0);
    BOOL isBrush = [self.tool isEqualToString:@"pen7"];
    BOOL isFine = [self.tool isEqualToString:@"pen2"];

    for (NSUInteger i = 0; i + 1 < count; i++) {
        CGPoint p0 = pts[i > 0 ? i - 1 : 0];
        CGPoint p1 = pts[i];
        CGPoint p2 = pts[i + 1];
        CGPoint p3 = pts[i + 2 < count ? i + 2 : count - 1];
        CGFloat segDist = hypot(p2.x - p1.x, p2.y - p1.y);
        NSUInteger steps = (NSUInteger)MAX(1, MIN(12, ceil(segDist / 3.5)));
        CGFloat velFactor = 1.0 / (1.0 + segDist * (isBrush ? 0.018 : (isFine ? 0.008 : 0.010)));
        CGFloat targetW = self.baseWidth * (isBrush ? (0.48 + 0.88 * velFactor) : (0.72 + 0.42 * velFactor));

        for (NSUInteger s = (i == 0 ? 0 : 1); s <= steps; s++) {
            CGFloat t = (CGFloat)s / (CGFloat)steps;
            CGFloat t2 = t * t, t3 = t2 * t;
            CGFloat x = 0.5 * ((2.0 * p1.x) + (-p0.x + p2.x) * t +
                               (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * t2 +
                               (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * t3);
            CGFloat y = 0.5 * ((2.0 * p1.y) + (-p0.y + p2.y) * t +
                               (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2 +
                               (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            CGFloat d = hypot(x - prev.x, y - prev.y);
            cum += d;
            prev = CGPointMake(x, y);
            bb = CGRectUnion(bb, CGRectMake(x, y, 0, 0));
            DDInkSample samp = { x, y, targetW, cum };
            [self.samples appendBytes:&samp length:sizeof(samp)];
        }
    }

    // Taper stroke onset and lift-off ends for authentic fountain/calligraphy ink feel.
    NSUInteger n = self.samples.length / sizeof(DDInkSample);
    DDInkSample *arr = (DDInkSample *)self.samples.mutableBytes;
    if (n >= 4 && !self.isHighlighter) {
        CGFloat taperLen = MIN(26.0, cum * 0.18);
        for (NSUInteger k = 0; k < n; k++) {
            CGFloat dStart = arr[k].cumLen;
            CGFloat dEnd = cum - arr[k].cumLen;
            CGFloat m = 1.0;
            if (taperLen > 1.0) {
                if (dStart < taperLen) m = MIN(m, 0.42 + 0.58 * (dStart / taperLen));
                if (dEnd < taperLen) m = MIN(m, 0.28 + 0.72 * (dEnd / taperLen));
            }
            arr[k].w = MAX(0.7, arr[k].w * m);
        }
    }
    self.totalLength = MAX(cum, 1.0);
    CGFloat pad = MAX(8.0, self.baseWidth * 1.6);
    self.bounds = CGRectInset(bb, -pad, -pad);
}
@end

static NSColor *DDInkParseColor(NSString *hex, NSColor *fallback) {
    if (![hex isKindOfClass:NSString.class] || !hex.length) return fallback;
    NSString *low = hex.lowercaseString;
    if ([low isEqualToString:@"red"] || [low isEqualToString:@"crimson"]) return [NSColor colorWithSRGBRed:0.94 green:0.25 blue:0.27 alpha:1.0];
    if ([low isEqualToString:@"blue"] || [low isEqualToString:@"cobalt"]) return [NSColor colorWithSRGBRed:0.16 green:0.49 blue:0.96 alpha:1.0];
    if ([low isEqualToString:@"green"] || [low isEqualToString:@"emerald"]) return [NSColor colorWithSRGBRed:0.12 green:0.72 blue:0.42 alpha:1.0];
    if ([low isEqualToString:@"yellow"] || [low isEqualToString:@"highlighter"]) return [NSColor colorWithSRGBRed:0.98 green:0.84 blue:0.16 alpha:1.0];
    if ([low isEqualToString:@"orange"] || [low isEqualToString:@"amber"]) return [NSColor colorWithSRGBRed:0.96 green:0.55 blue:0.12 alpha:1.0];
    if ([low isEqualToString:@"purple"] || [low isEqualToString:@"violet"]) return [NSColor colorWithSRGBRed:0.60 green:0.38 blue:0.96 alpha:1.0];
    if ([low isEqualToString:@"pink"]) return [NSColor colorWithSRGBRed:0.93 green:0.34 blue:0.58 alpha:1.0];
    if ([low isEqualToString:@"white"]) return NSColor.whiteColor;
    if ([low isEqualToString:@"black"]) return [NSColor colorWithSRGBRed:0.08 green:0.09 blue:0.12 alpha:1.0];
    if ([low isEqualToString:@"gray"] || [low isEqualToString:@"graphite"]) return [NSColor colorWithSRGBRed:0.38 green:0.41 blue:0.47 alpha:1.0];
    NSString *c = [hex stringByReplacingOccurrencesOfString:@"#" withString:@""];
    if (c.length != 6 && c.length != 8) return fallback;
    unsigned int v = 0;
    NSScanner *sc = [NSScanner scannerWithString:c];
    if (![sc scanHexInt:&v] || !sc.isAtEnd) return fallback;
    if (c.length == 8) {
        return [NSColor colorWithSRGBRed:((v >> 24) & 0xFF) / 255.0
                                   green:((v >> 16) & 0xFF) / 255.0
                                    blue:((v >> 8) & 0xFF) / 255.0
                                   alpha:(v & 0xFF) / 255.0];
    }
    return [NSColor colorWithSRGBRed:((v >> 16) & 0xFF) / 255.0
                               green:((v >> 8) & 0xFF) / 255.0
                                blue:(v & 0xFF) / 255.0
                               alpha:1.0];
}

static void DDInkToolDefaults(NSString *tool, BOOL darkBg, NSColor **outColor, CGFloat *outWidth,
                              CGFloat *outAlpha, BOOL *outHighlight, BOOL *outPencil) {
    NSString *t = [tool isKindOfClass:NSString.class] ? tool.lowercaseString : @"pen";
    NSColor *autoInk = darkBg ? [NSColor colorWithSRGBRed:0.96 green:0.97 blue:0.99 alpha:1.0]
                              : [NSColor colorWithSRGBRed:0.10 green:0.12 blue:0.16 alpha:1.0];
    *outColor = autoInk;
    *outWidth = 2.8;
    *outAlpha = 0.96;
    *outHighlight = NO;
    *outPencil = NO;

    if ([t isEqualToString:@"pen2"]) {
        *outWidth = 1.8;
    } else if ([t isEqualToString:@"pen3"]) {
        *outWidth = 4.6;
    } else if ([t isEqualToString:@"pen4"]) {
        *outColor = [NSColor colorWithSRGBRed:0.93 green:0.22 blue:0.25 alpha:1.0]; // Teacher grading red
        *outWidth = 3.0;
    } else if ([t isEqualToString:@"pen5"]) {
        *outColor = [NSColor colorWithSRGBRed:0.16 green:0.48 blue:0.96 alpha:1.0]; // Solution blue
        *outWidth = 2.6;
    } else if ([t isEqualToString:@"pen6"]) {
        *outColor = darkBg ? [NSColor colorWithSRGBRed:0.78 green:0.81 blue:0.86 alpha:1.0]
                           : [NSColor colorWithSRGBRed:0.32 green:0.35 blue:0.40 alpha:1.0];
        *outWidth = 2.4;
        *outAlpha = 0.82;
        *outPencil = YES;
    } else if ([t isEqualToString:@"pen7"]) {
        *outColor = [NSColor colorWithSRGBRed:0.95 green:0.46 blue:0.10 alpha:1.0]; // Brush emphasis
        *outWidth = 5.4;
    } else if ([t isEqualToString:@"marker"] || [t isEqualToString:@"bg"]) {
        *outColor = [NSColor colorWithSRGBRed:0.99 green:0.84 blue:0.18 alpha:1.0];
        *outWidth = 18.0;
        *outAlpha = 0.34;
        *outHighlight = YES;
    }
}

@interface DDInkView ()
@property (nonatomic, strong) NSMutableArray<DDInkStroke *> *strokes;
@property (nonatomic, strong) NSMutableDictionary<NSString *, DDInkStroke *> *strokeById;
@property (nonatomic, strong) CADisplayLink *displayLink;
@property (nonatomic, assign) CFTimeInterval lastTick;
@property (nonatomic, assign) BOOL nibActive;
@property (nonatomic, assign) CGPoint nibPos;
@property (nonatomic, assign) CGPoint nibPrevPos;
@property (nonatomic, strong) NSColor *nibColor;
@property (nonatomic, assign) BOOL backdropVeilOn;
@property (nonatomic, strong) NSColor *backdropVeilColor;
// Selection lasso + clipboard
@property (nonatomic, strong) NSMutableData *lassoPoints;
@property (nonatomic, assign) CGFloat antsPhase;
@property (nonatomic, strong) NSMutableArray<DDInkStroke *> *selectedStrokes;
@property (nonatomic, strong) NSMutableArray<DDInkStroke *> *inkClipboard;
// Active human stroke
@property (nonatomic, strong) DDInkStroke *activeUserStroke;
@property (nonatomic, assign) NSUInteger autoSeq;
// Cached spatial clusters invalidated on every stroke/geometry mutation (O(1) hover hit)
@property (nonatomic, assign) NSUInteger strokesGeneration;
@property (nonatomic, assign) NSUInteger clusterCacheGen;
@property (nonatomic, strong) NSArray<NSValue *> *cachedClusterRects;
@property (nonatomic, strong) NSArray<NSMutableIndexSet *> *cachedClusterGroups;
@end

@implementation DDInkView
- (BOOL)isFlipped { return YES; }

- (instancetype)initWithFrame:(NSRect)frameRect {
    if ((self = [super initWithFrame:frameRect])) {
        _strokes = [NSMutableArray array];
        _strokeById = [NSMutableDictionary dictionary];
        _lassoPoints = [NSMutableData data];
        _selectedStrokes = [NSMutableArray array];
        _inkClipboard = [NSMutableArray array];
        _userTool = @"pen4";
        _userColorHex = @"#EF4444";
        self.wantsLayer = YES;
        self.layer.backgroundColor = NSColor.clearColor.CGColor;
        _strokesGeneration = 1;
        _clusterCacheGen = 0;
    }
    return self;
}

- (void)invalidateClusterCache {
    self.strokesGeneration++;
    self.cachedClusterRects = nil;
    self.cachedClusterGroups = nil;
}

- (void)setFrameSize:(NSSize)newSize {
    NSSize oldSize = self.frame.size;
    [super setFrameSize:newSize];
    if (!NSEqualSizes(oldSize, newSize)) {
        [self invalidateClusterCache];
    }
}

- (void)dealloc {
    [_displayLink invalidate];
    _displayLink = nil;
}

- (BOOL)needsAnimation {
    if (self.lassoPoints.length >= sizeof(CGPoint) * 3) return YES;
    for (DDInkStroke *st in self.strokes) {
        if (!st.complete) return YES;
    }
    return NO;
}

- (void)ensureDisplayLink {
    if (![self needsAnimation]) {
        [self.displayLink invalidate];
        self.displayLink = nil;
        self.nibActive = NO;
        return;
    }
    if (self.displayLink || !self.window) return;
    self.lastTick = CACurrentMediaTime();
    self.displayLink = [self displayLinkWithTarget:self selector:@selector(stepAnimation:)];
    self.displayLink.preferredFrameRateRange = CAFrameRateRangeMake(60, 120, 120);
    [self.displayLink addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
}

- (void)viewDidMoveToWindow {
    [super viewDidMoveToWindow];
    if (!self.window) {
        [self.displayLink invalidate];
        self.displayLink = nil;
    } else if ([self needsAnimation]) {
        [self ensureDisplayLink];
    }
}

- (void)stepAnimation:(CADisplayLink *)link {
    CFTimeInterval now = link.targetTimestamp;
    CFTimeInterval dt = MIN(0.05, MAX(0.002, now - self.lastTick));
    self.lastTick = now;

    BOOL reduced = DDReducedMotion();
    BOOL active = NO;
    self.nibActive = NO;

    for (DDInkStroke *st in self.strokes) {
        if (st.complete) continue;
        // Default 4x speed => ~920 pt/s; @1 => 230 pt/s; @10000 => instant.
        CGFloat speed = MAX(1.0, MIN(10000.0, st.playbackSpeed));
        if (reduced || speed >= 9000.0) {
            st.drawnLength = st.totalLength;
            st.complete = YES;
            continue;
        }
        CGFloat stepLen = st.isText ? (18.0 * speed * dt) : (230.0 * speed * dt);
        st.drawnLength = MIN(st.totalLength, st.drawnLength + stepLen);
        if (st.drawnLength >= st.totalLength - 0.01) {
            st.drawnLength = st.totalLength;
            st.complete = YES;
        } else {
            active = YES;
            self.nibActive = YES;
            self.nibPrevPos = self.nibPos;
            self.nibColor = st.color;
            if (st.isText) {
                NSUInteger chars = MIN(st.text.length, (NSUInteger)ceil(st.drawnLength));
                NSString *prefix = [st.text substringToIndex:chars];
                NSFont *f = [NSFont systemFontOfSize:st.fontSize weight:NSFontWeightMedium];
                CGFloat w = [prefix sizeWithAttributes:@{NSFontAttributeName: f}].width;
                self.nibPos = CGPointMake(st.textOrigin.x + w + 2.0, st.textOrigin.y + st.fontSize * 0.55);
            } else {
                const DDInkSample *arr = (const DDInkSample *)st.samples.bytes;
                NSUInteger n = st.samples.length / sizeof(DDInkSample);
                if (n > 0) {
                    CGPoint tip = CGPointMake(arr[n - 1].x, arr[n - 1].y);
                    for (NSUInteger i = 0; i < n; i++) {
                        if (arr[i].cumLen >= st.drawnLength) {
                            tip = CGPointMake(arr[i].x, arr[i].y);
                            break;
                        }
                    }
                    self.nibPos = tip;
                }
            }
            break; // Play strokes sequentially like a real teacher's pen!
        }
    }

    if (self.lassoPoints.length >= sizeof(CGPoint) * 3) {
        self.antsPhase = fmod(self.antsPhase + dt * 28.0, 16.0);
        active = YES;
    }

    [self setNeedsDisplay:YES];
    if (!active) {
        [self.displayLink invalidate];
        self.displayLink = nil;
        self.nibActive = NO;
    }
}

- (void)eraseAtPoints:(NSArray *)pts radius:(CGFloat)radius normalized:(BOOL)norm {
    CGFloat w = MAX(1.0, NSWidth(self.bounds));
    CGFloat h = MAX(1.0, NSHeight(self.bounds));
    CGFloat r = MAX(10.0, radius);
    NSMutableIndexSet *drop = [NSMutableIndexSet indexSet];
    for (id rawPt in pts) {
        if (![rawPt isKindOfClass:NSArray.class] || [(NSArray *)rawPt count] < 2) continue;
        CGFloat ex = [rawPt[0] doubleValue];
        CGFloat ey = [rawPt[1] doubleValue];
        if (norm) { ex = ex / 1000.0 * w; ey = ey / 1000.0 * h; }
        [self.strokes enumerateObjectsUsingBlock:^(DDInkStroke *st, NSUInteger idx, BOOL *stop) {
            (void)stop;
            if ([drop containsIndex:idx]) return;
            if (!CGRectContainsPoint(CGRectInset(st.bounds, -r, -r), CGPointMake(ex, ey))) return;
            if (st.isText) {
                [drop addIndex:idx];
                return;
            }
            const DDInkSample *arr = (const DDInkSample *)st.samples.bytes;
            NSUInteger n = st.samples.length / sizeof(DDInkSample);
            for (NSUInteger k = 0; k < n; k += 2) {
                if (hypot(arr[k].x - ex, arr[k].y - ey) <= r + arr[k].w * 0.5) {
                    [drop addIndex:idx];
                    break;
                }
            }
        }];
    }
    if (drop.count > 0) {
        [drop enumerateIndexesUsingBlock:^(NSUInteger idx, BOOL *stop) {
            (void)stop;
            DDInkStroke *st = self.strokes[idx];
            if (st.strokeId) [self.strokeById removeObjectForKey:st.strokeId];
        }];
        [self.strokes removeObjectsAtIndexes:drop];
        [self invalidateClusterCache];
    }
}

- (void)selectWithLassoPoints:(NSArray *)pts normalized:(BOOL)norm {
    CGFloat w = MAX(1.0, NSWidth(self.bounds));
    CGFloat h = MAX(1.0, NSHeight(self.bounds));
    self.lassoPoints.length = 0;
    [self.selectedStrokes removeAllObjects];
    CGRect lassoBox = CGRectNull;
    for (id rawPt in pts) {
        if (![rawPt isKindOfClass:NSArray.class] || [(NSArray *)rawPt count] < 2) continue;
        CGFloat lx = [rawPt[0] doubleValue];
        CGFloat ly = [rawPt[1] doubleValue];
        if (norm) { lx = lx / 1000.0 * w; ly = ly / 1000.0 * h; }
        CGPoint p = CGPointMake(lx, ly);
        [self.lassoPoints appendBytes:&p length:sizeof(p)];
        lassoBox = CGRectUnion(lassoBox, CGRectMake(lx, ly, 0, 0));
    }
    if (CGRectIsNull(lassoBox)) return;
    for (DDInkStroke *st in self.strokes) {
        if (CGRectIntersectsRect(st.bounds, lassoBox)) {
            [self.selectedStrokes addObject:st];
        }
    }
}

- (void)translateStrokes:(NSArray<DDInkStroke *> *)list dx:(CGFloat)dx dy:(CGFloat)dy {
    for (DDInkStroke *st in list) {
        if (st.isText) {
            st.textOrigin = NSMakePoint(st.textOrigin.x + dx, st.textOrigin.y + dy);
            st.bounds = CGRectOffset(st.bounds, dx, dy);
        } else {
            NSUInteger n = st.rawPoints.length / sizeof(CGPoint);
            CGPoint *pts = (CGPoint *)st.rawPoints.mutableBytes;
            for (NSUInteger i = 0; i < n; i++) {
                pts[i].x += dx;
                pts[i].y += dy;
            }
            [st rebuildSamples];
            st.drawnLength = st.totalLength;
            st.complete = YES;
        }
    }
    if (list.count > 0) [self invalidateClusterCache];
}

- (DDInkStroke *)cloneStroke:(DDInkStroke *)src dx:(CGFloat)dx dy:(CGFloat)dy {
    DDInkStroke *copy = [[DDInkStroke alloc] init];
    copy.strokeId = [NSString stringWithFormat:@"ink_cp_%lu", (unsigned long)(++self.autoSeq)];
    copy.tool = src.tool;
    copy.color = src.color;
    copy.baseWidth = src.baseWidth;
    copy.alpha = src.alpha;
    copy.isHighlighter = src.isHighlighter;
    copy.isPencil = src.isPencil;
    copy.isText = src.isText;
    copy.text = src.text;
    copy.fontSize = src.fontSize;
    copy.textOrigin = NSMakePoint(src.textOrigin.x + dx, src.textOrigin.y + dy);
    copy.playbackSpeed = 10000.0;
    copy.rawPoints = [src.rawPoints mutableCopy];
    if (!copy.isText) {
        NSUInteger n = copy.rawPoints.length / sizeof(CGPoint);
        CGPoint *pts = (CGPoint *)copy.rawPoints.mutableBytes;
        for (NSUInteger i = 0; i < n; i++) {
            pts[i].x += dx;
            pts[i].y += dy;
        }
        [copy rebuildSamples];
        copy.drawnLength = copy.totalLength;
    } else {
        copy.totalLength = MAX(1.0, (CGFloat)copy.text.length);
        copy.drawnLength = copy.totalLength;
        copy.bounds = CGRectOffset(src.bounds, dx, dy);
    }
    copy.complete = YES;
    return copy;
}

- (NSUInteger)applyInkPayload:(NSDictionary *)payload normalizedCoords:(BOOL)normalizedCoords {
    if (![payload isKindOfClass:NSDictionary.class]) return 0;
    if ([payload[@"clear"] boolValue]) {
        [self clearAllInk:NO];
    }
    if (payload[@"bg_on"] != nil) {
        BOOL on = [payload[@"bg_on"] boolValue];
        self.backdropVeilOn = on;
        if (on) {
            NSColor *def = self.darkBackdrop
                ? [NSColor colorWithSRGBRed:0.06 green:0.08 blue:0.12 alpha:0.62]
                : [NSColor colorWithSRGBRed:0.98 green:0.98 blue:0.99 alpha:0.72];
            NSColor *c = DDInkParseColor(payload[@"bg_color"], def);
            self.backdropVeilColor = [c colorWithAlphaComponent:MIN(0.82, MAX(0.22, c.alphaComponent))];
        }
    }

    CGFloat w = MAX(1.0, NSWidth(self.bounds));
    CGFloat h = MAX(1.0, NSHeight(self.bounds));
    NSArray *ops = [payload[@"ops"] isKindOfClass:NSArray.class] ? payload[@"ops"]
                 : ([payload[@"strokes"] isKindOfClass:NSArray.class] ? payload[@"strokes"] : nil);
    NSUInteger applied = 0;
    CGFloat defaultSpeed = [payload[@"speed"] doubleValue] > 0.0 ? (CGFloat)[payload[@"speed"] doubleValue] : 4.0;

    for (id rawOp in ops) {
        if (![rawOp isKindOfClass:NSDictionary.class]) continue;
        NSDictionary *op = rawOp;
        NSString *tool = [op[@"tool"] isKindOfClass:NSString.class] ? [op[@"tool"] lowercaseString] : @"pen";
        NSString *gesture = [op[@"gesture"] isKindOfClass:NSString.class] ? [op[@"gesture"] lowercaseString] : @"stroke";
        CGFloat speed = [op[@"speed"] doubleValue] > 0.0 ? (CGFloat)[op[@"speed"] doubleValue] : defaultSpeed;

        if ([tool isEqualToString:@"eraser"]) {
            NSArray *pts = [op[@"points"] isKindOfClass:NSArray.class] ? op[@"points"] : nil;
            CGFloat rad = [op[@"width"] doubleValue] > 0.0 ? (CGFloat)[op[@"width"] doubleValue] : 22.0;
            if (pts.count) {
                [self eraseAtPoints:pts radius:rad normalized:normalizedCoords];
                applied++;
            } else if ([op[@"id"] isKindOfClass:NSString.class]) {
                DDInkStroke *st = self.strokeById[op[@"id"]];
                if (st) {
                    [self.strokeById removeObjectForKey:op[@"id"]];
                    [self.strokes removeObject:st];
                    applied++;
                }
            }
            continue;
        }

        if ([tool isEqualToString:@"bg"] && ([gesture isEqualToString:@"on"] || [gesture isEqualToString:@"off"])) {
            self.backdropVeilOn = [gesture isEqualToString:@"on"];
            if (self.backdropVeilOn) {
                NSColor *c = DDInkParseColor(op[@"color"], [NSColor colorWithSRGBRed:0.06 green:0.08 blue:0.12 alpha:0.62]);
                self.backdropVeilColor = [c colorWithAlphaComponent:0.58];
            }
            applied++;
            continue;
        }

        if ([tool isEqualToString:@"selection"]) {
            if ([gesture isEqualToString:@"copy"] || [gesture isEqualToString:@"cut"]) {
                [self.inkClipboard removeAllObjects];
                for (DDInkStroke *st in self.selectedStrokes) {
                    [self.inkClipboard addObject:[self cloneStroke:st dx:0 dy:0]];
                }
                if ([gesture isEqualToString:@"cut"]) {
                    for (DDInkStroke *st in self.selectedStrokes) {
                        if (st.strokeId) [self.strokeById removeObjectForKey:st.strokeId];
                        [self.strokes removeObject:st];
                    }
                    [self.selectedStrokes removeAllObjects];
                    self.lassoPoints.length = 0;
                }
                applied++;
            } else if ([gesture isEqualToString:@"paste"]) {
                CGFloat tx = [op[@"x"] doubleValue], ty = [op[@"y"] doubleValue];
                if (normalizedCoords) { tx = tx / 1000.0 * w; ty = ty / 1000.0 * h; }
                CGRect u = CGRectNull;
                for (DDInkStroke *st in self.inkClipboard) u = CGRectUnion(u, st.bounds);
                CGFloat dx = CGRectIsNull(u) ? 24.0 : (tx - CGRectGetMidX(u));
                CGFloat dy = CGRectIsNull(u) ? 24.0 : (ty - CGRectGetMidY(u));
                for (DDInkStroke *st in self.inkClipboard) {
                    DDInkStroke *pasted = [self cloneStroke:st dx:dx dy:dy];
                    [self.strokes addObject:pasted];
                    self.strokeById[pasted.strokeId] = pasted;
                }
                applied++;
            } else if ([gesture isEqualToString:@"move"]) {
                CGFloat dx = [op[@"dx"] doubleValue], dy = [op[@"dy"] doubleValue];
                if (normalizedCoords) { dx = dx / 1000.0 * w; dy = dy / 1000.0 * h; }
                [self translateStrokes:self.selectedStrokes dx:dx dy:dy];
                self.lassoPoints.length = 0;
                applied++;
            } else if ([gesture isEqualToString:@"off"] || [gesture isEqualToString:@"clear"]) {
                self.lassoPoints.length = 0;
                [self.selectedStrokes removeAllObjects];
                applied++;
            } else {
                NSArray *pts = [op[@"points"] isKindOfClass:NSArray.class] ? op[@"points"] : nil;
                if (pts.count >= 3) {
                    [self selectWithLassoPoints:pts normalized:normalizedCoords];
                    applied++;
                }
            }
            continue;
        }

        if ([tool isEqualToString:@"text1"]) {
            NSString *txt = [op[@"text"] isKindOfClass:NSString.class] ? op[@"text"] : @"";
            if (!txt.length) continue;
            NSString *sid = [op[@"id"] isKindOfClass:NSString.class] && [op[@"id"] length]
                ? op[@"id"] : [NSString stringWithFormat:@"ink_t_%lu", (unsigned long)(++self.autoSeq)];
            DDInkStroke *st = self.strokeById[sid] ?: [[DDInkStroke alloc] init];
            BOOL isNew = (st.strokeId == nil);
            st.strokeId = sid;
            st.tool = @"text1";
            st.isText = YES;
            st.text = txt;
            st.fontSize = [op[@"size"] doubleValue] > 6.0 ? MAX(12.0, MIN(48.0, [op[@"size"] doubleValue])) : 20.0;
            CGFloat tx = [op[@"x"] doubleValue], ty = [op[@"y"] doubleValue];
            if (normalizedCoords) { tx = tx / 1000.0 * w; ty = ty / 1000.0 * h; }
            st.textOrigin = NSMakePoint(MAX(12.0, MIN(w - 40.0, tx)), MAX(12.0, MIN(h - 24.0, ty)));
            NSColor *autoCol = self.darkBackdrop
                ? [NSColor colorWithSRGBRed:0.97 green:0.98 blue:1.0 alpha:0.98]
                : [NSColor colorWithSRGBRed:0.09 green:0.11 blue:0.15 alpha:0.96];
            st.color = DDInkParseColor(op[@"color"], autoCol);
            st.playbackSpeed = speed;
            st.totalLength = MAX(1.0, (CGFloat)txt.length);
            if (isNew) {
                st.drawnLength = (speed >= 9000.0 || DDReducedMotion()) ? st.totalLength : 0.0;
            }
            st.complete = (st.drawnLength >= st.totalLength - 0.01);
            NSFont *f = [NSFont systemFontOfSize:st.fontSize weight:NSFontWeightMedium];
            NSRect mr = [txt boundingRectWithSize:NSMakeSize(MAX(120.0, w - st.textOrigin.x - 16.0), 400.0)
                                          options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading
                                       attributes:@{NSFontAttributeName: f}];
            st.bounds = CGRectInset(CGRectMake(st.textOrigin.x, st.textOrigin.y, ceil(NSWidth(mr)), ceil(NSHeight(mr))), -8, -6);
            if (isNew) {
                [self.strokes addObject:st];
                self.strokeById[sid] = st;
            }
            applied++;
            continue;
        }

        // Standard pen..pen7 / marker / bg highlight stroke
        NSArray *pts = [op[@"points"] isKindOfClass:NSArray.class] ? op[@"points"] : nil;
        if (!pts.count) continue;
        NSString *sid = [op[@"id"] isKindOfClass:NSString.class] && [op[@"id"] length]
            ? op[@"id"] : [NSString stringWithFormat:@"ink_%lu", (unsigned long)(++self.autoSeq)];
        DDInkStroke *st = self.strokeById[sid];
        BOOL isNew = (st == nil);
        if (!st) {
            st = [[DDInkStroke alloc] init];
            st.strokeId = sid;
        }
        NSColor *defCol = nil;
        CGFloat defW = 2.8, defA = 0.96;
        BOOL isHi = NO, isPen = NO;
        DDInkToolDefaults(tool, self.darkBackdrop, &defCol, &defW, &defA, &isHi, &isPen);
        st.tool = tool;
        st.color = DDInkParseColor(op[@"color"], defCol);
        st.baseWidth = [op[@"width"] doubleValue] > 0.3 ? MAX(0.8, MIN(48.0, [op[@"width"] doubleValue])) : defW;
        st.alpha = [op[@"alpha"] doubleValue] > 0.0 ? MAX(0.08, MIN(1.0, [op[@"alpha"] doubleValue])) : defA;
        st.isHighlighter = isHi;
        st.isPencil = isPen;
        st.playbackSpeed = speed;

        BOOL append = [op[@"append"] boolValue] && !isNew;
        if (!append) {
            st.rawPoints.length = 0;
        }
        for (id rawPt in pts) {
            if (![rawPt isKindOfClass:NSArray.class] || [(NSArray *)rawPt count] < 2) continue;
            CGFloat px = [rawPt[0] doubleValue];
            CGFloat py = [rawPt[1] doubleValue];
            if (normalizedCoords) { px = px / 1000.0 * w; py = py / 1000.0 * h; }
            CGPoint p = CGPointMake(px, py);
            [st.rawPoints appendBytes:&p length:sizeof(p)];
        }
        [st rebuildSamples];
        if (isNew) {
            st.drawnLength = (speed >= 9000.0 || DDReducedMotion()) ? st.totalLength : 0.0;
            st.complete = (st.drawnLength >= st.totalLength - 0.01);
            [self.strokes addObject:st];
            self.strokeById[sid] = st;
        } else {
            // Streaming delta update: preserve already drawn progress and smoothly animate the new tail!
            st.drawnLength = MIN(st.drawnLength, st.totalLength);
            st.complete = (speed >= 9000.0 || DDReducedMotion() || st.drawnLength >= st.totalLength - 0.01);
        }
        applied++;
    }

    if (applied > 0) {
        [self invalidateClusterCache];
        [self ensureDisplayLink];
        [self setNeedsDisplay:YES];
    }
    return applied;
}

- (void)viewWillMoveToWindow:(NSWindow *)newWindow {
    if (!newWindow && self.displayLink) {
        [self.displayLink invalidate];
        self.displayLink = nil;
    }
    [super viewWillMoveToWindow:newWindow];
}

- (void)clearAllInk:(BOOL)notify {
    [self.strokes removeAllObjects];
    [self.strokeById removeAllObjects];
    [self.selectedStrokes removeAllObjects];
    [self invalidateClusterCache];
    self.lassoPoints.length = 0;
    self.backdropVeilOn = NO;
    self.nibActive = NO;
    [self.displayLink invalidate];
    self.displayLink = nil;
    [self setNeedsDisplay:YES];
    if (notify && self.onFeedback) {
        self.onFeedback(@"User cleared desktop shapes, labels and ink. Tools reset. Start with absolute coordinates.");
    }
}

- (NSUInteger)strokeCount {
    return self.strokes.count;
}

// Connected-component spatial clustering of strokes (inflated by 42pt) so hovering any cluster
// erases just that question/annotation group.
- (NSArray<NSValue *> *)computeClusterRectsWithMembers:(NSArray<NSMutableIndexSet *> **)outMembers {
    NSUInteger n = self.strokes.count;
    if (n == 0) {
        if (outMembers) *outMembers = @[];
        return @[];
    }
    if (self.clusterCacheGen == self.strokesGeneration && self.cachedClusterRects != nil) {
        if (outMembers) *outMembers = self.cachedClusterGroups;
        return self.cachedClusterRects;
    }
    NSMutableArray<NSValue *> *rects = [NSMutableArray array];
    NSMutableArray<NSMutableIndexSet *> *groups = [NSMutableArray array];
    for (NSUInteger i = 0; i < n; i++) {
        CGRect r = self.strokes[i].bounds;
        if (CGRectIsNull(r)) continue;
        NSMutableIndexSet *mergedIdx = [NSMutableIndexSet indexSet];
        CGRect cur = r;
        for (NSUInteger g = 0; g < rects.count; g++) {
            CGRect gr = [rects[g] rectValue];
            if (CGRectIntersectsRect(CGRectInset(gr, -42, -42), cur)) {
                cur = CGRectUnion(cur, gr);
                [mergedIdx addIndex:g];
            }
        }
        NSMutableIndexSet *members = [NSMutableIndexSet indexSetWithIndex:i];
        if (mergedIdx.count > 0) {
            [mergedIdx enumerateIndexesWithOptions:NSEnumerationReverse usingBlock:^(NSUInteger idx, BOOL *stop) {
                (void)stop;
                [members addIndexes:groups[idx]];
                [groups removeObjectAtIndex:idx];
                [rects removeObjectAtIndex:idx];
            }];
        }
        [rects addObject:[NSValue valueWithRect:cur]];
        [groups addObject:members];
    }
    self.cachedClusterRects = rects;
    self.cachedClusterGroups = groups;
    self.clusterCacheGen = self.strokesGeneration;
    if (outMembers) *outMembers = groups;
    return rects;
}

- (void)eraseClusterContainingPoint:(NSPoint)localPt {
    NSArray<NSMutableIndexSet *> *groups = nil;
    NSArray<NSValue *> *rects = [self computeClusterRectsWithMembers:&groups];
    for (NSUInteger g = 0; g < rects.count; g++) {
        CGRect r = [rects[g] rectValue];
        if (CGRectContainsPoint(CGRectInset(r, -28, -28), localPt)) {
            NSIndexSet *drop = groups[g];
            [drop enumerateIndexesUsingBlock:^(NSUInteger idx, BOOL *stop) {
                (void)stop;
                DDInkStroke *st = self.strokes[idx];
                if (st.strokeId) [self.strokeById removeObjectForKey:st.strokeId];
            }];
            [self.strokes removeObjectsAtIndexes:drop];
            [self invalidateClusterCache];
            [self setNeedsDisplay:YES];
            if (self.onFeedback) {
                self.onFeedback(@"Dismissed annotation.");
            }
            return;
        }
    }
}

// Human bidirectional mouse/trackpad drawing when `userDrawingEnabled` is YES.
- (void)mouseDown:(NSEvent *)event {
    if (!self.userDrawingEnabled) {
        [super mouseDown:event];
        return;
    }
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    DDInkStroke *st = [[DDInkStroke alloc] init];
    st.strokeId = [NSString stringWithFormat:@"user_ink_%lu", (unsigned long)(++self.autoSeq)];
    st.tool = self.userTool ?: @"pen4";
    NSColor *defCol = nil;
    CGFloat defW = 3.0, defA = 0.96;
    BOOL isHi = NO, isPen = NO;
    DDInkToolDefaults(st.tool, self.darkBackdrop, &defCol, &defW, &defA, &isHi, &isPen);
    st.color = DDInkParseColor(self.userColorHex, defCol);
    st.baseWidth = defW;
    st.alpha = defA;
    st.isHighlighter = isHi;
    st.isPencil = isPen;
    st.playbackSpeed = 10000.0;
    st.complete = YES;
    st.byUser = YES;
    CGPoint gp = CGPointMake(p.x, p.y);
    [st.rawPoints appendBytes:&gp length:sizeof(gp)];
    [st rebuildSamples];
    st.drawnLength = st.totalLength;
    self.activeUserStroke = st;
    [self.strokes addObject:st];
    self.strokeById[st.strokeId] = st;
    [self invalidateClusterCache];
    [self setNeedsDisplay:YES];
}

- (void)mouseDragged:(NSEvent *)event {
    if (!self.userDrawingEnabled || !self.activeUserStroke) {
        [super mouseDragged:event];
        return;
    }
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    NSUInteger n = self.activeUserStroke.rawPoints.length / sizeof(CGPoint);
    if (n > 0) {
        const CGPoint *pts = (const CGPoint *)self.activeUserStroke.rawPoints.bytes;
        if (hypot(p.x - pts[n - 1].x, p.y - pts[n - 1].y) < 1.5) return;
    }
    CGPoint gp = CGPointMake(p.x, p.y);
    [self.activeUserStroke.rawPoints appendBytes:&gp length:sizeof(gp)];
    [self.activeUserStroke rebuildSamples];
    self.activeUserStroke.drawnLength = self.activeUserStroke.totalLength;
    [self invalidateClusterCache];
    [self setNeedsDisplay:YES];
}

- (void)mouseUp:(NSEvent *)event {
    if (!self.userDrawingEnabled || !self.activeUserStroke) {
        [super mouseUp:event];
        return;
    }
    self.activeUserStroke = nil;
    if (self.onUserStrokeFinished) self.onUserStrokeFinished();
}

- (void)drawInkInContext:(CGContextRef)ctx bounds:(CGRect)bounds {
    if (self.backdropVeilOn && self.backdropVeilColor) {
        CGContextSetFillColorWithColor(ctx, self.backdropVeilColor.CGColor);
        CGContextFillRect(ctx, bounds);
    }

    for (DDInkStroke *st in self.strokes) {
        if (st.isText) {
            NSUInteger count = st.complete ? st.text.length : MIN(st.text.length, (NSUInteger)ceil(st.drawnLength));
            if (count == 0) continue;
            NSString *vis = st.text;
            if (count < st.text.length) {
                NSRange safeRange = [st.text rangeOfComposedCharacterSequenceAtIndex:count - 1];
                vis = [st.text substringToIndex:NSMaxRange(safeRange)];
            }
            NSFont *font = [NSFont systemFontOfSize:st.fontSize weight:NSFontWeightMedium];
            NSShadow *sh = [[NSShadow alloc] init];
            sh.shadowColor = [(self.darkBackdrop ? NSColor.blackColor : NSColor.whiteColor) colorWithAlphaComponent:0.55];
            sh.shadowBlurRadius = 4.0;
            sh.shadowOffset = NSMakeSize(0, -1);
            NSDictionary *attrs = @{
                NSFontAttributeName: font,
                NSForegroundColorAttributeName: st.color,
                NSShadowAttributeName: sh,
            };
            CGFloat maxW = MAX(100.0, CGRectGetWidth(bounds) - st.textOrigin.x - 16.0);
            [vis drawInRect:NSMakeRect(st.textOrigin.x, st.textOrigin.y, maxW, 400.0) withAttributes:attrs];
            continue;
        }

        NSUInteger n = st.samples.length / sizeof(DDInkSample);
        if (n == 0) continue;
        const DDInkSample *arr = (const DDInkSample *)st.samples.bytes;
        CGFloat limitLen = st.complete ? st.totalLength : st.drawnLength;
        if (limitLen <= 0.01) continue;

        CGContextSaveGState(ctx);
        NSColor *col = [st.color colorWithAlphaComponent:st.alpha];
        CGContextSetStrokeColorWithColor(ctx, col.CGColor);
        CGContextSetFillColorWithColor(ctx, col.CGColor);
        CGContextSetLineJoin(ctx, kCGLineJoinRound);
        CGContextSetLineCap(ctx, st.isHighlighter ? kCGLineCapButt : kCGLineCapRound);

        if (n == 1) {
            CGFloat r = st.baseWidth * 0.5;
            CGContextFillEllipseInRect(ctx, CGRectMake(arr[0].x - r, arr[0].y - r, r * 2, r * 2));
            CGContextRestoreGState(ctx);
            continue;
        }

        if (st.isHighlighter) {
            CGContextSetLineWidth(ctx, st.baseWidth);
            CGContextBeginPath(ctx);
            CGContextMoveToPoint(ctx, arr[0].x, arr[0].y);
            for (NSUInteger i = 1; i < n && arr[i].cumLen <= limitLen; i++) {
                CGContextAddLineToPoint(ctx, arr[i].x, arr[i].y);
            }
            CGContextStrokePath(ctx);
        } else {
            // Subtle high-contrast micro-halo on desktop dark/light mixed backgrounds.
            if (!st.isPencil) {
                CGContextSetShadowWithColor(ctx, CGSizeMake(0, 1.0), 3.0,
                    [(self.darkBackdrop ? NSColor.blackColor : NSColor.whiteColor) colorWithAlphaComponent:0.28].CGColor);
            }
            for (NSUInteger i = 1; i < n; i++) {
                if (arr[i - 1].cumLen > limitLen) break;
                CGFloat segW = (arr[i - 1].w + arr[i].w) * 0.5;
                if (st.isPencil) {
                    CGFloat jitter = ((i % 3) == 0) ? 0.84 : 1.0;
                    CGContextSetAlpha(ctx, st.alpha * jitter);
                }
                CGContextSetLineWidth(ctx, segW);
                CGContextBeginPath(ctx);
                CGContextMoveToPoint(ctx, arr[i - 1].x, arr[i - 1].y);
                CGContextAddLineToPoint(ctx, arr[i].x, arr[i].y);
                CGContextStrokePath(ctx);
            }
        }
        CGContextRestoreGState(ctx);
    }

    // Marching-ants lasso selection
    NSUInteger ln = self.lassoPoints.length / sizeof(CGPoint);
    if (ln >= 3) {
        const CGPoint *lp = (const CGPoint *)self.lassoPoints.bytes;
        CGContextSaveGState(ctx);
        CGFloat dashes[2] = { 5.0, 4.0 };
        CGContextSetLineWidth(ctx, 1.6);
        CGContextSetStrokeColorWithColor(ctx, [[NSColor whiteColor] colorWithAlphaComponent:0.92].CGColor);
        CGContextSetLineDash(ctx, self.antsPhase, dashes, 2);
        CGContextBeginPath(ctx);
        CGContextMoveToPoint(ctx, lp[0].x, lp[0].y);
        for (NSUInteger i = 1; i < ln; i++) CGContextAddLineToPoint(ctx, lp[i].x, lp[i].y);
        CGContextClosePath(ctx);
        CGContextStrokePath(ctx);

        CGContextSetStrokeColorWithColor(ctx, [DDAccent() colorWithAlphaComponent:0.92].CGColor);
        CGContextSetLineDash(ctx, self.antsPhase + 4.5, dashes, 2);
        CGContextBeginPath(ctx);
        CGContextMoveToPoint(ctx, lp[0].x, lp[0].y);
        for (NSUInteger i = 1; i < ln; i++) CGContextAddLineToPoint(ctx, lp[i].x, lp[i].y);
        CGContextClosePath(ctx);
        CGContextStrokePath(ctx);
        CGContextRestoreGState(ctx);
    }

    // Glowing live nib cursor (`DDInkCursor`) during active stroke playback
    if (self.nibActive && self.nibColor) {
        CGContextSaveGState(ctx);
        NSColor *glow = [self.nibColor colorWithAlphaComponent:0.42];
        CGContextSetFillColorWithColor(ctx, glow.CGColor);
        CGContextFillEllipseInRect(ctx, CGRectMake(self.nibPos.x - 10, self.nibPos.y - 10, 20, 20));
        CGContextSetFillColorWithColor(ctx, NSColor.whiteColor.CGColor);
        CGContextFillEllipseInRect(ctx, CGRectMake(self.nibPos.x - 3.5, self.nibPos.y - 3.5, 7, 7));
        CGContextSetStrokeColorWithColor(ctx, self.nibColor.CGColor);
        CGContextSetLineWidth(ctx, 1.8);
        CGContextStrokeEllipseInRect(ctx, CGRectMake(self.nibPos.x - 4.5, self.nibPos.y - 4.5, 9, 9));
        CGContextRestoreGState(ctx);
    }
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    CGContextRef ctx = NSGraphicsContext.currentContext.CGContext;
    if (!ctx) return;
    [self drawInkInContext:ctx bounds:self.bounds];
}

- (NSImage *)renderCompositeImageWithBackdrop:(NSImage *)backdrop {
    NSSize sz = self.bounds.size;
    if (sz.width < 2 || sz.height < 2) return nil;
    NSImage *img = [[NSImage alloc] initWithSize:sz];
    [img lockFocusFlipped:YES];
    if (backdrop) {
        [backdrop drawInRect:NSMakeRect(0, 0, sz.width, sz.height)
                    fromRect:NSZeroRect
                   operation:NSCompositingOperationSourceOver
                    fraction:1.0
              respectFlipped:YES
                       hints:nil];
    }
    CGContextRef ctx = NSGraphicsContext.currentContext.CGContext;
    if (ctx) {
        [self drawInkInContext:ctx bounds:NSMakeRect(0, 0, sz.width, sz.height)];
    }
    [img unlockFocus];
    return img;
}
@end

// ============================================================================
// Desktop Transparent Ink Overlay Singleton (Window-Anchored + Cluster Hover Close)
// ============================================================================

static NSPanel *gInkOverlayWin = nil;
static DDInkView *gInkOverlayView = nil;
static NSPanel *gInkClusterClosePanel = nil;
static NSPoint gInkHoveredClusterCenter = {0, 0};
static id gInkHoverMonitor = nil;
static id gInkAppSwitchObserver = nil;
static uint32_t gInkAttachedWinId = 0;
static NSString *gInkAttachedBundle = nil;
static CGPoint gInkDisplayOrigin = {0, 0};
static _Atomic(uint64_t) gInkReceiptSeq = 1;

void DDInkEmitFeedback(NSString *message) {
    if (!message.length) return;
    DoudiveCallbacks cbs = doudive_get_callbacks();
    if (cbs.on_canvas_feedback) {
        cbs.on_canvas_feedback(message.UTF8String);
    }
}

@interface DDInkCloseTarget : NSObject
@end
@implementation DDInkCloseTarget
- (void)onCloseCluster:(id)sender {
    (void)sender;
    if (!gInkOverlayView) return;
    BOOL clearAll = (NSEvent.modifierFlags & NSEventModifierFlagOption) != 0;
    if (clearAll) {
        [gInkOverlayView clearAllInk:YES];
    } else {
        [gInkOverlayView eraseClusterContainingPoint:gInkHoveredClusterCenter];
    }
    [gInkClusterClosePanel orderOut:nil];
}
@end
static DDInkCloseTarget *gInkCloseTarget = nil;

static void DDInkEnsureOverlayWindow(double dispOx, double dispOy, double dispW, double dispH) {
    NSScreen *target = NSScreen.mainScreen ?: NSScreen.screens.firstObject;
    NSScreen *primary = NSScreen.screens.firstObject ?: target;
    CGFloat primaryTop = primary ? NSMaxY(primary.frame) : 900.0;
    CGPoint mid = CGPointMake(dispOx + MAX(1.0, dispW) * 0.5, dispOy + MAX(1.0, dispH) * 0.5);
    for (NSScreen *s in NSScreen.screens) {
        CGFloat topY = primaryTop - NSMaxY(s.frame);
        CGRect r = CGRectMake(s.frame.origin.x, topY, s.frame.size.width, s.frame.size.height);
        if (CGRectContainsPoint(r, mid)) { target = s; break; }
    }
    NSRect sf = target ? target.frame : NSMakeRect(0, 0, 1440, 900);
    gInkDisplayOrigin = CGPointMake(sf.origin.x, primaryTop - NSMaxY(sf));

    if (!gInkOverlayWin) {
        gInkOverlayWin = [[NSPanel alloc] initWithContentRect:sf
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
              backing:NSBackingStoreBuffered defer:NO];
        gInkOverlayWin.backgroundColor = NSColor.clearColor;
        gInkOverlayWin.opaque = NO;
        gInkOverlayWin.hasShadow = NO;
        gInkOverlayWin.ignoresMouseEvents = YES;
        gInkOverlayWin.hidesOnDeactivate = NO;
        gInkOverlayWin.level = NSFloatingWindowLevel + 1;
        gInkOverlayWin.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                                          | NSWindowCollectionBehaviorFullScreenAuxiliary
                                          | NSWindowCollectionBehaviorIgnoresCycle;
        gInkOverlayView = [[DDInkView alloc] initWithFrame:NSMakeRect(0, 0, NSWidth(sf), NSHeight(sf))];
        gInkOverlayView.onFeedback = ^(NSString *msg) { DDInkEmitFeedback(msg); };
        gInkOverlayWin.contentView = gInkOverlayView;
    } else if (!NSEqualRects(gInkOverlayWin.frame, sf)) {
        [gInkOverlayWin setFrame:sf display:NO];
        gInkOverlayView.frame = NSMakeRect(0, 0, NSWidth(sf), NSHeight(sf));
    }
    if (!gInkOverlayWin.visible) [gInkOverlayWin orderFrontRegardless];

    if (!gInkClusterClosePanel) {
        gInkCloseTarget = [[DDInkCloseTarget alloc] init];
        gInkClusterClosePanel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 28, 28)
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
              backing:NSBackingStoreBuffered defer:NO];
        gInkClusterClosePanel.backgroundColor = NSColor.clearColor;
        gInkClusterClosePanel.opaque = NO;
        gInkClusterClosePanel.hasShadow = !DDHasNativeLiquidGlass();
        gInkClusterClosePanel.hidesOnDeactivate = NO;
        gInkClusterClosePanel.level = NSFloatingWindowLevel + 4;
        gInkClusterClosePanel.appearance = [NSAppearance appearanceNamed:NSAppearanceNameVibrantDark];
        gInkClusterClosePanel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                                                 | NSWindowCollectionBehaviorFullScreenAuxiliary
                                                 | NSWindowCollectionBehaviorIgnoresCycle;
        // Single-layer circular Liquid Glass close control (1:1 Skydive `GlassCloseSurface`, no double circle).
        NSButton *btn = [[NSButton alloc] initWithFrame:NSMakeRect(0, 0, 28, 28)];
        btn.bordered = NO;
        NSImage *img = [NSImage imageWithSystemSymbolName:@"xmark" accessibilityDescription:@"清除此块墨水（按住 Option 清空全部）"];
        NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration configurationWithPointSize:11.5 weight:NSFontWeightSemibold];
        btn.image = [img imageWithSymbolConfiguration:cfg] ?: img;
        btn.imagePosition = NSImageOnly;
        btn.contentTintColor = [NSColor colorWithWhite:1.0 alpha:0.94];
        btn.toolTip = @"清除此块墨水（按住 Option 清空全部）";
        [btn setAccessibilityLabel:@"清除此块墨水（按住 Option 清空全部）"];
        btn.target = gInkCloseTarget;
        btn.action = @selector(onCloseCluster:);
        gInkClusterClosePanel.contentView = DDMakeLiquidGlassContainer(NSMakeRect(0, 0, 28, 28), 14.0, YES, btn, YES);
    }

    if (!gInkHoverMonitor) {
        gInkHoverMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskMouseMoved handler:^(NSEvent *ev) {
            (void)ev;
            if (!gInkOverlayView || !gInkOverlayWin.visible || gInkOverlayView.strokeCount == 0) {
                if (gInkClusterClosePanel.visible) [gInkClusterClosePanel orderOut:nil];
                return;
            }
            NSPoint mAppKit = NSEvent.mouseLocation;
            NSScreen *p = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
            CGFloat pTop = p ? NSMaxY(p.frame) : 900.0;
            NSPoint local = NSMakePoint(mAppKit.x - gInkDisplayOrigin.x, (pTop - mAppKit.y) - gInkDisplayOrigin.y);
            if (gInkClusterClosePanel.visible && NSPointInRect(mAppKit, NSInsetRect(gInkClusterClosePanel.frame, -14, -14))) {
                return;
            }
            NSArray<NSValue *> *clusters = [gInkOverlayView computeClusterRectsWithMembers:nil];
            for (NSValue *v in clusters) {
                CGRect r = [v rectValue];
                if (CGRectContainsPoint(CGRectInset(r, -26, -26), local)) {
                    gInkHoveredClusterCenter = NSMakePoint(CGRectGetMidX(r), CGRectGetMidY(r));
                    CGFloat bx = gInkDisplayOrigin.x + MIN(NSWidth(gInkOverlayView.bounds) - 34.0, CGRectGetMaxX(r) + 4.0);
                    CGFloat byTop = gInkDisplayOrigin.y + MAX(44.0, CGRectGetMinY(r) - 10.0);
                    NSPoint origin = NSMakePoint(bx, pTop - (byTop + 28.0));
                    [gInkClusterClosePanel setFrameOrigin:origin];
                    if (!gInkClusterClosePanel.visible) [gInkClusterClosePanel orderFrontRegardless];
                    return;
                }
            }
            if (gInkClusterClosePanel.visible) [gInkClusterClosePanel orderOut:nil];
        }];
    }

    if (!gInkAppSwitchObserver) {
        gInkAppSwitchObserver = [NSWorkspace.sharedWorkspace.notificationCenter
            addObserverForName:NSWorkspaceDidActivateApplicationNotification
                        object:nil
                         queue:NSOperationQueue.mainQueue
                    usingBlock:^(NSNotification *n) {
            if (!gInkAttachedBundle.length || !gInkOverlayWin || gInkOverlayView.strokeCount == 0) return;
            NSRunningApplication *app = n.userInfo[NSWorkspaceApplicationKey];
            if (!app || app.processIdentifier == getpid()) return;
            BOOL match = [app.bundleIdentifier isEqualToString:gInkAttachedBundle];
            if (match) [gInkOverlayWin orderFrontRegardless];
            else {
                [gInkOverlayWin orderOut:nil];
                [gInkClusterClosePanel orderOut:nil];
            }
        }];
    }
}

uint64_t doudive_ink_apply_json(const char *json_utf8) {
    if (!json_utf8) return 0;
    NSData *data = [NSData dataWithBytes:json_utf8 length:strlen(json_utf8)];
    NSDictionary *payload = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![payload isKindOfClass:NSDictionary.class]) return 0;
    uint64_t receipt = atomic_fetch_add(&gInkReceiptSeq, 1);

    dispatch_async(dispatch_get_main_queue(), ^{
        NSString *canvasId = [payload[@"canvas_id"] isKindOfClass:NSString.class] ? payload[@"canvas_id"] : nil;
        if (canvasId.length) {
            DDInkView *target = DDCanvasWindowFindInkView(canvasId) ?: DDCameraStageFindInkView(canvasId);
            if (target) {
                [target applyInkPayload:payload normalizedCoords:YES];
                return;
            }
        }
        double ox = [payload[@"display_origin_x"] doubleValue];
        double oy = [payload[@"display_origin_y"] doubleValue];
        double dw = [payload[@"display_width"] doubleValue];
        double dh = [payload[@"display_height"] doubleValue];
        DDInkEnsureOverlayWindow(ox, oy, dw, dh);
        gInkAttachedWinId = (uint32_t)[payload[@"attach_window_id"] unsignedIntValue];
        gInkAttachedBundle = [payload[@"attach_bundle_id"] isKindOfClass:NSString.class] ? payload[@"attach_bundle_id"] : @"";
        gInkOverlayView.darkBackdrop = payload[@"dark_bg"] ? [payload[@"dark_bg"] boolValue] : NO;
        [gInkOverlayView applyInkPayload:payload normalizedCoords:YES];
    });
    return receipt;
}

void doudive_ink_clear(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gInkOverlayView) [gInkOverlayView clearAllInk:NO];
        if (gInkClusterClosePanel) [gInkClusterClosePanel orderOut:nil];
        gInkAttachedWinId = 0;
        gInkAttachedBundle = nil;
    });
}

void doudive_ink_set_interactive(bool enabled) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gInkOverlayWin) {
            DDInkEnsureOverlayWindow(0, 0, 1440, 900);
        }
        gInkOverlayWin.ignoresMouseEvents = !enabled;
        gInkOverlayView.userDrawingEnabled = enabled;
    });
}
