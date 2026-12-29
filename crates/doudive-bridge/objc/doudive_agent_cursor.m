// Skydive-grade 120Hz Shared-Control Expressive AI Cursor (`doudive_agent_cursor.m`).
// Independent click-through NSWindow driven by CADisplayLink (0Hz when idle/hidden):
// - Orb <-> Arrow morph transition
// - Velocity-mapped directional stretch + soft motion trail
// - Expanding concentric Liquid Glass click ripples
// - Arbitrary -360..360 deg `pointer_angle` precision detail pointing
// - Translucent ghost/docked idle fade so the user's physical mouse stays undisturbed.

#import "doudive_bridge.h"
#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>

enum {
    kDDTrailMax = 10,
    kDDRippleMax = 6,
};

typedef struct {
    CGPoint pt;
    CFTimeInterval ts;
} DDTrailNode;

typedef struct {
    CGPoint pt;
    CFTimeInterval startTs;
    BOOL active;
} DDRippleNode;

@interface DDAgentCursorView : NSView {
    DDTrailNode _trail[kDDTrailMax];
    int _trailHead;
    int _trailCount;
    DDRippleNode _ripples[kDDRippleMax];
}
@property (nonatomic, assign) CGPoint screenOrigin;
@property (nonatomic, assign) BOOL cursorVisible;
@property (nonatomic, assign) CGPoint targetPos;
@property (nonatomic, assign) CGPoint renderPos;
@property (nonatomic, assign) CGPoint velocity;
@property (nonatomic, assign) CGFloat morph;        // 0 = orb, 1 = arrow
@property (nonatomic, assign) CGFloat targetMorph;
@property (nonatomic, assign) CGFloat pointerAngle; // degrees
@property (nonatomic, assign) BOOL hasExplicitAngle;
@property (nonatomic, assign) CFTimeInterval lastMoveTs;
@property (nonatomic, assign) CFTimeInterval lastTickTs;
@property (nonatomic, assign) CGFloat cursorAlpha;
@property (nonatomic, strong) CADisplayLink *displayLink;
- (void)moveToLocal:(CGPoint)pt visible:(BOOL)vis explicitAngle:(BOOL)hasAngle angleDeg:(CGFloat)deg;
- (void)triggerRippleAtLocal:(CGPoint)pt;
- (void)hideNow;
@end

@implementation DDAgentCursorView
- (BOOL)isFlipped { return YES; }

- (instancetype)initWithFrame:(NSRect)frameRect {
    if ((self = [super initWithFrame:frameRect])) {
        self.wantsLayer = YES;
        self.layer.backgroundColor = NSColor.clearColor.CGColor;
        _pointerAngle = -35.0;
        _morph = 1.0;
        _targetMorph = 1.0;
    }
    return self;
}

- (void)dealloc {
    [_displayLink invalidate];
    _displayLink = nil;
}

- (void)startLink {
    if (self.displayLink || !self.window) return;
    self.lastTickTs = CACurrentMediaTime();
    self.displayLink = [self displayLinkWithTarget:self selector:@selector(tick:)];
    self.displayLink.preferredFrameRateRange = CAFrameRateRangeMake(60, 120, 120);
    [self.displayLink addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
}

- (void)stopLink {
    [self.displayLink invalidate];
    self.displayLink = nil;
}

- (void)moveToLocal:(CGPoint)pt visible:(BOOL)vis explicitAngle:(BOOL)hasAngle angleDeg:(CGFloat)deg {
    CFTimeInterval now = CACurrentMediaTime();
    if (!self.cursorVisible && vis) {
        self.renderPos = pt;
        self.velocity = CGPointZero;
        _trailCount = 0;
        _trailHead = 0;
    }
    self.cursorVisible = vis;
    self.targetPos = pt;
    self.lastMoveTs = now;
    self.hasExplicitAngle = hasAngle;
    if (hasAngle) {
        self.pointerAngle = deg;
        self.targetMorph = 1.0;
    } else {
        self.targetMorph = 1.0;
    }
    if (vis) {
        [self startLink];
    }
    [self setNeedsDisplay:YES];
}

- (void)triggerRippleAtLocal:(CGPoint)pt {
    CFTimeInterval now = CACurrentMediaTime();
    for (int i = 0; i < kDDRippleMax; i++) {
        if (!_ripples[i].active) {
            _ripples[i].pt = pt;
            _ripples[i].startTs = now;
            _ripples[i].active = YES;
            [self startLink];
            [self setNeedsDisplay:YES];
            return;
        }
    }
    _ripples[0].pt = pt;
    _ripples[0].startTs = now;
    _ripples[0].active = YES;
    [self startLink];
    [self setNeedsDisplay:YES];
}

- (void)hideNow {
    self.cursorVisible = NO;
    self.cursorAlpha = 0.0;
    _trailCount = 0;
    for (int i = 0; i < kDDRippleMax; i++) _ripples[i].active = NO;
    [self stopLink];
    [self setNeedsDisplay:YES];
}

- (void)tick:(CADisplayLink *)link {
    CFTimeInterval now = link.targetTimestamp;
    CGFloat dt = (CGFloat)MIN(0.05, MAX(0.002, now - self.lastTickTs));
    self.lastTickTs = now;

    // Critically damped spring tracking for silky 120Hz cursor glide
    CGFloat k = DDReducedMotion() ? 40.0 : 28.0;
    CGFloat dx = self.targetPos.x - self.renderPos.x;
    CGFloat dy = self.targetPos.y - self.renderPos.y;
    CGFloat step = MIN(1.0, 1.0 - exp(-k * dt));
    CGPoint nextPos = CGPointMake(self.renderPos.x + dx * step, self.renderPos.y + dy * step);
    self.velocity = CGPointMake((nextPos.x - self.renderPos.x) / dt, (nextPos.y - self.renderPos.y) / dt);
    self.renderPos = nextPos;

    CGFloat speed = hypot(self.velocity.x, self.velocity.y);
    if (self.cursorVisible && speed > 45.0) {
        _trail[_trailHead].pt = nextPos;
        _trail[_trailHead].ts = now;
        _trailHead = (_trailHead + 1) % kDDTrailMax;
        if (_trailCount < kDDTrailMax) _trailCount++;
    }

    // Smooth orb <-> arrow morph (high speed briefly morphs slightly toward streamlined orb-arrow)
    CGFloat wantMorph = self.hasExplicitAngle ? 1.0 : (speed > 900.0 ? 0.45 : self.targetMorph);
    self.morph += (wantMorph - self.morph) * MIN(1.0, dt * 14.0);

    // Idle ghosting: after 1.6s stationary, gracefully dim to translucent ghost appearance (0.45)
    CFTimeInterval idle = now - self.lastMoveTs;
    CGFloat wantAlpha = self.cursorVisible ? (idle > 1.6 ? 0.46 : 1.0) : 0.0;
    self.cursorAlpha += (wantAlpha - self.cursorAlpha) * MIN(1.0, dt * 10.0);

    BOOL anyRipple = NO;
    for (int i = 0; i < kDDRippleMax; i++) {
        if (_ripples[i].active) {
            if (now - _ripples[i].startTs > 0.48) _ripples[i].active = NO;
            else anyRipple = YES;
        }
    }

    // Expire old trail nodes
    BOOL anyTrail = NO;
    for (int i = 0; i < _trailCount; i++) {
        int idx = (_trailHead - 1 - i + kDDTrailMax) % kDDTrailMax;
        if (now - _trail[idx].ts < 0.22) { anyTrail = YES; break; }
    }

    [self setNeedsDisplay:YES];

    BOOL settled = (hypot(dx, dy) < 0.4)
                && fabs(wantAlpha - self.cursorAlpha) < 0.01
                && fabs(wantMorph - self.morph) < 0.01
                && !anyRipple && !anyTrail
                && (!self.cursorVisible || idle > 2.0);
    if (settled) {
        self.renderPos = self.targetPos;
        self.cursorAlpha = wantAlpha;
        self.velocity = CGPointZero;
        [self stopLink];
    }
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    CGContextRef ctx = NSGraphicsContext.currentContext.CGContext;
    if (!ctx) return;

    CFTimeInterval now = CACurrentMediaTime();
    NSColor *accent = DDAccent();

    // 1. Expanding click ripples
    for (int i = 0; i < kDDRippleMax; i++) {
        if (!_ripples[i].active) continue;
        CGFloat u = (CGFloat)((now - _ripples[i].startTs) / 0.48);
        if (u < 0.0 || u > 1.0) continue;
        CGFloat ease = 1.0 - pow(1.0 - u, 3.0);
        CGFloat r1 = 8.0 + 30.0 * ease;
        CGFloat r2 = 4.0 + 18.0 * ease;
        CGFloat a1 = (1.0 - u) * 0.72;
        CGFloat a2 = (1.0 - u) * 0.35;

        CGContextSaveGState(ctx);
        CGContextSetStrokeColorWithColor(ctx, [accent colorWithAlphaComponent:a1].CGColor);
        CGContextSetLineWidth(ctx, 2.2 * (1.0 - 0.5 * u));
        CGContextStrokeEllipseInRect(ctx, CGRectMake(_ripples[i].pt.x - r1, _ripples[i].pt.y - r1, r1 * 2, r1 * 2));
        CGContextSetFillColorWithColor(ctx, [accent colorWithAlphaComponent:a2].CGColor);
        CGContextFillEllipseInRect(ctx, CGRectMake(_ripples[i].pt.x - r2, _ripples[i].pt.y - r2, r2 * 2, r2 * 2));
        CGContextRestoreGState(ctx);
    }

    if (self.cursorAlpha < 0.01) return;

    // 2. Soft motion trail
    if (!DDReducedMotion()) {
        for (int i = 0; i < _trailCount; i++) {
            int idx = (_trailHead - 1 - i + kDDTrailMax) % kDDTrailMax;
            CGFloat age = (CGFloat)(now - _trail[idx].ts);
            if (age > 0.22) continue;
            CGFloat fade = (1.0 - age / 0.22) * 0.30 * self.cursorAlpha;
            CGFloat rad = 5.5 * (1.0 - age / 0.22);
            CGContextSetFillColorWithColor(ctx, [accent colorWithAlphaComponent:fade].CGColor);
            CGContextFillEllipseInRect(ctx, CGRectMake(_trail[idx].pt.x - rad, _trail[idx].pt.y - rad, rad * 2, rad * 2));
        }
    }

    // 3. Expressive cursor body (orb <-> angled arrow + velocity stretch)
    CGContextSaveGState(ctx);
    CGContextSetAlpha(ctx, self.cursorAlpha);
    CGContextTranslateCTM(ctx, self.renderPos.x, self.renderPos.y);

    // Ambient accent halo
    CGContextSetFillColorWithColor(ctx, [accent colorWithAlphaComponent:0.22].CGColor);
    CGContextFillEllipseInRect(ctx, CGRectMake(-16, -16, 32, 32));

    CGFloat speed = hypot(self.velocity.x, self.velocity.y);
    if (self.morph < 0.55) {
        // Streamlined luminous orb with velocity stretch
        CGFloat stretch = 1.0 + MIN(0.45, speed / 2200.0);
        if (speed > 20.0) {
            CGContextRotateCTM(ctx, atan2(self.velocity.y, self.velocity.x));
            CGContextScaleCTM(ctx, stretch, 1.0 / sqrt(stretch));
        }
        CGContextSetFillColorWithColor(ctx, accent.CGColor);
        CGContextFillEllipseInRect(ctx, CGRectMake(-8, -8, 16, 16));
        CGContextSetStrokeColorWithColor(ctx, NSColor.whiteColor.CGColor);
        CGContextSetLineWidth(ctx, 2.0);
        CGContextStrokeEllipseInRect(ctx, CGRectMake(-8, -8, 16, 16));
    } else {
        // Crisp Skydive angled arrow pointer (tip at (0,0)!)
        CGFloat rad = (self.hasExplicitAngle ? self.pointerAngle : 0.0) * (CGFloat)M_PI / 180.0;
        CGContextRotateCTM(ctx, rad);
        CGContextSetShadowWithColor(ctx, CGSizeMake(0, 2.0), 6.0, [[NSColor blackColor] colorWithAlphaComponent:0.42].CGColor);

        CGMutablePathRef arrow = CGPathCreateMutable();
        CGPathMoveToPoint(arrow, NULL, 0, 0);
        CGPathAddLineToPoint(arrow, NULL, 0, 21);
        CGPathAddLineToPoint(arrow, NULL, 6.2, 16.2);
        CGPathAddLineToPoint(arrow, NULL, 10.8, 24.5);
        CGPathAddLineToPoint(arrow, NULL, 14.0, 22.8);
        CGPathAddLineToPoint(arrow, NULL, 9.4, 14.6);
        CGPathAddLineToPoint(arrow, NULL, 16.5, 14.4);
        CGPathCloseSubpath(arrow);

        CGContextAddPath(ctx, arrow);
        CGContextSetFillColorWithColor(ctx, accent.CGColor);
        CGContextFillPath(ctx);

        CGContextAddPath(ctx, arrow);
        CGContextSetStrokeColorWithColor(ctx, NSColor.whiteColor.CGColor);
        CGContextSetLineWidth(ctx, 1.8);
        CGContextSetLineJoin(ctx, kCGLineJoinRound);
        CGContextStrokePath(ctx);
        CGPathRelease(arrow);
    }
    CGContextRestoreGState(ctx);
}
@end

static NSPanel *gAgentCursorWin = nil;
static DDAgentCursorView *gAgentCursorView = nil;

static CGPoint DDAgentCursorEnsureWindow(double lx, double ly) {
    NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
    CGFloat primaryTop = primary ? NSMaxY(primary.frame) : 900.0;
    NSScreen *target = primary;
    for (NSScreen *s in NSScreen.screens) {
        CGFloat topY = primaryTop - NSMaxY(s.frame);
        CGRect r = CGRectMake(s.frame.origin.x, topY, s.frame.size.width, s.frame.size.height);
        if (CGRectContainsPoint(r, CGPointMake(lx, ly))) { target = s; break; }
    }
    NSRect sf = target ? target.frame : NSMakeRect(0, 0, 1440, 900);
    CGPoint origin = CGPointMake(sf.origin.x, primaryTop - NSMaxY(sf));

    if (!gAgentCursorWin) {
        gAgentCursorWin = [[NSPanel alloc] initWithContentRect:sf
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
              backing:NSBackingStoreBuffered defer:NO];
        gAgentCursorWin.backgroundColor = NSColor.clearColor;
        gAgentCursorWin.opaque = NO;
        gAgentCursorWin.hasShadow = NO;
        gAgentCursorWin.ignoresMouseEvents = YES;
        gAgentCursorWin.hidesOnDeactivate = NO;
        gAgentCursorWin.level = NSFloatingWindowLevel + 6;
        gAgentCursorWin.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                                           | NSWindowCollectionBehaviorFullScreenAuxiliary
                                           | NSWindowCollectionBehaviorIgnoresCycle;
        gAgentCursorView = [[DDAgentCursorView alloc] initWithFrame:NSMakeRect(0, 0, NSWidth(sf), NSHeight(sf))];
        gAgentCursorWin.contentView = gAgentCursorView;
    } else if (!NSEqualRects(gAgentCursorWin.frame, sf)) {
        [gAgentCursorWin setFrame:sf display:NO];
        gAgentCursorView.frame = NSMakeRect(0, 0, NSWidth(sf), NSHeight(sf));
    }
    gAgentCursorView.screenOrigin = origin;
    if (!gAgentCursorWin.visible) [gAgentCursorWin orderFrontRegardless];
    return CGPointMake(lx - origin.x, ly - origin.y);
}

void doudive_agent_cursor_move(double lx, double ly, bool visible) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!visible) {
            if (gAgentCursorView) [gAgentCursorView hideNow];
            return;
        }
        CGPoint local = DDAgentCursorEnsureWindow(lx, ly);
        [gAgentCursorView moveToLocal:local visible:YES explicitAngle:NO angleDeg:0.0];
    });
}

void doudive_agent_cursor_point(double lx, double ly, double angle_deg, bool visible) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!visible) {
            if (gAgentCursorView) [gAgentCursorView hideNow];
            return;
        }
        CGPoint local = DDAgentCursorEnsureWindow(lx, ly);
        [gAgentCursorView moveToLocal:local visible:YES explicitAngle:YES angleDeg:(CGFloat)angle_deg];
    });
}

void doudive_agent_cursor_ripple(double lx, double ly) {
    dispatch_async(dispatch_get_main_queue(), ^{
        CGPoint local = DDAgentCursorEnsureWindow(lx, ly);
        [gAgentCursorView triggerRippleAtLocal:local];
    });
}

void doudive_agent_cursor_hide(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gAgentCursorView) [gAgentCursorView hideNow];
    });
}
