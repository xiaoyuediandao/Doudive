#import "doudive_bridge.h"
#import "doudive_theme.h"
#import "doudive_placement.h"
#import <AppKit/AppKit.h>
#import <CoreText/CoreText.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stdatomic.h>

static NSColor *colorFromHex(NSString *hex, NSColor *fallback) {
    if (!hex || hex.length < 6) return fallback;
    NSString *clean = [hex stringByReplacingOccurrencesOfString:@"#" withString:@""];
    unsigned int val = 0;
    NSScanner *sc = [NSScanner scannerWithString:clean];
    if (![sc scanHexInt:&val] || !sc.isAtEnd) return fallback;
    if (clean.length == 8) {
        CGFloat r = ((val >> 24) & 0xFF) / 255.0;
        CGFloat g = ((val >> 16) & 0xFF) / 255.0;
        CGFloat b = ((val >> 8) & 0xFF) / 255.0;
        CGFloat a = (val & 0xFF) / 255.0;
        return [NSColor colorWithSRGBRed:r green:g blue:b alpha:a];
    } else if (clean.length == 6) {
        CGFloat r = ((val >> 16) & 0xFF) / 255.0;
        CGFloat g = ((val >> 8) & 0xFF) / 255.0;
        CGFloat b = (val & 0xFF) / 255.0;
        return [NSColor colorWithSRGBRed:r green:g blue:b alpha:0.96];
    }
    return fallback;
}

// Lay out once at the wrapping width. Centre the actual glyphs as one
// block, including descenders and fallback fonts, without shifting line starts.
static const CGFloat DDBubbleInsetX = 18;
@interface DDBubbleLayer : CALayer {
    CTFrameRef _layout;
    CGFloat _textCenter;
    int32_t _stepBadge;
}
@property(nonatomic, strong) NSColor *ink;
@property(nonatomic, strong) NSColor *badgeAccent;
- (instancetype)initWithAnnotation:(NSAttributedString *)text;
- (instancetype)initWithAnnotation:(NSAttributedString *)text stepBadge:(int32_t)stepBadge;
@end

@implementation DDBubbleLayer
- (instancetype)initWithAnnotation:(NSAttributedString *)text {
    return [self initWithAnnotation:text stepBadge:0];
}
- (instancetype)initWithAnnotation:(NSAttributedString *)text stepBadge:(int32_t)stepBadge {
    if ((self = [super init])) {
        _stepBadge = (stepBadge >= 1 && stepBadge <= 9) ? stepBadge : 0;
        CTFramesetterRef setter = CTFramesetterCreateWithAttributedString((__bridge CFAttributedStringRef)text);
        CGPathRef path = CGPathCreateWithRect(CGRectMake(0, 0, 340, 240), NULL);
        _layout = CTFramesetterCreateFrame(setter, CFRangeMake(0, 0), path, NULL);
        CGPathRelease(path);
        CFRelease(setter);

        CFArrayRef lines = CTFrameGetLines(_layout);
        CGRect ink = CGRectNull;
        CGFloat width = 0;
        for (CFIndex i = 0; i < CFArrayGetCount(lines); i++) {
            CTLineRef line = CFArrayGetValueAtIndex(lines, i);
            CGPoint origin;
            CTFrameGetLineOrigins(_layout, CFRangeMake(i, 1), &origin);
            CGRect box = CTLineGetImageBounds(line, NULL);
            if (!CGRectIsEmpty(box)) ink = CGRectUnion(ink, CGRectOffset(box, origin.x, origin.y));
            CGFloat advance = CTLineGetTypographicBounds(line, NULL, NULL, NULL);
            width = MAX(width, origin.x + advance - CTLineGetTrailingWhitespaceWidth(line));
        }
        if (CGRectIsNull(ink)) return nil;
        _textCenter = CGRectGetMidY(ink);
        CGFloat badgeSpace = _stepBadge > 0 ? 30.0 : 0.0;
        self.bounds = CGRectMake(0, 0, MAX(88, ceil(width) + 2 * DDBubbleInsetX + badgeSpace),
                                 MAX(44, ceil(ink.size.height) + 30));
    }
    return self;
}
- (instancetype)initWithLayer:(id)layer {
    if ((self = [super initWithLayer:layer]) && [layer isKindOfClass:DDBubbleLayer.class]) {
        DDBubbleLayer *original = layer;
        if (original->_layout) _layout = CFRetain(original->_layout);
        _textCenter = original->_textCenter;
        _stepBadge = original->_stepBadge;
        _ink = original.ink;
        _badgeAccent = original.badgeAccent;
    }
    return self;
}
- (void)dealloc { if (_layout) CFRelease(_layout); }
- (void)drawInContext:(CGContextRef)ctx {
    if (!_layout) return;
    CGContextSaveGState(ctx);
    // Core Text uses a bottom-left origin. Only flip the glyph context,
    // not the positions of all annotations in the AppKit view.
    if (self.contentsAreFlipped) {
        CGContextTranslateCTM(ctx, 0, CGRectGetHeight(self.bounds));
        CGContextScaleCTM(ctx, 1, -1);
    }
    CGFloat badgeSpace = 0.0;
    if (_stepBadge > 0) {
        CGFloat dia = 22.0;
        CGFloat bx = DDBubbleInsetX - 3.0;
        CGFloat by = round((CGRectGetMidY(self.bounds) - dia / 2.0) * self.contentsScale) / self.contentsScale;
        NSColor *accent = self.badgeAccent ?: DDAccent();
        CGContextSetFillColorWithColor(ctx, accent.CGColor);
        CGContextFillEllipseInRect(ctx, CGRectMake(bx, by, dia, dia));
        NSString *num = [NSString stringWithFormat:@"%d", _stepBadge];
        NSDictionary *numAttrs = @{
            NSFontAttributeName: [NSFont systemFontOfSize:12.5 weight:NSFontWeightBold],
            (__bridge NSString *)kCTForegroundColorAttributeName: (__bridge id)NSColor.whiteColor.CGColor,
        };
        NSAttributedString *as = [[NSAttributedString alloc] initWithString:num attributes:numAttrs];
        CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)as);
        CGRect nb = CTLineGetImageBounds(line, ctx);
        CGFloat nx = bx + (dia - CGRectGetWidth(nb)) / 2.0 - nb.origin.x;
        CGFloat ny = by + (dia - CGRectGetHeight(nb)) / 2.0 - nb.origin.y;
        CGContextSetTextMatrix(ctx, CGAffineTransformIdentity);
        CGContextSetTextPosition(ctx, nx, ny);
        CTLineDraw(line, ctx);
        CFRelease(line);
        badgeSpace = 30.0;
    }
    CGContextSetTextMatrix(ctx, CGAffineTransformIdentity);
    CGContextSetFillColorWithColor(ctx, self.ink.CGColor);
    CGFloat dy = CGRectGetMidY(self.bounds) - _textCenter;
    CGContextTranslateCTM(ctx, DDBubbleInsetX + badgeSpace, round(dy * self.contentsScale) / self.contentsScale);
    CTFrameDraw(_layout, ctx);
    CGContextRestoreGState(ctx);
}
@end

/// Top-left flipped root view so CoreGraphics (x, y) coordinates map 1:1 without Y-inversion.
@interface DoudiveOverlayView : NSView
@property (nonatomic, strong) CALayer *annotationsRoot;
@property (nonatomic, strong) CALayer *cursorLayer;
@property (nonatomic, strong) CALayer *halo;
@property (nonatomic, strong) CAShapeLayer *pointer;
@property (nonatomic, strong) CAShapeLayer *borderFlashLayer;
@property (nonatomic, strong) NSColor *themeBg;
@property (nonatomic, strong) NSColor *themeText;
@property (nonatomic, strong) NSColor *themeAccent;
@end

@implementation DoudiveOverlayView

- (BOOL)isFlipped { return YES; }

- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        self.wantsLayer = YES;
        self.layer.geometryFlipped = YES;
        self.layer.backgroundColor = NSColor.clearColor.CGColor;

        _themeBg = DDColor(DDSurface);
        _themeText = DDColor(DDInk);
        _themeAccent = DDAccent();
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(themeChanged:) name:DDThemeDidChange object:nil];

        _annotationsRoot = [CALayer layer];
        _annotationsRoot.frame = self.bounds;
        // Insert/remove cues on the next frame. Implicit transitions on
        // the entire stack delay both the new cue and dismissal of the old
        // one. Individual shapes still own their explicit pulse or fade.
        _annotationsRoot.actions = @{@"sublayers": NSNull.null};
        // The backing view already uses top-left coordinates. Flipping
        // this sublayer again mirrors every target vertically on screen.
        [self.layer addSublayer:_annotationsRoot];

        // A contrasting outline keeps the pointer legible over other apps.
        _cursorLayer = [CALayer layer];
        _cursorLayer.frame = CGRectMake(-120, -120, 42, 42);
        _cursorLayer.hidden = YES;

        CALayer *halo = [CALayer layer];
        halo.frame = CGRectMake(-6, -6, 36, 36);
        halo.cornerRadius = 18;
        _halo = halo;
        halo.borderWidth = 1.15;
        halo.shadowOffset = CGSizeZero;
        halo.shadowOpacity = .85;
        halo.shadowRadius = 9;
        CGPathRef ring = CGPathCreateWithEllipseInRect(halo.bounds,NULL);
        halo.shadowPath = ring;
        CGPathRelease(ring);
        [_cursorLayer addSublayer:halo];

        CAShapeLayer *ptr = [CAShapeLayer layer];
        CGMutablePathRef path = CGPathCreateMutable();
        // Plump friendly rounded pointer matching the cloud orb icon
        CGPathMoveToPoint(path, NULL, 5.5, 4.5);
        CGPathAddCurveToPoint(path, NULL, 3.5, 4.0, 3.0, 5.5, 3.8, 7.5);
        CGPathAddLineToPoint(path, NULL, 9.8, 22.8);
        CGPathAddCurveToPoint(path, NULL, 10.7, 25.0, 13.0, 25.0, 14.0, 22.8);
        CGPathAddLineToPoint(path, NULL, 16.5, 17.0);
        CGPathAddLineToPoint(path, NULL, 22.5, 14.2);
        CGPathAddCurveToPoint(path, NULL, 24.8, 13.2, 24.7, 10.7, 22.4, 9.9);
        CGPathCloseSubpath(path);
        ptr.path = path;
        CGPathRelease(path);
        _pointer = ptr;
        ptr.lineWidth = 2.0;
        ptr.lineJoin = kCALineJoinRound;
        ptr.shadowOpacity = 0.35;
        ptr.shadowRadius = 6.0;
        ptr.shadowOffset = CGSizeMake(0, 3);
        [_cursorLayer addSublayer:ptr];
        [self.layer addSublayer:_cursorLayer];

        // Briefly identify the locked display.
        _borderFlashLayer = [CAShapeLayer layer];
        _borderFlashLayer.frame = self.bounds;
        _borderFlashLayer.fillColor = NSColor.clearColor.CGColor;
        _borderFlashLayer.lineWidth = 5.0;
        _borderFlashLayer.opacity = 0.0;
        CGPathRef bpath = CGPathCreateWithRoundedRect(CGRectInset(self.bounds, 4, 4), 14, 14, NULL);
        _borderFlashLayer.path = bpath;
        CGPathRelease(bpath);
        [self.layer addSublayer:_borderFlashLayer];
        [self refreshColors];
    }
    return self;
}

- (void)themeChanged:(NSNotification *)note { [self refreshColors]; }
- (void)viewDidChangeEffectiveAppearance {
    [super viewDidChangeEffectiveAppearance];
    [self refreshColors];
}

// Unlike AppKit drawing, Core Animation does not re-resolve dynamic CGColors.
// Repaint the live layers in place to preserve arrow paths and animations.
- (void)refreshColors {
    if (!self.annotationsRoot) return;
    [self.effectiveAppearance performAsCurrentDrawingAppearance:^{
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        self.halo.backgroundColor = [self.themeAccent colorWithAlphaComponent:.18].CGColor;
        self.halo.borderColor = [self.themeAccent colorWithAlphaComponent:.68].CGColor;
        self.halo.shadowColor = DDColor(DDBrandDeep).CGColor;
        self.pointer.fillColor = DDColor(DDOnSignal).CGColor;
        self.pointer.strokeColor = NSColor.whiteColor.CGColor;
        self.pointer.shadowColor = DDColor(DDShadow).CGColor;
        self.borderFlashLayer.strokeColor = self.themeAccent.CGColor;
        for (CALayer *layer in self.annotationsRoot.sublayers) {
            if ([layer isKindOfClass:DDBubbleLayer.class]) {
                [self colorBubble:(DDBubbleLayer *)layer];
            } else if ([layer isKindOfClass:CAShapeLayer.class]) {
                [self colorShape:(CAShapeLayer *)layer];
            }
        }
        [CATransaction commit];
    }];
}

- (void)colorShape:(CAShapeLayer *)shape {
    if ([shape.name isEqual:@"spotlight"]) return;
    if ([shape.name isEqual:@"callout_halo"]) {
        shape.strokeColor = [self.themeBg colorWithAlphaComponent:0.96].CGColor;
        shape.fillColor = NSColor.clearColor.CGColor;
        return;
    }
    NSColor *color = shape.lineDashPattern.count ? DDColor(DDWarning) : self.themeAccent;
    shape.strokeColor = color.CGColor;
    if ([shape.name isEqual:@"arrow"]) {
        shape.shadowColor = DDColor(DDShadow).CGColor;
    } else if ([shape.name isEqual:@"callout_target"]) {
        shape.fillColor = [color colorWithAlphaComponent:.06].CGColor;
        shape.shadowColor = color.CGColor;
    } else {
        shape.fillColor = [color colorWithAlphaComponent:[shape.name isEqual:@"ripple"] ? .18 : .12].CGColor;
        if ([shape.name isEqual:@"circle"]) shape.shadowColor = color.CGColor;
    }
}

- (void)colorBubble:(DDBubbleLayer *)card {
    card.backgroundColor = self.themeBg.CGColor;
    card.borderColor = DDColor(DDBorder).CGColor;
    card.shadowColor = DDColor(DDShadow).CGColor;
    card.ink = [self.themeText colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    card.badgeAccent = self.themeAccent;
    [card setNeedsDisplay];
}

- (CALayer *)makeSpeechBubble:(NSString *)text atPoint:(CGPoint)pt {
    return [self makeSpeechBubble:text atPoint:pt stepBadge:0];
}

- (CALayer *)makeSpeechBubble:(NSString *)text atPoint:(CGPoint)pt stepBadge:(int32_t)stepBadge {
    if (!text || text.length == 0) return nil;
    NSFont *font = [NSFont systemFontOfSize:14.5 weight:NSFontWeightMedium];
    NSMutableParagraphStyle *para = [[NSMutableParagraphStyle alloc] init];
    para.lineSpacing = 4.5;
    NSDictionary *attrs = @{ NSFontAttributeName: font, NSParagraphStyleAttributeName: para,
                             (__bridge NSString *)kCTForegroundColorFromContextAttributeName: @YES };
    NSAttributedString *annotation = [[NSAttributedString alloc] initWithString:text attributes:attrs];
    DDBubbleLayer *card = [[DDBubbleLayer alloc] initWithAnnotation:annotation stepBadge:stepBadge];
    if (!card) return nil;
    CGFloat w = card.bounds.size.width, h = card.bounds.size.height;
    CGFloat x = MAX(20.0, MIN(pt.x, self.bounds.size.width - w - 20.0));
    CGFloat y = MAX(88.0, MIN(pt.y, self.bounds.size.height - h - 24.0));

    card.frame = CGRectMake(x, y, w, h);
    card.cornerRadius = 16.0;
    card.name = @"bubble";
    card.borderWidth = 0.75;
    card.shadowOpacity = 0.20;
    card.shadowRadius = 20.0;
    card.shadowOffset = CGSizeMake(0, 6);

    card.contentsScale = self.window.backingScaleFactor ?: NSScreen.mainScreen.backingScaleFactor ?: 2;
    [self.effectiveAppearance performAsCurrentDrawingAppearance:^{ [self colorBubble:card]; }];

    if(DDReducedMotion())return card;
    // Make instructions readable on the very first frame.
    CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
    fade.fromValue = @0.85;
    fade.toValue = @(1.0);
    fade.duration = 0.09;
    [card addAnimation:fade forKey:@"fadeIn"];
    return card;
}

- (NSArray<NSValue *> *)occupiedFrames {
    NSMutableArray *frames = [NSMutableArray array];
    for (CALayer *other in self.annotationsRoot.sublayers) {
        if ([other.name isEqual:@"spotlight"] || [other.name isEqual:@"ripple"] || [other.name isEqual:@"callout_halo"]) continue;
        CGRect avoid = [other.name isEqual:@"arrow"]
            ? CGPathGetPathBoundingBox(((CAShapeLayer *)other).path) : other.frame;
        [frames addObject:[NSValue valueWithRect:CGRectInset(avoid, -8, -8)]];
    }
    return frames;
}

- (CGFloat)coveredArea:(CGRect)frame by:(NSArray<NSValue *> *)frames {
    CGFloat area = 0;
    for (NSValue *v in frames) {
        CGRect overlap = CGRectIntersection(frame, v.rectValue);
        area += CGRectGetWidth(overlap)*CGRectGetHeight(overlap);
    }
    return area;
}

- (void)placeObstructedCard:(CALayer *)card avoiding:(NSArray<NSValue *> *)frames {
    NSRect usable = NSMakeRect(20, 88, NSWidth(self.bounds)-40, NSHeight(self.bounds)-112);
    NSRect free = DDNearestFreeRect(usable, card.frame, frames);
    if (!NSIsEmptyRect(free)) card.frame = free;
}

// Measure the actual wrapped card before choosing a side. Clamping a
// fixed offset to the display can otherwise hide the indicated control.
- (void)addCaption:(NSString *)text near:(CGRect)target preferBelow:(BOOL)below {
    CALayer *card = [self makeSpeechBubble:text atPoint:CGPointZero];
    if (!card) return;
    CGFloat w = CGRectGetWidth(card.bounds), h = CGRectGetHeight(card.bounds);
    CGFloat x = CGRectGetMidX(target)-w/2, y = CGRectGetMidY(target)-h/2;
    CGFloat above = CGRectGetMinY(target)-h-12, under = CGRectGetMaxY(target)+12;
    CGPoint choices[] = {
        {x, below ? under : above}, {x, below ? above : under},
        {CGRectGetMaxX(target)+12, y}, {CGRectGetMinX(target)-12-w, y},
    };
    NSArray *frames = [self occupiedFrames];
    CGFloat best = CGFLOAT_MAX;
    for (int i = 0; i < 4; ++i) {
        CGRect frame = CGRectMake(MAX(20, MIN(round(choices[i].x), NSWidth(self.bounds)-w-20)),
                                  MAX(88, MIN(round(choices[i].y), NSHeight(self.bounds)-h-24)), w, h);
        CGRect overlap = CGRectIntersection(frame, CGRectInset(target, -6, -6));
        CGFloat cost = [self coveredArea:frame by:frames];
        if (!CGRectIsEmpty(overlap)) cost += w*h*100 + CGRectGetWidth(overlap)*CGRectGetHeight(overlap);
        if (cost < best) {
            best = cost;
            card.frame = frame;
            if (cost == 0) break;
        }
    }
    if (best > 0) {
        NSValue *focus = [NSValue valueWithRect:CGRectInset(target,-6,-6)];
        [self placeObstructedCard:card avoiding:[frames arrayByAddingObject:focus]];
    }
    [self.annotationsRoot addSublayer:card];
}

// A summary may arrive immediately after a teaching step. Leave the
// user's instructions in place and take the first clear row below the bar.
- (void)addTip:(CALayer *)card {
    CGRect frame = card.frame;
    frame.origin.x = round((NSWidth(self.bounds)-CGRectGetWidth(frame))/2);
    NSArray *frames = [self occupiedFrames];
    CGFloat best = CGFLOAT_MAX;
    for (int i=0; i<6 && CGRectGetMaxY(frame)<=NSHeight(self.bounds)-24; i++) {
        CGFloat cost = [self coveredArea:frame by:frames];
        if (cost < best) {
            best = cost;
            card.frame = frame;
            if (cost == 0) break;
        }
        frame.origin.y += CGRectGetHeight(frame)+12;
    }
    if (best > 0) [self placeObstructedCard:card avoiding:frames];
    [self.annotationsRoot addSublayer:card];
}

@end

static NSWindow *gOverlayWin = nil;
static DoudiveOverlayView *gOverlayView = nil;
static _Atomic(bool) gOverlayCursorVisible = false;
// Each submitted annotation gets a unique receipt. Neither a previous arrow
// nor an unrelated UI callback can acknowledge a failed or cancelled mount.
static _Atomic uint64_t gAnnotationNext = 1;
static _Atomic uint64_t gAnnotationCancelledBefore = 0;
static _Atomic uint64_t gAnnotationReceipts[128];

bool doudive_annotation_mounted(uint64_t receipt) {
    return receipt && receipt >= atomic_load(&gAnnotationCancelledBefore)
        && atomic_load(&gAnnotationReceipts[receipt % 128]) == receipt;
}

static uint64_t DDQueueAnnotation(dispatch_block_t draw) {
    uint64_t receipt = atomic_fetch_add(&gAnnotationNext, 1);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView || gOverlayView.hidden
            || gOverlayView.window != gOverlayWin || receipt < atomic_load(&gAnnotationCancelledBefore)) return;
        CALayer *root = gOverlayView.annotationsRoot;
        NSUInteger count = root.sublayers.count;
        draw();
        if (gOverlayWin.visible && root.sublayers.count > count && !root.hidden && root.opacity > 0.0f && root.superlayer) {
            [gOverlayWin displayIfNeeded];
            atomic_store(&gAnnotationReceipts[receipt % 128], receipt);
        }
    });
    return receipt;
}

// AppKit global rect of the latest target and its caption, main queue only.
static NSRect gCalloutAvoid;
bool doudive_callout_avoid_rect(double rect[4]) {
    if (!NSThread.isMainThread || NSIsEmptyRect(gCalloutAvoid) ||
        !gOverlayWin.visible || !gOverlayView.annotationsRoot.sublayers.count) return false;
    rect[0] = NSMinX(gCalloutAvoid); rect[1] = NSMinY(gCalloutAvoid);
    rect[2] = NSWidth(gCalloutAvoid); rect[3] = NSHeight(gCalloutAvoid);
    return true;
}
static uint64_t gAnnotationEpoch = 0;
static id gCalloutClickMonitor = nil;
static id gCalloutAppObserver = nil;

static void DDClearCalloutMonitors(void) {
    if (gCalloutClickMonitor) {
        [NSEvent removeMonitor:gCalloutClickMonitor];
        gCalloutClickMonitor = nil;
    }
    if (gCalloutAppObserver) {
        [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:gCalloutAppObserver];
        gCalloutAppObserver = nil;
    }
}

static CGPoint DDCalloutEdge(CGRect r, CGPoint point) {
    CGFloat dx = point.x - CGRectGetMidX(r), dy = point.y - CGRectGetMidY(r);
    CGFloat w = MAX(1.0, CGRectGetWidth(r)), h = MAX(1.0, CGRectGetHeight(r));
    CGFloat scale = MAX(fabs(dx) / w, fabs(dy) / h);
    if (scale <= 0.5) return point;
    return CGPointMake(CGRectGetMidX(r) + dx / (2.0 * scale),
                       CGRectGetMidY(r) + dy / (2.0 * scale));
}

static void DDFadeOutAnnotations(uint64_t epoch) {
    if (!gOverlayView || gAnnotationEpoch != epoch) return;
    DDClearCalloutMonitors();
    if (gOverlayView.annotationsRoot.sublayers.count == 0) return;
    CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
    fade.fromValue = @(1.0f);
    fade.toValue = @(0.0f);
    fade.duration = 0.30;
    fade.fillMode = kCAFillModeForwards;
    fade.removedOnCompletion = NO;
    [gOverlayView.annotationsRoot addAnimation:fade forKey:@"dd_auto_fade"];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.33 * NSEC_PER_SEC)),
                   dispatch_get_main_queue(), ^{
        if (!gOverlayView || gAnnotationEpoch != epoch) return;
        NSArray<CALayer *> *subs = [gOverlayView.annotationsRoot.sublayers copy];
        for (CALayer *l in subs) {
            [l removeFromSuperlayer];
        }
        [gOverlayView.annotationsRoot removeAnimationForKey:@"dd_auto_fade"];
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        gOverlayView.annotationsRoot.opacity = 1.0f;
        [CATransaction commit];
    });
}

// Schedules a clean fade-out & removal after the last annotation in a batch so
// screen annotations never accumulate into permanent clutter across turns or app switches.
static void DDScheduleAnnotationAutoFade(void) {
    if (!gOverlayView) return;
    uint64_t epoch = ++gAnnotationEpoch;
    [gOverlayView.annotationsRoot removeAnimationForKey:@"dd_auto_fade"];
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    gOverlayView.annotationsRoot.opacity = 1.0f;
    [CATransaction commit];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(12.0 * NSEC_PER_SEC)),
                   dispatch_get_main_queue(), ^{
        DDFadeOutAnnotations(epoch);
    });
}

static void DDArmCalloutAutoDismiss(uint64_t epoch) {
    DDClearCalloutMonitors();
    // Brief grace window so a click right before the callout appears does not dismiss it immediately.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.45 * NSEC_PER_SEC)),
                   dispatch_get_main_queue(), ^{
        if (!gOverlayView || gAnnotationEpoch != epoch) return;
        gCalloutClickMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:
            (NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown) handler:^(NSEvent *e) {
                (void)e;
                if (gAnnotationEpoch == epoch) DDFadeOutAnnotations(epoch);
            }];
        gCalloutAppObserver = [NSWorkspace.sharedWorkspace.notificationCenter
            addObserverForName:NSWorkspaceDidActivateApplicationNotification
                        object:nil
                         queue:NSOperationQueue.mainQueue
                    usingBlock:^(NSNotification *n) {
                        (void)n;
                        if (gAnnotationEpoch == epoch) DDFadeOutAnnotations(epoch);
                    }];
    });
}

void doudive_overlay_init(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gOverlayWin) return;
        NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
        NSRect frame = primary ? primary.frame : NSMakeRect(0, 0, 1440, 900);

        NSWindow *win = [[NSWindow alloc] initWithContentRect:frame
                                                    styleMask:NSWindowStyleMaskBorderless
                                                      backing:NSBackingStoreBuffered
                                                        defer:NO];
        win.backgroundColor = NSColor.clearColor;
        win.opaque = NO;
        win.hasShadow = NO;
        win.ignoresMouseEvents = YES;
        win.level = NSScreenSaverWindowLevel;
        // ScreenCaptureKit excludes Doudive via `excludingApplications`; keeping default sharingType
        // lets the user take screenshots of annotations cleanly while AI vision stays 100% clean.
        win.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                               | NSWindowCollectionBehaviorFullScreenAuxiliary
                               | NSWindowCollectionBehaviorStationary
                               | NSWindowCollectionBehaviorIgnoresCycle;

        DoudiveOverlayView *view = [[DoudiveOverlayView alloc] initWithFrame:NSMakeRect(0, 0, frame.size.width, frame.size.height)];
        win.contentView = view;
        [win orderFrontRegardless];

        gOverlayWin = win;
        gOverlayView = view;
    });
}

// Repositions the single borderless overlay window onto whichever NSScreen contains `(lx, ly)`
// in global top-left logical coordinates (supporting multi-display & negative offsets), and
// returns the screen-local origin so callers convert `(lx, ly)` cleanly.
static CGPoint DDOverlayOriginForPoint(double lx, double ly) {
    if (!gOverlayWin || !gOverlayView) return CGPointZero;
    NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
    if (!primary) return CGPointZero;
    // Preserve custom/headless test bounds or single-display coordinates 1:1 when the point
    // already falls inside the current overlay bounds.
    if (NSScreen.screens.count <= 1 && NSPointInRect(NSMakePoint(lx, ly), gOverlayView.bounds)) {
        return CGPointZero;
    }
    CGFloat primaryTop = NSMaxY(primary.frame);
    NSPoint globalPt = NSMakePoint(lx, ly);
    NSScreen *target = primary;
    CGPoint origin = CGPointMake(NSMinX(primary.frame), 0.0);
    for (NSScreen *screen in NSScreen.screens) {
        NSRect f = screen.frame;
        CGPoint scOrigin = CGPointMake(NSMinX(f), primaryTop - NSMaxY(f));
        NSRect area = NSMakeRect(scOrigin.x, scOrigin.y, NSWidth(f), NSHeight(f));
        if (NSPointInRect(globalPt, area)) {
            target = screen;
            origin = scOrigin;
            break;
        }
    }
    if (!NSEqualRects(gOverlayWin.frame, target.frame)) {
        [gOverlayWin setFrame:target.frame display:NO];
        NSRect bounds = NSMakeRect(0, 0, NSWidth(target.frame), NSHeight(target.frame));
        gOverlayView.frame = bounds;
        gOverlayView.annotationsRoot.frame = bounds;
        gOverlayView.borderFlashLayer.frame = bounds;
    }
    return origin;
}

void doudive_overlay_move_cursor(double lx, double ly, bool visible) {
    // Skip redundant main-queue dispatches when hiding an already-hidden cursor.
    if (!visible && !atomic_load_explicit(&gOverlayCursorVisible, memory_order_acquire)) return;
    atomic_store_explicit(&gOverlayCursorVisible, visible, memory_order_release);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CGPoint orig = visible ? DDOverlayOriginForPoint(lx, ly) : CGPointZero;
        double sx = lx - orig.x, sy = ly - orig.y;
        [CATransaction begin];
        BOOL appear=visible && gOverlayView.cursorLayer.hidden;
        BOOL reduced=DDReducedMotion();
        [CATransaction setDisableActions:reduced || appear];
        [CATransaction setAnimationDuration:visible ? 0.045 : 0.14];
        if(appear && !reduced) {
            CAKeyframeAnimation *light=[CAKeyframeAnimation animationWithKeyPath:@"transform.scale"];
            light.values=@[@.6,@1.16,@1.];
            light.keyTimes=@[@0.,@.57,@1.];
            light.duration=.31;
            [gOverlayView.halo addAnimation:light forKey:@"arrival"];
        }
        gOverlayView.cursorLayer.hidden = !visible;
        gOverlayView.cursorLayer.position = CGPointMake(sx + 15, sy + 15);
        [CATransaction commit];
    });
}

void doudive_overlay_click_ripple(double lx, double ly) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CGPoint orig = DDOverlayOriginForPoint(lx, ly);
        double sx = lx - orig.x, sy = ly - orig.y;
        CAShapeLayer *ring = [CAShapeLayer layer];
        CGFloat r = 22;
        ring.frame = CGRectMake(sx - r, sy - r, r * 2, r * 2);
        CGPathRef p = CGPathCreateWithEllipseInRect(CGRectMake(0, 0, r * 2, r * 2), NULL);
        ring.path = p;
        CGPathRelease(p);
        ring.name = @"ripple";
        [gOverlayView colorShape:ring];
        ring.lineWidth = 2.2;
        ring.shadowColor=DDColor(DDBrandLight).CGColor;
        ring.shadowOffset=CGSizeZero;ring.shadowRadius=7;ring.shadowOpacity=.86;
        [gOverlayView.annotationsRoot addSublayer:ring];

        CABasicAnimation *scale = [CABasicAnimation animationWithKeyPath:@"transform.scale"];
        scale.fromValue = @(0.28);
        scale.toValue = @(1.85);
        CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
        fade.fromValue = @(0.92);
        fade.toValue = @(0.0);
        CAAnimationGroup *grp = [CAAnimationGroup animation];
        grp.animations = DDReducedMotion()?@[fade]:@[scale, fade];
        grp.duration = 0.42;
        grp.fillMode = kCAFillModeForwards;
        grp.removedOnCompletion = NO;
        [ring addAnimation:grp forKey:@"ripple"];

        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.45 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
            [ring removeFromSuperlayer];
        });
    });
}

uint64_t doudive_overlay_add_circle(double lx, double ly, double radius, const char *label) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    return DDQueueAnnotation(^{
        if (!gOverlayView) return;
        CGPoint orig = DDOverlayOriginForPoint(lx, ly);
        double sx = lx - orig.x, sy = ly - orig.y;
        CGFloat r = MAX(18.0, MIN(radius, 140.0));
        CAShapeLayer *circle = [CAShapeLayer layer];
        circle.frame = CGRectMake(sx - r, sy - r, r * 2, r * 2);
        CGPathRef p = CGPathCreateWithEllipseInRect(CGRectMake(0, 0, r * 2, r * 2), NULL);
        circle.path = p;
        CGPathRelease(p);
        circle.name = @"circle";
        [gOverlayView colorShape:circle];
        circle.lineWidth = 3.0;
        circle.shadowOpacity = 0.55;
        circle.shadowRadius = 10.0;

        CABasicAnimation *pulse = [CABasicAnimation animationWithKeyPath:@"transform.scale"];
        pulse.fromValue = @(0.95);
        pulse.toValue = @(1.07);
        pulse.duration = 0.85;
        pulse.autoreverses = YES;
        pulse.repeatCount = 2;
        if(!DDReducedMotion())[circle addAnimation:pulse forKey:@"pulse"];
        [gOverlayView.annotationsRoot addSublayer:circle];

        [gOverlayView addCaption:lbl near:circle.frame preferBelow:YES];
        DDScheduleAnnotationAutoFade();
    });
}

static CGRect DDOverlayBox(CGFloat x1, CGFloat y1, CGFloat x2, CGFloat y2, CGFloat minimum) {
    CGFloat w = MAX(fabs(x2-x1), minimum), h = MAX(fabs(y2-y1), minimum);
    return CGRectMake((x1+x2-w)/2, (y1+y2-h)/2, w, h);
}

// Called on the main queue. A spotlight and its frame must be inserted in
// the same turn, so an intervening clear cannot leave an orphaned label.
static void DDAddBox(CGRect frame, NSString *label, BOOL dashed) {
    CAShapeLayer *box = [CAShapeLayer layer];
    box.frame = frame;
    CGFloat r = MIN(10.0, floor(MIN(CGRectGetWidth(box.bounds), CGRectGetHeight(box.bounds)) * 0.5));
    CGPathRef p = CGPathCreateWithRoundedRect(box.bounds, r, r, NULL);
    box.path = p;
    CGPathRelease(p);
    box.lineWidth = 2.6;
    if (dashed) box.lineDashPattern = @[@6, @4];
    [gOverlayView colorShape:box];
    [gOverlayView.annotationsRoot addSublayer:box];
    [gOverlayView addCaption:label near:frame preferBelow:NO];
    DDScheduleAnnotationAutoFade();
}

uint64_t doudive_overlay_add_box(double lx1, double ly1, double lx2, double ly2, const char *label, bool dashed_dry_run) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    return DDQueueAnnotation(^{
        if (!gOverlayView) return;
        CGPoint orig = DDOverlayOriginForPoint((lx1 + lx2) * 0.5, (ly1 + ly2) * 0.5);
        DDAddBox(DDOverlayBox(lx1 - orig.x, ly1 - orig.y, lx2 - orig.x, ly2 - orig.y, 24), lbl, dashed_dry_run);
    });
}

uint64_t doudive_overlay_add_arrow(double lx1, double ly1, double lx2, double ly2, const char *label) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    return DDQueueAnnotation(^{
        if (!gOverlayView) return;
        CGPoint orig = DDOverlayOriginForPoint((lx1 + lx2) * 0.5, (ly1 + ly2) * 0.5);
        double sx1 = lx1 - orig.x, sy1 = ly1 - orig.y, sx2 = lx2 - orig.x, sy2 = ly2 - orig.y;
        CAShapeLayer *arrow = [CAShapeLayer layer];
        arrow.frame = gOverlayView.bounds;
        CGMutablePathRef path = CGPathCreateMutable();
        CGPathMoveToPoint(path, NULL, sx1, sy1);
        CGPathAddLineToPoint(path, NULL, sx2, sy2);

        double angle = atan2(sy2 - sy1, sx2 - sx1);
        double headLen = 15.0;
        double a1 = angle + M_PI * 0.82;
        double a2 = angle - M_PI * 0.82;
        CGPathMoveToPoint(path, NULL, sx2, sy2);
        CGPathAddLineToPoint(path, NULL, sx2 + cos(a1) * headLen, sy2 + sin(a1) * headLen);
        CGPathMoveToPoint(path, NULL, sx2, sy2);
        CGPathAddLineToPoint(path, NULL, sx2 + cos(a2) * headLen, sy2 + sin(a2) * headLen);

        arrow.path = path;
        CGPathRelease(path);
        arrow.name = @"arrow";
        [gOverlayView colorShape:arrow];
        arrow.fillColor = NSColor.clearColor.CGColor;
        arrow.lineWidth = 3.2;
        arrow.lineCap = kCALineCapRound;
        arrow.shadowOpacity = 0.35;
        arrow.shadowRadius = 6;
        if (!DDReducedMotion()) {
            CABasicAnimation *draw = [CABasicAnimation animationWithKeyPath:@"strokeEnd"];
            draw.fromValue = @(0.0);
            draw.toValue = @(1.0);
            draw.duration = 0.22;
            draw.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];
            [arrow addAnimation:draw forKey:@"drawIn"];
        }
        [gOverlayView.annotationsRoot addSublayer:arrow];

        [gOverlayView addCaption:lbl near:CGRectMake(sx2-18, sy2-18, 36, 36) preferBelow:sy1 < sy2];
        DDScheduleAnnotationAutoFade();
    });
}

// Skydive-grade callout: optional spotlight cutout, white-outlined target frame/circle,
// 8-direction collision-avoiding floating Tips pill (with optional 1-9 step badge),
// and a crisp contrast-haloed animated leader arrow shooting from the Tips pill into the target.
uint64_t doudive_overlay_add_callout(double lx1, double ly1, double lx2, double ly2, int32_t style, int32_t step_number, bool spotlight, const char *tip) {
    NSString *lbl = tip ? [NSString stringWithUTF8String:tip] : @"";
    if (!lbl.length) return 0;
    return DDQueueAnnotation(^{
        if (!gOverlayView) return;
        CGPoint orig = DDOverlayOriginForPoint((lx1 + lx2) * 0.5, (ly1 + ly2) * 0.5);
        CGRect rawTarget = DDOverlayBox(lx1 - orig.x, ly1 - orig.y, lx2 - orig.x, ly2 - orig.y, 28);
        CGRect target = CGRectInset(rawTarget, -6, -6);
        CGFloat sw = CGRectGetWidth(gOverlayView.bounds);
        CGFloat sh = CGRectGetHeight(gOverlayView.bounds);

        if (spotlight) {
            CGRect cutout = CGRectInset(target, -4, -4);
            CGFloat sr = MIN(12.0, floor(MIN(CGRectGetWidth(cutout), CGRectGetHeight(cutout)) * 0.5));
            CAShapeLayer *dim = [CAShapeLayer layer];
            dim.frame = gOverlayView.bounds;
            CGMutablePathRef sp = CGPathCreateMutable();
            CGPathAddRect(sp, NULL, gOverlayView.bounds);
            CGPathAddRoundedRect(sp, NULL, cutout, sr, sr);
            dim.path = sp;
            CGPathRelease(sp);
            dim.name = @"spotlight";
            dim.fillRule = kCAFillRuleEvenOdd;
            dim.fillColor = [[NSColor blackColor] colorWithAlphaComponent:0.36].CGColor;
            if (!DDReducedMotion()) {
                CABasicAnimation *sf = [CABasicAnimation animationWithKeyPath:@"opacity"];
                sf.fromValue = @(0.0);
                sf.toValue = @(1.0);
                sf.duration = 0.18;
                [dim addAnimation:sf forKey:@"fadeIn"];
            }
            [gOverlayView.annotationsRoot addSublayer:dim];
        }

        // 1) Target frame or circle (style: 0=frame, 1=arrow-only, 2=circle, 3=both, 4=check)
        if (style != 1) {
            BOOL circle = (style == 2 || style == 3)
                && CGRectGetWidth(target) < 1.65 * CGRectGetHeight(target)
                && CGRectGetHeight(target) < 1.65 * CGRectGetWidth(target);
            CGFloat corner = MIN(14.0, floor(MIN(CGRectGetWidth(target), CGRectGetHeight(target)) * 0.35));
            CGRect outlineRect = circle ? CGRectInset(target, -4, -4) : target;
            CGPathRef tp = circle
                ? CGPathCreateWithEllipseInRect(CGRectMake(0, 0, outlineRect.size.width, outlineRect.size.height), NULL)
                : CGPathCreateWithRoundedRect(CGRectMake(0, 0, outlineRect.size.width, outlineRect.size.height), corner, corner, NULL);

            CAShapeLayer *tHalo = [CAShapeLayer layer];
            tHalo.frame = outlineRect;
            tHalo.path = tp;
            tHalo.name = @"callout_halo";
            tHalo.lineWidth = 5.4;
            [gOverlayView colorShape:tHalo];
            [gOverlayView.annotationsRoot addSublayer:tHalo];

            CAShapeLayer *tBox = [CAShapeLayer layer];
            tBox.frame = outlineRect;
            tBox.path = tp;
            CGPathRelease(tp);
            tBox.name = @"callout_target";
            tBox.lineWidth = 2.6;
            tBox.shadowOpacity = 0.25;
            tBox.shadowRadius = 8.0;
            [gOverlayView colorShape:tBox];
            [gOverlayView.annotationsRoot addSublayer:tBox];
        }

        // 2) Build Tips pill card and place it in open space using 8-direction collision avoidance
        CALayer *card = [gOverlayView makeSpeechBubble:lbl atPoint:CGPointZero stepBadge:step_number];
        if (!card) return;
        card.cornerRadius = 18.0;
        CGFloat cw = CGRectGetWidth(card.bounds);
        CGFloat ch = CGRectGetHeight(card.bounds);
        CGFloat tx = CGRectGetMidX(target), ty = CGRectGetMidY(target);
        CGFloat gap = 52.0;
        CGFloat padX = 20.0, topMin = 88.0, padBot = 24.0;
        CGFloat sideY = MAX(topMin, MIN(ty - ch / 2.0, sh - ch - padBot));
        CGFloat sideX = MAX(padX, MIN(tx - cw / 2.0, sw - cw - padX));

        NSArray<NSValue *> *frames = [gOverlayView occupiedFrames];
        CGRect targetPad = CGRectInset(target, -10, -10);
        CGFloat best = CGFLOAT_MAX;
        CGRect bestFrame = CGRectMake(sideX, topMin, cw, ch);
        for (int i = 0; i < 8; i++) {
            BOOL side = i < 2;
            BOOL above = (i == 2 || i == 4 || i == 5);
            CGFloat dx = i >= 4 ? ((i % 2 == 0 ? 1.0 : -1.0) * (cw * 0.5 + 26.0)) : 0.0;
            CGFloat cx = side
                ? (i == 0 ? CGRectGetMaxX(target) + gap : CGRectGetMinX(target) - gap - cw)
                : MAX(padX, MIN(sideX + dx, sw - cw - padX));
            CGFloat cy = side
                ? sideY
                : (above ? CGRectGetMinY(target) - gap - ch : CGRectGetMaxY(target) + gap);
            CGRect cand = CGRectMake(round(cx), round(cy), cw, ch);
            if (CGRectGetMinX(cand) < padX || CGRectGetMinY(cand) < topMin ||
                CGRectGetMaxX(cand) > sw - padX || CGRectGetMaxY(cand) > sh - padBot) {
                continue;
            }
            CGFloat cost = i * 2.0 + [gOverlayView coveredArea:cand by:frames];
            CGRect ov = CGRectIntersection(cand, targetPad);
            if (!CGRectIsEmpty(ov)) cost += cw * ch * 100.0 + CGRectGetWidth(ov) * CGRectGetHeight(ov);
            if (cost < best) {
                best = cost;
                bestFrame = cand;
                if (cost <= i * 2.0) break;
            }
        }
        if (best >= 20.0) {
            NSArray *avoid = [frames arrayByAddingObject:[NSValue valueWithRect:targetPad]];
            NSRect usable = NSMakeRect(padX, topMin, sw - 2.0 * padX, sh - topMin - padBot);
            NSRect desired = NSMakeRect(tx - cw / 2.0, ty - ch / 2.0, cw, ch);
            NSRect free = DDNearestFreeRect(usable, desired, avoid);
            if (!NSIsEmptyRect(free)) bestFrame = free;
        }
        card.frame = bestFrame;

        // 3) Leader arrow shooting from Tips card edge straight to target edge
        CGPoint cardCenter = CGPointMake(CGRectGetMidX(bestFrame), CGRectGetMidY(bestFrame));
        CGPoint targetCenter = CGPointMake(tx, ty);
        CGPoint from = DDCalloutEdge(CGRectInset(bestFrame, -4, -4), targetCenter);
        CGPoint to = DDCalloutEdge(CGRectInset(target, -4, -4), cardCenter);

        CGMutablePathRef ap = CGPathCreateMutable();
        CGPathMoveToPoint(ap, NULL, from.x, from.y);
        CGPathAddLineToPoint(ap, NULL, to.x, to.y);
        double angle = atan2(from.y - to.y, from.x - to.x);
        double headLen = 13.0;
        CGPathMoveToPoint(ap, NULL, to.x, to.y);
        CGPathAddLineToPoint(ap, NULL, to.x + cos(angle + 0.52) * headLen, to.y + sin(angle + 0.52) * headLen);
        CGPathMoveToPoint(ap, NULL, to.x, to.y);
        CGPathAddLineToPoint(ap, NULL, to.x + cos(angle - 0.52) * headLen, to.y + sin(angle - 0.52) * headLen);

        CAShapeLayer *aHalo = [CAShapeLayer layer];
        aHalo.frame = gOverlayView.bounds;
        aHalo.path = ap;
        aHalo.name = @"callout_halo";
        aHalo.lineWidth = 5.8;
        aHalo.lineCap = kCALineCapRound;
        aHalo.lineJoin = kCALineJoinRound;
        [gOverlayView colorShape:aHalo];

        CAShapeLayer *arrow = [CAShapeLayer layer];
        arrow.frame = gOverlayView.bounds;
        arrow.path = ap;
        CGPathRelease(ap);
        arrow.name = @"arrow";
        [gOverlayView colorShape:arrow];
        arrow.fillColor = NSColor.clearColor.CGColor;
        arrow.lineWidth = 2.8;
        arrow.lineCap = kCALineCapRound;
        arrow.lineJoin = kCALineJoinRound;
        arrow.shadowOpacity = 0.28;
        arrow.shadowRadius = 5.0;

        if (!DDReducedMotion()) {
            CABasicAnimation *draw = [CABasicAnimation animationWithKeyPath:@"strokeEnd"];
            draw.fromValue = @(0.0);
            draw.toValue = @(1.0);
            draw.duration = 0.24;
            draw.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];
            [aHalo addAnimation:draw forKey:@"drawIn"];
            [arrow addAnimation:draw forKey:@"drawIn"];
        }

        [gOverlayView.annotationsRoot addSublayer:aHalo];
        [gOverlayView.annotationsRoot addSublayer:arrow];
        [gOverlayView.annotationsRoot addSublayer:card];

        CGRect reserved = CGRectUnion(target, card.frame);
        gCalloutAvoid = NSMakeRect(NSMinX(gOverlayWin.frame)+CGRectGetMinX(reserved),
            NSMaxY(gOverlayWin.frame)-CGRectGetMaxY(reserved), reserved.size.width, reserved.size.height);
        doudive_pill_avoid(tx + orig.x, ty + orig.y);
        // Subtle arrival pulse right where the leader arrow meets the target.
        doudive_overlay_click_ripple(to.x + orig.x, to.y + orig.y);
        DDScheduleAnnotationAutoFade();
        DDArmCalloutAutoDismiss(gAnnotationEpoch);
    });
}

uint64_t doudive_overlay_add_spotlight(double lx1, double ly1, double lx2, double ly2, const char *label) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    return DDQueueAnnotation(^{
        if (!gOverlayView) return;
        CGPoint orig = DDOverlayOriginForPoint((lx1 + lx2) * 0.5, (ly1 + ly2) * 0.5);
        CGRect focus = CGRectInset(DDOverlayBox(lx1 - orig.x, ly1 - orig.y, lx2 - orig.x, ly2 - orig.y, 36), -8, -8);

        CAShapeLayer *dim = [CAShapeLayer layer];
        dim.frame = gOverlayView.bounds;
        CGMutablePathRef path = CGPathCreateMutable();
        CGPathAddRect(path, NULL, gOverlayView.bounds);
        CGPathAddRoundedRect(path, NULL, focus, 12, 12);
        dim.path = path;
        CGPathRelease(path);
        dim.name = @"spotlight";
        dim.fillRule = kCAFillRuleEvenOdd;
        dim.fillColor = [[NSColor blackColor] colorWithAlphaComponent:0.42].CGColor;
        [gOverlayView.annotationsRoot addSublayer:dim];

        DDAddBox(focus, lbl, NO);
    });
}

void doudive_overlay_tip(const char *text) {
    NSString *txt = text ? [NSString stringWithUTF8String:text] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        static __weak CALayer *lastTip = nil;
        if (!gOverlayView) return;
        [lastTip removeFromSuperlayer];
        CALayer *badge = [gOverlayView makeSpeechBubble:txt atPoint:CGPointMake(0,96)];
        if (!badge) return;
        [gOverlayView addTip:badge];
        lastTip = badge;
        double delay = MIN(9.0, MAX(2.6, 1 + txt.length * 0.11));
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(delay*NSEC_PER_SEC)),dispatch_get_main_queue(), ^{
            [badge removeFromSuperlayer];
        });
    });
}

uint64_t doudive_overlay_add_note(double lx, double ly, const char *text) {
    NSString *txt = text ? [NSString stringWithUTF8String:text] : @"";
    return DDQueueAnnotation(^{
        if (!gOverlayView) return;
        CGPoint orig = DDOverlayOriginForPoint(lx, ly);
        CALayer *badge = [gOverlayView makeSpeechBubble:txt atPoint:CGPointMake(lx - orig.x, ly - orig.y)];
        if (badge) {
            [gOverlayView.annotationsRoot addSublayer:badge];
            DDScheduleAnnotationAutoFade();
        }
    });
}

void doudive_overlay_set_theme(const char *bg_hex, const char *text_hex, const char *accent_hex) {
    NSString *bg = bg_hex ? [NSString stringWithUTF8String:bg_hex] : nil;
    NSString *tx = text_hex ? [NSString stringWithUTF8String:text_hex] : nil;
    NSString *ac = accent_hex ? [NSString stringWithUTF8String:accent_hex] : nil;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        if (bg) gOverlayView.themeBg = [bg isEqual:@"auto"] ? DDColor(DDSurface) : colorFromHex(bg,gOverlayView.themeBg);
        if (tx) gOverlayView.themeText = [tx isEqual:@"auto"] ? DDColor(DDInk) : colorFromHex(tx,gOverlayView.themeText);
        if (ac) gOverlayView.themeAccent = [ac isEqual:@"auto"] ? DDAccent() : colorFromHex(ac,gOverlayView.themeAccent);
        [gOverlayView refreshColors];
    });
}

void doudive_overlay_flash_border(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CABasicAnimation *anim = [CABasicAnimation animationWithKeyPath:@"opacity"];
        anim.fromValue = @(0.85);
        anim.toValue = @(0.0);
        anim.duration = 0.55;
        [gOverlayView.borderFlashLayer addAnimation:anim forKey:@"flash"];
    });
}

void doudive_overlay_clear(void) {
    atomic_store(&gAnnotationCancelledBefore, atomic_load(&gAnnotationNext));
    doudive_guide_clear();
    doudive_skydive_canvas_clear();
    atomic_store_explicit(&gOverlayCursorVisible, false, memory_order_release);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        ++gAnnotationEpoch;
        gCalloutAvoid = NSZeroRect;
        DDClearCalloutMonitors();
        [gOverlayView.annotationsRoot removeAnimationForKey:@"dd_auto_fade"];
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        gOverlayView.annotationsRoot.opacity = 1.0f;
        [CATransaction commit];
        NSArray<CALayer *> *subs = [gOverlayView.annotationsRoot.sublayers copy];
        for (CALayer *l in subs) {
            [l removeFromSuperlayer];
        }
        gOverlayView.cursorLayer.hidden = YES;
    });
}
