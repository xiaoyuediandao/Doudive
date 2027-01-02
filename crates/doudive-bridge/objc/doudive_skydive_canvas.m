// Skydive-inspired native macOS desktop canvas:
// - Bare giant open-space display typography (`label`: hero/largetitle/title1/title2/headline/body/caption + [[sf:symbol]])
// - Compact charcoal cards with hover controls and a scrollable body
// - Zero-flicker in-place live streaming updates (`streaming: true` with subtle trailing dot ` ●`)
// - Smooth animated vector & marker ink (`arrow`, `arc`, `line`, `polyline`, `circle`, `rect`, `spotlight`)
// - Window-bound tracking & displacement (`CGWindowListCopyWindowInfo`, hides cleanly on unrelated app switch)

#import "doudive_bridge.h"
#import "doudive_ink.h"
#import "doudive_theme.h"
#import "doudive_marker.h"
#import "doudive_glass.h"
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stdatomic.h>

static BOOL DDSkydiveHasNativeGlass(void) {
    return DDHasNativeLiquidGlass();
}

static NSView *DDSkydiveMakeLiquidGlass(NSRect frame,
                                        CGFloat cornerRadius,
                                        BOOL interactive,
                                        NSView *contentView,
                                        BOOL darkBg) {
    return DDMakeLiquidGlassContainer(frame, cornerRadius, interactive, contentView, darkBg);
}

static NSColor *DDSkydiveColor(NSString *hex, NSColor *fallback) {
    if (![hex isKindOfClass:NSString.class] || hex.length < 3) return fallback;
    NSString *low = hex.lowercaseString;
    if ([low isEqualToString:@"auto"] || [low isEqualToString:@"accent"]) return DDAccent();
    if ([low isEqualToString:@"white"]) return NSColor.whiteColor;
    if ([low isEqualToString:@"black"]) return [NSColor colorWithSRGBRed:0.07 green:0.08 blue:0.10 alpha:1.0];
    if ([low isEqualToString:@"red"] || [low isEqualToString:@"crimson"]) return DDMarkerRed();
    if ([low isEqualToString:@"orange"] || [low isEqualToString:@"amber"]) return [NSColor colorWithSRGBRed:0.90 green:0.52 blue:0.08 alpha:1.0];
    if ([low isEqualToString:@"yellow"]) return [NSColor colorWithSRGBRed:0.88 green:0.68 blue:0.10 alpha:1.0];
    if ([low isEqualToString:@"green"] || [low isEqualToString:@"emerald"]) return [NSColor colorWithSRGBRed:0.13 green:0.68 blue:0.38 alpha:1.0];
    if ([low isEqualToString:@"blue"] || [low isEqualToString:@"sky"]) return [NSColor colorWithSRGBRed:0.14 green:0.49 blue:0.95 alpha:1.0];
    if ([low isEqualToString:@"purple"] || [low isEqualToString:@"violet"]) return [NSColor colorWithSRGBRed:0.56 green:0.35 blue:0.92 alpha:1.0];
    if ([low isEqualToString:@"pink"]) return [NSColor colorWithSRGBRed:0.90 green:0.32 blue:0.56 alpha:1.0];
    NSString *clean = [hex stringByReplacingOccurrencesOfString:@"#" withString:@""];
    if (clean.length != 6 && clean.length != 8) return fallback;
    unsigned int val = 0;
    NSScanner *sc = [NSScanner scannerWithString:clean];
    if (![sc scanHexInt:&val] || !sc.isAtEnd) return fallback;
    if (clean.length == 8) {
        return [NSColor colorWithSRGBRed:((val >> 24) & 0xFF) / 255.0
                                   green:((val >> 16) & 0xFF) / 255.0
                                    blue:((val >> 8) & 0xFF) / 255.0
                                   alpha:(val & 0xFF) / 255.0];
    }
    return [NSColor colorWithSRGBRed:((val >> 16) & 0xFF) / 255.0
                               green:((val >> 8) & 0xFF) / 255.0
                                blue:(val & 0xFF) / 255.0
                               alpha:1.0];
}

static NSFont *DDSkydiveFont(NSString *style, double explicitSize, BOOL emphasized) {
    CGFloat pt = 21.0;
    NSFontWeight weight = NSFontWeightMedium;
    NSString *s = [style isKindOfClass:NSString.class] ? style.lowercaseString : @"title2";
    if ([s isEqualToString:@"hero"]) {
        pt = 34.0; weight = NSFontWeightSemibold;
    } else if ([s isEqualToString:@"largetitle"] || [s isEqualToString:@"large"]) {
        pt = 28.0; weight = NSFontWeightSemibold;
    } else if ([s isEqualToString:@"title1"] || [s isEqualToString:@"title"]) {
        pt = 22.0; weight = NSFontWeightSemibold;
    } else if ([s isEqualToString:@"title2"]) {
        pt = 20.0; weight = NSFontWeightMedium;
    } else if ([s isEqualToString:@"title3"]) {
        pt = 18.0; weight = NSFontWeightSemibold;
    } else if ([s isEqualToString:@"headline"]) {
        pt = 16.5; weight = NSFontWeightSemibold;
    } else if ([s isEqualToString:@"body"]) {
        pt = 15.0; weight = NSFontWeightRegular;
    } else if ([s isEqualToString:@"callout"]) {
        pt = 14.5; weight = NSFontWeightRegular;
    } else if ([s isEqualToString:@"subheadline"]) {
        pt = 13.5; weight = NSFontWeightRegular;
    } else if ([s isEqualToString:@"footnote"]) {
        pt = 12.5; weight = NSFontWeightRegular;
    } else if ([s isEqualToString:@"caption"] || [s isEqualToString:@"caption1"]) {
        pt = 12.0; weight = NSFontWeightRegular;
    } else if ([s isEqualToString:@"caption2"]) {
        pt = 11.0; weight = NSFontWeightRegular;
    }
    if (explicitSize >= 11.0 && explicitSize <= 96.0) {
        pt = (CGFloat)explicitSize;
    }
    if (emphasized) {
        if (weight < NSFontWeightSemibold) weight = NSFontWeightSemibold;
        else weight = NSFontWeightBold;
    }
    // Pure, razor-sharp Apple system SF Pro / PingFang SC.
    return [NSFont systemFontOfSize:pt weight:weight];
}

// Upgrades jarring raw Unicode emojis into baseline-aligned, color-harmonized native SF Symbols.
static NSString *DDSkydiveNormalizeSymbols(NSString *raw, BOOL darkBg) {
    if (!raw.length) return @"";
    NSString *greenHex = darkBg ? @"#34D399" : @"#16A34A";
    NSString *redHex   = darkBg ? @"#F87171" : @"#DC2626";
    NSString *amberHex = darkBg ? @"#FBBF24" : @"#D97706";
    NSString *blueHex  = darkBg ? @"#60A5FA" : @"#2563EB";
    NSMutableString *s = [raw mutableCopy];
    NSArray<NSArray<NSString *> *> *pairs = @[
        @[@"✅", [NSString stringWithFormat:@"[[sf:checkmark.circle.fill:%@]]", greenHex]],
        @[@"✔️", [NSString stringWithFormat:@"[[sf:checkmark.circle.fill:%@]]", greenHex]],
        @[@"☑️", [NSString stringWithFormat:@"[[sf:checkmark.circle.fill:%@]]", greenHex]],
        @[@"❌", [NSString stringWithFormat:@"[[sf:xmark.circle.fill:%@]]", redHex]],
        @[@"❎", [NSString stringWithFormat:@"[[sf:xmark.circle.fill:%@]]", redHex]],
        @[@"✖️", [NSString stringWithFormat:@"[[sf:xmark.circle.fill:%@]]", redHex]],
        @[@"⚠️", [NSString stringWithFormat:@"[[sf:exclamationmark.triangle.fill:%@]]", amberHex]],
        @[@"⚠",  [NSString stringWithFormat:@"[[sf:exclamationmark.triangle.fill:%@]]", amberHex]],
        @[@"ℹ️", [NSString stringWithFormat:@"[[sf:info.circle.fill:%@]]", blueHex]],
        @[@"📋", @"[[sf:doc.text]]"],
        @[@"📄", @"[[sf:doc.text]]"],
        @[@"🖼️", @"[[sf:photo]]"],
        @[@"🖼",  @"[[sf:photo]]"],
        @[@"🎬", @"[[sf:film]]"],
        @[@"🎙️", @"[[sf:mic]]"],
        @[@"🎤", @"[[sf:mic]]"],
        @[@"🔍", @"[[sf:magnifyingglass]]"],
        @[@"⚡️", [NSString stringWithFormat:@"[[sf:bolt.fill:%@]]", amberHex]],
        @[@"⚡",  [NSString stringWithFormat:@"[[sf:bolt.fill:%@]]", amberHex]],
    ];
    for (NSArray<NSString *> *pair in pairs) {
        [s replaceOccurrencesOfString:pair[0] withString:pair[1] options:0 range:NSMakeRange(0, s.length)];
    }
    return s;
}

// Parses inline `[[sf:symbol.name]]`, `[[sf:symbol.name:#RRGGBB]]`, and `**bold**` segments into NSAttributedString.
static NSAttributedString *DDSkydiveRichText(NSString *raw,
                                             NSFont *font,
                                             NSColor *color,
                                             NSTextAlignment align,
                                             CGFloat lineSpacing,
                                             BOOL withContrastHalo,
                                             BOOL darkBg) {
    if (!raw.length) return [[NSAttributedString alloc] initWithString:@""];
    NSString *normalized = DDSkydiveNormalizeSymbols(raw, darkBg);
    static NSRegularExpression *tokenRe = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        tokenRe = [NSRegularExpression regularExpressionWithPattern:
                   @"\\[\\[sf:([a-zA-Z0-9._\\-]+)(?::(#[0-9a-fA-F]{6}))?\\]\\]|\\*\\*([^\\*\r\n]{1,140})\\*\\*"
                   options:0 error:nil];
    });
    NSMutableParagraphStyle *para = [[NSMutableParagraphStyle alloc] init];
    para.alignment = align;
    para.lineSpacing = lineSpacing;
    para.paragraphSpacing = (withContrastHalo && font.pointSize >= 17.0) ? 14.0 : 6.0;
    para.lineBreakMode = NSLineBreakByWordWrapping;

    CGFloat kern = font.pointSize >= 32.0 ? -0.45 : (font.pointSize >= 20.0 ? -0.20 : 0.0);
    NSMutableDictionary *baseAttrs = [@{
        NSFontAttributeName: font,
        NSForegroundColorAttributeName: color,
        NSParagraphStyleAttributeName: para,
        NSKernAttributeName: @(kern),
    } mutableCopy];
    if (withContrastHalo) {
        NSShadow *shadow = [[NSShadow alloc] init];
        shadow.shadowOffset = darkBg ? CGSizeMake(0, -1.5) : CGSizeMake(0, 0);
        shadow.shadowBlurRadius = font.pointSize >= 28.0 ? 14.0 : 9.0;
        shadow.shadowColor = darkBg
            ? [[NSColor blackColor] colorWithAlphaComponent:0.45]
            : [[NSColor whiteColor] colorWithAlphaComponent:0.88];
        baseAttrs[NSShadowAttributeName] = shadow;
    }

    NSFont *boldFont = [NSFont systemFontOfSize:font.pointSize weight:NSFontWeightSemibold];
    NSMutableDictionary *boldAttrs = [baseAttrs mutableCopy];
    boldAttrs[NSFontAttributeName] = boldFont;

    NSMutableAttributedString *out = [[NSMutableAttributedString alloc] init];
    NSArray<NSTextCheckingResult *> *matches = [tokenRe matchesInString:normalized options:0 range:NSMakeRange(0, normalized.length)];
    NSUInteger cursor = 0;
    for (NSTextCheckingResult *m in matches) {
        if (m.range.location > cursor) {
            NSString *plain = [normalized substringWithRange:NSMakeRange(cursor, m.range.location - cursor)];
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:plain attributes:baseAttrs]];
        }
        NSRange sfRange = [m rangeAtIndex:1];
        NSRange sfHexRange = [m rangeAtIndex:2];
        NSRange boldRange = [m rangeAtIndex:3];
        if (sfRange.location != NSNotFound) {
            NSString *sym = [normalized substringWithRange:sfRange];
            NSColor *symTint = color;
            if (sfHexRange.location != NSNotFound) {
                NSString *hexStr = [normalized substringWithRange:sfHexRange];
                symTint = DDSkydiveColor(hexStr, color);
            }
            NSImage *img = [NSImage imageWithSystemSymbolName:sym accessibilityDescription:nil];
            if (img) {
                NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration
                    configurationWithPointSize:font.pointSize * 0.90
                                        weight:NSFontWeightMedium];
                NSImage *styled = [img imageWithSymbolConfiguration:cfg] ?: img;
                NSImage *tinted = [NSImage imageWithSize:styled.size flipped:NO drawingHandler:^BOOL(NSRect dst) {
                    [styled drawInRect:dst];
                    [symTint setFill];
                    NSRectFillUsingOperation(dst, NSCompositingOperationSourceAtop);
                    return YES;
                }];
                NSTextAttachment *att = [[NSTextAttachment alloc] init];
                att.image = tinted;
                CGFloat dy = round((font.capHeight - tinted.size.height) * 0.5) - 0.5;
                att.bounds = CGRectMake(0, dy, tinted.size.width, tinted.size.height);
                NSMutableAttributedString *symStr = [[NSAttributedString attributedStringWithAttachment:att] mutableCopy];
                [symStr addAttributes:@{
                    NSParagraphStyleAttributeName: para,
                } range:NSMakeRange(0, symStr.length)];
                if (withContrastHalo && baseAttrs[NSShadowAttributeName]) {
                    [symStr addAttribute:NSShadowAttributeName value:baseAttrs[NSShadowAttributeName] range:NSMakeRange(0, symStr.length)];
                }
                [out appendAttributedString:symStr];
            }
        } else if (boldRange.location != NSNotFound) {
            NSString *b = [normalized substringWithRange:boldRange];
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:b attributes:boldAttrs]];
        }
        cursor = NSMaxRange(m.range);
    }
    if (cursor < normalized.length) {
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:[normalized substringFromIndex:cursor] attributes:baseAttrs]];
    }
    return out;
}

static NSScreen *DDSkydiveScreenForRect(double lx, double ly, CGPoint *outOrigin) {
    NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
    if (!primary) {
        if (outOrigin) *outOrigin = CGPointZero;
        return nil;
    }
    CGFloat primaryTop = NSMaxY(primary.frame);
    NSPoint pt = NSMakePoint(lx, ly);
    for (NSScreen *s in NSScreen.screens) {
        NSRect f = s.frame;
        CGPoint orig = CGPointMake(NSMinX(f), primaryTop - NSMaxY(f));
        NSRect area = NSMakeRect(orig.x, orig.y, NSWidth(f), NSHeight(f));
        if (NSPointInRect(pt, area)) {
            if (outOrigin) *outOrigin = orig;
            return s;
        }
    }
    if (outOrigin) *outOrigin = CGPointMake(NSMinX(primary.frame), 0.0);
    return primary;
}

// Converts global top-left logical rect (x, y, w, h) into AppKit global bottom-left screen rect.
static NSRect DDSkydiveToAppKitRect(CGFloat lx, CGFloat ly, CGFloat w, CGFloat h) {
    NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
    CGFloat primaryTop = primary ? NSMaxY(primary.frame) : 900.0;
    return NSMakeRect(lx, primaryTop - (ly + h), w, h);
}

// Queries a macOS window's current global top-left logical frame via CGWindowListCopyWindowInfo.
static BOOL DDSkydiveQueryWindowRect(uint32_t windowId, CGRect *outRect) {
    if (windowId == 0) return NO;
    CFArrayRef list = CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, (CGWindowID)windowId);
    if (!list) return NO;
    BOOL found = NO;
    if (CFArrayGetCount(list) > 0) {
        CFDictionaryRef info = CFArrayGetValueAtIndex(list, 0);
        CFDictionaryRef bounds = CFDictionaryGetValue(info, kCGWindowBounds);
        CGRect r = CGRectZero;
        if (bounds && CGRectMakeWithDictionaryRepresentation(bounds, &r) && r.size.width > 10 && r.size.height > 10) {
            if (outRect) *outRect = r;
            found = YES;
        }
    }
    CFRelease(list);
    return found;
}

// --- Compact Dark Obsidian Callout Badge Layer (unified with Liquid Glass platters) ---
@interface DDSkydiveLabelView : NSView
@property (nonatomic, copy) NSAttributedString *attributed;
@property (nonatomic, copy) NSString *elementId;
@property (nonatomic, assign) uint32_t attachedWindowId;
@property (nonatomic, assign) CGRect baseFrame;
@property (nonatomic, assign) CGFloat anchorX;
@property (nonatomic, assign) CGFloat anchorY;
@end

@implementation DDSkydiveLabelView
- (BOOL)isFlipped { return YES; }
- (BOOL)isOpaque { return NO; }
- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    if (!self.attributed.length) return;
    // Render every spatial tag inside a sleek Dark Obsidian badge pill with 0.5pt specular edge
    // so tags NEVER print raw unboxed black ink on top of webpage text!
    NSRect pillRect = NSInsetRect(self.bounds, 6.0, 6.0);
    CGFloat radius = MIN(12.0, floor(NSHeight(pillRect) * 0.5));
    NSBezierPath *pill = [NSBezierPath bezierPathWithRoundedRect:pillRect xRadius:radius yRadius:radius];
    [NSGraphicsContext saveGraphicsState];
    NSShadow *sh = [[NSShadow alloc] init];
    sh.shadowOffset = NSMakeSize(0, -1.0);
    sh.shadowBlurRadius = 4.5;
    sh.shadowColor = [[NSColor blackColor] colorWithAlphaComponent:0.28];
    [sh set];
    [[NSColor colorWithSRGBRed:0.06 green:0.08 blue:0.12 alpha:0.90] setFill];
    [pill fill];
    [NSGraphicsContext restoreGraphicsState];
    [[[NSColor whiteColor] colorWithAlphaComponent:0.22] setStroke];
    pill.lineWidth = 0.75;
    [pill stroke];

    NSRect textRect = NSInsetRect(pillRect, 13.0, 6.0);
    [self.attributed drawWithRect:textRect
                          options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading];
}
@end

// --- Vector Stroke Root View (Click-Through Full-Display Layer) ---
@interface DDSkydiveCanvasView : NSView
@property (nonatomic, strong) CALayer *strokeRoot;
@end

@implementation DDSkydiveCanvasView
- (BOOL)isFlipped { return YES; }
- (BOOL)isOpaque { return NO; }
- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        self.wantsLayer = YES;
        self.layer.geometryFlipped = YES;
        self.layer.backgroundColor = NSColor.clearColor.CGColor;
        _strokeRoot = [CALayer layer];
        _strokeRoot.frame = self.bounds;
        _strokeRoot.actions = @{@"sublayers": NSNull.null};
        [self.layer addSublayer:_strokeRoot];
    }
    return self;
}
@end

// Solid fill keeps the same contrast over white documents and dark video.
@interface DDSkydiveFlippedContent : NSView
@property CGFloat radius;
@end
@implementation DDSkydiveFlippedContent
- (BOOL)isFlipped { return YES; }
- (BOOL)mouseDownCanMoveWindow { return YES; }
- (void)drawRect:(NSRect)dirtyRect {
    NSBezierPath *shape = [NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds,.25,.25)
                                                       xRadius:self.radius yRadius:self.radius];
    [DDSkydiveColor(@"#2B2E34",NSColor.darkGrayColor) setFill];
    [shape fill];
    [[NSColor.whiteColor colorWithAlphaComponent:.26] setStroke];
    shape.lineWidth=.5;
    [shape stroke];
}
@end

@class DDSkydivePlatterPanel;
static void DDSkydiveLayoutPlatter(DDSkydivePlatterPanel *panel, NSDictionary *el, BOOL streaming);
@interface DDSkydivePlatterPanel : NSPanel
@property (nonatomic, copy) NSString *elementId;
@property (nonatomic, assign) uint32_t attachedWindowId;
@property (nonatomic, copy) NSString *attachedBundleId;
@property (nonatomic, assign) NSPoint baseOrigin;
@property (nonatomic, assign) NSPoint userDragOffset;
@property (nonatomic, assign) BOOL trackingDrag;
@property (nonatomic, assign) BOOL darkBg;
@property (nonatomic, assign) CGFloat logicalTopX;
@property (nonatomic, assign) CGFloat logicalTopY;
@property (nonatomic, assign) CGFloat requestedRadius;
@property (nonatomic, copy) NSString *copyableText;
@property (nonatomic, assign) NSUInteger copyFeedbackRevision;
@property (nonatomic, copy) NSDictionary *spec;
@property (nonatomic) BOOL collapsed;
@property (nonatomic, strong) NSButton *foldButton;
@property (nonatomic, strong) NSScrollView *bodyScroll;
@property (nonatomic, strong) DDSkydiveFlippedContent *innerContent;
@property (nonatomic, strong) NSTextField *headerField;
@property (nonatomic, strong) NSTextField *bodyField;
@property (nonatomic, strong) NSButton *closeButton;
@property (nonatomic, strong) NSButton *clipButton;
@property (nonatomic, strong) NSTrackingArea *hoverArea;
@property (nonatomic, copy) void (^onDismiss)(NSString *elementId);
@property (nonatomic, strong) NSTimer *springTimer;
@property (nonatomic, assign) NSPoint springTarget;
@property (nonatomic, assign) NSPoint springVelocity;
@end

@implementation DDSkydivePlatterPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }

- (void)dealloc {
    [_springTimer invalidate];
    _springTimer = nil;
}

- (void)sendEvent:(NSEvent *)event {
    if (event.type == NSEventTypeLeftMouseDown) {
        [self.springTimer invalidate];
        self.springTimer = nil;
        NSView *hit = [self.contentView hitTest:event.locationInWindow];
        self.trackingDrag = ![hit isKindOfClass:NSButton.class];
        self.baseOrigin = self.frame.origin;
    }
    [super sendEvent:event];
    if (event.type == NSEventTypeLeftMouseUp && self.trackingDrag) {
        self.trackingDrag = NO;
        NSPoint cur = self.frame.origin;
        BOOL moved = hypot(cur.x - self.baseOrigin.x, cur.y - self.baseOrigin.y) > 2.5;
        NSScreen *scr = self.screen ?: NSScreen.mainScreen;
        NSRect safe = scr ? NSInsetRect(scr.visibleFrame, 14.0, 14.0) : NSMakeRect(14, 14, 1412, 860);
        // Preserve 48pt top clearance so dragged platters never collide with the Notch Island / Pill.
        safe.size.height = MAX(100.0, safe.size.height - 44.0);
        NSPoint clamped = NSMakePoint(
            MAX(NSMinX(safe), MIN(cur.x, NSMaxX(safe) - NSWidth(self.frame))),
            MAX(NSMinY(safe), MIN(cur.y, NSMaxY(safe) - NSHeight(self.frame)))
        );
        if (hypot(clamped.x - cur.x, clamped.y - cur.y) > 1.5 && !DDReducedMotion()) {
            self.springTarget = clamped;
            self.springVelocity = NSZeroPoint;
            __weak typeof(self) weakSelf = self;
            self.springTimer = [NSTimer scheduledTimerWithTimeInterval:1.0 / 120.0 repeats:YES block:^(NSTimer *t) {
                __strong typeof(self) s = weakSelf;
                if (!s) { [t invalidate]; return; }
                // Critically damped spring (PlatterSpring: stiffness=240, damping=31)
                CGFloat dt = 1.0 / 120.0;
                NSPoint p = s.frame.origin;
                CGFloat ax = (s.springTarget.x - p.x) * 240.0 - s.springVelocity.x * 31.0;
                CGFloat ay = (s.springTarget.y - p.y) * 240.0 - s.springVelocity.y * 31.0;
                s.springVelocity = NSMakePoint(s.springVelocity.x + ax * dt, s.springVelocity.y + ay * dt);
                NSPoint next = NSMakePoint(p.x + s.springVelocity.x * dt, p.y + s.springVelocity.y * dt);
                if (hypot(s.springTarget.x - next.x, s.springTarget.y - next.y) < 0.4 &&
                    hypot(s.springVelocity.x, s.springVelocity.y) < 3.0) {
                    [s setFrameOrigin:s.springTarget];
                    s.baseOrigin = s.springTarget;
                    [t invalidate];
                    s.springTimer = nil;
                } else {
                    [s setFrameOrigin:next];
                }
            }];
        } else {
            [self setFrameOrigin:clamped];
            self.baseOrigin = clamped;
        }
        if (moved) {
            NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
            CGFloat primaryTop = primary ? NSMaxY(primary.frame) : 900.0;
            self.logicalTopX = clamped.x;
            self.logicalTopY = primaryTop - (clamped.y + NSHeight(self.frame));
            DDInkEmitFeedback(@"Annotation changed.");
        }
    }
}

- (void)setHoverControlsVisible:(BOOL)visible {
    [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = DDReducedMotion() ? 0.0 : 0.16;
        self.closeButton.animator.alphaValue = visible ? 1.0 : 0.0;
        self.foldButton.animator.alphaValue = visible ? 1.0 : 0.0;
        self.clipButton.animator.alphaValue = (visible && self.copyableText.length) ? 1.0 : 0.0;
    }];
}

- (void)mouseEntered:(NSEvent *)event {
    (void)event;
    [self setHoverControlsVisible:YES];
}

- (void)mouseExited:(NSEvent *)event {
    (void)event;
    [self setHoverControlsVisible:NO];
}

- (void)onFoldTapped:(id)sender {
    if (self.foldButton.hidden) return;
    NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
    self.logicalTopX = NSMinX(self.frame);
    self.logicalTopY = (primary ? NSMaxY(primary.frame) : 900) - NSMaxY(self.frame);
    self.collapsed = !self.collapsed;
    DDSkydiveLayoutPlatter(self, self.spec, NO);
}

- (void)onCloseTapped:(id)sender {
    (void)sender;
    DDInkEmitFeedback(@"Dismissed annotation.");
    if (self.onDismiss) self.onDismiss(self.elementId);
}

- (void)onCopyTapped:(id)sender {
    (void)sender;
    if (!self.copyableText.length) return;
#ifdef DD_ANSWER_TEST_PASTEBOARD
    NSPasteboard *pb = DD_ANSWER_TEST_PASTEBOARD;
#else
    NSPasteboard *pb = NSPasteboard.generalPasteboard;
#endif
    [pb clearContents];
    BOOL copied = [pb setString:self.copyableText forType:NSPasteboardTypeString];
    NSString *feedback = copied ? @"已复制" : @"复制失败";
    self.clipButton.image = [NSImage imageWithSystemSymbolName:copied ? @"checkmark" : @"exclamationmark.triangle"
                                     accessibilityDescription:feedback];
    self.clipButton.toolTip = feedback;
    [self.clipButton setAccessibilityLabel:feedback];
    NSUInteger revision = ++self.copyFeedbackRevision;
    __weak typeof(self) weak = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.4 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
        if (weak.copyFeedbackRevision != revision) return;
        weak.clipButton.image = [NSImage imageWithSystemSymbolName:@"doc.on.doc" accessibilityDescription:@"复制"];
        weak.clipButton.toolTip = @"复制";
        [weak.clipButton setAccessibilityLabel:@"复制"];
    });
}
@end

// --- Tracked Element Metadata ---
@interface DDSkydiveElementRecord : NSObject
@property (nonatomic, copy) NSString *drawGroup;
@property (nonatomic, assign) CGPoint windowOffset;
@property (nonatomic, assign) BOOL transientMark;
@property (nonatomic, copy) NSString *elementId;
@property (nonatomic, assign) uint32_t attachedWindowId;
@property (nonatomic, copy) NSString *attachedBundleId;
@property (nonatomic, assign) CGRect initialWindowRect;
@property (nonatomic, strong) NSMutableArray<CALayer *> *layers;
@property (nonatomic, strong) DDSkydiveLabelView *labelView;
@property (nonatomic, strong) DDSkydivePlatterPanel *platterPanel;
@property (nonatomic, assign) CGRect screenBoundsLocal;
@property (nonatomic, assign) uint64_t receipt;
@property (nonatomic, assign) CGPathRef hoverPath;
@end

@implementation DDSkydiveElementRecord
- (void)dealloc {
    if (_hoverPath) CGPathRelease(_hoverPath);
}
- (instancetype)init {
    if ((self = [super init])) {
        _layers = [NSMutableArray array];
    }
    return self;
}
@end

// --- Floating Hover Close Pill for Bare Drawings (Single-Layer Liquid Glass Pill) ---
@interface DDSkydiveClosePillPanel : NSPanel
@property (nonatomic, strong) NSButton *btn;
@end

@implementation DDSkydiveClosePillPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

// --- Global Skydive Canvas Manager ---
static NSWindow *gSkyWin = nil;
static DDSkydiveCanvasView *gSkyView = nil;
static CGPoint gSkyScreenOrigin = {0, 0};
static NSMutableDictionary<NSString *, DDSkydiveElementRecord *> *gSkyElements = nil;
static DDSkydiveClosePillPanel *gSkyClosePill = nil;
static id gSkyHoverMonitor = nil;
static id gSkyScrollMonitor = nil;
static id gSkyAppObserver = nil;
static NSTimer *gSkyTrackTimer = nil;
static BOOL gSkyHiddenByAppSwitch = NO;
static BOOL gSkyPassThrough = NO;
static BOOL gSkyDarkBackdrop = NO;
static _Atomic uint64_t gSkyReceiptSeq = 1;
static _Atomic uint64_t gSkyMounted[128];
static _Atomic uint64_t gSkyCancelledBefore = 0;
static uint64_t gSkySpatialFloor = 0; // main queue only
static NSString *gSkyHoveredId = nil;
static NSMutableOrderedSet<NSString *> *gSkyDismissed = nil;

bool doudive_skydive_canvas_mounted(uint64_t receipt) {
    return receipt && receipt >= atomic_load(&gSkyCancelledBefore)
        && atomic_load(&gSkyMounted[receipt % 128]) == receipt;
}
static NSUInteger gSkyAutoIdSeq = 1;

static void DDSkydiveStopTracking(void) {
    if (gSkyTrackTimer) {
        [gSkyTrackTimer invalidate];
        gSkyTrackTimer = nil;
    }
    if (gSkyHoverMonitor) {
        [NSEvent removeMonitor:gSkyHoverMonitor];
        gSkyHoverMonitor = nil;
    }
    if (gSkyScrollMonitor) {
        [NSEvent removeMonitor:gSkyScrollMonitor];
        gSkyScrollMonitor = nil;
    }
    if (gSkyAppObserver) {
        [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:gSkyAppObserver];
        gSkyAppObserver = nil;
    }
    if (gSkyClosePill) {
        [gSkyClosePill orderOut:nil];
    }
}

// A receipt covers the entire batch. Once an element is replaced or
// removed the old ticket must not be usable by a delayed completion.
static void DDSkydiveSetReceipt(DDSkydiveElementRecord *rec, uint64_t ticket) {
    uint64_t previous = rec.receipt;
    if (previous && previous != ticket) {
        atomic_compare_exchange_strong(&gSkyMounted[previous % 128], &previous, 0);
    }
    rec.receipt = ticket;
}

static void DDSkydiveRemoveElement(NSString *eid, BOOL animate) {
    DDSkydiveElementRecord *rec = gSkyElements[eid];
    if (!rec) return;
    DDSkydiveSetReceipt(rec, 0);
    [gSkyElements removeObjectForKey:eid];
    if ([gSkyHoveredId isEqual:eid]) {
        gSkyHoveredId = nil;
        [gSkyClosePill orderOut:nil];
    }
    for (CALayer *l in rec.layers) {
        [l removeFromSuperlayer];
    }
    if (rec.labelView) {
        if (animate && !DDReducedMotion()) {
            NSView *v = rec.labelView;
            [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
                ctx.duration = 0.16;
                v.animator.alphaValue = 0.0;
            } completionHandler:^{ [v removeFromSuperview]; }];
        } else {
            [rec.labelView removeFromSuperview];
        }
    }
    if (rec.platterPanel) {
        DDSkydivePlatterPanel *p = rec.platterPanel;
        if (animate && !DDReducedMotion()) {
            [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
                ctx.duration = 0.18;
                p.animator.alphaValue = 0.0;
            } completionHandler:^{ [p orderOut:nil]; }];
        } else {
            [p orderOut:nil];
        }
    }
    if (gSkyElements.count == 0) {
        DDSkydiveStopTracking();
    }
}

static void DDSkydiveClearAllNow(void) {
    NSArray<NSString *> *keys = [gSkyElements.allKeys copy];
    for (NSString *k in keys) {
        DDSkydiveRemoveElement(k, NO);
    }
    [gSkyElements removeAllObjects];
    gSkyHiddenByAppSwitch = NO;
    DDSkydiveStopTracking();
}

static void DDSkydiveRememberDismissal(NSString *key) {
    if (!gSkyDismissed) gSkyDismissed = [NSMutableOrderedSet orderedSet];
    [gSkyDismissed addObject:key];
    if (gSkyDismissed.count > 96) [gSkyDismissed removeObjectAtIndex:0];
}

static void DDSkydiveDismissElement(DDSkydiveElementRecord *rec) {
    if (rec.drawGroup.length) {
        DDSkydiveRememberDismissal([rec.drawGroup stringByAppendingFormat:@"/%@",rec.elementId]);
    }
    // Dismissing one answer clears only its own marks. Other cards
    // and unrelated draw groups remain independently controllable.
    if (rec.platterPanel && rec.drawGroup.length) {
        // A closed answer also retires its streaming call. Otherwise a late
        // clear=true erases the next answer before the element-level check.
        DDSkydiveRememberDismissal(rec.drawGroup);
        for (DDSkydiveElementRecord *mark in gSkyElements.allValues) {
            if (!mark.platterPanel && [mark.drawGroup isEqual:rec.drawGroup]) DDSkydiveDismissElement(mark);
        }
    }
    DDSkydiveRemoveElement(rec.elementId,YES);
}

@interface DDSkydiveCloseTarget : NSObject
@end
@implementation DDSkydiveCloseTarget
+ (void)removeHovered:(id)sender {
    (void)sender;
    DDSkydiveElementRecord *rec = gSkyHoveredId ? gSkyElements[gSkyHoveredId] : nil;
    if (!rec || rec.platterPanel) return;
    DDSkydiveDismissElement(rec);
}
@end

static void DDSkydiveEnsureWindow(NSScreen *screen, CGPoint origin) {
    if (!gSkyElements) gSkyElements = [NSMutableDictionary dictionary];
    NSRect frame = screen ? screen.frame : NSMakeRect(0, 0, 1440, 900);
    if (gSkyWin && (!CGPointEqualToPoint(gSkyScreenOrigin,origin) || !NSEqualSizes(frame.size,gSkyWin.frame.size))) {
        // Local coordinates from the old display have no meaning on this one.
        DDSkydiveClearAllNow();
    }
    gSkyScreenOrigin = origin;
    if (!gSkyWin) {
        NSWindow *w = [[NSWindow alloc] initWithContentRect:frame
                                                  styleMask:NSWindowStyleMaskBorderless
                                                    backing:NSBackingStoreBuffered
                                                      defer:NO];
        w.backgroundColor = NSColor.clearColor;
        w.opaque = NO;
        w.hasShadow = NO;
        w.ignoresMouseEvents = YES;
        // Float cleanly above regular app windows without ever slicing over interactive
        // Liquid Glass ask_user (+3), confirm (+4), or the notch Dynamic Island (StatusLevel).
        w.level = NSFloatingWindowLevel + 1;
        w.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                             | NSWindowCollectionBehaviorFullScreenAuxiliary
                             | NSWindowCollectionBehaviorStationary
                             | NSWindowCollectionBehaviorIgnoresCycle;
        DDSkydiveCanvasView *v = [[DDSkydiveCanvasView alloc] initWithFrame:NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame))];
        w.contentView = v;
        DD_PRESENT_MARKER_WINDOW(w);
        gSkyWin = w;
        gSkyView = v;
    } else if (!NSEqualRects(gSkyWin.frame, frame)) {
        [gSkyWin setFrame:frame display:NO];
        NSRect b = NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame));
        gSkyView.frame = b;
        gSkyView.strokeRoot.frame = b;
    }
    if (!gSkyClosePill) {
        // 1:1 Skydive `GlassCloseSurface`: sleek 28x28 circular Dark Obsidian Liquid Glass close control.
        DDSkydiveClosePillPanel *pill = [[DDSkydiveClosePillPanel alloc]
            initWithContentRect:NSMakeRect(0, 0, 28, 28)
                      styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                        backing:NSBackingStoreBuffered
                          defer:NO];
        pill.backgroundColor = NSColor.clearColor;
        pill.opaque = NO;
        pill.hasShadow = !DDSkydiveHasNativeGlass();
        pill.level = NSFloatingWindowLevel + 2;
        pill.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                                | NSWindowCollectionBehaviorFullScreenAuxiliary
                                | NSWindowCollectionBehaviorIgnoresCycle;
        pill.appearance = [NSAppearance appearanceNamed:NSAppearanceNameVibrantDark];
        NSButton *btn = [[NSButton alloc] initWithFrame:NSMakeRect(0, 0, 28, 28)];
        btn.bordered = NO;
        NSImage *img = [NSImage imageWithSystemSymbolName:@"xmark" accessibilityDescription:@"移除此处标注"];
        NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration configurationWithPointSize:11.5 weight:NSFontWeightSemibold];
        btn.image = [img imageWithSymbolConfiguration:cfg] ?: img;
        btn.imagePosition = NSImageOnly;
        btn.contentTintColor = [NSColor colorWithWhite:1.0 alpha:0.94];
        btn.toolTip = @"移除此处标注";
        [btn setAccessibilityLabel:@"移除此处标注"];
        btn.target = DDSkydiveCloseTarget.class;
        btn.action = @selector(removeHovered:);
        pill.contentView = DDSkydiveMakeLiquidGlass(NSMakeRect(0, 0, 28, 28), 14.0, YES, btn, YES);
        pill.btn = btn;
        pill.alphaValue = 0.0;
        pill.ignoresMouseEvents = gSkyPassThrough;
        gSkyClosePill = pill;
    }
}

static void DDSkydiveSetWindowBoundVisible(BOOL visible) {
    if (gSkyHiddenByAppSwitch == !visible) return;
    gSkyHiddenByAppSwitch = !visible;
    CGFloat alpha = visible ? 1.0 : 0.0;
    for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
        if (rec.attachedWindowId == 0) continue;
        for (CALayer *l in rec.layers) {
            l.opacity = (float)alpha;
        }
        if (rec.labelView) rec.labelView.alphaValue = alpha;
        if (rec.platterPanel) {
            if (visible) DD_PRESENT_MARKER_WINDOW(rec.platterPanel);
            else [rec.platterPanel orderOut:nil];
        }
    }
    if (!visible && gSkyClosePill) {
        [gSkyClosePill orderOut:nil];
    }
}

static void DDSkydivePollWindowTracking(void) {
    if (!gSkyElements.count) {
        DDSkydiveStopTracking();
        return;
    }
    NSMutableArray<NSString *> *deadIds = nil;
    NSMutableDictionary<NSNumber *,NSValue *> *queried=[NSMutableDictionary dictionary];
    for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
        if (rec.attachedWindowId == 0 || CGRectIsEmpty(rec.initialWindowRect)) continue;
        NSNumber *wid=@(rec.attachedWindowId);
        if (!queried[wid]) {
            CGRect rect=CGRectZero;
            if (!DDSkydiveQueryWindowRect(rec.attachedWindowId,&rect)) rect=CGRectNull;
            queried[wid]=[NSValue valueWithRect:rect];
        }
        CGRect cur=queried[wid].rectValue;
        BOOL resized=fabs(cur.size.width-rec.initialWindowRect.size.width)>2 ||
                     fabs(cur.size.height-rec.initialWindowRect.size.height)>2;
        if (CGRectIsNull(cur) || (resized && !rec.platterPanel)) {
            if (!deadIds) deadIds = [NSMutableArray array];
            [deadIds addObject:rec.elementId];
            continue;
        }
        CGFloat dx = cur.origin.x - rec.initialWindowRect.origin.x;
        CGFloat dy = cur.origin.y - rec.initialWindowRect.origin.y;
        if (!rec.platterPanel && CGPointEqualToPoint(rec.windowOffset,CGPointMake(dx,dy))) continue;
        rec.windowOffset=CGPointMake(dx,dy);
        if (!rec.platterPanel && !CGRectIntersectsRect(gSkyView.bounds,CGRectOffset(rec.screenBoundsLocal,dx,dy))) {
            if (!deadIds) deadIds=[NSMutableArray array];
            [deadIds addObject:rec.elementId];
            continue;
        }
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        CATransform3D xf = CATransform3DMakeTranslation(dx, dy, 0);
        for (CALayer *l in rec.layers) {
            l.transform = xf;
        }
        [CATransaction commit];
        if (rec.labelView) {
            CGRect f = rec.labelView.baseFrame;
            f.origin.x += dx;
            f.origin.y += dy;
            rec.labelView.frame = f;
        }
        if (rec.platterPanel && !rec.platterPanel.trackingDrag && !gSkyHiddenByAppSwitch) {
            NSPoint targetOrig = NSMakePoint(
                rec.platterPanel.baseOrigin.x + dx + rec.platterPanel.userDragOffset.x,
                rec.platterPanel.baseOrigin.y - dy + rec.platterPanel.userDragOffset.y
            );
            if (fabs(targetOrig.x - rec.platterPanel.frame.origin.x) > 0.5 ||
                fabs(targetOrig.y - rec.platterPanel.frame.origin.y) > 0.5) {
                [rec.platterPanel setFrameOrigin:targetOrig];
            }
        }
    }
    for (NSString *did in deadIds) {
        DDSkydiveRemoveElement(did, YES);
    }
}

// Hit-test each visible mark, not the bounding rectangle of the whole batch.
// The narrowest matching mark wins. A one-shot pointer has no floating button.
static DDSkydiveElementRecord *DDSkydiveHoveredMark(CGPoint point) {
    DDSkydiveElementRecord *hit=nil;
    CGFloat best=CGFLOAT_MAX;
    for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
        if (rec.platterPanel || rec.transientMark || CGRectIsEmpty(rec.screenBoundsLocal)) continue;
        CGRect rect=CGRectOffset(rec.screenBoundsLocal,rec.windowOffset.x,rec.windowOffset.y);
        if (!CGRectContainsPoint(CGRectInset(rect,-14,-14),point)) continue;
        CGPoint local = CGPointMake(point.x - rec.windowOffset.x, point.y - rec.windowOffset.y);
        if (rec.hoverPath && !CGPathContainsPoint(rec.hoverPath, NULL, local, false)) continue;
        CGFloat area=rect.size.width*rect.size.height;
        if (area<best) { best=area;hit=rec; }
    }
    return hit;
}

static void DDSkydiveUserMovedOn(BOOL scrolled) {
    if (gSkyHiddenByAppSwitch) return;
    for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
        if (!rec.platterPanel && (rec.transientMark || (scrolled && rec.attachedWindowId)))
            DDSkydiveDismissElement(rec);
    }
}

void DDSkydiveRetireSpatialMarks(void) {
    gSkySpatialFloor = atomic_load(&gSkyReceiptSeq);
    for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
        if (!rec.platterPanel) DDSkydiveDismissElement(rec);
    }
}

static void DDSkydiveEnsureTracking(void) {
    if (!gSkyElements.count) return;
    if (!gSkyTrackTimer) {
        gSkyTrackTimer = [NSTimer scheduledTimerWithTimeInterval:0.14
                                                         repeats:YES
                                                           block:^(NSTimer *t) {
            (void)t;
            DDSkydivePollWindowTracking();
        }];
    }
    if (!gSkyAppObserver) {
        gSkyAppObserver = [NSWorkspace.sharedWorkspace.notificationCenter
            addObserverForName:NSWorkspaceDidActivateApplicationNotification
                        object:nil
                         queue:NSOperationQueue.mainQueue
                    usingBlock:^(NSNotification *note) {
            NSRunningApplication *app = note.userInfo[NSWorkspaceApplicationKey];
            NSString *bid = app.bundleIdentifier ?: @"";
            if (!bid.length || [bid isEqualToString:NSBundle.mainBundle.bundleIdentifier]) return;
            // A one-shot direction has no meaning in the next application.
            DDSkydiveUserMovedOn(NO);
            BOOL hasBound = NO, matchesAny = NO;
            for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
                if (rec.attachedWindowId != 0 && rec.attachedBundleId.length) {
                    hasBound = YES;
                    if ([rec.attachedBundleId isEqualToString:bid]) {
                        matchesAny = YES;
                    }
                }
            }
            if (hasBound) {
                DDSkydiveSetWindowBoundVisible(matchesAny);
            }
        }];
    }
    if (!gSkyHoverMonitor) {
        gSkyHoverMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskMouseMoved
                                                                  handler:^(NSEvent *ev) {
            (void)ev;
            if (!gSkyWin || !gSkyElements.count || gSkyHiddenByAppSwitch) {
                if (gSkyClosePill.visible) [gSkyClosePill orderOut:nil];
                return;
            }
            NSPoint mouseAppKit = NSEvent.mouseLocation;
            NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
            CGFloat primaryTop = primary ? NSMaxY(primary.frame) : 900.0;
            CGPoint mouseLocal = CGPointMake(
                mouseAppKit.x - gSkyScreenOrigin.x,
                (primaryTop - mouseAppKit.y) - gSkyScreenOrigin.y
            );
            if (gSkyClosePill.visible && NSPointInRect(mouseAppKit,NSInsetRect(gSkyClosePill.frame,-12,-12))) return;
            DDSkydiveElementRecord *hovered=DDSkydiveHoveredMark(mouseLocal);
            gSkyHoveredId=hovered.elementId;
            if (hovered) {
                CGRect hoveredRect=CGRectOffset(hovered.screenBoundsLocal,hovered.windowOffset.x,hovered.windowOffset.y);
                CGFloat px = gSkyScreenOrigin.x + MIN(NSWidth(gSkyView.bounds) - 36.0, MAX(12.0, CGRectGetMaxX(hoveredRect) + 4.0));
                CGFloat py = gSkyScreenOrigin.y + MAX(44.0, CGRectGetMinY(hoveredRect) - 10.0);
                NSRect pillRect = DDSkydiveToAppKitRect(px, py, 28.0, 28.0);
                [gSkyClosePill setFrameOrigin:pillRect.origin];
                if (!gSkyClosePill.visible) {
                    gSkyClosePill.alphaValue = 0.0;
                    DD_PRESENT_MARKER_WINDOW(gSkyClosePill);
                    [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
                        ctx.duration = 0.14;
                        gSkyClosePill.animator.alphaValue = 1.0;
                    }];
                }
            } else if (gSkyClosePill.visible) {
                [gSkyClosePill orderOut:nil];
            }
        }];
    }
    if (!gSkyScrollMonitor) {
        // When the user scrolls the bound webpage/document, gracefully dismiss stale
        // coordinate-locked spatial vectors/badges so boxes never float out-of-sync over
        // scrolled cards (while preserving draggable summary platters!).
        gSkyScrollMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:
            NSEventMaskScrollWheel|NSEventMaskLeftMouseDown|NSEventMaskRightMouseDown|NSEventMaskKeyDown
            handler:^(NSEvent *ev) {
                BOOL scroll=ev.type==NSEventTypeScrollWheel;
                if (scroll && ev.scrollingDeltaX==0 && ev.scrollingDeltaY==0) return;
                DDSkydiveUserMovedOn(scroll);
            }];
    }
}

static void DDSkydiveApplySpringAnimation(CALayer *layer, CFTimeInterval delay) {
    if (DDReducedMotion()) return;
    CABasicAnimation *rise = [CABasicAnimation animationWithKeyPath:@"transform.translation.y"];
    rise.fromValue = @(6.0);
    rise.toValue = @(0.0);
    rise.duration = 0.22;
    rise.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];

    CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
    fade.fromValue = @(0.0);
    fade.toValue = @(1.0);
    fade.duration = 0.20;
    fade.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];

    CAAnimationGroup *grp = [CAAnimationGroup animation];
    grp.animations = @[rise, fade];
    grp.duration = 0.22;
    if (delay > 0.0) {
        grp.beginTime = CACurrentMediaTime() + delay;
        grp.fillMode = kCAFillModeBackwards;
    }
    [layer addAnimation:grp forKey:@"skydiveSpringIn"];
}

static void DDSkydiveApplyStrokeDrawIn(CAShapeLayer *layer, CFTimeInterval delay) {
    if (DDReducedMotion()) return;
    CABasicAnimation *draw = [CABasicAnimation animationWithKeyPath:@"strokeEnd"];
    draw.fromValue = @(0.0);
    draw.toValue = @(1.0);
    draw.duration = 0.26;
    draw.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];
    if (delay > 0.0) {
        draw.beginTime = CACurrentMediaTime() + delay;
        draw.fillMode = kCAFillModeBackwards;
    }
    [layer addAnimation:draw forKey:@"skydiveStrokeIn"];
}

// Returns the real rendered display-local (top-left origin) rect of a platter or label element.
static CGRect DDSkydiveElementLocalRect(DDSkydiveElementRecord *rec) {
    if (!rec) return CGRectZero;
    if (rec.platterPanel) {
        NSRect f = rec.platterPanel.frame;
        NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
        CGFloat primaryTop = primary ? NSMaxY(primary.frame) : 900.0;
        CGFloat lx = NSMinX(f) - gSkyScreenOrigin.x;
        CGFloat ly = (primaryTop - NSMaxY(f)) - gSkyScreenOrigin.y;
        return CGRectMake(lx, ly, NSWidth(f), NSHeight(f));
    }
    if (rec.labelView) {
        return rec.labelView.frame;
    }
    return CGRectZero;
}

// Exact point on rectangle `r`'s outer boundary facing `target` (top-left local coordinates).
static CGPoint DDSkydiveRectEdgeToward(CGRect r, CGPoint target) {
    CGFloat cx = CGRectGetMidX(r);
    CGFloat cy = CGRectGetMidY(r);
    CGFloat w = MAX(1.0, CGRectGetWidth(r));
    CGFloat h = MAX(1.0, CGRectGetHeight(r));
    CGFloat dx = target.x - cx;
    CGFloat dy = target.y - cy;
    CGFloat scale = MAX(fabs(dx) / w, fabs(dy) / h);
    if (scale <= 0.5) return CGPointMake(cx, cy);
    return CGPointMake(cx + dx / (2.0 * scale), cy + dy / (2.0 * scale));
}

// Hit-test the actual stroke with a generous tolerance. A large empty
// frame should leave its contents alone. Compute this once, off the hover loop.
static void DDSkydiveRecordStroke(DDSkydiveElementRecord *rec, CGPathRef path,
                                  CGFloat width, BOOL filled) {
    CGFloat padding = MAX(3.0, 0.5 * width);
    rec.screenBoundsLocal = CGRectInset(CGPathGetPathBoundingBox(path), -padding, -padding);
    if (rec.transientMark || filled) return;
    if (rec.hoverPath) CGPathRelease(rec.hoverPath);
    rec.hoverPath = CGPathCreateCopyByStrokingPath(path, NULL, 24 + 2 * padding,
                                                  kCGLineCapRound, kCGLineJoinRound, 0);
}

static void DDSkydiveAddStrokePair(DDSkydiveElementRecord *rec,
                                   CGPathRef path,
                                   NSColor *strokeColor,
                                   NSColor *fillColor,
                                   CGFloat width,
                                   BOOL animateDraw,
                                   CFTimeInterval delay) {
    // Lines and explicit fills share the canvas stroke path.
    CAShapeLayer *main = [CAShapeLayer layer];
    main.frame = gSkyView.bounds;
    main.path = path;
    main.fillColor = fillColor ? fillColor.CGColor : NSColor.clearColor.CGColor;
    main.strokeColor = strokeColor.CGColor;
    main.lineWidth = MIN(width, 12.0);
    main.lineCap = kCALineCapRound;
    main.lineJoin = kCALineJoinRound;
    if (gSkyDarkBackdrop) {
        main.shadowColor = strokeColor.CGColor;
        main.shadowOpacity = 0.36f;
        main.shadowRadius = 6.0;
        main.shadowOffset = CGSizeZero;
    } else {
        main.shadowColor = [[NSColor colorWithSRGBRed:0.06 green:0.09 blue:0.16 alpha:1.0] colorWithAlphaComponent:0.20].CGColor;
        main.shadowOpacity = 0.30f;
        main.shadowRadius = 3.0;
        main.shadowOffset = CGSizeMake(0, 1);
    }

    if (animateDraw) {
        DDSkydiveApplyStrokeDrawIn(main, delay);
    } else {
        DDSkydiveApplySpringAnimation(main, delay);
    }
    [gSkyView.strokeRoot addSublayer:main];
    [rec.layers addObject:main];
    DDSkydiveRecordStroke(rec, path, main.lineWidth, fillColor != nil);
}

static void DDSkydiveAddMark(DDSkydiveElementRecord *rec, CGPathRef path, NSColor *color,
                              CGFloat width, CFTimeInterval delay) {
    for (CALayer *layer in DDMarkerLayers(gSkyView.bounds,path,color,MIN(12,width),delay)) {
        [gSkyView.strokeRoot addSublayer:layer];
        [rec.layers addObject:layer];
    }
    DDSkydiveRecordStroke(rec, path, MIN(12, width), NO);
}

static CGRect DDSkydiveLocalBox(NSArray *a) {
    CGFloat x=[a[0] doubleValue]-gSkyScreenOrigin.x,y=[a[1] doubleValue]-gSkyScreenOrigin.y;
    return CGRectMake(x,y,[a[2] doubleValue]-[a[0] doubleValue],[a[3] doubleValue]-[a[1] doubleValue]);
}

static NSString *DDSkydiveStripTrailingDot(NSString *raw) {
    NSString *s = [raw ?: @"" stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    while ([s hasSuffix:@"●"]) {
        s = [[s substringToIndex:s.length - 1] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
    }
    return s;
}

// Parse only paired inline delimiters. Literal code never becomes a symbol
// or a bold span. The separate copy source retains the original characters.
static NSMutableAttributedString *DDCardText(NSString *text, NSFont *font, NSColor *ink, BOOL dark) {
    NSMutableAttributedString *result = [NSMutableAttributedString new];
    static NSRegularExpression *code;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        code = [NSRegularExpression regularExpressionWithPattern:@"(?<!`)`([^`\r\n]+)`(?!`)" options:0 error:nil];
    });
    NSUInteger at = 0;
    for (NSTextCheckingResult *token in [code matchesInString:text options:0 range:NSMakeRange(0,text.length)]) {
        NSRange before = NSMakeRange(at, token.range.location - at);
        if (before.length) [result appendAttributedString:DDSkydiveRichText(
            [text substringWithRange:before], font, ink, NSTextAlignmentLeft, 4, NO, dark)];
        NSString *value = [text substringWithRange:[token rangeAtIndex:1]];
        NSFont *face = [value containsString:@"://"]
            ? [NSFont systemFontOfSize:font.pointSize weight:NSFontWeightMedium]
            : [NSFont monospacedSystemFontOfSize:font.pointSize - 1 weight:NSFontWeightMedium];
        [result appendAttributedString:[[NSAttributedString alloc] initWithString:value attributes:@{
            NSFontAttributeName:face, NSForegroundColorAttributeName:DDSkydiveColor(dark ? @"#9DE4D0" : @"#006653",ink)
        }]];
        at = NSMaxRange(token.range);
    }
    if (at < text.length) [result appendAttributedString:DDSkydiveRichText(
        [text substringFromIndex:at], font, ink, NSTextAlignmentLeft, 4, NO, dark)];
    return result;
}

// Decorative checkmarks must not turn a qualification into a success.
static BOOL DDCardNeedsNeutralMark(NSString *text) {
    if (!text.length) return NO;
    static NSRegularExpression *qualification;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        qualification = [NSRegularExpression regularExpressionWithPattern:
            @"待确认|待审核|待定|未完成|未核|未开始|未保存|未通过|尚未|暂未|失败|错误|已取消|已停止|已拦截|"
             "待办|进行中|待处理|未执行|未验证|不支持|超时|阻断|未测|未知|无法|未能|需确认|权限不足|"
             "待授权|未获授权|未授权|不确定|未确定|未检查|未实测|待核|未获批准|"
             "pending|failed|unknown|cancelled|canceled|error|blocked|denied|unverified|untested|"
             "not (started|done|verified|saved|tested|confirmed|authorized)"
            options:NSRegularExpressionCaseInsensitive error:nil];
    });
    return !qualification || [qualification firstMatchInString:text options:0 range:NSMakeRange(0,text.length)] != nil;
}

static void DDSkydiveComposePlatterDocs(NSDictionary *el,
                                        BOOL darkBg,
                                        BOOL streaming,
                                        NSAttributedString **outHeader,
                                        NSAttributedString **outBody,
                                        NSString **outCopyText) {
    (void)streaming;
    NSString *title = [el[@"title"] isKindOfClass:NSString.class] ? DDSkydiveStripTrailingDot(el[@"title"]) : @"";
    NSString *titleStyle = [el[@"title_style"] isKindOfClass:NSString.class] ? el[@"title_style"] : @"title1";
    NSString *subtitle = [el[@"subtitle"] isKindOfClass:NSString.class] ? DDSkydiveStripTrailingDot(el[@"subtitle"]) : @"";
    NSString *body = [el[@"body"] isKindOfClass:NSString.class] ? DDSkydiveStripTrailingDot(el[@"body"]) : @"";
    NSArray *items = [el[@"items"] isKindOfClass:NSArray.class] ? el[@"items"] : nil;
    NSString *tintStr = [el[@"tint"] isKindOfClass:NSString.class] ? [el[@"tint"] lowercaseString] : @"";

    NSColor *primaryInk = darkBg
        ? [NSColor colorWithSRGBRed:1.00 green:1.00 blue:1.00 alpha:0.98]
        : [NSColor colorWithSRGBRed:0.08 green:0.09 blue:0.12 alpha:0.95];
    NSColor *bodyInk = darkBg
        ? [NSColor colorWithSRGBRed:0.96 green:0.97 blue:0.99 alpha:0.92]
        : [NSColor colorWithSRGBRed:0.13 green:0.15 blue:0.20 alpha:0.90];
    NSColor *secondaryInk = darkBg
        ? [NSColor colorWithSRGBRed:0.80 green:0.85 blue:0.91 alpha:0.98]
        : [NSColor colorWithSRGBRed:0.32 green:0.36 blue:0.44 alpha:0.80];

    NSMutableAttributedString *headerDoc = [[NSMutableAttributedString alloc] init];
    NSMutableAttributedString *bodyDoc = [[NSMutableAttributedString alloc] init];
    NSMutableArray<NSString *> *copyLines = [NSMutableArray array];

    if (title.length) {
        // Optional subtle semantic status badge beside neutral title when caller supplies tint
        // and title does not already carry an inline icon/symbol.
        BOOL titleHasInlineIcon = [title containsString:@"[[sf:"]
            || [title containsString:@"✅"] || [title containsString:@"❌"]
            || [title containsString:@"⚠️"] || [title containsString:@"ℹ️"];
        NSString *decoratedTitle = title;
        if (!titleHasInlineIcon && tintStr.length) {
            if (([tintStr isEqualToString:@"green"] || [tintStr isEqualToString:@"emerald"])
                && !DDCardNeedsNeutralMark(title)) {
                decoratedTitle = [NSString stringWithFormat:@"[[sf:checkmark.circle.fill:%@]]  %@", darkBg ? @"#34D399" : @"#16A34A", title];
            } else if ([tintStr isEqualToString:@"red"] || [tintStr isEqualToString:@"crimson"]) {
                decoratedTitle = [NSString stringWithFormat:@"[[sf:xmark.circle.fill:%@]]  %@", darkBg ? @"#F87171" : @"#DC2626", title];
            } else if ([tintStr isEqualToString:@"orange"] || [tintStr isEqualToString:@"amber"]) {
                decoratedTitle = [NSString stringWithFormat:@"[[sf:exclamationmark.triangle.fill:%@]]  %@", darkBg ? @"#FBBF24" : @"#D97706", title];
            } else if ([tintStr isEqualToString:@"blue"] || [tintStr isEqualToString:@"sky"]) {
                decoratedTitle = [NSString stringWithFormat:@"[[sf:info.circle.fill:%@]]  %@", darkBg ? @"#60A5FA" : @"#2563EB", title];
            }
        }
        NSFont *tf = DDSkydiveFont(titleStyle, 0, YES);
        tf = [NSFont systemFontOfSize:MIN(22, MAX(20, tf.pointSize)) weight:NSFontWeightSemibold];
        [headerDoc appendAttributedString:DDCardText(decoratedTitle, tf, primaryInk, darkBg)];
        [copyLines addObject:title];
    }
    // The subtitle can use the full card width below the title and scroll
    // with the answer. Long endpoints no longer compete with hover buttons.
    if (subtitle.length) {
        NSFont *sf = [NSFont systemFontOfSize:17 weight:NSFontWeightMedium];
        NSMutableAttributedString *sub = DDCardText(subtitle, sf, secondaryInk, darkBg);
        NSMutableParagraphStyle *p = [NSMutableParagraphStyle new];
        p.lineSpacing = 4;
        p.paragraphSpacing = 10;
        [sub addAttribute:NSParagraphStyleAttributeName value:p range:NSMakeRange(0, sub.length)];
        [bodyDoc appendAttributedString:sub];
        [copyLines addObject:subtitle];
    }
    if (body.length) {
        NSFont *bf = [NSFont systemFontOfSize:18 weight:NSFontWeightRegular];
        for (NSString *line in [body componentsSeparatedByString:@"\n"]) {
            if (bodyDoc.length) [bodyDoc appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n"]];
            NSMutableAttributedString *bd = DDCardText(line, bf, bodyInk, darkBg);
            NSMutableParagraphStyle *p = [NSMutableParagraphStyle new];
            p.lineSpacing = 4;
            p.paragraphSpacing = 8;
            if ([line hasPrefix:@"• "]) p.headIndent = [@"• " sizeWithAttributes:@{NSFontAttributeName:bf}].width;
            [bd addAttribute:NSParagraphStyleAttributeName value:p range:NSMakeRange(0, bd.length)];
            [bodyDoc appendAttributedString:bd];
        }
        [copyLines addObject:body];
    }
    if (items.count) {
        NSFont *itf = [NSFont systemFontOfSize:18 weight:NSFontWeightRegular];
        NSString *checkGreen = darkBg ? @"#2ED39F" : @"#16A34A";
        // In descriptive lists these are bullets, never task receipts. A
        // pending, failed or interactive row keeps its own state indicator.
        BOOL catalog = items.count > 1 && !DDCardNeedsNeutralMark(title)
            && !DDCardNeedsNeutralMark(subtitle) && !DDCardNeedsNeutralMark(body);
        for (id raw in items) {
            if (!catalog || ![raw isKindOfClass:NSString.class] || ![raw containsString:@"·"]
                || DDCardNeedsNeutralMark(raw)) {
                catalog = NO;
                break;
            }
        }
        NSString *pendingGray = @"#94A3B8";
        NSUInteger idx = 0;
        for (id rawItem in items) {
            NSString *line = [rawItem isKindOfClass:NSString.class] ? DDSkydiveStripTrailingDot(rawItem) : @"";
            if (!line.length) continue;
            if (bodyDoc.length) [bodyDoc appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n"]];
            NSString *prefixed = nil;
            BOOL hasOwnLead = NO;
            if ([line hasPrefix:@"[x] "] || [line hasPrefix:@"[X] "] || [line hasPrefix:@"[✓] "]) {
                NSString *rest = [[line substringFromIndex:4] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
                prefixed = DDCardNeedsNeutralMark(rest)
                    ? [NSString stringWithFormat:@"[[sf:circle:%@]]  %@", pendingGray, rest]
                    : [NSString stringWithFormat:@"[[sf:checkmark.circle.fill:%@]]  %@", checkGreen, rest];
                hasOwnLead = YES;
            } else if ([line hasPrefix:@"[ ] "]) {
                NSString *rest = [[line substringFromIndex:4] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
                prefixed = [NSString stringWithFormat:@"[[sf:circle:%@]]  %@", pendingGray, rest];
                hasOwnLead = YES;
            } else {
                hasOwnLead = [line hasPrefix:@"[[sf:"] || [line hasPrefix:@"•"] || [line hasPrefix:@"✅"]
                    || [line hasPrefix:@"❌"] || [line hasPrefix:@"⚠️"] || [line hasPrefix:@"🖼️"]
                    || [line hasPrefix:@"🎬"] || [line hasPrefix:@"🎙️"] || [line hasPrefix:@"📄"];
                if (catalog && !hasOwnLead) {
                    prefixed = [NSString stringWithFormat:@"[[sf:checkmark.circle.fill:%@]]\t%@",checkGreen,line];
                    hasOwnLead = YES;
                } else {
                    prefixed = hasOwnLead ? line : [NSString stringWithFormat:@"•  %@", line];
                }
            }
            NSMutableAttributedString *li = DDCardText(prefixed, itf, bodyInk, darkBg);
            NSMutableParagraphStyle *p = [[NSMutableParagraphStyle alloc] init];
            p.paragraphSpacingBefore = idx ? 8 : 0;
            p.headIndent = hasOwnLead ? 28 : 18;
            p.tabStops = @[[[NSTextTab alloc] initWithTextAlignment:NSTextAlignmentLeft location:28 options:@{}]];
            p.lineSpacing = 4;
            [li addAttribute:NSParagraphStyleAttributeName value:p range:NSMakeRange(0, li.length)];
            [bodyDoc appendAttributedString:li];
            [copyLines addObject:line];
            idx++;
        }
    }

    if (outHeader) *outHeader = headerDoc;
    if (outBody) *outBody = bodyDoc;
    if (outCopyText) *outCopyText = [copyLines componentsJoinedByString:@"\n"];
}

static CGFloat DDPlatterTextHeight(NSTextField *field, NSAttributedString *text, CGFloat width) {
    field.usesSingleLineMode = NO;
    field.lineBreakMode = NSLineBreakByWordWrapping;
    field.attributedStringValue = text;
    if (!text.length) return 0;
    NSSize s = [field.cell cellSizeForBounds:NSMakeRect(0,0,MAX(30,width),CGFLOAT_MAX)];
    return ceil(s.height) + 2;
}

// The final layout can have wider bounds than its streaming placeholder.
static CGFloat DDPlatterWidth(NSDictionary *el) {
    return MAX(220, MIN(600, fabs([el[@"x2"] doubleValue] - [el[@"x1"] doubleValue])));
}

static void DDSkydiveLayoutPlatter(DDSkydivePlatterPanel *panel, NSDictionary *el, BOOL streaming) {
    NSAttributedString *header = nil, *body = nil;
    NSString *plain = nil;
    DDSkydiveComposePlatterDocs(el, YES, streaming, &header, &body, &plain);
    panel.spec = el;
    panel.copyableText = plain ?: @"";
    BOOL canFold = body.length && (header.length || [body.string containsString:@"\n"] || body.length > 42);
    if (!canFold && !streaming) panel.collapsed = NO;
    BOOL folded = canFold && panel.collapsed;
    const CGFloat x = 20, pad = 16, controls = canFold ? 96 : 62;
    NSScreen *screen = DDSkydiveScreenForRect(panel.logicalTopX + 1, panel.logicalTopY + 1, NULL);
    NSRect safe = screen ? NSInsetRect(screen.visibleFrame,14,14) : NSZeroRect;
    safe.size.height = MAX(100, safe.size.height - 44);
    CGFloat maxW = DDPlatterWidth(el);
    if (screen) maxW = MIN(maxW, NSWidth(safe));
    CGFloat maxH = screen ? MIN(440, MIN(NSHeight(safe), floor(NSHeight(screen.frame)*.56))) : 440;
    CGFloat headerW = header.length ? ceil(header.size.width) + controls + 6 : 0;
    CGFloat bodyW = body.length ? ceil(body.size.width) + 10 : 0;
    CGFloat desired = MAX(headerW, bodyW + (!header.length && !canFold ? controls : 0));
    CGFloat w = MIN(maxW, MAX(canFold ? 220 : 170, desired + 2*x));
    CGFloat innerW = w - 2*x;
    CGFloat hh = DDPlatterTextHeight(panel.headerField, header, innerW-controls);
    // A long heading must remain reachable even in a narrow display.
    if (!folded && hh > MIN(78, maxH * .45)) {
        NSMutableAttributedString *scrolling = [header mutableCopy];
        if (body.length) {
            [scrolling appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n"]];
            [scrolling appendAttributedString:body];
        }
        header = nil;
        body = scrolling;
        bodyW = CGFLOAT_MAX;
        hh = 0;
    }
    BOOL shelf = !header.length && (canFold || bodyW > innerW-controls);
    CGFloat bw = !header.length && !shelf ? innerW-controls : innerW;
    CGFloat bh = DDPlatterTextHeight(panel.bodyField, body, bw);
    CGFloat y = header.length ? pad+hh+(body.length ? 8 : 0) : (shelf ? 46 : pad);
    CGFloat h = folded ? 52 : MIN(maxH, MAX(52, y+bh+pad));
    CGFloat radius = MIN(panel.requestedRadius, floor(h/2));
    NSRect frame = DDSkydiveToAppKitRect(panel.logicalTopX,panel.logicalTopY,w,h);
    if (screen) {
        frame.origin.x = MAX(NSMinX(safe), MIN(frame.origin.x, NSMaxX(safe)-w));
        frame.origin.y = MAX(NSMinY(safe), MIN(frame.origin.y, NSMaxY(safe)-h));
    }
    [panel setFrame:frame display:YES];
    panel.baseOrigin = frame.origin;
    panel.innerContent.frame = NSMakeRect(0,0,w,h);
    panel.innerContent.radius = radius;
    [panel.innerContent setNeedsDisplay:YES];

    if (folded) {
        NSString *first = [plain componentsSeparatedByString:@"\n"].firstObject;
        header = DDCardText(first, [NSFont systemFontOfSize:18 weight:NSFontWeightSemibold], NSColor.whiteColor, YES);
    }
    panel.headerField.hidden = !header.length;
    panel.headerField.usesSingleLineMode = folded;
    panel.headerField.lineBreakMode = folded ? NSLineBreakByTruncatingTail : NSLineBreakByWordWrapping;
    panel.headerField.frame = NSMakeRect(x, folded ? 13 : pad, innerW-controls, folded ? 26 : hh);
    if (folded) panel.headerField.attributedStringValue = header;
    panel.bodyScroll.hidden = folded || !body.length;
    CGFloat visibleH = MAX(1,h-y-pad);
    NSPoint offset = panel.bodyScroll.contentView.bounds.origin;
    panel.bodyScroll.frame = NSMakeRect(x, y, bw, visibleH);
    panel.bodyScroll.hasVerticalScroller = bh>visibleH;
    panel.bodyField.frame = NSMakeRect(0,0,bw,MAX(1,bh));

    [panel.bodyScroll.contentView scrollToPoint:NSMakePoint(0, MIN(MAX(0, bh-visibleH),offset.y))];
    [panel.bodyScroll reflectScrolledClipView:panel.bodyScroll.contentView];

    panel.closeButton.frame = NSMakeRect(w-40,12,28,28);
    panel.foldButton.frame = NSMakeRect(w-74,12,28,28);
    panel.clipButton.frame = NSMakeRect(w-(canFold?108:74),12,28,28);
    panel.foldButton.hidden = !canFold;
    NSString *label = folded ? @"展开" : @"收起";
    panel.foldButton.image = [NSImage imageWithSystemSymbolName:folded ? @"chevron.down" : @"chevron.up"
                                       accessibilityDescription:label];
    panel.foldButton.toolTip = label;
    [panel.foldButton setAccessibilityLabel:label];
}

static NSTextField *DDSkydiveMakePlatterLabel(void) {
    NSTextField *tf = [[NSTextField alloc] initWithFrame:NSZeroRect];
    tf.editable = NO;
    tf.selectable = YES;
    tf.bordered = NO;
    tf.drawsBackground = NO;
    tf.allowsEditingTextAttributes = YES;
    tf.lineBreakMode = NSLineBreakByWordWrapping;
    tf.usesSingleLineMode = NO;
    return tf;
}

// Non-activating card. The source window keeps keyboard focus.
static DDSkydivePlatterPanel *DDSkydiveBuildPlatter(NSDictionary *el,
                                                    NSString *eid,
                                                    uint32_t attachWinId,
                                                    NSString *attachBundle,
                                                    CFTimeInterval delay,
                                                    BOOL streaming) {
    double lx1 = [el[@"x1"] doubleValue];
    double ly1 = [el[@"y1"] doubleValue];
    double lx2 = [el[@"x2"] doubleValue];
    double ly2 = [el[@"y2"] doubleValue];
    BOOL darkBg = YES;
    CGFloat radius = el[@"radius"] ? MAX(14.0, MIN(26.0, [el[@"radius"] doubleValue])) : 17.0;
    CGFloat w = DDPlatterWidth(el);
    CGFloat topX = MIN(lx1, lx2);
    CGFloat topY = MIN(ly1, ly2);

    NSColor *primaryInk = darkBg
        ? [NSColor colorWithSRGBRed:1.00 green:1.00 blue:1.00 alpha:0.96]
        : [NSColor colorWithSRGBRed:0.08 green:0.10 blue:0.15 alpha:0.94];
    NSColor *secondaryInk = darkBg
        ? [NSColor colorWithSRGBRed:0.84 green:0.88 blue:0.94 alpha:0.84]
        : [NSColor colorWithSRGBRed:0.32 green:0.37 blue:0.46 alpha:0.84];

    DDSkydivePlatterPanel *panel = [[DDSkydivePlatterPanel alloc]
        initWithContentRect:DDSkydiveToAppKitRect(topX, topY, w, 96.0)
                  styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                    backing:NSBackingStoreBuffered
                      defer:NO];
    panel.elementId = eid;
    panel.attachedWindowId = attachWinId;
    panel.attachedBundleId = attachBundle;
    panel.darkBg = darkBg;
    panel.logicalTopX = topX;
    panel.logicalTopY = topY;
    panel.requestedRadius = radius;
    panel.backgroundColor = NSColor.clearColor;
    panel.opaque = NO;
    panel.hasShadow = YES;
    panel.movableByWindowBackground = YES;
    panel.hidesOnDeactivate = NO;
    panel.ignoresMouseEvents = gSkyPassThrough;
    panel.level = NSFloatingWindowLevel + 2;
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                             | NSWindowCollectionBehaviorFullScreenAuxiliary
                             | NSWindowCollectionBehaviorIgnoresCycle;
    panel.appearance = [NSAppearance appearanceNamed:darkBg ? NSAppearanceNameVibrantDark : NSAppearanceNameVibrantLight];

    DDSkydiveFlippedContent *inner = [[DDSkydiveFlippedContent alloc] initWithFrame:NSMakeRect(0, 0, w, 96.0)];
    panel.innerContent = inner;

    panel.headerField = DDSkydiveMakePlatterLabel();
    [inner addSubview:panel.headerField];

    panel.bodyField = DDSkydiveMakePlatterLabel();
    panel.bodyScroll = [[NSScrollView alloc] initWithFrame:NSZeroRect];
    panel.bodyScroll.drawsBackground = NO;
    panel.bodyScroll.borderType = NSNoBorder;
    panel.bodyScroll.scrollerStyle = NSScrollerStyleOverlay;
    panel.bodyScroll.autohidesScrollers = YES;
    panel.bodyScroll.documentView = panel.bodyField;
    [inner addSubview:panel.bodyScroll];

    NSButton *closeBtn = DDMakeGlassMicroButton(
        NSMakeRect(0,0,28,28), @"xmark", @"关闭", primaryInk, darkBg, 0.16, panel, @selector(onCloseTapped:));
    closeBtn.alphaValue = 0.0;
    [inner addSubview:closeBtn];
    panel.closeButton = closeBtn;

    NSButton *copyBtn = DDMakeGlassMicroButton(
        NSMakeRect(0,0,28,28), @"doc.on.doc", @"复制", secondaryInk, darkBg, 0.14, panel, @selector(onCopyTapped:));
    copyBtn.alphaValue = 0.0;
    [inner addSubview:copyBtn];
    panel.clipButton = copyBtn;

    panel.foldButton = DDMakeGlassMicroButton(NSMakeRect(0,0,28,28), @"chevron.up", @"收起",
                                                 primaryInk,darkBg,0.14,panel,@selector(onFoldTapped:));
    panel.foldButton.alphaValue = 0;
    for (NSButton *button in @[closeBtn, copyBtn, panel.foldButton]) {
        button.symbolConfiguration = [NSImageSymbolConfiguration configurationWithPointSize:13 weight:NSFontWeightMedium];
    }
    [inner addSubview:panel.foldButton];
    panel.contentView = inner;

    NSTrackingArea *ta = [[NSTrackingArea alloc] initWithRect:inner.bounds
                                                      options:(NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect)
                                                        owner:panel
                                                     userInfo:nil];
    [inner addTrackingArea:ta];
    panel.hoverArea = ta;

    __weak DDSkydivePlatterPanel *owner = panel;
    panel.onDismiss = ^(NSString *dismissId) {
        DDSkydiveElementRecord *active = gSkyElements[dismissId];
        if (active.platterPanel && active.platterPanel == owner) DDSkydiveDismissElement(active);
    };

    DDSkydiveLayoutPlatter(panel, el, streaming);

    panel.alphaValue = (DDReducedMotion() || streaming) ? 1.0 : 0.0;
    DD_PRESENT_MARKER_WINDOW(panel);
    if (!DDReducedMotion() && !streaming) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(delay * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
            [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
                ctx.duration = 0.22;
                ctx.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionEaseOut];
                panel.animator.alphaValue = 1.0;
            }];
        });
    }
    return panel;
}

static NSAttributedString *DDSkydiveBuildLabelAttributed(NSDictionary *el,
                                                         NSFont **outFont,
                                                         NSTextAlignment *outAlign) {
    NSString *text = [el[@"text"] isKindOfClass:NSString.class] ? DDSkydiveStripTrailingDot(el[@"text"]) : @"";
    NSString *alignStr = [el[@"align"] isKindOfClass:NSString.class] ? [el[@"align"] lowercaseString] : @"left";
    NSTextAlignment align = [alignStr isEqualToString:@"center"] ? NSTextAlignmentCenter
        : ([alignStr isEqualToString:@"right"] ? NSTextAlignmentRight : NSTextAlignmentLeft);
    NSFont *font = [NSFont systemFontOfSize:16.5 weight:NSFontWeightSemibold];
    NSColor *ink = [NSColor colorWithSRGBRed:0.99 green:0.99 blue:1.00 alpha:0.98];
    NSMutableAttributedString *attr = [DDSkydiveRichText(text, font, ink, align, 3.0, NO, YES) mutableCopy];
    if (outFont) *outFont = font;
    if (outAlign) *outAlign = align;
    return attr;
}

static NSSize DDSkydiveLabelSize(NSDictionary *el, NSAttributedString *attr) {
    CGFloat maxW = [el[@"max_width"] doubleValue] > 60 ? MIN(360, [el[@"max_width"] doubleValue]) : 320;
    NSRect measured = [attr boundingRectWithSize:NSMakeSize(maxW-40, CGFLOAT_MAX)
        options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading];
    return NSMakeSize(MIN(maxW, ceil(NSWidth(measured))+40), MAX(44, ceil(NSHeight(measured))+24));
}

uint64_t doudive_skydive_canvas_apply_json(const char *json_utf8) {
    if (!json_utf8) return 0;
    NSData *data = [NSData dataWithBytes:json_utf8 length:strlen(json_utf8)];
    NSDictionary *payload = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![payload isKindOfClass:NSDictionary.class]) return 0;
    uint64_t receipt = atomic_fetch_add(&gSkyReceiptSeq, 1);

    dispatch_async(dispatch_get_main_queue(), ^{
        if (receipt < atomic_load(&gSkyCancelledBefore)) return;
        NSArray *elements = [payload[@"elements"] isKindOfClass:NSArray.class] ? payload[@"elements"] : nil;
        if (receipt < gSkySpatialFloor) {
            // Test before applying clear/remove. A queued spatial batch must
            // neither reappear nor replace the answer on the new desktop.
            for (id el in elements) {
                if (![el isKindOfClass:NSDictionary.class] || ![el[@"kind"] isKindOfClass:NSString.class] ||
                    ![[el[@"kind"] lowercaseString] isEqual:@"platter"]) return;
            }
        }
        NSString *group=[payload[@"group_id"] isKindOfClass:NSString.class]?payload[@"group_id"]:nil;
        if (group.length && [gSkyDismissed containsObject:group]) return;
        if (payload[@"dark_bg"] != nil) {
            gSkyDarkBackdrop = [payload[@"dark_bg"] boolValue];
        }
        BOOL shouldClear = [payload[@"clear"] boolValue];
        if (shouldClear) {
            DDSkydiveClearAllNow();
        }
        NSArray *removeIds = [payload[@"remove_ids"] isKindOfClass:NSArray.class] ? payload[@"remove_ids"] : nil;
        for (id rid in removeIds) {
            if ([rid isKindOfClass:NSString.class]) {
                DDSkydiveRemoveElement(rid, YES);
            }
        }
        if (!elements.count) {
            if (shouldClear || removeIds.count) atomic_store(&gSkyMounted[receipt % 128],receipt);
            return;
        }

        // Single-surface mutual exclusion: when Skydive presents a new answer platter or text
        // overlay, dismiss any stale interactive/brief answerPanel from an earlier turn so two
        // floating Liquid Glass cards never overlap on screen.
        BOOL hasTextOverlay = NO;
        for (id item in elements) {
            if (![item isKindOfClass:NSDictionary.class]) continue;
            NSString *k = [item[@"kind"] isKindOfClass:NSString.class] ? [item[@"kind"] lowercaseString] : @"";
            if ([k isEqualToString:@"platter"] || [k isEqualToString:@"label"]) {
                hasTextOverlay = YES;
                break;
            }
        }
        if (hasTextOverlay) {
            doudive_ui_dismiss_stale_answer_for_canvas();
        }

        double dispOx = [payload[@"display_origin_x"] doubleValue];
        double dispOy = [payload[@"display_origin_y"] doubleValue];
        double dispW = [payload[@"display_width"] doubleValue];
        double dispH = [payload[@"display_height"] doubleValue];
        CGPoint screenOrig = CGPointZero;
        NSScreen *screen = DDSkydiveScreenForRect(dispOx + MAX(1.0, dispW) * 0.5, dispOy + MAX(1.0, dispH) * 0.5, &screenOrig);
        DDSkydiveEnsureWindow(screen, screenOrig);

        uint32_t attachWinId = (uint32_t)[payload[@"attach_window_id"] unsignedIntValue];
        NSString *attachBundle = [payload[@"attach_bundle_id"] isKindOfClass:NSString.class] ? payload[@"attach_bundle_id"] : @"";
        CGRect initWinRect = CGRectZero;
        if (attachWinId != 0 && !DDSkydiveQueryWindowRect(attachWinId, &initWinRect)) {
            // Retired windows cannot own new coordinate-bound marks.
            if (!hasTextOverlay) return;
            attachWinId = 0;
        }

        gSkyHiddenByAppSwitch = NO;

        NSUInteger idx = 0;
        for (id item in elements) {
            if (![item isKindOfClass:NSDictionary.class]) continue;
            NSDictionary *el = item;
            NSString *kind = [el[@"kind"] isKindOfClass:NSString.class] ? [el[@"kind"] lowercaseString] : @"";
            BOOL streaming = [el[@"streaming"] boolValue];
            NSString *eid = ([el[@"id"] isKindOfClass:NSString.class] && [el[@"id"] length] > 0)
                ? el[@"id"]
                : [NSString stringWithFormat:@"sky_%lu", (unsigned long)(gSkyAutoIdSeq++)];

            if (group.length && [gSkyDismissed containsObject:[group stringByAppendingFormat:@"/%@",eid]]) continue;
            // Zero-flicker in-place updates for live streaming `label` and `platter` elements!
            DDSkydiveElementRecord *existing = gSkyElements[eid];
            if (existing && [kind isEqualToString:@"label"] && existing.labelView) {
                NSString *text = [el[@"text"] isKindOfClass:NSString.class] ? el[@"text"] : @"";
                if (!text.length) continue;
                NSFont *font = nil;
                NSTextAlignment align = NSTextAlignmentLeft;
                NSAttributedString *attr = DDSkydiveBuildLabelAttributed(el, &font, &align);
                NSSize size = DDSkydiveLabelSize(el, attr);
                CGFloat vw = size.width, vh = size.height;
                if (!streaming && el[@"x"] && el[@"y"]) {
                    CGFloat newX = (CGFloat)([el[@"x"] doubleValue] - gSkyScreenOrigin.x);
                    CGFloat newY = (CGFloat)([el[@"y"] doubleValue] - gSkyScreenOrigin.y);
                    if (fabs(newX - existing.labelView.anchorX) > 4.0 ||
                        fabs(newY - existing.labelView.anchorY) > 4.0) {
                        existing.labelView.anchorX = newX;
                        existing.labelView.anchorY = newY;
                    }
                }
                CGFloat sx = existing.labelView.anchorX;
                CGFloat sy = existing.labelView.anchorY;
                if (align == NSTextAlignmentCenter) sx -= vw * 0.5;
                else if (align == NSTextAlignmentRight) sx -= vw;
                sx = MAX(14.0, MIN(sx, NSWidth(gSkyView.bounds) - vw - 14.0));
                sy = MAX(42.0, MIN(sy, NSHeight(gSkyView.bounds) - vh - 16.0));
                DDSkydiveSetReceipt(existing, receipt);
                existing.drawGroup=group;
                existing.labelView.attributed = attr;
                existing.labelView.frame = NSMakeRect(round(sx), round(sy), vw, vh);
                existing.labelView.baseFrame = existing.labelView.frame;
                existing.screenBoundsLocal = existing.labelView.frame;
                [existing.labelView setNeedsDisplay:YES];
                idx++;
                continue;
            }
            if ([kind isEqualToString:@"platter"] && existing.platterPanel &&
                (existing.drawGroup == group || [existing.drawGroup isEqual:group])) {
                if (!streaming && el[@"x1"] && el[@"y1"] && el[@"x2"] && el[@"y2"]) {
                    CGFloat newTopX = (CGFloat)fmin([el[@"x1"] doubleValue], [el[@"x2"] doubleValue]);
                    CGFloat newTopY = (CGFloat)fmin([el[@"y1"] doubleValue], [el[@"y2"] doubleValue]);
                    if (fabs(newTopX - existing.platterPanel.logicalTopX) > 4.0 ||
                        fabs(newTopY - existing.platterPanel.logicalTopY) > 4.0) {
                        existing.platterPanel.logicalTopX = newTopX;
                        existing.platterPanel.logicalTopY = newTopY;
                    }
                }
                DDSkydiveSetReceipt(existing, receipt);
                existing.drawGroup=group;
                DDSkydiveLayoutPlatter(existing.platterPanel, el, streaming);
                idx++;
                continue;
            }

            if (existing) {
                DDSkydiveRemoveElement(eid, NO);
            }

            DDSkydiveElementRecord *rec = [[DDSkydiveElementRecord alloc] init];
            rec.receipt = receipt;
            rec.elementId = eid;
            rec.drawGroup=group;
            rec.transientMark=[payload[@"transient"] boolValue];
            rec.attachedWindowId = attachWinId;
            rec.attachedBundleId = attachBundle;
            rec.initialWindowRect = initWinRect;
            rec.screenBoundsLocal = CGRectNull;
            CFTimeInterval delay = streaming ? 0.0 : MIN(0.32, idx * 0.055);

            if ([kind isEqualToString:@"platter"]) {
                rec.platterPanel = DDSkydiveBuildPlatter(el, eid, attachWinId, attachBundle, delay, streaming);
            } else if ([kind isEqualToString:@"label"]) {
                NSString *text = [el[@"text"] isKindOfClass:NSString.class] ? el[@"text"] : @"";
                if (!text.length) continue;
                NSFont *font = nil;
                NSTextAlignment align = NSTextAlignmentLeft;
                NSAttributedString *attr = DDSkydiveBuildLabelAttributed(el, &font, &align);

                NSSize size = DDSkydiveLabelSize(el, attr);
                CGFloat vw = size.width, vh = size.height;
                CGFloat rawX = (CGFloat)([el[@"x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat rawY = (CGFloat)([el[@"y"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat sx = rawX;
                CGFloat sy = rawY;
                if (align == NSTextAlignmentCenter) sx -= vw * 0.5;
                else if (align == NSTextAlignmentRight) sx -= vw;
                sx = MAX(14.0, MIN(sx, NSWidth(gSkyView.bounds) - vw - 14.0));
                sy = MAX(42.0, MIN(sy, NSHeight(gSkyView.bounds) - vh - 16.0));

                DDSkydiveLabelView *lv = [[DDSkydiveLabelView alloc] initWithFrame:NSMakeRect(round(sx), round(sy), vw, vh)];
                lv.wantsLayer = YES;
                lv.attributed = attr;
                lv.elementId = eid;
                lv.attachedWindowId = attachWinId;
                lv.anchorX = rawX;
                lv.anchorY = rawY;
                lv.baseFrame = lv.frame;
                [gSkyView addSubview:lv];
                if (!streaming) {
                    DDSkydiveApplySpringAnimation(lv.layer, delay);
                }
                rec.labelView = lv;
                rec.screenBoundsLocal = lv.frame;
            } else if ([kind isEqualToString:@"arc"] && el[@"radius"] && (el[@"start_angle"] || el[@"end_angle"])) {
                // Skydive geometric circular arc primitive: arc(cx, cy, r, start_angle, end_angle)
                CGFloat cx = (CGFloat)([el[@"x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat cy = (CGFloat)([el[@"y"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat r = MAX(8.0, MIN(400.0, (CGFloat)[el[@"radius"] doubleValue]));
                CGFloat startRad = (CGFloat)([el[@"start_angle"] doubleValue] * M_PI / 180.0);
                CGFloat endRad = (CGFloat)((el[@"end_angle"] ? [el[@"end_angle"] doubleValue] : 180.0) * M_PI / 180.0);
                CGFloat width = [el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 3.2;
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                CGMutablePathRef path = CGPathCreateMutable();
                CGPathAddArc(path, NULL, cx, cy, r, startRad, endRad, false);
                DDSkydiveAddStrokePair(rec, path, col, nil, width, YES, delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"arrow"] && [el[@"standalone"] boolValue]) {
                NSArray *box=el[@"target_rect"];
                if (![box isKindOfClass:NSArray.class] || box.count!=4) continue;
                CGRect target=DDSkydiveLocalBox(box);
                NSMutableArray<NSValue *> *avoid=[NSMutableArray array];
                for (NSArray *bounds in el[@"avoid"]) {
                    if ([bounds isKindOfClass:NSArray.class] && bounds.count==4)
                        [avoid addObject:[NSValue valueWithRect:DDSkydiveLocalBox(bounds)]];
                }
                for (DDSkydiveElementRecord *other in gSkyElements.allValues) {
                    CGRect area=DDSkydiveElementLocalRect(other);
                    if (CGRectIsEmpty(area)) area=other.screenBoundsLocal;
                    if (!CGRectIsEmpty(area)) [avoid addObject:[NSValue valueWithRect:area]];
                }
                DDMarkerLeader leader=DDMarkerPlace(gSkyView.bounds,target,avoid);
                CGPathRef path=DDMarkerCreatePath(target,DDGuideArrow,leader);
                CGFloat width=[el[@"width"] doubleValue];
                DDSkydiveAddMark(rec,path,DDSkydiveColor(el[@"color"],DDAccent()),width>.5?width:3.2,delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"arrow"] || [kind isEqualToString:@"line"] || [kind isEqualToString:@"arc"]) {
                CGFloat x1 = (CGFloat)([el[@"from_x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y1 = (CGFloat)([el[@"from_y"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat x2 = (CGFloat)([el[@"to_x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y2 = (CGFloat)([el[@"to_y"] doubleValue] - gSkyScreenOrigin.y);

                // Re-anchor arrow tail directly onto the ACTUAL CoreText-measured & screen-clamped
                // platter/label rect when `from_element_id` is present (zero estimated-height drift!).
                CGRect srcRect = CGRectZero;
                NSString *fromId = [el[@"from_element_id"] isKindOfClass:NSString.class] ? el[@"from_element_id"] : nil;
                if (fromId.length) {
                    DDSkydiveElementRecord *srcRec = gSkyElements[fromId];
                    srcRect = DDSkydiveElementLocalRect(srcRec);
                    if (!CGRectIsEmpty(srcRect)) {
                        CGPoint startPt = DDSkydiveRectEdgeToward(CGRectInset(srcRect, -6.0, -6.0), CGPointMake(x2, y2));
                        x1 = startPt.x;
                        y1 = startPt.y;
                    }
                }
                // Re-anchor arrow tip onto the outer edge of the AX-snapped target control box
                // facing the real arrow tail, stopping 5pt clear so button text is never covered.
                NSArray *tRectArr = [el[@"target_rect"] isKindOfClass:NSArray.class] ? el[@"target_rect"] : nil;
                if (tRectArr.count == 4) {
                    CGFloat tl = (CGFloat)([tRectArr[0] doubleValue] - gSkyScreenOrigin.x);
                    CGFloat tt = (CGFloat)([tRectArr[1] doubleValue] - gSkyScreenOrigin.y);
                    CGFloat tr = (CGFloat)([tRectArr[2] doubleValue] - gSkyScreenOrigin.x);
                    CGFloat tb = (CGFloat)([tRectArr[3] doubleValue] - gSkyScreenOrigin.y);
                    CGRect tBox = CGRectMake(MIN(tl, tr), MIN(tt, tb), MAX(4.0, fabs(tr - tl)), MAX(4.0, fabs(tb - tt)));
                    CGPoint tipPt = DDSkydiveRectEdgeToward(CGRectInset(tBox, -5.0, -5.0), CGPointMake(x1, y1));
                    x2 = tipPt.x;
                    y2 = tipPt.y;
                    if (!CGRectIsEmpty(srcRect)) {
                        CGPoint refinedStart = DDSkydiveRectEdgeToward(CGRectInset(srcRect, -6.0, -6.0), CGPointMake(x2, y2));
                        x1 = refinedStart.x;
                        y1 = refinedStart.y;
                    }
                }
                if (hypot(x2 - x1, y2 - y1) < 6.0) continue;

                CGFloat width = [el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 3.2;
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                BOOL drawHead = [kind isEqualToString:@"arrow"] || ([kind isEqualToString:@"arc"] && (el[@"arrow"] == nil || [el[@"arrow"] boolValue]));

                CGMutablePathRef path = CGPathCreateMutable();
                CGPathMoveToPoint(path, NULL, x1, y1);
                double backAngle = atan2(y1 - y2, x1 - x2);
                if ([kind isEqualToString:@"arc"]) {
                    double dx = x2 - x1, dy = y2 - y1;
                    double mx = (x1 + x2) * 0.5, my = (y1 + y2) * 0.5;
                    double bend;
                    if (el[@"bend"]) {
                        // Clamp explicit bend strictly to prevent runaway off-screen Bezier loops.
                        bend = fmax(-0.36, fmin(0.36, [el[@"bend"] doubleValue]));
                    } else {
                        bend = 0.16;
                        if (!CGRectIsEmpty(srcRect)) {
                            // Pick the bend sign whose control point bows AWAY from the platter center
                            // so curved arrows never sweep backward through the floating card.
                            CGPoint sc = CGPointMake(CGRectGetMidX(srcRect), CGRectGetMidY(srcRect));
                            double cxPos = mx - dy * bend, cyPos = my + dx * bend;
                            double cxNeg = mx + dy * bend, cyNeg = my - dx * bend;
                            double dPos = hypot(cxPos - sc.x, cyPos - sc.y);
                            double dNeg = hypot(cxNeg - sc.x, cyNeg - sc.y);
                            if (dNeg > dPos) bend = -bend;
                        }
                    }
                    double cx = mx - dy * bend;
                    double cy = my + dx * bend;
                    CGPathAddQuadCurveToPoint(path, NULL, cx, cy, x2, y2);
                    backAngle = atan2(cy - y2, cx - x2);
                } else {
                    CGPathAddLineToPoint(path, NULL, x2, y2);
                }
                if (drawHead) {
                    DDMarkerArrowhead(path, CGPointMake(x2, y2), backAngle, 14.0);
                }
                if (drawHead) DDSkydiveAddMark(rec,path,col,width,delay);
                else DDSkydiveAddStrokePair(rec, path, col, nil, width, YES, delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"polyline"]) {
                NSArray *pts = [el[@"points"] isKindOfClass:NSArray.class] ? el[@"points"] : nil;
                if (pts.count < 2) continue;
                CGFloat width = [el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 3.2;
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                CGMutablePathRef path = CGPathCreateMutable();
                for (NSUInteger i = 0; i < pts.count; i++) {
                    NSArray *pair = [pts[i] isKindOfClass:NSArray.class] ? pts[i] : nil;
                    if (pair.count < 2) continue;
                    CGFloat px = (CGFloat)([pair[0] doubleValue] - gSkyScreenOrigin.x);
                    CGFloat py = (CGFloat)([pair[1] doubleValue] - gSkyScreenOrigin.y);
                    if (i == 0) CGPathMoveToPoint(path, NULL, px, py);
                    else CGPathAddLineToPoint(path, NULL, px, py);
                }
                DDSkydiveAddStrokePair(rec, path, col, nil, width, YES, delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"circle"]) {
                CGFloat cx = (CGFloat)([el[@"x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat cy = (CGFloat)([el[@"y"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat rawR = [el[@"radius"] doubleValue] > 0.0 ? (CGFloat)[el[@"radius"] doubleValue] : 28.0;
                CGFloat fallbackR = MAX(6.0, MIN(56.0, rawR));
                CGFloat rx = el[@"rx"] ? MAX(6.0, MIN(NSWidth(gSkyView.bounds), (CGFloat)[el[@"rx"] doubleValue])) : fallbackR;
                CGFloat ry = el[@"ry"] ? MAX(6.0, MIN(NSHeight(gSkyView.bounds), (CGFloat)[el[@"ry"] doubleValue])) : fallbackR;
                CGFloat width = [el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 2.2;
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                NSColor *fill = el[@"fill"] ? DDSkydiveColor(el[@"fill"], [col colorWithAlphaComponent:0.06])
                                            : [col colorWithAlphaComponent:0.05];
                NSArray *target=el[@"target_rect"];
                CGPathRef path = [target isKindOfClass:NSArray.class] && target.count==4
                    ? DDMarkerCreatePath(DDSkydiveLocalBox(target),DDGuideCircle,(DDMarkerLeader){0})
                    : CGPathCreateWithEllipseInRect(CGRectMake(cx-rx,cy-ry,rx*2,ry*2),NULL);
                if (el[@"fill"]) DDSkydiveAddStrokePair(rec,path,col,fill,width,YES,delay);
                else DDSkydiveAddMark(rec,path,col,width,delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"rect"] || [kind isEqualToString:@"box"] || [kind isEqualToString:@"fill"]) {
                CGFloat x1 = (CGFloat)([el[@"x1"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y1 = (CGFloat)([el[@"y1"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat x2 = (CGFloat)([el[@"x2"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y2 = (CGFloat)([el[@"y2"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat rw = MAX(14.0, fabs(x2 - x1));
                CGFloat rh = MAX(14.0, fabs(y2 - y1));
                CGRect box = CGRectMake((x1 + x2 - rw) * 0.5, (y1 + y2 - rh) * 0.5, rw, rh);
                BOOL enclosesTarget = [el[@"ax_snapped"] boolValue] || [el[@"enclose"] boolValue];
                if (enclosesTarget) box=DDMarkerOutline(box,DDGuideFrame);
                CGFloat maxRad = floor(MIN(CGRectGetWidth(box), CGRectGetHeight(box)) * 0.5);
                CGFloat defaultRad = [kind isEqualToString:@"box"] ? 4.0 : (enclosesTarget ? MIN(10,MIN(box.size.width,box.size.height)*.24) : 10.0);
                CGFloat reqRad = el[@"radius"] ? MAX(0.0, MIN(24.0, [el[@"radius"] doubleValue])) : defaultRad;
                CGFloat rad = MIN(reqRad, maxRad);
                BOOL isFillOnly = [kind isEqualToString:@"fill"];
                CGFloat width = isFillOnly ? 0.0 : ([el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 2.2);
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                NSColor *fill = el[@"fill"] ? DDSkydiveColor(el[@"fill"], [col colorWithAlphaComponent:isFillOnly ? 0.18 : 0.06])
                                            : [col colorWithAlphaComponent:isFillOnly ? 0.18 : 0.05];
                CGPathRef path = CGPathCreateWithRoundedRect(box, rad, rad, NULL);
                if (isFillOnly || el[@"fill"])
                    DDSkydiveAddStrokePair(rec,path,isFillOnly?NSColor.clearColor:col,fill,width,!isFillOnly,delay);
                else DDSkydiveAddMark(rec,path,col,width,delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"spotlight"]) {
                CGFloat x1 = (CGFloat)([el[@"x1"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y1 = (CGFloat)([el[@"y1"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat x2 = (CGFloat)([el[@"x2"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y2 = (CGFloat)([el[@"y2"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat rw = MAX(32.0, fabs(x2 - x1));
                CGFloat rh = MAX(32.0, fabs(y2 - y1));
                CGRect cutout = CGRectInset(CGRectMake((x1 + x2 - rw) * 0.5, (y1 + y2 - rh) * 0.5, rw, rh), -8.0, -8.0);
                CGFloat sRad = MIN(14.0, floor(MIN(CGRectGetWidth(cutout), CGRectGetHeight(cutout)) * 0.5));
                CAShapeLayer *dim = [CAShapeLayer layer];
                dim.frame = gSkyView.bounds;
                CGMutablePathRef sp = CGPathCreateMutable();
                CGPathAddRect(sp, NULL, gSkyView.bounds);
                CGPathAddRoundedRect(sp, NULL, cutout, sRad, sRad);
                dim.path = sp;
                CGPathRelease(sp);
                dim.fillRule = kCAFillRuleEvenOdd;
                dim.fillColor = [[NSColor blackColor] colorWithAlphaComponent:0.38].CGColor;
                [gSkyView.strokeRoot addSublayer:dim];
                [rec.layers addObject:dim];
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                CGPathRef ring = CGPathCreateWithRoundedRect(cutout, sRad, sRad, NULL);
                DDSkydiveAddStrokePair(rec, ring, col, nil, 2.8, YES, delay);
                CGPathRelease(ring);
            } else {
                continue;
            }

            gSkyElements[eid] = rec;
            idx++;
        }

        if (!idx) return;
        DD_PRESENT_MARKER_WINDOW(gSkyWin);
        [gSkyWin displayIfNeeded];
        if (gSkyWin.visible && gSkyWin.ignoresMouseEvents && !gSkyWin.keyWindow && idx==elements.count && gSkyView.window==gSkyWin)
            atomic_store(&gSkyMounted[receipt % 128],receipt);
        DDSkydiveEnsureTracking();
        if ([payload[@"transient"] boolValue] && group.length) {
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW,DDMarkerLifetime),dispatch_get_main_queue(),^{
                for (DDSkydiveElementRecord *rec in gSkyElements.allValues)
                    if (rec.receipt == receipt && rec.transientMark && [rec.drawGroup isEqual:group]) DDSkydiveRemoveElement(rec.elementId,YES);
            });
        }
    });

    return receipt;
}

// The caller may be cancelled while a new answer is already visible.
// Revoke only this group's marks, including in-flight stream fragments.
void doudive_skydive_canvas_retract(const char *group_id) {
    NSString *group = group_id ? [NSString stringWithUTF8String:group_id] : nil;
    if (!group.length) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        DDSkydiveRememberDismissal(group);
        for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
            if ([rec.drawGroup isEqual:group]) DDSkydiveRemoveElement(rec.elementId,NO);
        }
    });
}

void doudive_skydive_canvas_clear(void) {
    atomic_store(&gSkyCancelledBefore,atomic_load(&gSkyReceiptSeq));
    dispatch_async(dispatch_get_main_queue(), ^{
        DDSkydiveClearAllNow();
    });
}

void doudive_skydive_canvas_clear_text_overlays(void) {
    void (^clearText)(void) = ^{
        NSArray<NSString *> *keys = [gSkyElements.allKeys copy];
        for (NSString *k in keys) {
            DDSkydiveElementRecord *rec = gSkyElements[k];
            if (rec && (rec.platterPanel != nil || rec.labelView != nil)) {
                DDSkydiveRemoveElement(k, NO);
            }
        }
    };
    if (NSThread.isMainThread) {
        clearText();
    } else {
        dispatch_async(dispatch_get_main_queue(), clearText);
    }
}

void doudive_skydive_canvas_set_passthrough(bool enabled) {
    void (^apply)(void) = ^{
        BOOL ignore = enabled ? YES : NO;
        gSkyPassThrough = ignore;
        for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
            if (rec.platterPanel && rec.platterPanel.ignoresMouseEvents != ignore) {
                rec.platterPanel.ignoresMouseEvents = ignore;
            }
        }
        if (gSkyClosePill && gSkyClosePill.ignoresMouseEvents != ignore) {
            gSkyClosePill.ignoresMouseEvents = ignore;
        }
    };
    if (NSThread.isMainThread) {
        apply();
    } else if (enabled) {
        dispatch_sync(dispatch_get_main_queue(), apply);
    } else {
        dispatch_async(dispatch_get_main_queue(), apply);
    }
}
