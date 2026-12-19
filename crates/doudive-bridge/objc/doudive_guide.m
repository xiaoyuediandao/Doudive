#import "doudive_bridge.h"
#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <stdatomic.h>

// A transparent, mouse-ignoring window on the target display. AppKit draws
// in flipped points, so screen scale never enters hit geometry or layout.
@interface DDGuideView : NSView
@property NSRect target;
@property (copy) NSArray<NSValue *> *nearby;
@property NSRect badge;
@property NSPoint from;
@property NSPoint to;
@property (copy) NSString *tip;
@property NSInteger style;
@property BOOL rendered;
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
    [markerWindow orderOut:nil];
    markerWindow=nil;
}

static void DDGuideOutline(NSBezierPath *p,CGFloat thickness){
    p.lineCapStyle=NSLineCapStyleRound;
    p.lineJoinStyle=NSLineJoinStyleRound;
    [[DDColor(DDSurface) colorWithAlphaComponent:.98] setStroke];
    p.lineWidth=thickness+2.8;
    [p stroke];
    [DDAccent() setStroke];
    p.lineWidth=thickness;
    [p stroke];
}
static CGFloat clampTo(CGFloat x,CGFloat lo,CGFloat hi){return MAX(lo,MIN(x,hi));}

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
    self.attributes=@{NSFontAttributeName:[NSFont systemFontOfSize:14.5 weight:NSFontWeightSemibold],
        NSForegroundColorAttributeName:DDColor(DDInk)};
    NSSize text=[self.tip sizeWithAttributes:self.attributes];
    CGFloat width=ceil(text.width)+32,height=38;
    NSRect box=NSInsetRect(self.target,-6,-6);
    CGFloat x=NSMidX(box),y=NSMidY(box);
    CGFloat sw=NSWidth(self.bounds),sh=NSHeight(self.bounds);
    CGFloat gap=self.style==1||self.style==3?60:27;
    CGFloat pad=18;
    width=MIN(width,sw-2*pad);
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
    }
    if(best==CGFLOAT_MAX){
        _badge=NSMakeRect(sideX,42,width,height);
        _from=NSMakePoint(NSMidX(_badge),NSMaxY(_badge));
        _to=NSMakePoint(x,NSMinY(box));
    }
}
- (void)drawRect:(NSRect)dirty{
    (void)dirty;
    NSRect box=NSInsetRect(self.target,-6,-6);
    if(self.style!=1){
        BOOL circle=(self.style==2||self.style==3) && NSWidth(box)<1.65*NSHeight(box) && NSHeight(box)<1.65*NSWidth(box);
        CGFloat corner=MIN(14,NSHeight(box)*.35);
        NSBezierPath *p=circle?[NSBezierPath bezierPathWithOvalInRect:NSInsetRect(box,-4,-4)]:
            [NSBezierPath bezierPathWithRoundedRect:box xRadius:corner yRadius:corner];
        [[DDAccent() colorWithAlphaComponent:.045]setFill];
        [p fill];
        DDGuideOutline(p,2.6);
    }
    NSBezierPath *pointer=[NSBezierPath bezierPath];
    [pointer moveToPoint:_from];
    [pointer lineToPoint:_to];
    if(self.style==1||self.style==3){
        CGFloat angle=atan2(_from.y-_to.y,_from.x-_to.x);
        for(int s=-1;s<=1;s+=2){
            [pointer moveToPoint:_to];
            [pointer lineToPoint:NSMakePoint(_to.x+12*cos(angle+s*.54),_to.y+12*sin(angle+s*.54))];
        }
        DDGuideOutline(pointer,2.8);
    }else{DDGuideOutline(pointer,2);}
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
    NSSize text=[_tip sizeWithAttributes:_attributes];
    [_tip drawAtPoint:NSMakePoint(round(NSMidX(_badge)-text.width/2),round(NSMidY(_badge)-text.height/2))
        withAttributes:_attributes];
    _rendered=YES;
}
@end

void doudive_guide_clear(void){
    atomic_store(&requestedMarker,0);
    atomic_store(&visibleMarker,0);
    if(NSThread.isMainThread)clearMarker();
    else dispatch_async(dispatch_get_main_queue(),^{clearMarker();});
}

void doudive_overlay_point(uint64_t epoch,double left,double top,double right,double bottom,int32_t style,const char *text,const double *rects,int32_t count){
    NSString *label=text?[NSString stringWithUTF8String:text]:@"";
    if(!label.length || right<=left || bottom<=top || count<0 || count>192)return;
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
            v.tip=label;
            const double *items=protectedAreas.bytes;
            NSMutableArray *positions=[NSMutableArray array];
            for(int j=0;j<count;j++){
                const double *r=items+4*j;
                [positions addObject:[NSValue valueWithRect:NSMakeRect(r[0]-origin.x,r[1]-origin.y,r[2]-r[0],r[3]-r[1])]];
            }
            v.nearby=positions;
            [v layoutMarker];
            NSWindow *win=[[NSWindow alloc] initWithContentRect:f styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO screen:screen];
            [win setFrame:f display:NO];
            win.releasedWhenClosed=NO;
            win.backgroundColor=NSColor.clearColor;
            win.opaque=NO;win.hasShadow=NO;win.ignoresMouseEvents=YES;
            win.level=NSScreenSaverWindowLevel;
            win.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary|NSWindowCollectionBehaviorIgnoresCycle;
            win.contentView=v;
            markerWindow=win;
            uint64_t serial=++markerSerial;
            [win orderFrontRegardless];
            [win displayIfNeeded];
            atomic_store(&visibleMarker,epoch);
            // Only the event kind matters. Neither key codes nor text are read.
            pointerEvents=[NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown|NSEventMaskRightMouseDown|NSEventMaskScrollWheel|NSEventMaskKeyDown handler:^(NSEvent *e){
                (void)e;
                if(markerSerial==serial)clearMarker();
            }];
            appChange=[NSWorkspace.sharedWorkspace.notificationCenter addObserverForName:NSWorkspaceDidActivateApplicationNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n){
                (void)n;if(markerSerial==serial)clearMarker();
            }];
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW,30*NSEC_PER_SEC),dispatch_get_main_queue(),^{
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
        if(!markerWindow || !markerWindow.isVisible || !markerWindow.ignoresMouseEvents)return;
        DDGuideView *v=(DDGuideView *)markerWindow.contentView;
        if(!v.rendered)return;
        NSRect box=v.target;
        out[0]=NSMinX(box);out[1]=NSMinY(box);out[2]=NSMaxX(box);out[3]=NSMaxY(box);
        out[4]=v.style; out[5]=v.tip.length;
        out[6]=NSIntersectsRect(v.badge,box)?1:0;
        out[7]=NSContainsRect(v.bounds,v.badge)?1:0;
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
        NSImage *preview=[NSImage imageWithSize:v.bounds.size flipped:YES drawingHandler:^BOOL(NSRect rect){
            [bg drawInRect:rect fromRect:NSZeroRect operation:NSCompositingOperationCopy fraction:1 respectFlipped:YES hints:nil];
            [mark drawInRect:rect fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1 respectFlipped:YES hints:nil];
            return YES;
        }];
        NSBitmapImageRep *picture=[NSBitmapImageRep imageRepWithData:preview.TIFFRepresentation];
        NSData *png=[picture representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        ok=[png writeToFile:[NSString stringWithUTF8String:path] atomically:YES];
    });
    return ok;
}
#endif
