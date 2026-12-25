// Skydive-inspired native macOS desktop canvas:
// - Bare giant open-space display typography (`label`: hero/largetitle/title1/title2/headline/body/caption + [[sf:symbol]])
// - Translucent Liquid Glass floating platters (`platter`: NSVisualEffectView, hover x close, drag-to-move)
// - Smooth animated vector & marker ink (`arrow`, `arc`, `line`, `polyline`, `circle`, `rect`, `spotlight`)
// - Per-ID incremental updates & removals (`id`, `remove_ids`, `clear`)
// - Window-bound tracking & displacement (`CGWindowListCopyWindowInfo`, hides cleanly on unrelated app switch)

#import "doudive_bridge.h"
#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stdatomic.h>

static NSColor *DDSkydiveColor(NSString *hex, NSColor *fallback) {
    if (![hex isKindOfClass:NSString.class] || hex.length < 3) return fallback;
    NSString *low = hex.lowercaseString;
    if ([low isEqualToString:@"auto"] || [low isEqualToString:@"accent"]) return DDAccent();
    if ([low isEqualToString:@"white"]) return NSColor.whiteColor;
    if ([low isEqualToString:@"black"]) return [NSColor colorWithSRGBRed:0.07 green:0.08 blue:0.10 alpha:1.0];
    if ([low isEqualToString:@"red"] || [low isEqualToString:@"crimson"]) return [NSColor colorWithSRGBRed:0.96 green:0.29 blue:0.32 alpha:1.0];
    if ([low isEqualToString:@"orange"] || [low isEqualToString:@"amber"]) return [NSColor colorWithSRGBRed:0.98 green:0.62 blue:0.18 alpha:1.0];
    if ([low isEqualToString:@"yellow"]) return [NSColor colorWithSRGBRed:0.98 green:0.82 blue:0.20 alpha:1.0];
    if ([low isEqualToString:@"green"] || [low isEqualToString:@"emerald"]) return [NSColor colorWithSRGBRed:0.18 green:0.82 blue:0.48 alpha:1.0];
    if ([low isEqualToString:@"blue"] || [low isEqualToString:@"sky"]) return [NSColor colorWithSRGBRed:0.22 green:0.68 blue:0.99 alpha:1.0];
    if ([low isEqualToString:@"purple"] || [low isEqualToString:@"violet"]) return [NSColor colorWithSRGBRed:0.66 green:0.45 blue:0.98 alpha:1.0];
    if ([low isEqualToString:@"pink"]) return [NSColor colorWithSRGBRed:0.96 green:0.40 blue:0.64 alpha:1.0];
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
    CGFloat pt = 22.0;
    NSFontWeight weight = NSFontWeightSemibold;
    NSString *s = [style isKindOfClass:NSString.class] ? style.lowercaseString : @"title2";
    if ([s isEqualToString:@"hero"]) {
        pt = 56.0; weight = NSFontWeightHeavy;
    } else if ([s isEqualToString:@"largetitle"] || [s isEqualToString:@"large"]) {
        pt = 40.0; weight = NSFontWeightBold;
    } else if ([s isEqualToString:@"title1"] || [s isEqualToString:@"title"]) {
        pt = 28.0; weight = NSFontWeightBold;
    } else if ([s isEqualToString:@"title2"]) {
        pt = 21.0; weight = NSFontWeightSemibold;
    } else if ([s isEqualToString:@"title3"] || [s isEqualToString:@"headline"]) {
        pt = 17.5; weight = NSFontWeightSemibold;
    } else if ([s isEqualToString:@"body"] || [s isEqualToString:@"callout"]) {
        pt = 15.0; weight = NSFontWeightMedium;
    } else if ([s isEqualToString:@"subheadline"]) {
        pt = 14.0; weight = NSFontWeightRegular;
    } else if ([s isEqualToString:@"caption"] || [s isEqualToString:@"caption1"] || [s isEqualToString:@"footnote"]) {
        pt = 12.5; weight = NSFontWeightRegular;
    }
    if (explicitSize >= 11.0 && explicitSize <= 112.0) {
        pt = (CGFloat)explicitSize;
    }
    if (emphasized) {
        if (weight < NSFontWeightBold) weight = NSFontWeightBold;
        else weight = NSFontWeightHeavy;
    }
    NSFont *base = [NSFont systemFontOfSize:pt weight:weight];
    // Rounded display face for Hero/LargeTitle gives Skydive's approachable editorial feel.
    if (pt >= 26.0) {
        NSFontDescriptor *desc = [base.fontDescriptor fontDescriptorWithDesign:NSFontDescriptorSystemDesignRounded];
        if (desc) {
            NSFont *rounded = [NSFont fontWithDescriptor:desc size:pt];
            if (rounded) return rounded;
        }
    }
    return base;
}

// Parses inline `[[sf:symbol.name]]` SF Symbols and `**bold**` segments into an NSAttributedString.
static NSAttributedString *DDSkydiveRichText(NSString *raw,
                                             NSFont *font,
                                             NSColor *color,
                                             NSTextAlignment align,
                                             CGFloat lineSpacing,
                                             BOOL withContrastHalo,
                                             BOOL darkBg) {
    if (!raw.length) return [[NSAttributedString alloc] initWithString:@""];
    static NSRegularExpression *tokenRe = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        tokenRe = [NSRegularExpression regularExpressionWithPattern:
                   @"\\[\\[sf:([a-zA-Z0-9._\\-]+)\\]\\]|\\*\\*([^\\*\r\n]{1,140})\\*\\*"
                   options:0 error:nil];
    });
    NSMutableParagraphStyle *para = [[NSMutableParagraphStyle alloc] init];
    para.alignment = align;
    para.lineSpacing = lineSpacing;
    para.lineBreakMode = NSLineBreakByWordWrapping;

    CGFloat kern = font.pointSize >= 44.0 ? -1.1 : (font.pointSize >= 28.0 ? -0.5 : 0.0);
    NSMutableDictionary *baseAttrs = [@{
        NSFontAttributeName: font,
        NSForegroundColorAttributeName: color,
        NSParagraphStyleAttributeName: para,
        NSKernAttributeName: @(kern),
    } mutableCopy];
    if (withContrastHalo) {
        NSShadow *shadow = [[NSShadow alloc] init];
        shadow.shadowOffset = CGSizeMake(0, darkBg ? -2.0 : -1.0);
        shadow.shadowBlurRadius = font.pointSize >= 32.0 ? 16.0 : 10.0;
        shadow.shadowColor = darkBg
            ? [[NSColor blackColor] colorWithAlphaComponent:0.72]
            : [[NSColor whiteColor] colorWithAlphaComponent:0.92];
        baseAttrs[NSShadowAttributeName] = shadow;
        // Negative strokeWidth draws both fill + crisp outline halo around glyphs!
        baseAttrs[NSStrokeWidthAttributeName] = @(font.pointSize >= 28.0 ? -1.8 : -2.2);
        baseAttrs[NSStrokeColorAttributeName] = darkBg
            ? [[NSColor blackColor] colorWithAlphaComponent:0.46]
            : [[NSColor whiteColor] colorWithAlphaComponent:0.86];
    }

    NSFont *boldFont = [NSFont systemFontOfSize:font.pointSize weight:NSFontWeightHeavy];
    NSMutableDictionary *boldAttrs = [baseAttrs mutableCopy];
    boldAttrs[NSFontAttributeName] = boldFont;

    NSMutableAttributedString *out = [[NSMutableAttributedString alloc] init];
    NSArray<NSTextCheckingResult *> *matches = [tokenRe matchesInString:raw options:0 range:NSMakeRange(0, raw.length)];
    NSUInteger cursor = 0;
    for (NSTextCheckingResult *m in matches) {
        if (m.range.location > cursor) {
            NSString *plain = [raw substringWithRange:NSMakeRange(cursor, m.range.location - cursor)];
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:plain attributes:baseAttrs]];
        }
        NSRange sfRange = [m rangeAtIndex:1];
        NSRange boldRange = [m rangeAtIndex:2];
        if (sfRange.location != NSNotFound) {
            NSString *sym = [raw substringWithRange:sfRange];
            NSImage *img = [NSImage imageWithSystemSymbolName:sym accessibilityDescription:nil];
            if (img) {
                NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration
                    configurationWithPointSize:font.pointSize * 0.92
                                        weight:NSFontWeightBold];
                NSImage *styled = [img imageWithSymbolConfiguration:cfg] ?: img;
                // Tint symbol cleanly to match text ink.
                NSImage *tinted = [NSImage imageWithSize:styled.size flipped:NO drawingHandler:^BOOL(NSRect dst) {
                    [styled drawInRect:dst];
                    [color setFill];
                    NSRectFillUsingOperation(dst, NSCompositingOperationSourceAtop);
                    return YES;
                }];
                NSTextAttachment *att = [[NSTextAttachment alloc] init];
                att.image = tinted;
                CGFloat dy = round((font.capHeight - tinted.size.height) * 0.5);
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
            NSString *b = [raw substringWithRange:boldRange];
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:b attributes:boldAttrs]];
        }
        cursor = NSMaxRange(m.range);
    }
    if (cursor < raw.length) {
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:[raw substringFromIndex:cursor] attributes:baseAttrs]];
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

// --- Bare Giant Display Label Layer (AppKit drawInContext for flawless SF Symbols + shadows) ---
@interface DDSkydiveLabelView : NSView
@property (nonatomic, copy) NSAttributedString *attributed;
@property (nonatomic, copy) NSString *elementId;
@property (nonatomic, assign) uint32_t attachedWindowId;
@property (nonatomic, assign) CGRect baseFrame;
@end

@implementation DDSkydiveLabelView
- (BOOL)isFlipped { return YES; }
- (BOOL)isOpaque { return NO; }
- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    if (!self.attributed.length) return;
    NSRect inset = NSInsetRect(self.bounds, 10, 8);
    [self.attributed drawWithRect:inset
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

// --- Native Liquid Glass Floating Platter Window (Skydive PlatterGlassView + GlassHoverClose) ---
@interface DDSkydivePlatterPanel : NSPanel
@property (nonatomic, copy) NSString *elementId;
@property (nonatomic, assign) uint32_t attachedWindowId;
@property (nonatomic, copy) NSString *attachedBundleId;
@property (nonatomic, assign) NSPoint baseOrigin;
@property (nonatomic, assign) NSPoint userDragOffset;
@property (nonatomic, assign) BOOL trackingDrag;
@property (nonatomic, copy) NSString *copyableText;
@property (nonatomic, strong) NSVisualEffectView *glassView;
@property (nonatomic, strong) NSView *tintOverlay;
@property (nonatomic, strong) NSButton *closeButton;
@property (nonatomic, strong) NSButton *clipButton;
@property (nonatomic, strong) NSTrackingArea *hoverArea;
@property (nonatomic, copy) void (^onDismiss)(NSString *elementId);
@end

@implementation DDSkydivePlatterPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }

- (void)setHoverControlsVisible:(BOOL)visible {
    [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = 0.16;
        self.closeButton.animator.alphaValue = visible ? 1.0 : 0.0;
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

- (void)onCloseTapped:(id)sender {
    (void)sender;
    if (self.onDismiss) self.onDismiss(self.elementId);
}

- (void)onCopyTapped:(id)sender {
    (void)sender;
    if (!self.copyableText.length) return;
    NSPasteboard *pb = NSPasteboard.generalPasteboard;
    [pb clearContents];
    [pb setString:self.copyableText forType:NSPasteboardTypeString];
    self.clipButton.image = [NSImage imageWithSystemSymbolName:@"checkmark" accessibilityDescription:@"已复制"];
    __weak typeof(self) weak = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.4 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
        weak.clipButton.image = [NSImage imageWithSystemSymbolName:@"doc.on.doc" accessibilityDescription:@"复制"];
    });
}
@end

// --- Tracked Element Metadata ---
@interface DDSkydiveElementRecord : NSObject
@property (nonatomic, copy) NSString *elementId;
@property (nonatomic, assign) uint32_t attachedWindowId;
@property (nonatomic, copy) NSString *attachedBundleId;
@property (nonatomic, assign) CGRect initialWindowRect;
@property (nonatomic, strong) NSMutableArray<CALayer *> *layers;
@property (nonatomic, strong) DDSkydiveLabelView *labelView;
@property (nonatomic, strong) DDSkydivePlatterPanel *platterPanel;
@property (nonatomic, assign) CGRect screenBoundsLocal; // in overlay view coords for hover close detection
@end

@implementation DDSkydiveElementRecord
- (instancetype)init {
    if ((self = [super init])) {
        _layers = [NSMutableArray array];
    }
    return self;
}
@end

// --- Floating Hover Close Pill for Bare Drawings (Skydive InkClosePanel) ---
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
static id gSkyAppObserver = nil;
static NSTimer *gSkyTrackTimer = nil;
static BOOL gSkyHiddenByAppSwitch = NO;
static _Atomic uint64_t gSkyReceiptSeq = 1;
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
    if (gSkyAppObserver) {
        [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:gSkyAppObserver];
        gSkyAppObserver = nil;
    }
    if (gSkyClosePill) {
        [gSkyClosePill orderOut:nil];
    }
}

static void DDSkydiveRemoveElement(NSString *eid, BOOL animate) {
    DDSkydiveElementRecord *rec = gSkyElements[eid];
    if (!rec) return;
    [gSkyElements removeObjectForKey:eid];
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

@interface DDSkydiveCloseTarget : NSObject
@end
@implementation DDSkydiveCloseTarget
+ (void)clearAll:(id)sender {
    (void)sender;
    DDSkydiveClearAllNow();
}
@end

static void DDSkydiveEnsureWindow(NSScreen *screen, CGPoint origin) {
    if (!gSkyElements) gSkyElements = [NSMutableDictionary dictionary];
    NSRect frame = screen ? screen.frame : NSMakeRect(0, 0, 1440, 900);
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
        w.level = NSScreenSaverWindowLevel;
        w.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                             | NSWindowCollectionBehaviorFullScreenAuxiliary
                             | NSWindowCollectionBehaviorStationary
                             | NSWindowCollectionBehaviorIgnoresCycle;
        DDSkydiveCanvasView *v = [[DDSkydiveCanvasView alloc] initWithFrame:NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame))];
        w.contentView = v;
        [w orderFrontRegardless];
        gSkyWin = w;
        gSkyView = v;
    } else if (!NSEqualRects(gSkyWin.frame, frame)) {
        [gSkyWin setFrame:frame display:NO];
        NSRect b = NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame));
        gSkyView.frame = b;
        gSkyView.strokeRoot.frame = b;
    }
    if (!gSkyClosePill) {
        DDSkydiveClosePillPanel *pill = [[DDSkydiveClosePillPanel alloc]
            initWithContentRect:NSMakeRect(0, 0, 84, 30)
                      styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                        backing:NSBackingStoreBuffered
                          defer:NO];
        pill.backgroundColor = NSColor.clearColor;
        pill.opaque = NO;
        pill.hasShadow = YES;
        pill.level = NSScreenSaverWindowLevel + 1;
        pill.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                                | NSWindowCollectionBehaviorFullScreenAuxiliary
                                | NSWindowCollectionBehaviorIgnoresCycle;
        NSVisualEffectView *ve = [[NSVisualEffectView alloc] initWithFrame:NSMakeRect(0, 0, 84, 30)];
        ve.blendingMode = NSVisualEffectBlendingModeBehindWindow;
        ve.material = NSVisualEffectMaterialHUDWindow;
        ve.state = NSVisualEffectStateActive;
        ve.wantsLayer = YES;
        ve.layer.cornerRadius = 15.0;
        ve.layer.masksToBounds = YES;
        ve.layer.borderWidth = 0.75;
        ve.layer.borderColor = [[NSColor whiteColor] colorWithAlphaComponent:0.28].CGColor;
        NSButton *btn = [[NSButton alloc] initWithFrame:ve.bounds];
        btn.bordered = NO;
        btn.title = @" 清除";
        btn.image = [NSImage imageWithSystemSymbolName:@"xmark" accessibilityDescription:@"清除标注"];
        btn.imagePosition = NSImageLeft;
        btn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
        btn.contentTintColor = NSColor.whiteColor;
        btn.target = DDSkydiveCloseTarget.class;
        btn.action = @selector(clearAll:);
        [ve addSubview:btn];
        pill.contentView = ve;
        pill.btn = btn;
        pill.alphaValue = 0.0;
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
            if (visible) [rec.platterPanel orderFrontRegardless];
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
    for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
        if (rec.attachedWindowId == 0 || CGRectIsEmpty(rec.initialWindowRect)) continue;
        CGRect cur = CGRectZero;
        if (!DDSkydiveQueryWindowRect(rec.attachedWindowId, &cur)) {
            if (!deadIds) deadIds = [NSMutableArray array];
            [deadIds addObject:rec.elementId];
            continue;
        }
        CGFloat dx = cur.origin.x - rec.initialWindowRect.origin.x;
        CGFloat dy = cur.origin.y - rec.initialWindowRect.origin.y;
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
            // Only show the floating bare-canvas close pill when hovering near bare drawings/labels.
            CGRect bareUnion = CGRectNull;
            BOOL hoveringBare = NO;
            for (DDSkydiveElementRecord *rec in gSkyElements.allValues) {
                if (rec.platterPanel) continue; // Glass platters have their own integrated hover x!
                if (!CGRectIsEmpty(rec.screenBoundsLocal)) {
                    bareUnion = CGRectUnion(bareUnion, rec.screenBoundsLocal);
                    if (CGRectContainsPoint(CGRectInset(rec.screenBoundsLocal, -28, -28), mouseLocal)) {
                        hoveringBare = YES;
                    }
                }
            }
            if (gSkyClosePill.visible && NSPointInRect(mouseAppKit, NSInsetRect(gSkyClosePill.frame, -16, -16))) {
                hoveringBare = YES;
            }
            if (hoveringBare && !CGRectIsNull(bareUnion)) {
                CGFloat px = gSkyScreenOrigin.x + MIN(NSWidth(gSkyView.bounds) - 96.0, MAX(12.0, CGRectGetMaxX(bareUnion) - 74.0));
                CGFloat py = gSkyScreenOrigin.y + MAX(44.0, CGRectGetMinY(bareUnion) - 34.0);
                NSRect pillRect = DDSkydiveToAppKitRect(px, py, 84.0, 30.0);
                [gSkyClosePill setFrameOrigin:pillRect.origin];
                if (!gSkyClosePill.visible) {
                    gSkyClosePill.alphaValue = 0.0;
                    [gSkyClosePill orderFrontRegardless];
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
}

static void DDSkydiveApplySpringAnimation(CALayer *layer, CFTimeInterval delay) {
    if (DDReducedMotion()) return;
    CASpringAnimation *scale = [CASpringAnimation animationWithKeyPath:@"transform.scale"];
    scale.fromValue = @(0.92);
    scale.toValue = @(1.0);
    scale.damping = 18.0;
    scale.stiffness = 260.0;
    scale.mass = 0.85;
    scale.duration = scale.settlingDuration;

    CABasicAnimation *fade = [CABasicAnimation animationWithKeyPath:@"opacity"];
    fade.fromValue = @(0.0);
    fade.toValue = @(1.0);
    fade.duration = 0.16;

    CAAnimationGroup *grp = [CAAnimationGroup animation];
    grp.animations = @[scale, fade];
    grp.duration = MAX(scale.settlingDuration, 0.24);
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

static void DDSkydiveAppendArrowhead(CGMutablePathRef path, CGPoint tip, double backAngle, CGFloat headLen) {
    CGPathMoveToPoint(path, NULL, tip.x, tip.y);
    CGPathAddLineToPoint(path, NULL, tip.x + cos(backAngle + 0.50) * headLen, tip.y + sin(backAngle + 0.50) * headLen);
    CGPathMoveToPoint(path, NULL, tip.x, tip.y);
    CGPathAddLineToPoint(path, NULL, tip.x + cos(backAngle - 0.50) * headLen, tip.y + sin(backAngle - 0.50) * headLen);
}

static void DDSkydiveAddStrokePair(DDSkydiveElementRecord *rec,
                                   CGPathRef path,
                                   NSColor *strokeColor,
                                   NSColor *fillColor,
                                   CGFloat width,
                                   BOOL animateDraw,
                                   CFTimeInterval delay) {
    CAShapeLayer *halo = [CAShapeLayer layer];
    halo.frame = gSkyView.bounds;
    halo.path = path;
    halo.fillColor = NSColor.clearColor.CGColor;
    halo.strokeColor = [[NSColor whiteColor] colorWithAlphaComponent:0.88].CGColor;
    halo.lineWidth = width + 3.0;
    halo.lineCap = kCALineCapRound;
    halo.lineJoin = kCALineJoinRound;
    halo.opacity = 0.85f;

    CAShapeLayer *main = [CAShapeLayer layer];
    main.frame = gSkyView.bounds;
    main.path = path;
    main.fillColor = fillColor ? fillColor.CGColor : NSColor.clearColor.CGColor;
    main.strokeColor = strokeColor.CGColor;
    main.lineWidth = width;
    main.lineCap = kCALineCapRound;
    main.lineJoin = kCALineJoinRound;
    main.shadowColor = [[NSColor blackColor] colorWithAlphaComponent:0.35].CGColor;
    main.shadowOpacity = 0.55f;
    main.shadowRadius = 6.0;
    main.shadowOffset = CGSizeMake(0, 2);

    if (animateDraw) {
        DDSkydiveApplyStrokeDrawIn(halo, delay);
        DDSkydiveApplyStrokeDrawIn(main, delay);
    } else {
        DDSkydiveApplySpringAnimation(main, delay);
    }
    [gSkyView.strokeRoot addSublayer:halo];
    [gSkyView.strokeRoot addSublayer:main];
    [rec.layers addObject:halo];
    [rec.layers addObject:main];
    rec.screenBoundsLocal = CGRectUnion(rec.screenBoundsLocal, CGPathGetPathBoundingBox(path));
}

// Builds a native Liquid Glass floating platter (Skydive PlatterGlassView + GlassHoverClose).
static DDSkydivePlatterPanel *DDSkydiveBuildPlatter(NSDictionary *el,
                                                    NSString *eid,
                                                    uint32_t attachWinId,
                                                    NSString *attachBundle,
                                                    CFTimeInterval delay) {
    double lx1 = [el[@"x1"] doubleValue];
    double ly1 = [el[@"y1"] doubleValue];
    double lx2 = [el[@"x2"] doubleValue];
    double ly2 = [el[@"y2"] doubleValue];
    BOOL darkBg = el[@"dark_bg"] ? [el[@"dark_bg"] boolValue] : YES;
    CGFloat radius = el[@"radius"] ? MAX(12.0, MIN(32.0, [el[@"radius"] doubleValue])) : 22.0;
    NSColor *tint = el[@"tint"] ? DDSkydiveColor(el[@"tint"], nil) : nil;

    NSString *title = [el[@"title"] isKindOfClass:NSString.class] ? el[@"title"] : @"";
    NSString *titleStyle = [el[@"title_style"] isKindOfClass:NSString.class] ? el[@"title_style"] : @"title1";
    NSString *subtitle = [el[@"subtitle"] isKindOfClass:NSString.class] ? el[@"subtitle"] : @"";
    NSString *body = [el[@"body"] isKindOfClass:NSString.class] ? el[@"body"] : @"";
    NSArray *items = [el[@"items"] isKindOfClass:NSArray.class] ? el[@"items"] : nil;

    CGFloat w = MAX(220.0, MIN(560.0, fabs(lx2 - lx1)));
    CGFloat padX = 22.0, padY = 18.0;
    CGFloat innerW = w - padX * 2.0;

    // Compose airy editorial attributed content (NO cramped tiny markdown!)
    NSMutableAttributedString *doc = [[NSMutableAttributedString alloc] init];
    NSMutableArray<NSString *> *copyLines = [NSMutableArray array];
    NSColor *primaryInk = darkBg
        ? [NSColor colorWithSRGBRed:0.98 green:0.99 blue:1.00 alpha:0.98]
        : [NSColor colorWithSRGBRed:0.08 green:0.09 blue:0.12 alpha:0.96];
    NSColor *secondaryInk = darkBg
        ? [NSColor colorWithSRGBRed:0.84 green:0.87 blue:0.92 alpha:0.82]
        : [NSColor colorWithSRGBRed:0.25 green:0.28 blue:0.34 alpha:0.84];

    if (title.length) {
        NSFont *tf = DDSkydiveFont(titleStyle, 0, YES);
        NSColor *titleColor = (tint && ![titleStyle.lowercaseString isEqualToString:@"body"])
            ? (darkBg ? [tint blendedColorWithFraction:0.45 ofColor:NSColor.whiteColor] ?: primaryInk
                      : [tint blendedColorWithFraction:0.30 ofColor:NSColor.blackColor] ?: primaryInk)
            : primaryInk;
        [doc appendAttributedString:DDSkydiveRichText(title, tf, titleColor, NSTextAlignmentLeft, 3.0, NO, darkBg)];
        [copyLines addObject:title];
    }
    if (subtitle.length) {
        if (doc.length) [doc appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n"]];
        NSFont *sf = DDSkydiveFont(@"subheadline", 0, NO);
        NSMutableAttributedString *sub = [DDSkydiveRichText(subtitle, sf, secondaryInk, NSTextAlignmentLeft, 3.5, NO, darkBg) mutableCopy];
        NSMutableParagraphStyle *p = [[NSMutableParagraphStyle alloc] init];
        p.paragraphSpacingBefore = 4.0;
        p.lineSpacing = 3.5;
        [sub addAttribute:NSParagraphStyleAttributeName value:p range:NSMakeRange(0, sub.length)];
        [doc appendAttributedString:sub];
        [copyLines addObject:subtitle];
    }
    if (body.length) {
        if (doc.length) [doc appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n"]];
        NSFont *bf = DDSkydiveFont(@"body", 0, NO);
        NSMutableAttributedString *bd = [DDSkydiveRichText(body, bf, primaryInk, NSTextAlignmentLeft, 5.0, NO, darkBg) mutableCopy];
        NSMutableParagraphStyle *p = [[NSMutableParagraphStyle alloc] init];
        p.paragraphSpacingBefore = 10.0;
        p.lineSpacing = 5.0;
        [bd addAttribute:NSParagraphStyleAttributeName value:p range:NSMakeRange(0, bd.length)];
        [doc appendAttributedString:bd];
        [copyLines addObject:body];
    }
    if (items.count) {
        NSFont *itf = DDSkydiveFont(@"body", 15.0, NO);
        NSUInteger idx = 0;
        for (id rawItem in items) {
            NSString *line = [rawItem isKindOfClass:NSString.class] ? rawItem : @"";
            if (!line.length) continue;
            if (doc.length) [doc appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n"]];
            NSString *prefixed = [line hasPrefix:@"[[sf:"] ? line : [NSString stringWithFormat:@"[[sf:circle.fill]]  %@", line];
            // Actually use a subtle bullet dot instead of oversized circle SF icon for clean scannability:
            prefixed = [line hasPrefix:@"[[sf:"] ? line : [NSString stringWithFormat:@"•  %@", line];
            NSMutableAttributedString *li = [DDSkydiveRichText(prefixed, itf, primaryInk, NSTextAlignmentLeft, 4.5, NO, darkBg) mutableCopy];
            NSMutableParagraphStyle *p = [[NSMutableParagraphStyle alloc] init];
            p.paragraphSpacingBefore = (idx == 0) ? 10.0 : 6.0;
            p.headIndent = 16.0;
            p.lineSpacing = 4.5;
            [li addAttribute:NSParagraphStyleAttributeName value:p range:NSMakeRange(0, li.length)];
            [doc appendAttributedString:li];
            [copyLines addObject:line];
            idx++;
        }
    }

    CGFloat measuredH = 0;
    if (doc.length) {
        NSRect bounds = [doc boundingRectWithSize:NSMakeSize(innerW, 560.0)
                                          options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading];
        measuredH = ceil(NSHeight(bounds)) + padY * 2.0 + 6.0;
    }
    CGFloat reqH = fabs(ly2 - ly1);
    CGFloat h = doc.length ? MAX(68.0, MIN(560.0, MAX(measuredH, MIN(reqH, 160.0)))) : MAX(64.0, reqH);

    // Clamp cleanly inside target display bounds.
    NSScreen *screen = DDSkydiveScreenForRect(lx1 + w * 0.5, ly1 + h * 0.5, NULL);
    NSRect appKitRect = DDSkydiveToAppKitRect(MIN(lx1, lx2), MIN(ly1, ly2), w, h);
    if (screen) {
        NSRect safe = NSInsetRect(screen.visibleFrame, 14, 14);
        appKitRect.origin.x = MAX(NSMinX(safe), MIN(appKitRect.origin.x, NSMaxX(safe) - w));
        appKitRect.origin.y = MAX(NSMinY(safe), MIN(appKitRect.origin.y, NSMaxY(safe) - h));
    }

    DDSkydivePlatterPanel *panel = [[DDSkydivePlatterPanel alloc]
        initWithContentRect:appKitRect
                  styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                    backing:NSBackingStoreBuffered
                      defer:NO];
    panel.elementId = eid;
    panel.attachedWindowId = attachWinId;
    panel.attachedBundleId = attachBundle;
    panel.baseOrigin = appKitRect.origin;
    panel.copyableText = [copyLines componentsJoinedByString:@"\n"];
    panel.backgroundColor = NSColor.clearColor;
    panel.opaque = NO;
    panel.hasShadow = YES;
    panel.movableByWindowBackground = YES;
    panel.hidesOnDeactivate = NO;
    panel.level = NSFloatingWindowLevel + 1;
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                             | NSWindowCollectionBehaviorFullScreenAuxiliary
                             | NSWindowCollectionBehaviorIgnoresCycle;
    panel.appearance = [NSAppearance appearanceNamed:darkBg ? NSAppearanceNameVibrantDark : NSAppearanceNameVibrantLight];

    NSVisualEffectView *ve = [[NSVisualEffectView alloc] initWithFrame:NSMakeRect(0, 0, w, h)];
    ve.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    ve.material = darkBg ? NSVisualEffectMaterialHUDWindow : NSVisualEffectMaterialPopover;
    ve.state = NSVisualEffectStateActive;
    ve.wantsLayer = YES;
    ve.layer.cornerRadius = radius;
    ve.layer.masksToBounds = YES;
    ve.layer.borderWidth = 1.0;
    ve.layer.borderColor = darkBg
        ? [[NSColor whiteColor] colorWithAlphaComponent:0.22].CGColor
        : [[NSColor blackColor] colorWithAlphaComponent:0.10].CGColor;
    panel.glassView = ve;

    if (tint) {
        NSView *wash = [[NSView alloc] initWithFrame:ve.bounds];
        wash.wantsLayer = YES;
        wash.layer.backgroundColor = [tint colorWithAlphaComponent:darkBg ? 0.14 : 0.10].CGColor;
        [ve addSubview:wash];
        panel.tintOverlay = wash;
    }

    if (doc.length) {
        NSTextField *tf = [[NSTextField alloc] initWithFrame:NSMakeRect(padX, padY - 2, innerW, h - padY * 2 + 4)];
        tf.editable = NO;
        tf.selectable = YES;
        tf.bordered = NO;
        tf.drawsBackground = NO;
        tf.allowsEditingTextAttributes = YES;
        tf.lineBreakMode = NSLineBreakByWordWrapping;
        tf.usesSingleLineMode = NO;
        tf.attributedStringValue = doc;
        [ve addSubview:tf];
    }

    // Hover-to-reveal sleek glass close (×) & copy buttons in top-right corner!
    NSButton *closeBtn = [[NSButton alloc] initWithFrame:NSMakeRect(w - 34, h - 34, 24, 24)];
    closeBtn.bordered = NO;
    closeBtn.wantsLayer = YES;
    closeBtn.layer.cornerRadius = 12.0;
    closeBtn.layer.backgroundColor = darkBg
        ? [[NSColor whiteColor] colorWithAlphaComponent:0.16].CGColor
        : [[NSColor blackColor] colorWithAlphaComponent:0.08].CGColor;
    closeBtn.image = [NSImage imageWithSystemSymbolName:@"xmark" accessibilityDescription:@"关闭"];
    closeBtn.contentTintColor = primaryInk;
    closeBtn.alphaValue = 0.0;
    closeBtn.target = panel;
    closeBtn.action = @selector(onCloseTapped:);
    [ve addSubview:closeBtn];
    panel.closeButton = closeBtn;

    NSButton *copyBtn = [[NSButton alloc] initWithFrame:NSMakeRect(w - 64, h - 34, 24, 24)];
    copyBtn.bordered = NO;
    copyBtn.wantsLayer = YES;
    copyBtn.layer.cornerRadius = 12.0;
    copyBtn.layer.backgroundColor = darkBg
        ? [[NSColor whiteColor] colorWithAlphaComponent:0.14].CGColor
        : [[NSColor blackColor] colorWithAlphaComponent:0.07].CGColor;
    copyBtn.image = [NSImage imageWithSystemSymbolName:@"doc.on.doc" accessibilityDescription:@"复制"];
    copyBtn.contentTintColor = secondaryInk;
    copyBtn.alphaValue = 0.0;
    copyBtn.target = panel;
    copyBtn.action = @selector(onCopyTapped:);
    [ve addSubview:copyBtn];
    panel.clipButton = copyBtn;

    NSTrackingArea *ta = [[NSTrackingArea alloc] initWithRect:ve.bounds
                                                      options:(NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect)
                                                        owner:panel
                                                     userInfo:nil];
    [ve addTrackingArea:ta];
    panel.hoverArea = ta;
    panel.contentView = ve;
    panel.onDismiss = ^(NSString *dismissId) {
        DDSkydiveRemoveElement(dismissId, YES);
    };

    // Spring-like smooth entrance
    panel.alphaValue = DDReducedMotion() ? 1.0 : 0.0;
    [panel orderFrontRegardless];
    if (!DDReducedMotion()) {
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

uint64_t doudive_skydive_canvas_apply_json(const char *json_utf8) {
    if (!json_utf8) return 0;
    NSData *data = [NSData dataWithBytes:json_utf8 length:strlen(json_utf8)];
    NSDictionary *payload = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![payload isKindOfClass:NSDictionary.class]) return 0;
    uint64_t receipt = atomic_fetch_add(&gSkyReceiptSeq, 1);

    dispatch_async(dispatch_get_main_queue(), ^{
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
        NSArray *elements = [payload[@"elements"] isKindOfClass:NSArray.class] ? payload[@"elements"] : nil;
        if (!elements.count) return;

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
            attachWinId = 0; // Window unavailable -> gracefully stay display-bound
        }

        // Unhide any previously hidden elements when fresh drawings arrive.
        gSkyHiddenByAppSwitch = NO;

        NSUInteger idx = 0;
        for (id item in elements) {
            if (![item isKindOfClass:NSDictionary.class]) continue;
            NSDictionary *el = item;
            NSString *kind = [el[@"kind"] isKindOfClass:NSString.class] ? [el[@"kind"] lowercaseString] : @"";
            NSString *eid = ([el[@"id"] isKindOfClass:NSString.class] && [el[@"id"] length] > 0)
                ? el[@"id"]
                : [NSString stringWithFormat:@"sky_%lu", (unsigned long)(gSkyAutoIdSeq++)];

            // Per-ID in-place update: cleanly replace only this element.
            if (gSkyElements[eid]) {
                DDSkydiveRemoveElement(eid, NO);
            }

            DDSkydiveElementRecord *rec = [[DDSkydiveElementRecord alloc] init];
            rec.elementId = eid;
            rec.attachedWindowId = attachWinId;
            rec.attachedBundleId = attachBundle;
            rec.initialWindowRect = initWinRect;
            rec.screenBoundsLocal = CGRectNull;
            CFTimeInterval delay = MIN(0.32, idx * 0.055);

            if ([kind isEqualToString:@"platter"]) {
                rec.platterPanel = DDSkydiveBuildPlatter(el, eid, attachWinId, attachBundle, delay);
            } else if ([kind isEqualToString:@"label"]) {
                NSString *text = [el[@"text"] isKindOfClass:NSString.class] ? el[@"text"] : @"";
                if (!text.length) continue;
                BOOL darkBg = el[@"dark_bg"] ? [el[@"dark_bg"] boolValue] : YES;
                NSString *style = [el[@"style"] isKindOfClass:NSString.class] ? el[@"style"] : @"largetitle";
                double size = [el[@"size"] doubleValue];
                BOOL emphasized = [el[@"emphasized"] boolValue];
                NSString *alignStr = [el[@"align"] isKindOfClass:NSString.class] ? [el[@"align"] lowercaseString] : @"left";
                NSTextAlignment align = [alignStr isEqualToString:@"center"] ? NSTextAlignmentCenter
                    : ([alignStr isEqualToString:@"right"] ? NSTextAlignmentRight : NSTextAlignmentLeft);
                NSFont *font = DDSkydiveFont(style, size, emphasized);
                NSColor *defaultInk = darkBg
                    ? NSColor.whiteColor
                    : [NSColor colorWithSRGBRed:0.07 green:0.09 blue:0.13 alpha:1.0];
                NSColor *ink = el[@"color"] ? DDSkydiveColor(el[@"color"], defaultInk) : defaultInk;
                NSAttributedString *attr = DDSkydiveRichText(text, font, ink, align, 4.0, YES, darkBg);

                CGFloat maxW = [el[@"max_width"] doubleValue] > 60.0 ? (CGFloat)[el[@"max_width"] doubleValue] : 540.0;
                NSRect measured = [attr boundingRectWithSize:NSMakeSize(maxW - 20.0, 480.0)
                                                     options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading];
                CGFloat vw = MIN(maxW, ceil(NSWidth(measured)) + 28.0);
                CGFloat vh = MAX(ceil(font.pointSize * 1.35) + 18.0, ceil(NSHeight(measured)) + 22.0);
                CGFloat sx = (CGFloat)([el[@"x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat sy = (CGFloat)([el[@"y"] doubleValue] - gSkyScreenOrigin.y);
                if (align == NSTextAlignmentCenter) sx -= vw * 0.5;
                else if (align == NSTextAlignmentRight) sx -= vw;
                sx = MAX(14.0, MIN(sx, NSWidth(gSkyView.bounds) - vw - 14.0));
                sy = MAX(42.0, MIN(sy, NSHeight(gSkyView.bounds) - vh - 16.0));

                DDSkydiveLabelView *lv = [[DDSkydiveLabelView alloc] initWithFrame:NSMakeRect(round(sx), round(sy), vw, vh)];
                lv.wantsLayer = YES;
                lv.attributed = attr;
                lv.elementId = eid;
                lv.attachedWindowId = attachWinId;
                lv.baseFrame = lv.frame;
                [gSkyView addSubview:lv];
                DDSkydiveApplySpringAnimation(lv.layer, delay);
                rec.labelView = lv;
                rec.screenBoundsLocal = lv.frame;
            } else if ([kind isEqualToString:@"arrow"] || [kind isEqualToString:@"line"] || [kind isEqualToString:@"arc"]) {
                CGFloat x1 = (CGFloat)([el[@"from_x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y1 = (CGFloat)([el[@"from_y"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat x2 = (CGFloat)([el[@"to_x"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y2 = (CGFloat)([el[@"to_y"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat width = [el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 3.2;
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                BOOL drawHead = [kind isEqualToString:@"arrow"] || ([kind isEqualToString:@"arc"] && (el[@"arrow"] == nil || [el[@"arrow"] boolValue]));

                CGMutablePathRef path = CGPathCreateMutable();
                CGPathMoveToPoint(path, NULL, x1, y1);
                double backAngle = atan2(y1 - y2, x1 - x2);
                if ([kind isEqualToString:@"arc"]) {
                    // Graceful curved quadratic connector between (x1,y1) and (x2,y2).
                    double bend = el[@"bend"] ? [el[@"bend"] doubleValue] : 0.22;
                    double mx = (x1 + x2) * 0.5, my = (y1 + y2) * 0.5;
                    double dx = x2 - x1, dy = y2 - y1;
                    double cx = mx - dy * bend;
                    double cy = my + dx * bend;
                    CGPathAddQuadCurveToPoint(path, NULL, cx, cy, x2, y2);
                    backAngle = atan2(cy - y2, cx - x2);
                } else {
                    CGPathAddLineToPoint(path, NULL, x2, y2);
                }
                if (drawHead) {
                    DDSkydiveAppendArrowhead(path, CGPointMake(x2, y2), backAngle, 14.0);
                }
                DDSkydiveAddStrokePair(rec, path, col, nil, width, YES, delay);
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
                CGFloat r = MAX(14.0, MIN(220.0, (CGFloat)[el[@"radius"] doubleValue]));
                CGFloat width = [el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 3.2;
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                NSColor *fill = el[@"fill"] ? DDSkydiveColor(el[@"fill"], [col colorWithAlphaComponent:0.10])
                                            : [col colorWithAlphaComponent:0.08];
                CGPathRef path = CGPathCreateWithEllipseInRect(CGRectMake(cx - r, cy - r, r * 2, r * 2), NULL);
                DDSkydiveAddStrokePair(rec, path, col, fill, width, YES, delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"rect"]) {
                CGFloat x1 = (CGFloat)([el[@"x1"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y1 = (CGFloat)([el[@"y1"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat x2 = (CGFloat)([el[@"x2"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y2 = (CGFloat)([el[@"y2"] doubleValue] - gSkyScreenOrigin.y);
                CGRect box = CGRectMake(MIN(x1, x2), MIN(y1, y2), MAX(20.0, fabs(x2 - x1)), MAX(20.0, fabs(y2 - y1)));
                CGFloat rad = el[@"radius"] ? MAX(0.0, MIN(24.0, [el[@"radius"] doubleValue])) : 12.0;
                CGFloat width = [el[@"width"] doubleValue] > 0.5 ? (CGFloat)[el[@"width"] doubleValue] : 3.0;
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                NSColor *fill = el[@"fill"] ? DDSkydiveColor(el[@"fill"], [col colorWithAlphaComponent:0.09])
                                            : [col colorWithAlphaComponent:0.07];
                CGPathRef path = CGPathCreateWithRoundedRect(box, rad, rad, NULL);
                DDSkydiveAddStrokePair(rec, path, col, fill, width, YES, delay);
                CGPathRelease(path);
            } else if ([kind isEqualToString:@"spotlight"]) {
                CGFloat x1 = (CGFloat)([el[@"x1"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y1 = (CGFloat)([el[@"y1"] doubleValue] - gSkyScreenOrigin.y);
                CGFloat x2 = (CGFloat)([el[@"x2"] doubleValue] - gSkyScreenOrigin.x);
                CGFloat y2 = (CGFloat)([el[@"y2"] doubleValue] - gSkyScreenOrigin.y);
                CGRect cutout = CGRectInset(CGRectMake(MIN(x1, x2), MIN(y1, y2), MAX(32.0, fabs(x2 - x1)), MAX(32.0, fabs(y2 - y1))), -8, -8);
                CAShapeLayer *dim = [CAShapeLayer layer];
                dim.frame = gSkyView.bounds;
                CGMutablePathRef sp = CGPathCreateMutable();
                CGPathAddRect(sp, NULL, gSkyView.bounds);
                CGPathAddRoundedRect(sp, NULL, cutout, 14, 14);
                dim.path = sp;
                CGPathRelease(sp);
                dim.fillRule = kCAFillRuleEvenOdd;
                dim.fillColor = [[NSColor blackColor] colorWithAlphaComponent:0.38].CGColor;
                [gSkyView.strokeRoot addSublayer:dim];
                [rec.layers addObject:dim];
                NSColor *col = DDSkydiveColor(el[@"color"], DDAccent());
                CGPathRef ring = CGPathCreateWithRoundedRect(cutout, 14, 14, NULL);
                DDSkydiveAddStrokePair(rec, ring, col, nil, 2.8, YES, delay);
                CGPathRelease(ring);
            } else {
                continue;
            }

            gSkyElements[eid] = rec;
            idx++;
        }

        [gSkyWin orderFrontRegardless];
        [gSkyWin displayIfNeeded];
        DDSkydiveEnsureTracking();
    });

    return receipt;
}

void doudive_skydive_canvas_clear(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        DDSkydiveClearAllNow();
    });
}
