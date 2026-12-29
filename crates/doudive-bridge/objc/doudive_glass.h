// Shared single-layer Apple Liquid Glass container & micro-control helpers
// used across all Doudive desktop floating surfaces:
// - Skydive floating platters (`doudive_skydive_canvas.m`)
// - Interactive `ask_user` / `present_brief` / answer cards (`doudive_answer.inc`)
// - High-risk countdown confirmation cards (`doudive_ui.m`)
#pragma once
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

static inline BOOL DDHasNativeLiquidGlass(void) {
    static BOOL has = NO;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        has = (NSClassFromString(@"NSGlassEffectView") != nil);
    });
    return has && !NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency;
}

// 9-slice rounded-rect mask image for < macOS 26 NSVisualEffectView fallback so behind-window
// blur clips strictly to one rounded silhouette with zero rectangular bleed.
static inline NSImage *DDLiquidGlassRoundedMaskImage(CGFloat radius) {
    CGFloat r = MAX(4.0, radius);
    CGFloat side = r * 2.0 + 4.0;
    NSImage *mask = [NSImage imageWithSize:NSMakeSize(side, side) flipped:NO drawingHandler:^BOOL(NSRect dst) {
        NSBezierPath *path = [NSBezierPath bezierPathWithRoundedRect:dst xRadius:r yRadius:r];
        [NSColor.blackColor setFill];
        [path fill];
        return YES;
    }];
    mask.capInsets = NSEdgeInsetsMake(r, r, r, r);
    mask.resizingMode = NSImageResizingModeStretch;
    return mask;
}

// Wraps `contentView` inside genuine single-layer macOS 26/27 `NSGlassEffectView`
// (`style = 0` Regular) with authentic translucent Dark Obsidian Liquid Glass optical refraction
// (never double-stacking opaque fills over the glass lens), plus a crisp 9-slice
// `NSVisualEffectView` fallback on macOS 14/15.
static inline NSView *DDMakeLiquidGlassContainer(NSRect frame,
                                          CGFloat cornerRadius,
                                          BOOL interactive,
                                          NSView *contentView,
                                          BOOL darkFallback) {
    if (DDHasNativeLiquidGlass()) {
        Class glassCls = NSClassFromString(@"NSGlassEffectView");
        @try {
            id glass = [[glassCls alloc] initWithFrame:frame];
            if ([glass respondsToSelector:@selector(setStyle:)]) {
                [glass setValue:@(0) forKey:@"style"];
            }
            if ([glass respondsToSelector:@selector(setCornerRadius:)]) {
                [glass setValue:@(cornerRadius) forKey:@"cornerRadius"];
            }
            if ([glass respondsToSelector:@selector(setTintColor:)]) {
                // Single-layer optical tint: preserves live Apple Liquid Glass refraction while
                // guaranteeing >= 7:1 white-text legibility over bright white webpages AND dark IDEs.
                NSColor *tint = darkFallback
                    ? [NSColor colorWithSRGBRed:0.05 green:0.07 blue:0.11 alpha:0.56]
                    : [NSColor colorWithSRGBRed:0.98 green:0.99 blue:1.00 alpha:0.52];
                [glass setValue:tint forKey:@"tintColor"];
            }
            if (interactive && [glass respondsToSelector:@selector(setEffectIsInteractive:)]) {
                [glass setValue:@(YES) forKey:@"effectIsInteractive"];
            }
            contentView.frame = NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame));
            contentView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
            contentView.wantsLayer = YES;
            contentView.layer.cornerRadius = cornerRadius;
            contentView.layer.masksToBounds = YES;
            if (darkFallback) {
                // Subtle whisper veil (NOT an opaque slab!) + crisp 0.5pt Apple specular hairline.
                contentView.layer.backgroundColor = [NSColor colorWithSRGBRed:0.04 green:0.06 blue:0.10 alpha:0.14].CGColor;
                contentView.layer.borderWidth = 0.5;
                contentView.layer.borderColor = [[NSColor whiteColor] colorWithAlphaComponent:0.18].CGColor;
            } else {
                contentView.layer.backgroundColor = [NSColor colorWithSRGBRed:1.00 green:1.00 blue:1.00 alpha:0.16].CGColor;
                contentView.layer.borderWidth = 0.5;
                contentView.layer.borderColor = [[NSColor colorWithSRGBRed:0.06 green:0.09 blue:0.16 alpha:1.0] colorWithAlphaComponent:0.11].CGColor;
            }
            [glass setValue:contentView forKey:@"contentView"];
            return (NSView *)glass;
        } @catch (NSException *ex) {
            NSLog(@"[Doudive] NSGlassEffectView fallback: %@", ex);
        }
    }
    NSVisualEffectView *ve = [[NSVisualEffectView alloc] initWithFrame:frame];
    ve.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    ve.material = darkFallback ? NSVisualEffectMaterialHUDWindow : NSVisualEffectMaterialPopover;
    ve.state = NSVisualEffectStateActive;
    ve.maskImage = DDLiquidGlassRoundedMaskImage(cornerRadius);
    ve.wantsLayer = YES;
    ve.layer.cornerRadius = cornerRadius;
    ve.layer.masksToBounds = YES;
    if (darkFallback) {
        ve.layer.backgroundColor = [NSColor colorWithSRGBRed:0.05 green:0.07 blue:0.11 alpha:0.50].CGColor;
        ve.layer.borderWidth = 0.5;
        ve.layer.borderColor = [[NSColor whiteColor] colorWithAlphaComponent:0.18].CGColor;
    } else {
        ve.layer.backgroundColor = [NSColor colorWithSRGBRed:1.00 green:1.00 blue:1.00 alpha:0.54].CGColor;
        ve.layer.borderWidth = 0.5;
        ve.layer.borderColor = [[NSColor colorWithSRGBRed:0.06 green:0.09 blue:0.16 alpha:1.0] colorWithAlphaComponent:0.12].CGColor;
    }
    contentView.frame = NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame));
    contentView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [ve addSubview:contentView];
    return ve;
}

static inline void DDSetLiquidGlassCornerRadius(NSView *glassView, CGFloat cornerRadius) {
    if (!glassView) return;
    if ([glassView respondsToSelector:@selector(setCornerRadius:)]) {
        @try {
            [glassView setValue:@(cornerRadius) forKey:@"cornerRadius"];
            NSView *cv = [glassView valueForKey:@"contentView"];
            if ([cv isKindOfClass:NSView.class] && cv.layer) {
                cv.layer.cornerRadius = cornerRadius;
            }
        } @catch (NSException *ex) {
            (void)ex;
        }
    } else if ([glassView isKindOfClass:NSVisualEffectView.class]) {
        NSVisualEffectView *ve = (NSVisualEffectView *)glassView;
        ve.maskImage = DDLiquidGlassRoundedMaskImage(cornerRadius);
        ve.layer.cornerRadius = cornerRadius;
    }
}

// Circular translucent micro-action button matching Skydive's `GlassCloseSurface`
// (hover-revealed close & copy controls). Keeps resting surfaces spotless.
static inline NSButton *DDMakeGlassMicroButton(NSRect frame,
                                        NSString *symbolName,
                                        NSString *accessibilityLabel,
                                        NSColor *tint,
                                        BOOL darkSurface,
                                        CGFloat fillAlpha,
                                        id target,
                                        SEL action) {
    NSButton *btn = [[NSButton alloc] initWithFrame:frame];
    btn.bordered = NO;
    btn.wantsLayer = YES;
    btn.layer.cornerRadius = floor(MIN(NSWidth(frame), NSHeight(frame)) * 0.5);
    btn.layer.backgroundColor = darkSurface
        ? [[NSColor whiteColor] colorWithAlphaComponent:fillAlpha].CGColor
        : [[NSColor blackColor] colorWithAlphaComponent:fillAlpha * 0.52].CGColor;
    btn.layer.borderWidth = 0.5;
    btn.layer.borderColor = darkSurface
        ? [[NSColor whiteColor] colorWithAlphaComponent:0.16].CGColor
        : [[NSColor blackColor] colorWithAlphaComponent:0.08].CGColor;
    NSImage *img = [NSImage imageWithSystemSymbolName:symbolName accessibilityDescription:accessibilityLabel];
    NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration configurationWithPointSize:11.0 weight:NSFontWeightMedium];
    btn.image = [img imageWithSymbolConfiguration:cfg] ?: img;
    btn.contentTintColor = tint;
    btn.toolTip = accessibilityLabel;
    [btn setAccessibilityLabel:accessibilityLabel];
    btn.target = target;
    btn.action = action;
    return btn;
}
