// The glass socket is stationary. Only its pointer travels, in AppKit points.
// The same geometry is used by the real overlay and the offline motion tests.
#pragma once
#import <ApplicationServices/ApplicationServices.h>

static void DDDrawTile(NSRect bounds, DDPalette palette, BOOL dark, CGFloat home, CGFloat pulse) {
    CGFloat size=MIN(NSWidth(bounds),NSHeight(bounds));
    NSPoint c=NSMakePoint(NSMidX(bounds),NSMidY(bounds));
    // Bay keeps the original pale blue Mac icon, including on dark desktops.
    BOOL graphite=dark && palette!=DDBay;
    NSColor *ink=DDPaletteColor(palette,DDCanvas,graphite);
    NSColor *tint=DDPaletteColor(palette,DDBrandDeep,dark);
    NSColor *light=DDPaletteColor(palette,DDBrandLight,dark);
    NSRect face=NSInsetRect(bounds,size*.079,size*.079);
    NSBezierPath *tile=DDRound(face,size*.212);
    [NSGraphicsContext saveGraphicsState];
    [tile addClip];
    DDShade(tile,DDMix(ink,tint,.085),DDMix(ink,NSColor.whiteColor,graphite?.075:.84),77);
    DDGlow(c,size*.52,size*.52,tint,(graphite?.69:.25)+pulse*.3);
    DDGlow(c,size*.42,size*.39,light,(graphite?.38:.08)+pulse*.44);
    DDGlow(NSMakePoint(NSMinX(bounds)+size*.26,NSMinY(bounds)+size*.89),size*.36,size*.25,NSColor.whiteColor,graphite?.12:.44);
    DDGlow(NSMakePoint(NSMinX(bounds)+size*.75,NSMinY(bounds)+size*.11),size*.3,size*.18,light,graphite?.15:.18);
    [NSGraphicsContext restoreGraphicsState];
    [[NSColor.whiteColor colorWithAlphaComponent:graphite?.16:.9] setStroke];
    tile.lineWidth=size*.0055;[tile stroke];
    DDOrb(NSInsetRect(bounds,size*(.17-pulse*.027),size*(.17-pulse*.027)),palette,dark,NO,home,pulse);
}

typedef struct {
    NSPoint start, end;
    CGFloat fromSize, toSize;
    BOOL outbound, fadeEdge;
} DDRoute;

// A short gather, a fast middle and a longer, softly braked approach. The
// arc always bows inward on side Docks. The initial and final tangents stop.
static NSPoint DDFlightPoint(DDRoute route, CGFloat t) {
    CGFloat u=DDUnit(t);
    CGFloat travel=DDSmooth(u+u*(1-u)*.43);
    NSPoint p=DDMixPoint(route.start,route.end,travel);
    CGFloat dx=route.end.x-route.start.x,dy=route.end.y-route.start.y;
    CGFloat distance=hypot(dx,dy);
    if(distance>.5) {
        CGFloat bend=MIN(104,distance*.105)*4*travel*(1-travel);
        CGFloat side=(route.outbound?dx:-dx)>0?-1:1;
        p.x-=dy/distance*bend*side;
        p.y+=dx/distance*bend*side;
    }
    return p;
}
static CGFloat DDFlightSize(DDRoute route,CGFloat t) {
    CGFloat peak=MAX(46,MAX(route.fromSize,route.toSize));
    return route.fromSize+(peak-route.fromSize)*DDSmooth(t/.28)
        +(route.toSize-peak)*DDSmooth((t-.66)/.34);
}
static CGFloat DDFlightOpacity(DDRoute route,CGFloat t) {
    if(!route.fadeEdge)return 1;
    return DDSmooth((route.outbound?t:1-t)/.21);
}
static CGFloat DDImpact(CGFloat t) {
    return DDSmooth((t-.72)/.26)*(1-DDSmooth((t-.98)/.29));
}
static void DDDrawFlight(DDRoute route,CGFloat t,DDPalette palette,BOOL dark) {
    if(t<0 || t>=1)return;
    NSPoint c=DDFlightPoint(route,t);
    CGFloat lift=sin(t*M_PI);
    CGFloat opacity=DDFlightOpacity(route,t);
    if(opacity<=0.01)return;
    NSColor *light=DDPaletteColor(palette,DDBrandLight,dark);
    NSColor *glint=DDPaletteColor(palette,DDGlint,dark);
    [NSGraphicsContext saveGraphicsState];
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    // Draw directly without an offscreen transparency layer; multiply alpha by opacity.
    CGFloat distance=hypot(route.end.x-route.start.x,route.end.y-route.start.y);
    CGFloat length=MIN(.145,104./MAX(1.,distance));
    NSPoint tail=DDFlightPoint(route,t-length);
    for(int i=1;i<=8;i++) {
        CGFloat f=i/8.;
        NSPoint current=DDFlightPoint(route,t-length*(1-f));
        NSBezierPath *ray=[NSBezierPath bezierPath];
        [ray moveToPoint:tail];[ray lineToPoint:current];
        ray.lineCapStyle=NSLineCapStyleRound;
        NSColor *hue=DDMix(glint,light,f);
        [[hue colorWithAlphaComponent:.58*f*f*lift*opacity]setStroke];ray.lineWidth=1.2+5.2*f;[ray stroke];
        [[NSColor.whiteColor colorWithAlphaComponent:.80*f*f*lift*opacity]setStroke];
        ray.lineWidth=.3+1.2*f;[ray stroke];tail=current;
    }
    DDGlow(c,26,26,light,.86*lift*opacity);
    CGContextTranslateCTM(cg,c.x,c.y);
    CGContextRotateCTM(cg,(route.outbound?-.43:1.60)*lift*lift);
    CGFloat scale=DDFlightSize(route,t)/18;
    CGContextScaleCTM(cg,scale,scale);
    NSBezierPath *arrow=DDPointer();
    [[DDMix(light,NSColor.whiteColor,.48) colorWithAlphaComponent:lift*opacity] setStroke];
    arrow.lineWidth=2.1;[arrow stroke];
    [[DDPaletteColor(palette,DDOnSignal,dark) colorWithAlphaComponent:opacity] setFill];[arrow fill];
    [[NSColor.whiteColor colorWithAlphaComponent:lift*opacity] setStroke];
    arrow.lineWidth=.62;[arrow stroke];
    [NSGraphicsContext restoreGraphicsState];
}

@interface DDDockSocket : NSView
@property(nonatomic) CGFloat home,pulse;
@end
@implementation DDDockSocket
- (void)drawRect:(NSRect)dirty {
    DDDrawTile(self.bounds,DDCurrentPalette(),DDDark(NSApp.effectiveAppearance),self.home,self.pulse);
}
@end

@interface DDPointerCanvas : NSView
@property(nonatomic) DDRoute route;
@property(nonatomic) CGFloat progress;
@end
@implementation DDPointerCanvas
- (NSView *)hitTest:(NSPoint)p { return nil; }
- (void)drawRect:(NSRect)dirty {
    if(self==self.window.contentView)NSRectFillUsingOperation(dirty,NSCompositingOperationClear);
    DDDrawFlight(self.route,self.progress,DDCurrentPalette(),DDDark(self.effectiveAppearance));
}
@end

// NSDockTile exposes a drawing surface, not a global position. Resolve just
// this bundle's entry in the Dock, only when the app already has AX access.
// No prompts, event injection, private Dock APIs or synchronous UI-thread IPC.
static id DDDockAttribute(AXUIElementRef element,CFStringRef attribute) {
    CFTypeRef value=NULL;
    if(AXUIElementCopyAttributeValue(element,attribute,&value)!=kAXErrorSuccess)return nil;
    return CFBridgingRelease(value);
}
static NSRect DDReadDockFrame(pid_t pid,NSURL *bundle,CGFloat top) {
    if(pid<=0 || !AXIsProcessTrusted())return NSZeroRect;
    AXUIElementRef dock=AXUIElementCreateApplication(pid);
    if(!dock)return NSZeroRect;
    AXUIElementSetMessagingTimeout(dock,.065);
    NSArray *lists=DDDockAttribute(dock,kAXChildrenAttribute);
    CFRelease(dock);
    if(![lists isKindOfClass:NSArray.class])return NSZeroRect;
    for(id list in lists) {
        AXUIElementRef container=(__bridge AXUIElementRef)list;
        if(CFGetTypeID(container)!=AXUIElementGetTypeID())continue;
        AXUIElementSetMessagingTimeout(container,.065);
        NSArray *items=DDDockAttribute(container,kAXChildrenAttribute);
        if(![items isKindOfClass:NSArray.class])continue;
        for(id item in items) {
            AXUIElementRef ref=(__bridge AXUIElementRef)item;
            if(CFGetTypeID(ref)!=AXUIElementGetTypeID())continue;
            AXUIElementSetMessagingTimeout(ref,.065);
            NSURL *url=DDDockAttribute(ref,kAXURLAttribute);
            if(![url isKindOfClass:NSURL.class] || !url.isFileURL ||
                ![url.lastPathComponent isEqualToString:bundle.lastPathComponent] ||
                ![url.URLByResolvingSymlinksInPath.path isEqualToString:bundle.URLByResolvingSymlinksInPath.path])continue;
            id position=DDDockAttribute(ref,kAXPositionAttribute),size=DDDockAttribute(ref,kAXSizeAttribute);
            CGPoint p; CGSize s;
            if(position && size && CFGetTypeID((__bridge CFTypeRef)position)==AXValueGetTypeID() &&
               CFGetTypeID((__bridge CFTypeRef)size)==AXValueGetTypeID() &&
               AXValueGetValue((__bridge AXValueRef)position,kAXValueCGPointType,&p) &&
               AXValueGetValue((__bridge AXValueRef)size,kAXValueCGSizeType,&s) &&
               s.width>0 && s.height>0 && isfinite(p.x) && isfinite(p.y))
                return NSMakeRect(p.x,top-p.y-s.height,s.width,s.height);
        }
    }
    return NSZeroRect;
}
static NSPoint DDReturnEdge(NSRect frame, NSPoint target, NSString *orientation) {
    if([orientation isEqualToString:@"left"])return NSMakePoint(NSMinX(frame),NSMidY(frame));
    if([orientation isEqualToString:@"right"])return NSMakePoint(NSMaxX(frame),NSMidY(frame));
    return NSMakePoint(NSMidX(frame)*.65+target.x*.35,NSMinY(frame));
}

@interface DDDockFlight : NSObject
@property(nonatomic,weak) DDCommandBar *bar;
@property(nonatomic,strong) DDDockSocket *socket;
@property(nonatomic,strong) NSPanel *window;
@property(nonatomic,strong) DDPointerCanvas *canvas;
@property(nonatomic,strong) CADisplayLink *clock;
@property(nonatomic) DDRoute route;
@property(nonatomic) NSInteger request;
@property(nonatomic) BOOL wantsTop,departed,canLocate;
@property(nonatomic) CFTimeInterval begin,duration,lastTileUpdate;
@property(nonatomic) NSPoint top;
- (instancetype)initWithBar:(DDCommandBar *)bar;
- (void)moveToTop:(BOOL)show;
@end
@implementation DDDockFlight
- (instancetype)initWithBar:(DDCommandBar *)bar {
    if(!(self=[super init]))return nil;
    _bar=bar;
    NSDockTile *tile=NSApp.dockTile;
    _socket=[[DDDockSocket alloc] initWithFrame:(NSRect){NSZeroPoint,tile.size}];
    _socket.home=1;
    tile.contentView=_socket; [tile display];
    NSNotificationCenter *center=NSNotificationCenter.defaultCenter;
    [center addObserver:self selector:@selector(reset:) name:NSApplicationDidChangeScreenParametersNotification object:nil];
    [center addObserver:self selector:@selector(reset:) name:DDThemeDidChange object:nil];
    [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self selector:@selector(reset:)
        name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    return self;
}
- (void)displayHome:(CGFloat)home pulse:(CGFloat)pulse {
    if(self.socket.home==home && self.socket.pulse==pulse)return;
    self.socket.home=home;self.socket.pulse=pulse;
    [NSApp.dockTile display];
}
- (NSPoint)markCenter {
    NSView *mark=self.bar.mark;
    NSRect bounds=[mark.window convertRectToScreen:[mark convertRect:mark.bounds toView:nil]];
    return NSMakePoint(NSMidX(bounds),NSMidY(bounds));
}
- (void)settle {
    [self.clock invalidate]; self.clock=nil;
    [self.window orderOut:nil];self.window=nil;self.canvas=nil;
    self.departed=self.wantsTop;
    self.bar.mark.travelling=NO;self.bar.mark.impact=0;self.bar.ring.impact=0;
    if (self.bar.islandCanvas) {
        self.bar.islandCanvas.impact=0;
        [self.bar.islandCanvas setNeedsDisplay:YES];
    }
    [self.bar.ring setNeedsDisplay:YES];
    [self.bar.mark setNeedsDisplay:YES];
    [self displayHome:self.departed?0:1 pulse:0];
}
- (void)reset:(NSNotification *)notification {
    self.request++;
    [self settle];[NSApp.dockTile display];
}
- (void)moveToTop:(BOOL)show {
    if(show)self.top=[self markCenter];
    if(self.wantsTop==show)return;
    self.wantsTop=show;
    NSInteger request=++self.request;
    if(DDReducedMotion() || self.bar.immediate){[self settle];return;}
    self.bar.mark.travelling=show && !self.departed;
    [self.bar.mark setNeedsDisplay:YES];
    // Coalesce the focus-out -> task-start pair and the AX reply. The
    // overlay can wait a frame or two. The editor and commands never do.
    __block BOOL ready=NO;
    __block NSRect frame=NSZeroRect;
    __weak typeof(self) weak=self;
    void (^launch)(void)=^{
        __strong typeof(self) s=weak;
        if(!s || s.request!=request || s.departed==s.wantsTop)return;
        s.request++;
        [s launchFromDock:frame];
    };
    BOOL locate=self.canLocate;
    if(locate) {
        pid_t pid=[NSRunningApplication runningApplicationsWithBundleIdentifier:@"com.apple.dock"].firstObject.processIdentifier;
        CGFloat top=NSMaxY(NSScreen.screens.firstObject.frame);
        NSURL *bundle=NSBundle.mainBundle.bundleURL;
        static dispatch_queue_t queue;
        static dispatch_once_t once;
        dispatch_once(&once,^{queue=dispatch_queue_create("doudive.dock-position",DISPATCH_QUEUE_SERIAL);});
        dispatch_async(queue,^{
            NSRect result=DDReadDockFrame(pid,bundle,top);
            dispatch_async(dispatch_get_main_queue(),^{frame=result;if(ready)launch();});
        });
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,75*NSEC_PER_MSEC),dispatch_get_main_queue(),launch);
    }
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,24*NSEC_PER_MSEC),dispatch_get_main_queue(),^{
        ready=YES;
        if(!locate || !NSIsEmptyRect(frame))launch();
    });
}
- (void)launchFromDock:(NSRect)tile {
    DDCommandBar *bar=self.bar;
    NSScreen *screen=bar.window.screen ?: NSScreen.mainScreen;
    if(!screen || !bar || DDReducedMotion()){[self settle];return;}
    NSRect frame=screen.frame;
    NSPoint top=self.wantsTop?[self markCenter]:self.top;
    NSPoint home=NSMakePoint(NSMidX(tile),NSMidY(tile));
    CGFloat edge=MIN(home.y-NSMinY(frame),MIN(home.x-NSMinX(frame),NSMaxX(frame)-home.x));
    BOOL visible=!NSIsEmptyRect(tile) && NSPointInRect(home,frame) &&
                 (!NSPointInRect(home,screen.visibleFrame) || edge<2.5*NSHeight(tile));
    if(!visible) {
        NSString *side=[NSUserDefaults.standardUserDefaults persistentDomainForName:@"com.apple.dock"][@"orientation"];
        home=DDReturnEdge(frame,top,side);
    }
    CGFloat topSize=NSWidth(bar.mark.frame)*.78;
    CGFloat homeSize=visible?MIN(70,MAX(19,NSWidth(tile)*.66)):31;
    DDRoute route=self.wantsTop?(DDRoute){home,top,homeSize,topSize,YES,!visible}
                                 :(DDRoute){top,home,topSize,homeSize,NO,!visible};
    CFTimeInterval now=CACurrentMediaTime();
    if(self.clock && self.canvas.progress<1){
        // Reverse from the visible presentation, including its current scale.
        route.start=DDFlightPoint(self.route,self.canvas.progress);
        route.fromSize=DDFlightSize(self.route,self.canvas.progress);
        if(route.outbound)route.fadeEdge=NO;
    }
    self.departed=self.wantsTop;
    if(hypot(route.start.x-route.end.x,route.start.y-route.end.y)<20){[self settle];return;}
    self.route=route;
    self.duration=MIN(.76,.39+.00034*hypot(route.start.x-route.end.x,route.start.y-route.end.y));
    self.begin=now;self.lastTileUpdate=0;
    [self.clock invalidate];
    self.clock=[screen displayLinkWithTarget:self selector:@selector(fly:)];
    self.clock.preferredFrameRateRange=CAFrameRateRangeMake(24,30,30);
    if(!self.window) {
        // A small click-through window follows the comet. No screen-sized
        // backing store, event monitors or changes to the user's mouse.
        NSPanel *panel=[[NSPanel alloc] initWithContentRect:NSMakeRect(0,0,412,412)
            styleMask:NSWindowStyleMaskNonactivatingPanel|NSWindowStyleMaskBorderless
            backing:NSBackingStoreBuffered defer:NO];
        panel.opaque=NO;panel.backgroundColor=NSColor.clearColor;panel.hasShadow=NO;
        panel.ignoresMouseEvents=YES;panel.hidesOnDeactivate=NO;
        panel.animationBehavior=NSWindowAnimationBehaviorNone;
        panel.level=NSStatusWindowLevel+1;
        panel.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces |
            NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorIgnoresCycle;
        self.window=panel;
        self.canvas=[[DDPointerCanvas alloc]initWithFrame:panel.contentView.bounds];
        [self.canvas setAccessibilityElement:NO];panel.contentView=self.canvas;
    }
    self.bar.mark.travelling=YES;
    [self.bar.mark setNeedsDisplay:YES];
    [self displayHome:0 pulse:self.departed?.92:0];
    [self renderAt:0];
    [self.window orderFrontRegardless];
    [self.clock addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
}
- (void)renderAt:(CGFloat)t {
    DDRoute r=self.route;
    if(r.outbound && self.wantsTop){
        r.end=[self markCenter];
        r.toSize=NSWidth(self.bar.mark.frame)*.78;
        self.top=r.end;self.route=r;
    }
    self.canvas.progress=t;
    if(t<1) {
        NSPoint p=DDFlightPoint(r,t);
        NSPoint origin=NSMakePoint(round(p.x-NSWidth(self.canvas.bounds)/2),round(p.y-NSHeight(self.canvas.bounds)/2));
        [self.window setFrameOrigin:origin];
        r.start.x-=origin.x;r.start.y-=origin.y;r.end.x-=origin.x;r.end.y-=origin.y;
        self.canvas.route=r;
        [self.canvas setNeedsDisplay:YES];
    }else {
        [self.window orderOut:nil];self.bar.mark.travelling=NO;
    }
    self.bar.mark.impact=r.outbound?DDImpact(t):0;
    self.bar.ring.impact=self.bar.mark.impact;[self.bar.ring setNeedsDisplay:YES];
    if (self.bar.islandMode && self.bar.islandCanvas) {
        self.bar.islandCanvas.impact = self.bar.mark.impact;
        self.bar.islandCanvas.hitX = NSMidX(self.bar.mark.frame);
        [self.bar.islandCanvas setNeedsDisplay:YES];
    }
    [self.bar.mark setNeedsDisplay:YES];
    if(CACurrentMediaTime()-self.lastTileUpdate>=1./30 || t>=1) {
        self.lastTileUpdate=CACurrentMediaTime();
        [self displayHome:!r.outbound && t>=1?1:0 pulse:r.outbound?1-DDSmooth(t/.32):DDImpact(t)];
    }
}
- (void)fly:(CADisplayLink *)clock {
    if(clock!=self.clock)return;
    CGFloat t=(clock.targetTimestamp-self.begin)/self.duration;
    if(t>=1.28 || DDReducedMotion()){[self settle];return;}
    [self renderAt:MAX(0,t)];
}
@end
