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
}
@property(nonatomic, strong) NSColor *ink;
- (instancetype)initWithAnnotation:(NSAttributedString *)text;
@end

@implementation DDBubbleLayer
- (instancetype)initWithAnnotation:(NSAttributedString *)text {
    if ((self = [super init])) {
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
        self.bounds = CGRectMake(0, 0, MAX(88, ceil(width) + 2 * DDBubbleInsetX),
                                 MAX(44, ceil(ink.size.height) + 30));
    }
    return self;
}
- (instancetype)initWithLayer:(id)layer {
    if ((self = [super initWithLayer:layer]) && [layer isKindOfClass:DDBubbleLayer.class]) {
        DDBubbleLayer *original = layer;
        if (original->_layout) _layout = CFRetain(original->_layout);
        _textCenter = original->_textCenter;
        _ink = original.ink;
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
    CGContextSetTextMatrix(ctx, CGAffineTransformIdentity);
    CGContextSetFillColorWithColor(ctx, self.ink.CGColor);
    CGFloat dy = CGRectGetMidY(self.bounds) - _textCenter;
    CGContextTranslateCTM(ctx, DDBubbleInsetX, round(dy * self.contentsScale) / self.contentsScale);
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
    NSColor *color = shape.lineDashPattern.count ? DDColor(DDWarning) : self.themeAccent;
    shape.strokeColor = color.CGColor;
    if ([shape.name isEqual:@"arrow"]) {
        shape.shadowColor = DDColor(DDShadow).CGColor;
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
    [card setNeedsDisplay];
}

- (CALayer *)makeSpeechBubble:(NSString *)text atPoint:(CGPoint)pt {
    if (!text || text.length == 0) return nil;
    NSFont *font = [NSFont systemFontOfSize:14.5 weight:NSFontWeightMedium];
    NSMutableParagraphStyle *para = [[NSMutableParagraphStyle alloc] init];
    para.lineSpacing = 4.5;
    NSDictionary *attrs = @{ NSFontAttributeName: font, NSParagraphStyleAttributeName: para,
                             (__bridge NSString *)kCTForegroundColorFromContextAttributeName: @YES };
    NSAttributedString *annotation = [[NSAttributedString alloc] initWithString:text attributes:attrs];
    DDBubbleLayer *card = [[DDBubbleLayer alloc] initWithAnnotation:annotation];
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
        if ([other.name isEqual:@"spotlight"] || [other.name isEqual:@"ripple"]) continue;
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
static uint64_t gAnnotationEpoch = 0;

// Schedules a clean 0.35s fade-out & removal 10 seconds after the last annotation in a batch so
// screen annotations never accumulate into permanent clutter across turns or app switches.
static void DDScheduleAnnotationAutoFade(void) {
    if (!gOverlayView) return;
    uint64_t epoch = ++gAnnotationEpoch;
    [gOverlayView.annotationsRoot removeAnimationForKey:@"dd_auto_fade"];
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    gOverlayView.annotationsRoot.opacity = 1.0f;
    [CATransaction commit];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(10.0 * NSEC_PER_SEC)),
                   dispatch_get_main_queue(), ^{
        if (!gOverlayView || gAnnotationEpoch != epoch) return;
        if (gOverlayView.annotationsRoot.sublayers.count == 0) return;
        CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
        fade.fromValue = @(1.0f);
        fade.toValue = @(0.0f);
        fade.duration = 0.35;
        fade.fillMode = kCAFillModeForwards;
        fade.removedOnCompletion = NO;
        [gOverlayView.annotationsRoot addAnimation:fade forKey:@"dd_auto_fade"];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.38 * NSEC_PER_SEC)),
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

void doudive_overlay_move_cursor(double lx, double ly, bool visible) {
    // Skip redundant main-queue dispatches when hiding an already-hidden cursor.
    if (!visible && !atomic_load_explicit(&gOverlayCursorVisible, memory_order_acquire)) return;
    atomic_store_explicit(&gOverlayCursorVisible, visible, memory_order_release);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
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
        gOverlayView.cursorLayer.position = CGPointMake(lx + 15, ly + 15);
        [CATransaction commit];
    });
}

void doudive_overlay_click_ripple(double lx, double ly) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CAShapeLayer *ring = [CAShapeLayer layer];
        CGFloat r = 22;
        ring.frame = CGRectMake(lx - r, ly - r, r * 2, r * 2);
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

void doudive_overlay_add_circle(double lx, double ly, double radius, const char *label) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CGFloat r = MAX(18.0, MIN(radius, 140.0));
        CAShapeLayer *circle = [CAShapeLayer layer];
        circle.frame = CGRectMake(lx - r, ly - r, r * 2, r * 2);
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
    CGPathRef p = CGPathCreateWithRoundedRect(box.bounds, 10, 10, NULL);
    box.path = p;
    CGPathRelease(p);
    box.lineWidth = 2.6;
    if (dashed) box.lineDashPattern = @[@6, @4];
    [gOverlayView colorShape:box];
    [gOverlayView.annotationsRoot addSublayer:box];
    [gOverlayView addCaption:label near:frame preferBelow:NO];
    DDScheduleAnnotationAutoFade();
}

void doudive_overlay_add_box(double lx1, double ly1, double lx2, double ly2, const char *label, bool dashed_dry_run) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        DDAddBox(DDOverlayBox(lx1, ly1, lx2, ly2, 24), lbl, dashed_dry_run);
    });
}

void doudive_overlay_add_arrow(double lx1, double ly1, double lx2, double ly2, const char *label) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CAShapeLayer *arrow = [CAShapeLayer layer];
        arrow.frame = gOverlayView.bounds;
        CGMutablePathRef path = CGPathCreateMutable();
        CGPathMoveToPoint(path, NULL, lx1, ly1);
        CGPathAddLineToPoint(path, NULL, lx2, ly2);

        double angle = atan2(ly2 - ly1, lx2 - lx1);
        double headLen = 15.0;
        double a1 = angle + M_PI * 0.82;
        double a2 = angle - M_PI * 0.82;
        CGPathMoveToPoint(path, NULL, lx2, ly2);
        CGPathAddLineToPoint(path, NULL, lx2 + cos(a1) * headLen, ly2 + sin(a1) * headLen);
        CGPathMoveToPoint(path, NULL, lx2, ly2);
        CGPathAddLineToPoint(path, NULL, lx2 + cos(a2) * headLen, ly2 + sin(a2) * headLen);

        arrow.path = path;
        CGPathRelease(path);
        arrow.name = @"arrow";
        [gOverlayView colorShape:arrow];
        arrow.fillColor = NSColor.clearColor.CGColor;
        arrow.lineWidth = 3.2;
        arrow.lineCap = kCALineCapRound;
        arrow.shadowOpacity = 0.35;
        arrow.shadowRadius = 6;
        [gOverlayView.annotationsRoot addSublayer:arrow];

        [gOverlayView addCaption:lbl near:CGRectMake(lx2-18, ly2-18, 36, 36) preferBelow:ly1 < ly2];
        DDScheduleAnnotationAutoFade();
    });
}

void doudive_overlay_add_spotlight(double lx1, double ly1, double lx2, double ly2, const char *label) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CGRect focus = CGRectInset(DDOverlayBox(lx1, ly1, lx2, ly2, 36), -8, -8);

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

void doudive_overlay_add_note(double lx, double ly, const char *text) {
    NSString *txt = text ? [NSString stringWithUTF8String:text] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CALayer *badge = [gOverlayView makeSpeechBubble:txt atPoint:CGPointMake(lx, ly)];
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
    doudive_guide_clear();
    atomic_store_explicit(&gOverlayCursorVisible, false, memory_order_release);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        ++gAnnotationEpoch;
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
