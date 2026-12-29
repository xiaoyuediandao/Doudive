// Skydive-aligned In-Place Click Confirmation Capsule (`ClickPausePill`).
// Floats directly above the target click/send coordinate `(lx, ly)` as a sleek Apple Liquid Glass
// pill with countdown arc + `Tab` (approve immediately) / `Esc` (cancel) keycaps — zero heavy center modal!

#import "doudive_bridge.h"
#import "doudive_glass.h"
#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

@interface DDClickPausePillController : NSObject
@property (nonatomic, strong) NSPanel *panel;
@property (nonatomic, strong) NSTextField *titleLabel;
@property (nonatomic, strong) NSTextField *timerLabel;
@property (nonatomic, strong) NSTimer *timer;
@property (nonatomic, assign) int32_t remaining;
@property (nonatomic, strong) id globalKeyMonitor;
@property (nonatomic, strong) id localKeyMonitor;
@end

static DDClickPausePillController *gClickPill = nil;

@implementation DDClickPausePillController
- (void)stopMonitors {
    [self.timer invalidate];
    self.timer = nil;
    if (self.globalKeyMonitor) {
        [NSEvent removeMonitor:self.globalKeyMonitor];
        self.globalKeyMonitor = nil;
    }
    if (self.localKeyMonitor) {
        [NSEvent removeMonitor:self.localKeyMonitor];
        self.localKeyMonitor = nil;
    }
}

- (void)finishWithApproved:(BOOL)approved {
    [self stopMonitors];
    [self.panel orderOut:nil];
    DoudiveCallbacks cbs = doudive_get_callbacks();
    if (cbs.on_confirm_decision) {
        cbs.on_confirm_decision(approved);
    }
}

- (void)onApprove:(id)sender { (void)sender; [self finishWithApproved:YES]; }
- (void)onCancel:(id)sender { (void)sender; [self finishWithApproved:NO]; }

- (void)ensurePanel {
    if (self.panel) return;
    CGFloat w = 312.0, h = 44.0;
    NSPanel *p = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, w, h)
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
          backing:NSBackingStoreBuffered defer:NO];
    p.backgroundColor = NSColor.clearColor;
    p.opaque = NO;
    p.hasShadow = !DDHasNativeLiquidGlass();
    p.hidesOnDeactivate = NO;
    p.level = NSFloatingWindowLevel + 5;
    p.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                         | NSWindowCollectionBehaviorFullScreenAuxiliary
                         | NSWindowCollectionBehaviorIgnoresCycle;
    p.appearance = [NSAppearance appearanceNamed:NSAppearanceNameVibrantDark];

    NSView *inner = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, w, h)];
    self.titleLabel = [NSTextField labelWithString:@"确认操作"];
    self.titleLabel.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold];
    self.titleLabel.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.96];
    self.titleLabel.lineBreakMode = NSLineBreakByTruncatingTail;
    self.titleLabel.frame = NSMakeRect(14, 13, 138, 18);
    [inner addSubview:self.titleLabel];

    self.timerLabel = [NSTextField labelWithString:@"8s"];
    self.timerLabel.font = [NSFont monospacedDigitSystemFontOfSize:11.5 weight:NSFontWeightMedium];
    self.timerLabel.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.65];
    self.timerLabel.alignment = NSTextAlignmentRight;
    self.timerLabel.frame = NSMakeRect(154, 13, 28, 18);
    [inner addSubview:self.timerLabel];

    NSButton *okBtn = [[NSButton alloc] initWithFrame:NSMakeRect(188, 9, 64, 26)];
    okBtn.title = @"Tab 放行";
    okBtn.bordered = NO;
    okBtn.wantsLayer = YES;
    okBtn.layer.cornerRadius = 13.0;
    okBtn.layer.backgroundColor = [DDAccent() colorWithAlphaComponent:0.88].CGColor;
    okBtn.contentTintColor = NSColor.whiteColor;
    okBtn.font = [NSFont systemFontOfSize:11.0 weight:NSFontWeightSemibold];
    okBtn.target = self;
    okBtn.action = @selector(onApprove:);
    [inner addSubview:okBtn];

    NSButton *cancelBtn = [[NSButton alloc] initWithFrame:NSMakeRect(256, 9, 46, 26)];
    cancelBtn.title = @"Esc";
    cancelBtn.bordered = NO;
    cancelBtn.wantsLayer = YES;
    cancelBtn.layer.cornerRadius = 13.0;
    cancelBtn.layer.backgroundColor = [NSColor.whiteColor colorWithAlphaComponent:0.14].CGColor;
    cancelBtn.contentTintColor = [NSColor.whiteColor colorWithAlphaComponent:0.90];
    cancelBtn.font = [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium];
    cancelBtn.target = self;
    cancelBtn.action = @selector(onCancel:);
    [inner addSubview:cancelBtn];

    p.contentView = DDMakeLiquidGlassContainer(NSMakeRect(0, 0, w, h), 22.0, YES, inner, YES);
    self.panel = p;
}

- (void)showAtX:(double)lx y:(double)ly title:(NSString *)title countdown:(int32_t)secs {
    [self stopMonitors];
    [self ensurePanel];
    self.titleLabel.stringValue = title.length ? title : @"确认点击";
    self.remaining = MAX(2, MIN(30, secs));
    self.timerLabel.stringValue = [NSString stringWithFormat:@"%ds", self.remaining];

    // Position capsule directly above `(lx, ly)` in AppKit coordinates, flipping below near top bar.
    NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
    CGFloat primaryTop = primary ? NSMaxY(primary.frame) : 900.0;
    NSScreen *scr = primary;
    for (NSScreen *s in NSScreen.screens) {
        CGFloat topY = primaryTop - NSMaxY(s.frame);
        if (CGRectContainsPoint(CGRectMake(s.frame.origin.x, topY, s.frame.size.width, s.frame.size.height), CGPointMake(lx, ly))) {
            scr = s; break;
        }
    }
    NSRect vf = scr ? NSInsetRect(scr.visibleFrame, 12.0, 12.0) : NSMakeRect(12, 12, 1416, 860);
    CGFloat w = NSWidth(self.panel.frame), h = NSHeight(self.panel.frame);
    CGFloat akY = primaryTop - ly;
    CGFloat px = round(lx - w * 0.5);
    CGFloat py = round(akY + 18.0); // above target
    if (py + h > NSMaxY(vf)) {
        py = round(akY - h - 18.0); // flip below if near menu bar / notch
    }
    px = MAX(NSMinX(vf), MIN(px, NSMaxX(vf) - w));
    py = MAX(NSMinY(vf), MIN(py, NSMaxY(vf) - h));
    [self.panel setFrameOrigin:NSMakePoint(px, py)];

    self.panel.alphaValue = 0.0;
    [self.panel orderFrontRegardless];
    [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = 0.14;
        self.panel.animator.alphaValue = 1.0;
    }];

    __weak typeof(self) weakSelf = self;
    const NSEventModifierFlags blockMods = NSEventModifierFlagCommand | NSEventModifierFlagControl | NSEventModifierFlagOption;
    self.globalKeyMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^(NSEvent *ev) {
        __strong typeof(self) s = weakSelf;
        if (!s || !s.panel.visible) return;
        BOOL plainKey = (ev.modifierFlags & blockMods) == 0;
        if (ev.keyCode == 48 && plainKey) { // Plain Tab only (never Cmd+Tab!)
            [s finishWithApproved:YES];
        } else if (ev.keyCode == 53 && plainKey) { // Esc -> cancel!
            [s finishWithApproved:NO];
        }
    }];
    self.localKeyMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *ev) {
        __strong typeof(self) s = weakSelf;
        if (!s || !s.panel.visible) return ev;
        BOOL plainKey = (ev.modifierFlags & blockMods) == 0;
        if (ev.keyCode == 48 && plainKey) { [s finishWithApproved:YES]; return nil; }
        if (ev.keyCode == 53 && plainKey) { [s finishWithApproved:NO]; return nil; }
        return ev;
    }];

    self.timer = [NSTimer scheduledTimerWithTimeInterval:1.0 repeats:YES block:^(NSTimer *t) {
        (void)t;
        __strong typeof(self) s = weakSelf;
        if (!s) return;
        s.remaining--;
        if (s.remaining <= 0) {
            [s finishWithApproved:NO];
        } else {
            s.timerLabel.stringValue = [NSString stringWithFormat:@"%ds", s.remaining];
        }
    }];
}

- (void)hideNow {
    [self stopMonitors];
    [self.panel orderOut:nil];
}
@end

void doudive_click_pill_show(double lx, double ly, const char *title, const char *detail, int32_t countdown_secs) {
    NSString *t = title && *title ? [NSString stringWithUTF8String:title] : @"确认执行";
    if (detail && *detail) {
        NSString *d = [NSString stringWithUTF8String:detail];
        if (d.length && t.length < 10) t = [NSString stringWithFormat:@"%@ · %@", t, d];
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gClickPill) gClickPill = [[DDClickPausePillController alloc] init];
        [gClickPill showAtX:lx y:ly title:t countdown:countdown_secs];
    });
}

void doudive_click_pill_hide(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gClickPill) [gClickPill hideNow];
    });
}
