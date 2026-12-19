#import "doudive_bridge.h"
#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>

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
        _annotationsRoot.geometryFlipped = YES;
        [self.layer addSublayer:_annotationsRoot];

        // A contrasting outline keeps the pointer legible over other apps.
        _cursorLayer = [CALayer layer];
        _cursorLayer.frame = CGRectMake(-120, -120, 42, 42);
        _cursorLayer.hidden = YES;

        CALayer *halo = [CALayer layer];
        halo.frame = CGRectMake(-6, -6, 36, 36);
        halo.cornerRadius = 18;
        _halo = halo;
        halo.borderWidth = 1.2;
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
        self.pointer.fillColor = DDColor(DDInk).CGColor;
        self.pointer.strokeColor = DDColor(DDSurface).CGColor;
        self.pointer.shadowColor = DDColor(DDShadow).CGColor;
        self.borderFlashLayer.strokeColor = self.themeAccent.CGColor;
        for (CALayer *layer in self.annotationsRoot.sublayers) {
            if ([layer.name isEqual:@"bubble"]) {
                [self colorBubble:layer];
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

- (void)colorBubble:(CALayer *)card {
    card.backgroundColor = self.themeBg.CGColor;
    card.borderColor = DDColor(DDBorder).CGColor;
    card.shadowColor = DDColor(DDShadow).CGColor;
    CATextLayer *label = (CATextLayer *)card.sublayers.firstObject;
    NSMutableAttributedString *text = [label.string mutableCopy];
    [text addAttribute:NSForegroundColorAttributeName
                 value:[self.themeText colorUsingColorSpace:NSColorSpace.sRGBColorSpace]
                 range:NSMakeRange(0,text.length)];
    label.string = text;
}

- (CALayer *)makeSpeechBubble:(NSString *)text atPoint:(CGPoint)pt {
    if (!text || text.length == 0) return nil;
    NSFont *font = [NSFont systemFontOfSize:14.5 weight:NSFontWeightMedium];
    CGFloat maxTextW = 340.0;
    NSMutableParagraphStyle *para = [[NSMutableParagraphStyle alloc] init];
    para.lineSpacing = 4.5;
    NSDictionary *attrs = @{ NSFontAttributeName: font, NSParagraphStyleAttributeName: para };
    NSRect measured = [text boundingRectWithSize:NSMakeSize(maxTextW, 240.0)
                                         options:(NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading)
                                      attributes:attrs];
    CGFloat padX = 18.0, padY = 13.0;
    CGFloat w = ceil(MIN(MAX(measured.size.width + padX * 2.0, 88.0), maxTextW + padX * 2.0));
    CGFloat h = ceil(measured.size.height + padY * 2.0);
    CGFloat x = MAX(20.0, MIN(pt.x, self.bounds.size.width - w - 20.0));
    CGFloat y = MAX(88.0, MIN(pt.y, self.bounds.size.height - h - 24.0));

    CALayer *card = [CALayer layer];
    card.frame = CGRectMake(x, y, w, h);
    card.cornerRadius = 16.0;
    card.name = @"bubble";
    card.borderWidth = 0.75;
    card.shadowOpacity = 0.20;
    card.shadowRadius = 20.0;
    card.shadowOffset = CGSizeMake(0, 6);

    CATextLayer *txt = [CATextLayer layer];
    txt.frame = CGRectMake(padX, padY, w - padX * 2.0, h - padY * 2.0 + 4.0);
    txt.contentsScale = NSScreen.mainScreen.backingScaleFactor ?: 2.0;
    NSAttributedString *as = [[NSAttributedString alloc] initWithString:text attributes:@{
        NSFontAttributeName: font,
        NSForegroundColorAttributeName: self.themeText,
        NSParagraphStyleAttributeName: para
    }];
    txt.string = as;
    txt.wrapped = YES;
    [card addSublayer:txt];
    [self.effectiveAppearance performAsCurrentDrawingAppearance:^{ [self colorBubble:card]; }];

    // Gentle spring fade-in
    CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
    fade.fromValue = @(0.0);
    fade.toValue = @(1.0);
    fade.duration = 0.18;
    [card addAnimation:fade forKey:@"fadeIn"];
    return card;
}

@end

static NSWindow *gOverlayWin = nil;
static DoudiveOverlayView *gOverlayView = nil;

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
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        [CATransaction begin];
        [CATransaction setAnimationDuration:visible ? 0.045 : 0.14];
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
        [gOverlayView.annotationsRoot addSublayer:ring];

        CABasicAnimation *scale = [CABasicAnimation animationWithKeyPath:@"transform.scale"];
        scale.fromValue = @(0.28);
        scale.toValue = @(1.85);
        CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
        fade.fromValue = @(0.92);
        fade.toValue = @(0.0);
        CAAnimationGroup *grp = [CAAnimationGroup animation];
        grp.animations = @[scale, fade];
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
        pulse.repeatCount = HUGE_VALF;
        [circle addAnimation:pulse forKey:@"pulse"];
        [gOverlayView.annotationsRoot addSublayer:circle];

        CALayer *badge = [gOverlayView makeSpeechBubble:lbl atPoint:CGPointMake(lx - 48, ly + r + 12)];
        if (badge) [gOverlayView.annotationsRoot addSublayer:badge];
    });
}

void doudive_overlay_add_box(double lx1, double ly1, double lx2, double ly2, const char *label, bool dashed_dry_run) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CGFloat x = MIN(lx1, lx2), y = MIN(ly1, ly2);
        CGFloat w = MAX(fabs(lx2 - lx1), 24.0), h = MAX(fabs(ly2 - ly1), 24.0);
        CAShapeLayer *box = [CAShapeLayer layer];
        box.frame = CGRectMake(x, y, w, h);
        CGPathRef p = CGPathCreateWithRoundedRect(CGRectMake(0, 0, w, h), 10, 10, NULL);
        box.path = p;
        CGPathRelease(p);
        box.lineWidth = 2.6;
        if (dashed_dry_run) box.lineDashPattern = @[@6, @4];
        [gOverlayView colorShape:box];
        [gOverlayView.annotationsRoot addSublayer:box];

        CALayer *badge = [gOverlayView makeSpeechBubble:lbl atPoint:CGPointMake(x, y - 52)];
        if (badge) [gOverlayView.annotationsRoot addSublayer:badge];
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

        CALayer *badge = [gOverlayView makeSpeechBubble:lbl atPoint:CGPointMake((lx1 + lx2) * 0.5, (ly1 + ly2) * 0.5 - 32)];
        if (badge) [gOverlayView.annotationsRoot addSublayer:badge];
    });
}

void doudive_overlay_add_spotlight(double lx1, double ly1, double lx2, double ly2, const char *label) {
    NSString *lbl = label ? [NSString stringWithUTF8String:label] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        CGFloat x = MIN(lx1, lx2), y = MIN(ly1, ly2);
        CGFloat w = MAX(fabs(lx2 - lx1), 36.0), h = MAX(fabs(ly2 - ly1), 36.0);

        CAShapeLayer *dim = [CAShapeLayer layer];
        dim.frame = gOverlayView.bounds;
        CGMutablePathRef path = CGPathCreateMutable();
        CGPathAddRect(path, NULL, gOverlayView.bounds);
        CGPathAddRoundedRect(path, NULL, CGRectMake(x - 8, y - 8, w + 16, h + 16), 12, 12);
        dim.path = path;
        CGPathRelease(path);
        dim.name = @"spotlight";
        dim.fillRule = kCAFillRuleEvenOdd;
        dim.fillColor = [[NSColor blackColor] colorWithAlphaComponent:0.42].CGColor;
        [gOverlayView.annotationsRoot addSublayer:dim];

        doudive_overlay_add_box(x - 8, y - 8, x + w + 8, y + h + 8, lbl.UTF8String, false);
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
        CGRect frame = badge.frame;
        frame.origin.x = round((gOverlayView.bounds.size.width - frame.size.width) / 2);
        badge.frame = frame;
        [gOverlayView.annotationsRoot addSublayer:badge];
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
        if (badge) [gOverlayView.annotationsRoot addSublayer:badge];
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
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gOverlayView) return;
        NSArray<CALayer *> *subs = [gOverlayView.annotationsRoot.sublayers copy];
        for (CALayer *l in subs) {
            [l removeFromSuperlayer];
        }
        gOverlayView.cursorLayer.hidden = YES;
    });
}
