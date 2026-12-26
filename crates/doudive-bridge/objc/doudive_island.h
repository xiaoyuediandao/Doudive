// Minimal native macOS Notch Dynamic Island helpers and pure-symbol controls.
// Always-Obsidian hardware-merged shell (#000000 top bezel -> #0B0D12 drawer)
// with zero text labels on action icons and a spacious multi-line editor well.
#pragma once
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import "doudive_style.h"

typedef struct {
    BOOL hasNotch;
    CGFloat notchWidth;
    CGFloat notchHeight;
    CGFloat centerX;
    NSRect screenFrame;
} DDNotchMetrics;

static DDNotchMetrics DDProbeNotchMetrics(NSScreen *screen) {
    NSScreen *s = screen ?: NSScreen.mainScreen ?: NSScreen.screens.firstObject;
    DDNotchMetrics m = {0};
    if (!s) {
        m.hasNotch = NO;
        m.notchWidth = 0;
        m.notchHeight = 34;
        m.centerX = 720;
        m.screenFrame = NSMakeRect(0, 0, 1440, 900);
        return m;
    }
    m.screenFrame = s.frame;
    CGFloat topSafe = s.safeAreaInsets.top;
    CGFloat menuBarH = MAX(0.0, NSMaxY(s.frame) - NSMaxY(s.visibleFrame));
    if (topSafe > 0.5) {
        m.hasNotch = YES;
        // On notched MacBooks, macOS's menu bar (frame.maxY - visibleFrame.maxY, e.g. 39pt)
        // can exceed safeAreaInsets.top (38pt) by 1pt plus its 1px bottom hairline.
        // Cover ceil(MAX(topSafe, menuBarH)) + 0.5pt so zero menu-bar sliver ever peeks out.
        CGFloat coverH = ceil(MAX(topSafe, menuBarH)) + 0.5;
        m.notchHeight = MAX(32.0, MIN(48.0, coverH));
        NSRect auxL = s.auxiliaryTopLeftArea;
        NSRect auxR = s.auxiliaryTopRightArea;
        if (!NSIsEmptyRect(auxL) && !NSIsEmptyRect(auxR) && NSMinX(auxR) > NSMaxX(auxL) + 40.0) {
            m.notchWidth = round(MIN(240.0, MAX(140.0, NSMinX(auxR) - NSMaxX(auxL))));
            m.centerX = round((NSMaxX(auxL) + NSMinX(auxR)) * 0.5);
        } else {
            m.notchWidth = 180.0;
            m.centerX = round(NSMidX(s.frame));
        }
    } else {
        m.hasNotch = NO;
        m.notchWidth = 0.0;
        CGFloat coverH = menuBarH > 4.0 ? (ceil(menuBarH) + 0.5) : 34.0;
        m.notchHeight = MAX(32.0, MIN(42.0, coverH));
        m.centerX = round(NSMidX(s.frame));
    }
    return m;
}

typedef NS_ENUM(NSInteger, DDIslandBtnKind) {
    DDIslandBtnStartCircle = 0, // Pure circular play symbol (▶) — zero text
    DDIslandBtnStopCircle,      // Pure circular stop symbol (■) — zero text
    DDIslandBtnWaveMic,         // Live 5-bar waveform when listening, mic icon when muted
    DDIslandBtnPrimarySend      // Pure circular send arrow (↑) inside big editor
};

@interface DDIslandButton : NSButton
@property(nonatomic) DDIslandBtnKind kind;
@property(nonatomic) BOOL activeState;
@property(nonatomic) BOOL listening;
@property(nonatomic) CGFloat level;
@property(nonatomic) CGFloat phase;
@property(nonatomic) BOOL hovering;
@property(nonatomic, strong) NSTrackingArea *hoverArea;
@end

@implementation DDIslandButton
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { (void)event; return YES; }
- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        self.bordered = NO;
        self.title = @"";
        self.focusRingType = NSFocusRingTypeNone;
    }
    return self;
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.hoverArea) [self removeTrackingArea:self.hoverArea];
    self.hoverArea = [[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect
        owner:self userInfo:nil];
    [self addTrackingArea:self.hoverArea];
}
- (void)mouseEntered:(NSEvent *)event { (void)event; self.hovering = YES; [self setNeedsDisplay:YES]; }
- (void)mouseExited:(NSEvent *)event { (void)event; self.hovering = NO; [self setNeedsDisplay:YES]; }

- (void)drawTintedSymbol:(NSString *)name size:(CGFloat)pt weight:(NSFontWeight)w color:(NSColor *)col inRect:(NSRect)r {
    NSImage *img = DDSymbol(name, pt, w);
    if (!img) return;
    NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration configurationWithHierarchicalColor:col];
    NSImage *tinted = [img imageWithSymbolConfiguration:cfg] ?: img;
    NSSize sz = tinted.size;
    NSRect dr = NSMakeRect(round(NSMidX(r) - sz.width * 0.5), round(NSMidY(r) - sz.height * 0.5), sz.width, sz.height);
    [tinted drawInRect:dr fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1.0 respectFlipped:YES hints:nil];
}

- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    NSRect b = self.bounds;
    if (NSWidth(b) < 2 || NSHeight(b) < 2) return;
    DDPalette pal = DDCurrentPalette();
    NSColor *deep = DDPaletteColor(pal, DDBrandDeep, YES);
    NSColor *bright = DDPaletteColor(pal, DDBrandLight, YES);
    NSColor *signal = DDPaletteColor(pal, DDSignal, YES);
    NSColor *onSignal = DDPaletteColor(pal, DDOnSignal, YES);
    CGFloat pressAlpha = self.highlighted ? 0.80 : 1.0;

    switch (self.kind) {
        case DDIslandBtnStartCircle: {
            CGFloat r = (MIN(NSWidth(b), NSHeight(b)) * 0.5) - (self.highlighted ? 1.3 : 0.7);
            NSPoint c = NSMakePoint(NSMidX(b), NSMidY(b));
            NSBezierPath *circle = [NSBezierPath bezierPathWithOvalInRect:NSMakeRect(c.x - r, c.y - r, r * 2, r * 2)];
            DDShade(circle, [deep colorWithAlphaComponent:pressAlpha], [bright colorWithAlphaComponent:pressAlpha], 25);
            if (self.hovering) {
                [[NSColor.whiteColor colorWithAlphaComponent:0.16] setFill];
                [circle fill];
            }
            [[NSColor.whiteColor colorWithAlphaComponent:0.22] setStroke];
            circle.lineWidth = 0.65;
            [circle stroke];
            [self drawTintedSymbol:@"play.fill" size:10.0 weight:NSFontWeightBold color:NSColor.whiteColor
                            inRect:NSMakeRect(NSMinX(b) + 1.0, NSMinY(b), NSWidth(b), NSHeight(b))];
            break;
        }
        case DDIslandBtnStopCircle: {
            CGFloat r = (MIN(NSWidth(b), NSHeight(b)) * 0.5) - (self.highlighted ? 1.3 : 0.7);
            NSPoint c = NSMakePoint(NSMidX(b), NSMidY(b));
            NSBezierPath *circle = [NSBezierPath bezierPathWithOvalInRect:NSMakeRect(c.x - r, c.y - r, r * 2, r * 2)];
            NSColor *fill = self.listening ? signal : [NSColor colorWithWhite:0.95 alpha:1.0];
            if (self.listening) DDGlow(c, r + 4.0, r + 4.0, fill, 0.35);
            [[fill colorWithAlphaComponent:pressAlpha] setFill];
            [circle fill];
            [(self.listening ? onSignal : [NSColor colorWithSRGBRed:0.04 green:0.05 blue:0.08 alpha:1.0]) setFill];
            CGFloat sq = 7.8;
            [DDRound(NSMakeRect(c.x - sq * 0.5, c.y - sq * 0.5, sq, sq), 1.8) fill];
            break;
        }
        case DDIslandBtnWaveMic: {
            NSRect r = NSInsetRect(b, 0.5, 0.5);
            if (self.hovering || self.highlighted) {
                [[NSColor.whiteColor colorWithAlphaComponent:self.highlighted ? 0.20 : 0.12] setFill];
                [DDRound(r, NSHeight(r) * 0.5) fill];
            }
            if (self.listening) {
                CGFloat cx = NSMidX(b), cy = NSMidY(b);
                CGFloat energy = DDReducedMotion() ? 0.42 : DDUnit(self.level);
                [[signal colorWithAlphaComponent:pressAlpha] setFill];
                for (int i = -2; i <= 2; i++) {
                    CGFloat h = MAX(2.5, (3 - ABS(i)) * 2.0 + energy * (5.5 + 3.5 * cos(2.0 * M_PI * self.phase + i * 1.84)));
                    h = MIN(NSHeight(b) - 6.0, h);
                    [DDRound(NSMakeRect(cx + i * 3.5 - 1.0, cy - h * 0.5, 2.0, h), 1.0) fill];
                }
            } else {
                [self drawTintedSymbol:@"mic" size:12.5 weight:NSFontWeightMedium
                                 color:[NSColor.whiteColor colorWithAlphaComponent:self.hovering ? 0.95 : 0.72]
                                inRect:b];
            }
            break;
        }
        case DDIslandBtnPrimarySend: {
            CGFloat d = MIN(NSWidth(b), NSHeight(b)) - 1.0;
            NSRect cr = NSMakeRect(round(NSMidX(b) - d * 0.5), round(NSMidY(b) - d * 0.5), d, d);
            NSBezierPath *circle = [NSBezierPath bezierPathWithOvalInRect:cr];
            if (self.activeState) {
                DDShade(circle, [deep colorWithAlphaComponent:pressAlpha], [bright colorWithAlphaComponent:pressAlpha], 25);
                [self drawTintedSymbol:@"arrow.up" size:12.5 weight:NSFontWeightBold color:NSColor.whiteColor inRect:cr];
            } else {
                [[NSColor.whiteColor colorWithAlphaComponent:self.hovering ? 0.15 : 0.09] setFill];
                [circle fill];
                [self drawTintedSymbol:@"arrow.up" size:12.5 weight:NSFontWeightSemibold
                                 color:[NSColor.whiteColor colorWithAlphaComponent:0.40] inRect:cr];
            }
            break;
        }
    }
}
@end

@interface DDIslandWell : NSView
@property(nonatomic) BOOL focused;
@property(nonatomic) CGFloat radius;
@end

@implementation DDIslandWell
- (BOOL)isFlipped { return YES; }
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    NSRect r = NSInsetRect(self.bounds, 0.5, 0.5);
    CGFloat rad = self.radius > 0 ? self.radius : 15.0;
    NSBezierPath *path = DDRound(r, rad);
    DDPalette pal = DDCurrentPalette();
    NSColor *bg = self.focused
        ? [NSColor colorWithSRGBRed:0.082 green:0.098 blue:0.140 alpha:1.0]
        : [NSColor colorWithSRGBRed:0.070 green:0.082 blue:0.114 alpha:1.0];
    [bg setFill];
    [path fill];
    NSColor *border = self.focused
        ? [DDPaletteColor(pal, DDBrandLight, YES) colorWithAlphaComponent:0.50]
        : [NSColor.whiteColor colorWithAlphaComponent:0.10];
    [border setStroke];
    path.lineWidth = self.focused ? 1.2 : 1.0;
    [path stroke];
}
@end
