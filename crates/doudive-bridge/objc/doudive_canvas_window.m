// Independent Floating Whiteboard / Scratchpad Windows (`screen_canvas` tool).
// Up to 8 named always-on-top Liquid Glass windows embedding `DDInkView`:
// - 3 paper styles: white, cream_grid (24pt engineering grid), blackboard
// - Bidirectional human + AI ink drawing, theme switching, clear, and one-click PNG export.

#import "doudive_bridge.h"
#import "doudive_glass.h"
#import "doudive_ink.h"
#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <stdatomic.h>

static const NSUInteger kDDMaxCanvasWindows = 8;

@interface DDCanvasPaperView : NSView
@property (nonatomic, copy) NSString *paperTheme; // white, cream_grid, blackboard
@end

@implementation DDCanvasPaperView
- (BOOL)isFlipped { return YES; }
- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    NSRect b = self.bounds;
    NSString *t = self.paperTheme ?: @"cream_grid";
    if ([t isEqualToString:@"blackboard"]) {
        [[NSColor colorWithSRGBRed:0.08 green:0.10 blue:0.13 alpha:0.97] setFill];
        NSRectFill(b);
        [[NSColor.whiteColor colorWithAlphaComponent:0.045] setStroke];
    } else if ([t isEqualToString:@"white"]) {
        [[NSColor colorWithSRGBRed:0.99 green:0.99 blue:1.00 alpha:0.98] setFill];
        NSRectFill(b);
        return;
    } else {
        // Eye-care warm cream engineering grid
        [[NSColor colorWithSRGBRed:0.980 green:0.965 blue:0.933 alpha:0.98] setFill];
        NSRectFill(b);
        [[NSColor colorWithSRGBRed:0.78 green:0.74 blue:0.66 alpha:0.28] setStroke];
    }
    NSBezierPath *grid = [NSBezierPath bezierPath];
    grid.lineWidth = 0.6;
    for (CGFloat x = 24.0; x < NSWidth(b); x += 24.0) {
        [grid moveToPoint:NSMakePoint(x, 0)];
        [grid lineToPoint:NSMakePoint(x, NSHeight(b))];
    }
    for (CGFloat y = 24.0; y < NSHeight(b); y += 24.0) {
        [grid moveToPoint:NSMakePoint(0, y)];
        [grid lineToPoint:NSMakePoint(NSWidth(b), y)];
    }
    [grid stroke];
}
@end

@interface DDCanvasWindowController : NSObject <NSWindowDelegate>
@property (nonatomic, copy) NSString *canvasId;
@property (nonatomic, strong) NSPanel *panel;
@property (nonatomic, strong) DDCanvasPaperView *paper;
@property (nonatomic, strong) DDInkView *inkView;
@property (nonatomic, strong) NSTextField *titleLabel;
@property (nonatomic, strong) NSButton *drawBtn;
@property (nonatomic, copy) void (^onClosed)(NSString *cid);
@end

@implementation DDCanvasWindowController
- (instancetype)initWithId:(NSString *)cid title:(NSString *)title theme:(NSString *)theme frame:(NSRect)frame {
    if ((self = [super init])) {
        _canvasId = [cid copy];
        NSPanel *p = [[NSPanel alloc] initWithContentRect:frame
            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable
                      | NSWindowStyleMaskFullSizeContentView | NSWindowStyleMaskNonactivatingPanel
              backing:NSBackingStoreBuffered defer:NO];
        p.title = title.length ? title : @"草稿白板";
        p.titleVisibility = NSWindowTitleHidden;
        p.titlebarAppearsTransparent = YES;
        p.movableByWindowBackground = YES;
        p.hidesOnDeactivate = NO;
        p.level = NSFloatingWindowLevel + 1;
        p.minSize = NSMakeSize(320, 240);
        p.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary;
        p.delegate = self;
        _panel = p;

        NSView *root = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame))];
        root.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        p.contentView = root;

        CGFloat headerH = 38.0;
        NSRect paperFrame = NSMakeRect(0, 0, NSWidth(frame), NSHeight(frame) - headerH);
        _paper = [[DDCanvasPaperView alloc] initWithFrame:paperFrame];
        _paper.paperTheme = theme.length ? theme : @"cream_grid";
        _paper.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        [root addSubview:_paper];

        _inkView = [[DDInkView alloc] initWithFrame:_paper.bounds];
        _inkView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        _inkView.darkBackdrop = [_paper.paperTheme isEqualToString:@"blackboard"];
        _inkView.userDrawingEnabled = YES;
        _inkView.userTool = @"pen5";
        _inkView.userColorHex = _inkView.darkBackdrop ? @"#60A5FA" : @"#2563EB";
        _inkView.onFeedback = ^(NSString *msg) { DDInkEmitFeedback(msg); };
        [_paper addSubview:_inkView];

        NSView *bar = [[NSView alloc] initWithFrame:NSMakeRect(0, NSHeight(frame) - headerH, NSWidth(frame), headerH)];
        bar.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
        bar.wantsLayer = YES;
        bar.layer.backgroundColor = [NSColor colorWithSRGBRed:0.10 green:0.11 blue:0.15 alpha:0.92].CGColor;
        [root addSubview:bar];

        _titleLabel = [NSTextField labelWithString:p.title];
        _titleLabel.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold];
        _titleLabel.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.92];
        _titleLabel.frame = NSMakeRect(76, 10, NSWidth(frame) - 210, 18);
        _titleLabel.autoresizingMask = NSViewWidthSizable;
        [bar addSubview:_titleLabel];

        CGFloat rx = NSWidth(frame) - 12;
        NSButton *expBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 26, 7, 24, 24), @"square.and.arrow.up",
            @"导出白板 PNG", NSColor.whiteColor, YES, 0.16, self, @selector(onExport:));
        expBtn.autoresizingMask = NSViewMinXMargin;
        [bar addSubview:expBtn];

        NSButton *clrBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 56, 7, 24, 24), @"eraser",
            @"清空画板", NSColor.whiteColor, YES, 0.16, self, @selector(onClear:));
        clrBtn.autoresizingMask = NSViewMinXMargin;
        [bar addSubview:clrBtn];

        NSButton *themeBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 86, 7, 24, 24), @"circle.lefthalf.filled",
            @"切换纸张底纹", NSColor.whiteColor, YES, 0.16, self, @selector(onCycleTheme:));
        themeBtn.autoresizingMask = NSViewMinXMargin;
        [bar addSubview:themeBtn];

        _drawBtn = DDMakeGlassMicroButton(NSMakeRect(rx - 116, 7, 24, 24), @"pencil.tip",
            @"切换手绘开关", NSColor.whiteColor, YES, 0.24, self, @selector(onToggleDraw:));
        _drawBtn.autoresizingMask = NSViewMinXMargin;
        [bar addSubview:_drawBtn];
    }
    return self;
}

- (void)onToggleDraw:(id)sender {
    (void)sender;
    self.inkView.userDrawingEnabled = !self.inkView.userDrawingEnabled;
    self.drawBtn.alphaValue = self.inkView.userDrawingEnabled ? 1.0 : 0.45;
}

- (void)onCycleTheme:(id)sender {
    (void)sender;
    NSString *cur = self.paper.paperTheme ?: @"cream_grid";
    NSString *next = [cur isEqualToString:@"cream_grid"] ? @"white"
                   : ([cur isEqualToString:@"white"] ? @"blackboard" : @"cream_grid");
    self.paper.paperTheme = next;
    self.inkView.darkBackdrop = [next isEqualToString:@"blackboard"];
    self.inkView.userColorHex = self.inkView.darkBackdrop ? @"#60A5FA" : @"#2563EB";
    [self.paper setNeedsDisplay:YES];
}

- (void)onClear:(id)sender {
    (void)sender;
    [self.inkView clearAllInk:YES];
}

- (NSString *)exportToDesktopPNG {
    NSSize sz = self.paper.bounds.size;
    if (sz.width < 2 || sz.height < 2) return nil;
    NSBitmapImageRep *rep = [self.paper bitmapImageRepForCachingDisplayInRect:self.paper.bounds];
    if (!rep) return nil;
    [self.paper cacheDisplayInRect:self.paper.bounds toBitmapImageRep:rep];
    NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    if (!png.length) return nil;
    NSURL *desk = [NSFileManager.defaultManager URLsForDirectory:NSDesktopDirectory inDomains:NSUserDomainMask].firstObject;
    NSString *name = [NSString stringWithFormat:@"Doudive-白板-%@-%lld.png",
                      self.canvasId, (long long)NSDate.date.timeIntervalSince1970];
    NSURL *out = [desk URLByAppendingPathComponent:name];
    return [png writeToURL:out atomically:YES] ? out.path : nil;
}

- (void)onExport:(id)sender {
    (void)sender;
    NSString *path = [self exportToDesktopPNG];
    if (path.length) {
        doudive_overlay_tip([NSString stringWithFormat:@"白板已保存至桌面：%@", path.lastPathComponent].UTF8String);
    }
}

- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    if (self.panel.windowNumber > 0) {
        doudive_capture_exclude_window((uint32_t)self.panel.windowNumber);
    }
    [self.inkView clearAllInk:NO];
    if (self.onClosed) self.onClosed(self.canvasId);
}
@end

static NSMutableDictionary<NSString *, DDCanvasWindowController *> *gCanvases = nil;
static NSUInteger gCanvasSeq = 0;

static void DDCanvasEnsureStore(void) {
    if (!gCanvases) gCanvases = [NSMutableDictionary dictionary];
}

DDInkView *DDCanvasWindowFindInkView(NSString *canvasId) {
    if (!canvasId.length || !gCanvases) return nil;
    return gCanvases[canvasId].inkView;
}

bool doudive_canvas_window_apply_json(const char *json_utf8, char *out_buf, size_t out_len) {
    if (!json_utf8) return false;
    NSData *data = [NSData dataWithBytes:json_utf8 length:strlen(json_utf8)];
    NSDictionary *req = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![req isKindOfClass:NSDictionary.class]) return false;

    __block NSString *reply = @"ok";
    __block BOOL ok = YES;
    void (^work)(void) = ^{
        DDCanvasEnsureStore();
        NSString *action = [req[@"action"] isKindOfClass:NSString.class] ? [req[@"action"] lowercaseString] : @"open";
        NSString *cid = [req[@"id"] isKindOfClass:NSString.class] && [req[@"id"] length] ? req[@"id"] : nil;

        if ([action isEqualToString:@"list"]) {
            NSArray *ids = [gCanvases.allKeys sortedArrayUsingSelector:@selector(compare:)];
            reply = ids.count ? [NSString stringWithFormat:@"Active canvases: %@", [ids componentsJoinedByString:@", "]]
                              : @"No open canvases";
            return;
        }
        if ([action isEqualToString:@"close_all"]) {
            for (DDCanvasWindowController *wc in gCanvases.allValues) {
                wc.onClosed = nil;
                [wc.panel close];
            }
            [gCanvases removeAllObjects];
            reply = @"Closed all canvases";
            return;
        }
        if ([action isEqualToString:@"close"]) {
            DDCanvasWindowController *wc = cid ? gCanvases[cid] : nil;
            if (wc) {
                wc.onClosed = nil;
                [wc.panel close];
                [gCanvases removeObjectForKey:cid];
                reply = [NSString stringWithFormat:@"Closed canvas %@", cid];
            } else {
                ok = NO;
                reply = @"Canvas not found";
            }
            return;
        }
        if ([action isEqualToString:@"clear"]) {
            DDCanvasWindowController *wc = cid ? gCanvases[cid] : gCanvases.allValues.firstObject;
            if (wc) {
                [wc.inkView clearAllInk:NO];
                reply = [NSString stringWithFormat:@"Cleared canvas %@", wc.canvasId];
            } else {
                ok = NO;
                reply = @"Canvas not found";
            }
            return;
        }
        if ([action isEqualToString:@"export"]) {
            DDCanvasWindowController *wc = cid ? gCanvases[cid] : gCanvases.allValues.firstObject;
            NSString *path = wc ? [wc exportToDesktopPNG] : nil;
            if (path.length) {
                reply = [NSString stringWithFormat:@"Exported canvas to %@", path];
            } else {
                ok = NO;
                reply = @"Export failed";
            }
            return;
        }

        // open / focus
        if (!cid) cid = [NSString stringWithFormat:@"canvas_%lu", (unsigned long)(++gCanvasSeq)];
        DDCanvasWindowController *wc = gCanvases[cid];
        if (!wc) {
            if (gCanvases.count >= kDDMaxCanvasWindows) {
                NSString *oldest = gCanvases.allKeys.firstObject;
                if (oldest) {
                    [gCanvases[oldest].panel close];
                    [gCanvases removeObjectForKey:oldest];
                }
            }
            NSScreen *scr = NSScreen.mainScreen ?: NSScreen.screens.firstObject;
            NSRect vf = scr ? scr.visibleFrame : NSMakeRect(0, 0, 1440, 900);
            CGFloat cw = [req[@"width"] doubleValue] > 200 ? MIN(NSWidth(vf) - 40, [req[@"width"] doubleValue]) : 520.0;
            CGFloat ch = [req[@"height"] doubleValue] > 200 ? MIN(NSHeight(vf) - 60, [req[@"height"] doubleValue]) : 560.0;
            CGFloat offset = (CGFloat)(gCanvases.count % 4) * 26.0;
            NSString *side = [req[@"side"] isKindOfClass:NSString.class] ? [req[@"side"] lowercaseString] : @"right";
            CGFloat x = [side isEqualToString:@"left"] ? (NSMinX(vf) + 22.0 + offset)
                                                       : (NSMaxX(vf) - cw - 22.0 - offset);
            CGFloat y = NSMidY(vf) - ch * 0.5 - offset * 0.5;
            NSString *title = [req[@"title"] isKindOfClass:NSString.class] ? req[@"title"] : @"草稿白板";
            NSString *theme = [req[@"theme"] isKindOfClass:NSString.class] ? req[@"theme"] : @"cream_grid";
            wc = [[DDCanvasWindowController alloc] initWithId:cid title:title theme:theme frame:NSMakeRect(round(x), round(y), round(cw), round(ch))];
            wc.onClosed = ^(NSString *closedId) { [gCanvases removeObjectForKey:closedId]; };
            gCanvases[cid] = wc;
        } else {
            if ([req[@"title"] isKindOfClass:NSString.class] && [req[@"title"] length]) {
                wc.panel.title = req[@"title"];
                wc.titleLabel.stringValue = req[@"title"];
            }
            if ([req[@"theme"] isKindOfClass:NSString.class] && [req[@"theme"] length]) {
                wc.paper.paperTheme = req[@"theme"];
                wc.inkView.darkBackdrop = [req[@"theme"] isEqualToString:@"blackboard"];
                [wc.paper setNeedsDisplay:YES];
            }
        }
        [wc.panel orderFrontRegardless];
        if (wc.panel.windowNumber > 0) {
            doudive_capture_include_window((uint32_t)wc.panel.windowNumber);
        }
        reply = [NSString stringWithFormat:@"Opened canvas id=%@", cid];
    };

    if (NSThread.isMainThread) work();
    else dispatch_sync(dispatch_get_main_queue(), work);

    if (out_buf && out_len > 0) {
        strlcpy(out_buf, reply.UTF8String ?: "", out_len);
    }
    return ok;
}
