#import "doudive_bridge.h"
#import "doudive_theme.h"
#import "doudive_placement.h"
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stdatomic.h>

#import "doudive_marker.h"

// A transparent, mouse-ignoring window on the target display. AppKit draws
// in flipped points, so screen scale never enters hit geometry or layout.
@interface DDGuideView : NSView
@property NSRect target;
@property (copy) NSArray<NSValue *> *nearby;
@property NSRect badge;
@property NSPoint from;
@property NSPoint to;
@property (copy) NSString *tip;
@property DDGuideStyle style;
@property BOOL redArrow;
@property NSRect textRect;
@property BOOL rendered;
@property (strong) CADisplayLink *light;
@property CFTimeInterval begin;
@property CGFloat phase;
@property (strong) NSDictionary *attributes;
- (void)layoutMarker;
@end

static NSWindow *markerWindow;
static id pointerEvents;
static id appChange;
static uint64_t markerSerial;
static _Atomic uint64_t visibleMarker;
static _Atomic uint64_t requestedMarker;
uint64_t doudive_visible_marker(void) {return atomic_load(&visibleMarker);}
static void clearMarker(void) {
    atomic_store(&visibleMarker, 0);
    if (pointerEvents) { [NSEvent removeMonitor:pointerEvents]; pointerEvents=nil; }
    if (appChange) {
        [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:appChange];
        appChange=nil;
    }
    [((DDGuideView *)markerWindow.contentView).light invalidate];
    [markerWindow orderOut:nil];
    markerWindow=nil;
}

static void DDGuideOutline(NSBezierPath *p,CGFloat thickness,NSColor *ink){
    p.lineCapStyle=NSLineCapStyleRound;
    p.lineJoinStyle=NSLineJoinStyleRound;
    [[DDColor(DDSurface) colorWithAlphaComponent:.98] setStroke];
    p.lineWidth=thickness+2.8;
    [p stroke];
    [ink setStroke];
    p.lineWidth=thickness;
    [p stroke];
}
static CGFloat clampTo(CGFloat x,CGFloat lo,CGFloat hi){return MAX(lo,MIN(x,hi));}

// Intersect a centre-to-centre leader with a padded rectangle.
static NSPoint DDGuideEdge(NSRect r, NSPoint point) {
    CGFloat dx = point.x-NSMidX(r), dy = point.y-NSMidY(r);
    CGFloat scale = MAX(fabs(dx)/NSWidth(r), fabs(dy)/NSHeight(r));
    if (scale <= .5) return point;
    return NSMakePoint(NSMidX(r)+dx/(2*scale), NSMidY(r)+dy/(2*scale));
}

@implementation DDGuideView
- (instancetype)initWithFrame:(NSRect)frame {
    if ((self=[super initWithFrame:frame])) {
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(themeChanged:) name:DDThemeDidChange object:nil];
    }
    return self;
}
- (void)themeChanged:(NSNotification *)note { [self setNeedsDisplay:YES]; }
- (void)viewDidChangeEffectiveAppearance { [super viewDidChangeEffectiveAppearance]; [self setNeedsDisplay:YES]; }
- (BOOL)isFlipped{return YES;}
- (BOOL)isOpaque{return NO;}
- (NSView *)hitTest:(NSPoint)p{(void)p;return nil;}
- (void)layoutMarker{
    if (!self.tip.length) {
        _badge=_textRect=NSZeroRect;
        DDMarkerLeader leader=DDMarkerPlace(self.bounds,DDMarkerOutline(self.target,self.style),self.nearby);
        _from=leader.tail;
        _to=leader.tip;
        return;
    }
    NSMutableParagraphStyle *paragraph=[NSMutableParagraphStyle new];
    paragraph.alignment=NSTextAlignmentCenter;
    paragraph.lineBreakMode=NSLineBreakByCharWrapping;
    self.attributes=@{NSFontAttributeName:[NSFont systemFontOfSize:14.5 weight:NSFontWeightSemibold],
        NSParagraphStyleAttributeName:paragraph,
        NSForegroundColorAttributeName:DDColor(DDInk)};
    NSRect box=NSInsetRect(self.target,-6,-6);
    CGFloat x=NSMidX(box),y=NSMidY(box);
    CGFloat sw=NSWidth(self.bounds),sh=NSHeight(self.bounds);
    CGFloat gap=DDMarkerHasArrow(self.style)?60:27;
    CGFloat pad=18, icon=self.style==DDGuideCheck?22:0;
    CGFloat width=MIN(ceil([self.tip sizeWithAttributes:self.attributes].width)+32+icon,sw-2*pad);
    CGFloat textWidth=width-32-icon;
    NSRect ink=[self.tip boundingRectWithSize:NSMakeSize(textWidth,CGFLOAT_MAX)
        options:NSStringDrawingUsesLineFragmentOrigin attributes:self.attributes];
    CGFloat height=MAX(38,ceil(NSHeight(ink))+18);
    CGFloat sideY=clampTo(y-height/2,42,sh-height-pad);
    CGFloat sideX=clampTo(x-width/2,pad,sw-width-pad);
    // Compare equally sized labels on each side (and diagonally above
    // or below). Prefer empty space over covering a neighboring button.
    CGFloat best=CGFLOAT_MAX;
    for(int i=0;i<8;i++){
        BOOL side=i<2;
        BOOL above=i==2||i==4||i==5;
        CGFloat dx=i>=4 ? ((i%2==0?1:-1)*(width/2+26)) : 0;
        CGFloat left=side ? (i==0 ? NSMaxX(box)+gap : NSMinX(box)-gap-width) :
                       clampTo(sideX+dx,pad,sw-width-pad);
        CGFloat top=side ? sideY : (above ? NSMinY(box)-gap-height : NSMaxY(box)+gap);
        NSRect badge=NSMakeRect(left,top,width,height);
        if(NSMinX(badge)<pad || NSMinY(badge)<42 || NSMaxX(badge)>sw-pad || NSMaxY(badge)>sh-pad)continue;
        NSPoint from=side ? NSMakePoint(i==0?left-5:left+width+5,NSMidY(badge)) :
                   NSMakePoint(NSMidX(badge),above?top+height+5:top-5);
        NSPoint to=side ? NSMakePoint(i==0?NSMaxX(box)+4:NSMinX(box)-4,y) :
                   NSMakePoint(x,above?NSMinY(box)-4:NSMaxY(box)+4);
        CGFloat cost=i;
        for(NSValue *v in self.nearby){
            NSRect area=NSInsetRect(v.rectValue,-4,-4);
            NSRect overlap=NSIntersectionRect(area,badge);
            if(!NSIsEmptyRect(overlap))cost+=30+NSWidth(overlap)*NSHeight(overlap);
            for(int k=1;k<=8;k++){
                NSPoint test=NSMakePoint(from.x+(to.x-from.x)*k/8,from.y+(to.y-from.y)*k/8);
                if(NSPointInRect(test,area))cost+=8;
            }
        }
        if(cost<best){best=cost;_badge=badge;_from=from;_to=to;}
        if(best==i)break; // Subsequent candidates have a higher minimum cost.
    }
    if(best>=30){
        // Dense toolbars and grids may have no clear adjacent side.
        NSMutableArray *avoid=[NSMutableArray arrayWithCapacity:self.nearby.count+1];
        [avoid addObject:[NSValue valueWithRect:NSInsetRect(box,-gap,-gap)]];
        for(NSValue *v in self.nearby)
            [avoid addObject:[NSValue valueWithRect:NSInsetRect(v.rectValue,-4,-4)]];
        NSRect usable=NSMakeRect(pad,42,sw-2*pad,sh-42-pad);
        NSRect desired=NSMakeRect(x-width/2,y-height/2,width,height);
        NSRect free=DDNearestFreeRect(usable,desired,avoid);
        if(NSIsEmptyRect(free)){
            // Preserve the target even when there is only room for a short leader.
            avoid[0]=[NSValue valueWithRect:NSInsetRect(box,-12,-12)];
            free=DDNearestFreeRect(usable,desired,avoid);
        }
        if(!NSIsEmptyRect(free)){
            _badge=free;
            _from=DDGuideEdge(NSInsetRect(free,-4,-4),NSMakePoint(x,y));
            _to=DDGuideEdge(NSInsetRect(box,-4,-4),NSMakePoint(NSMidX(free),NSMidY(free)));
            best=0;
        }
    }
    if(best==CGFLOAT_MAX){
        _badge=NSMakeRect(sideX,42,width,height);
        _from=NSMakePoint(NSMidX(_badge),NSMaxY(_badge));
        _to=NSMakePoint(x,NSMinY(box));
    }
    _textRect=NSMakeRect(NSMinX(_badge)+16+icon,round(NSMidY(_badge)-NSHeight(ink)/2),
                         textWidth,ceil(NSHeight(ink)));
}
// Leave the target, text, and arrow in place from the first frame. A short
// spark follows the leader to the target and dissolves on contact.
- (void)illuminate {
    if(!self.tip.length || DDReducedMotion())return;
    self.begin=CACurrentMediaTime();
    self.light=[self displayLinkWithTarget:self selector:@selector(advance:)];
    self.light.preferredFrameRateRange=CAFrameRateRangeMake(24,60,60);
    [self.light addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
}
- (NSPoint)spark {
    CGFloat t=MIN(1,self.phase/.56);
    CGFloat p=t*t*(3-2*t);
    return NSMakePoint(_from.x+(_to.x-_from.x)*p,_from.y+(_to.y-_from.y)*p);
}
- (void)advance:(CADisplayLink *)clock {
    NSPoint a=self.spark;
    CGFloat t=(clock.targetTimestamp-self.begin)/.94;
    if(t>=1 || !self.window.visible || DDReducedMotion()){
        self.phase=0;[clock invalidate];self.light=nil;
    }else self.phase=MAX(0,t);
    NSPoint b=self.spark;
    [self setNeedsDisplayInRect:NSInsetRect(NSUnionRect(NSMakeRect(a.x,a.y,1,1),NSMakeRect(b.x,b.y,1,1)),-32,-32)];
}
- (void)drawSpark {
    if(self.phase<=0)return;
    NSPoint p=self.spark;
    CGFloat finish=MAX(0,(self.phase-.56)/.44);
    DDGlow(p,18+11*finish,18+11*finish,DDColor(DDBrandLight),.9*(1-finish));
    DDGlow(p,6,6,NSColor.whiteColor,1-finish);
    if(finish>0) {
        CGFloat r=5+21*finish;
        NSBezierPath *ring=[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(p.x-r,p.y-r,2*r,2*r)];
        [[DDAccent()colorWithAlphaComponent:1-finish]setStroke];ring.lineWidth=1.65;[ring stroke];
    }
}
- (void)drawRect:(NSRect)dirty{
    (void)dirty;
    NSColor *ink=self.redArrow && DDMarkerHasArrow(self.style) ? DDMarkerRed() : DDAccent();
    if (!self.tip.length) {
        CGPathRef path=DDMarkerCreatePath(self.target,self.style,(DDMarkerLeader){_from,_to});
        CGContextRef ctx=NSGraphicsContext.currentContext.CGContext;
        CGContextSaveGState(ctx);
        CGContextSetLineCap(ctx,kCGLineCapRound);
        CGContextSetLineJoin(ctx,kCGLineJoinRound);
        CGFloat width=self.style==DDGuideArrow?3.2:2.5;
        CGContextSetStrokeColorWithColor(ctx,[NSColor.whiteColor colorWithAlphaComponent:.94].CGColor);
        CGContextSetLineWidth(ctx,width+2.3);
        CGContextAddPath(ctx,path);
        CGContextStrokePath(ctx);
        CGContextSetLineWidth(ctx,width);
        CGContextSetStrokeColorWithColor(ctx,ink.CGColor);
        CGContextAddPath(ctx,path);
        CGContextStrokePath(ctx);
        CGContextRestoreGState(ctx);
        CGPathRelease(path);
        _rendered=YES;
        return;
    }
    NSRect box=NSInsetRect(self.target,-6,-6);
    if(self.style!=DDGuideArrow){
        BOOL circle=self.style==DDGuideCircle||self.style==DDGuideBoth;
        CGFloat corner=MIN(14,NSHeight(box)*.35);
        NSBezierPath *p=circle?[NSBezierPath bezierPathWithOvalInRect:NSInsetRect(box,-4,-4)]:
            [NSBezierPath bezierPathWithRoundedRect:box xRadius:corner yRadius:corner];
        [[DDAccent() colorWithAlphaComponent:.045]setFill];
        [p fill];
        DDGuideOutline(p,2.6,DDAccent());
    }
    NSBezierPath *pointer=[NSBezierPath bezierPath];
    [pointer moveToPoint:_from];
    [pointer lineToPoint:_to];
    if(DDMarkerHasArrow(self.style)){
        CGFloat angle=atan2(_from.y-_to.y,_from.x-_to.x);
        for(int s=-1;s<=1;s+=2){
            [pointer moveToPoint:_to];
            [pointer lineToPoint:NSMakePoint(_to.x+12*cos(angle+s*.54),_to.y+12*sin(angle+s*.54))];
        }
        DDGuideOutline(pointer,2.8,ink);
    }else{DDGuideOutline(pointer,2,DDAccent());}
    [self drawSpark];
    [NSGraphicsContext saveGraphicsState];
    NSShadow *shadow=[NSShadow new];
    shadow.shadowOffset=NSMakeSize(0,-3);
    shadow.shadowBlurRadius=12;
    shadow.shadowColor=[DDColor(DDShadow) colorWithAlphaComponent:.27];
    [shadow set];
    NSBezierPath *card=[NSBezierPath bezierPathWithRoundedRect:self.badge xRadius:19 yRadius:19];
    [DDColor(DDSurface) setFill];[card fill];
    [NSGraphicsContext restoreGraphicsState];
    [DDColor(DDBorder)setStroke];
    card.lineWidth=.75;[card stroke];
    if(self.style==DDGuideCheck){
        // Keep the check in our label, never inside a real checkbox.
        CGFloat x=NSMinX(_badge)+16, y=NSMidY(_badge);
        NSBezierPath *tick=[NSBezierPath bezierPath];
        [tick moveToPoint:NSMakePoint(x,y)];
        [tick lineToPoint:NSMakePoint(x+5,y+5)];
        [tick lineToPoint:NSMakePoint(x+14,y-6)];
        DDGuideOutline(tick,2.6,DDAccent());
    }
    [_tip drawWithRect:_textRect options:NSStringDrawingUsesLineFragmentOrigin attributes:_attributes];
    _rendered=YES;
}
@end

void doudive_guide_clear(void){
    atomic_store(&requestedMarker,0);
    atomic_store(&visibleMarker,0);
    if(NSThread.isMainThread)clearMarker();
    else dispatch_async(dispatch_get_main_queue(),^{clearMarker();});
}

void doudive_overlay_point(uint64_t epoch,double left,double top,double right,double bottom,int32_t style,const char *text,const double *rects,int32_t count,bool redArrow){
    NSString *label=text?[NSString stringWithUTF8String:text]:@"";
    if((!label.length && style==DDGuideCheck) || right<=left || bottom<=top || count<0 || count>192)return;
    atomic_store(&requestedMarker,epoch);
    NSData *protectedAreas=[NSData dataWithBytes:rects length:4*count*sizeof(double)];
    dispatch_async(dispatch_get_main_queue(),^{
        if(atomic_load(&requestedMarker)!=epoch)return;
        clearMarker();
        NSPoint point=NSMakePoint((left+right)/2,(top+bottom)/2);
        CGFloat primaryTop=NSMaxY(NSScreen.screens.firstObject.frame);
        for(NSScreen *screen in NSScreen.screens){
            NSRect f=screen.frame;
            NSPoint origin=NSMakePoint(NSMinX(f),primaryTop-NSMaxY(f));
            NSRect area={origin,f.size};
            if(!NSPointInRect(point,area))continue;
            DDGuideView *v=[[DDGuideView alloc] initWithFrame:(NSRect){NSZeroPoint,f.size}];
            v.target=NSIntersectionRect(v.bounds,NSMakeRect(left-origin.x,top-origin.y,right-left,bottom-top));
            v.style=style;
            v.redArrow=redArrow;
            v.tip=label;
            const double *items=protectedAreas.bytes;
            NSMutableArray *positions=[NSMutableArray array];
            for(int j=0;j<count;j++){
                const double *r=items+4*j;
                [positions addObject:[NSValue valueWithRect:NSMakeRect(r[0]-origin.x,r[1]-origin.y,r[2]-r[0],r[3]-r[1])]];
            }
            v.nearby=positions;
            [v layoutMarker];
            // Keep layout in display points, but only allocate and composite
            // the area containing the mark, its leader and the animated glow.
            NSRect markArea=NSUnionRect(v.target,v.badge);
            if (!v.tip.length) {
                CGPathRef ink=DDMarkerCreatePath(v.target,style,(DDMarkerLeader){v.from,v.to});
                markArea=NSUnionRect(v.target,CGPathGetPathBoundingBox(ink));
                CGPathRelease(ink);
            }
            NSRect painted=NSInsetRect(markArea,-44,-44);
            NSRect region=NSIntegralRect(NSIntersectionRect(v.bounds,painted));
            NSRect frame=NSMakeRect(NSMinX(f)+NSMinX(region),NSMaxY(f)-NSMaxY(region),
                                    NSWidth(region),NSHeight(region));
            NSWindow *win=[[NSWindow alloc] initWithContentRect:frame styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO screen:screen];
            [win setFrame:frame display:NO];
            win.animationBehavior=NSWindowAnimationBehaviorNone;
            win.releasedWhenClosed=NO;
            win.backgroundColor=NSColor.clearColor;
            win.opaque=NO;win.hasShadow=NO;win.ignoresMouseEvents=YES;
            win.level=NSScreenSaverWindowLevel;
            win.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary|NSWindowCollectionBehaviorIgnoresCycle;
            win.contentView=v;
            [v setBoundsOrigin:region.origin];
            markerWindow=win;
            uint64_t serial=++markerSerial;
            DD_PRESENT_MARKER_WINDOW(win);
            [win displayIfNeeded];
            // An occluded window may defer drawing. Obtain the native draw
            // before publishing the receipt, even on an inactive display.
            if (!v.rendered) [v display];
            if(atomic_load(&requestedMarker)!=epoch || !win.visible || !v.rendered || v.window!=win){
                clearMarker();return;
            }
            atomic_store(&visibleMarker,epoch);
            [v illuminate];
            // Only the event kind matters. Neither key codes nor text are read.
            pointerEvents=[NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown|NSEventMaskRightMouseDown|NSEventMaskScrollWheel|NSEventMaskKeyDown handler:^(NSEvent *e){
                (void)e;
                if(markerSerial==serial)clearMarker();
            }];
            appChange=[NSWorkspace.sharedWorkspace.notificationCenter addObserverForName:NSWorkspaceDidActivateApplicationNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n){
                (void)n;if(markerSerial==serial)clearMarker();
            }];
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW,label.length ? 30*NSEC_PER_SEC : DDMarkerLifetime),dispatch_get_main_queue(),^{
                if(markerSerial==serial)clearMarker();
            });
            break;
        }
    });
}

#ifdef DOUDIVE_DESKTOP_CHECK
// Read only our own test window. The fixture background is provided by
// its renderer. This does not call screen capture or read other windows.
bool doudive_guide_test(double *out,const char *image,const char *path){
    __block bool ok=false;
    dispatch_sync(dispatch_get_main_queue(),^{
        if(!markerWindow || !markerWindow.isVisible || !markerWindow.ignoresMouseEvents || markerWindow.keyWindow)return;
        DDGuideView *v=(DDGuideView *)markerWindow.contentView;
        if(!v.rendered)return;
        // Verify the real placement on the display, including the flipped
        // conversion and window origin, not just our requested coordinates.
        NSRect screen=markerWindow.screen.frame;
        NSRect actual=[markerWindow convertRectToScreen:[v convertRect:v.target toView:nil]];
        NSRect box=NSMakeRect(NSMinX(actual)-NSMinX(screen),NSMaxY(screen)-NSMaxY(actual),
                              NSWidth(actual),NSHeight(actual));
        if(!NSContainsRect(v.bounds,v.target) || (v.tip.length && !NSContainsRect(v.badge,v.textRect)))return;
        out[0]=NSMinX(box);out[1]=NSMinY(box);out[2]=NSMaxX(box);out[3]=NSMaxY(box);
        out[4]=v.style; out[5]=v.tip.length;
        out[6]=NSIntersectsRect(v.badge,box)?1:0;
        out[7]=(!v.tip.length || NSContainsRect(v.bounds,v.badge))?1:0;
        out[8]=markerSerial;
        out[9]=NSMinX(v.badge);out[10]=NSMinY(v.badge);out[11]=NSMaxX(v.badge);out[12]=NSMaxY(v.badge);
        ok=true;
        if(!path || !image)return;
        NSImage *bg=[[NSImage alloc]initWithContentsOfFile:[NSString stringWithUTF8String:image]];
        if(!bg){ok=false;return;}
        NSBitmapImageRep *bitmap=[v bitmapImageRepForCachingDisplayInRect:v.bounds];
        [v cacheDisplayInRect:v.bounds toBitmapImageRep:bitmap];
        NSImage *mark=[[NSImage alloc]initWithSize:v.bounds.size];
        [mark addRepresentation:bitmap];
        NSImage *preview=[NSImage imageWithSize:screen.size flipped:YES drawingHandler:^BOOL(NSRect rect){
            [bg drawInRect:rect fromRect:NSZeroRect operation:NSCompositingOperationCopy fraction:1 respectFlipped:YES hints:nil];
            [mark drawInRect:v.bounds fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1 respectFlipped:YES hints:nil];
            return YES;
        }];
        NSBitmapImageRep *picture=[NSBitmapImageRep imageRepWithData:preview.TIFFRepresentation];
        NSData *png=[picture representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        ok=[png writeToFile:[NSString stringWithUTF8String:path] atomically:YES];
    });
    return ok;
}
#endif
