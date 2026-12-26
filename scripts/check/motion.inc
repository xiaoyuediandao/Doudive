// Render the native animation code against a synthetic desktop, never the
// user's screen. Time and audio levels are deterministic. No GUI is ordered
// on screen. Output is 1600 x 1000 RGBA at 60 fps, or named proof frames.
// Test doubles suppress window ordering and Dock writes without replacing the
// real state changes, coordinate conversion, timing or drawing code.
@interface DDOfflinePanel : NSPanel
@property BOOL presented;
@end
@implementation DDOfflinePanel
- (BOOL)isVisible { return self.presented; }
- (void)orderFrontRegardless { self.presented=YES; }
- (void)orderOut:(id)sender { self.presented=NO; }
- (void)makeKeyAndOrderFront:(id)sender { self.presented=YES; }
@end
static DDOfflinePanel *offlinePanel(NSView *content) {
    DDOfflinePanel *panel=[[DDOfflinePanel alloc] initWithContentRect:content.bounds styleMask:NSWindowStyleMaskBorderless
        backing:NSBackingStoreBuffered defer:NO];
    panel.contentView=content;return panel;
}
@interface DDOfflineFlight : DDDockFlight
@end
@implementation DDOfflineFlight
- (void)displayHome:(CGFloat)home pulse:(CGFloat)pulse {
    self.socket.home=home;self.socket.pulse=pulse;
}
@end
static void transitionChecks(void) {
    DDApplyBarStyle(DDBarStylePill, nil);
    DDCommandBar *bar=[[DDCommandBar alloc]initWithFrame:NSMakeRect(0,0,292,60)];
    DDOfflinePanel *mock=offlinePanel(bar);
    NSView *badge=bar.indicator.contentView;
    bar.indicator.contentView=nil;
    bar.indicator=offlinePanel(badge);
    bar.immediate=YES;
    [mock orderFrontRegardless];[bar render:NO];
    DDOfflineFlight *flight=[DDOfflineFlight new];
    flight.bar=bar;
    flight.socket=[DDDockSocket new];
    flight.socket.home=1;
    bar.activityChanged=^(BOOL show){[flight moveToTop:show];};
    bar.ring.focused=YES;[bar syncActivity];
    require(flight.socket.home==0 && !flight.clock && !bar.mark.travelling && bar.indicator.visible && NSEqualSizes(bar.indicator.frame.size,NSMakeSize(32,32)),@"immediate focus shows standalone logo");
    bar.ring.focused=NO;
    bar.voice=YES;[bar refresh];
    require(flight.departed && flight.wantsTop && !flight.window,@"handoff from editor to microphone");
    bar.voice=NO;bar.code=3;bar.taskCaption=@"筛选并核对预览";[bar refresh];
    require(bar.indicator.visible && NSEqualSizes(bar.indicator.frame.size,NSMakeSize(32,32)) && flight.socket.home==0,@"task handoff keeps standalone logo without step badge");
    bar.taskCaption=@"";bar.code=0;[bar refresh];
    require(flight.socket.home==1 && !bar.indicator.visible && !flight.clock,@"idle home");
    bar.immediate=NO;
    [flight moveToTop:YES]; [flight moveToTop:NO]; // before the async lookup
    require(!flight.wantsTop && !flight.departed && !flight.clock && !bar.mark.travelling,@"cancel before departure");
    if(!DDReducedMotion()) {
        bar.activityChanged=nil;
        [bar positionActivity];
        flight.canvas=[[DDPointerCanvas alloc]initWithFrame:NSMakeRect(0,0,412,412)];
        flight.window=offlinePanel(flight.canvas);
        NSRect screen=mock.screen.frame;
        NSRect dock=NSMakeRect(NSMidX(screen)-140,NSMinY(screen)+4,64,64);
        flight.wantsTop=YES;[flight launchFromDock:dock];
        require(flight.window.visible && flight.clock && !flight.route.fadeEdge && flight.socket.home==0,@"takeoff");
        [flight renderAt:.45];
        NSPoint here=DDFlightPoint(flight.route,.45);
        flight.wantsTop=NO;[flight launchFromDock:dock];
        require(NSEqualPoints(here,flight.route.start),@"reverse during takeoff");
        [flight renderAt:.63];
        here=DDFlightPoint(flight.route,.63);
        flight.wantsTop=YES;[flight launchFromDock:dock];
        require(NSEqualPoints(here,flight.route.start),@"reverse during return");
        [flight renderAt:1.03];
        require(!flight.window.visible && !bar.mark.travelling && bar.mark.impact>.5,@"landing flash");
        [flight settle];
        require(!flight.window && !flight.clock && !bar.mark.impact && !bar.ring.impact,@"parked without overlay or frame callbacks");
        flight.canvas=[[DDPointerCanvas alloc]initWithFrame:NSMakeRect(0,0,412,412)];
        flight.window=offlinePanel(flight.canvas);flight.wantsTop=NO;
        [flight launchFromDock:NSZeroRect];require(flight.route.fadeEdge,@"no accessibility fallback");
        [flight renderAt:1];[flight settle];
        require(flight.socket.home==1 && !flight.clock,@"return completed");
    }
    DDPermissionIntro *intro=[DDPermissionIntro new];
    NSView *root=intro.panel.contentView;intro.panel.contentView=nil;
    DDOfflinePanel *panel=offlinePanel(root);
    intro.panel=panel;
    __block NSInteger opened=-1, refreshed=0;
    intro.request=^(DDPermissionStep step){opened=step;};
    intro.refresh=^{refreshed++;};
    [intro present:0];
    require(!intro.stage.granted && intro.stage.step==DDScreenStep && opened==-1 && !refreshed,@"no automatic request");
    [intro update:0];require(!intro.stage.granted,@"denied access");
    [intro open:nil];[intro.poll fire];
    require(opened==DDScreenStep && refreshed==1,@"user request and status poll");
    [intro update:1];
    require(intro.stage.granted && !intro.poll && intro.advance && !intro.primary.enabled,@"grant notification");
    [intro.advance fire];
    require(intro.stage.step==DDControlStep && !intro.stage.granted && opened==DDScreenStep,@"never auto-request next permission");
    [intro update:3];[intro.advance fire];
    require(intro.stage.step==DDMicStep && !intro.later.hidden && opened==DDScreenStep,@"optional microphone");
    [intro update:7];[intro.advance fire];
    require(intro.stage.step==DDReadyStep && intro.stage.granted,@"ready");
    [intro update:6];require(intro.stage.step==DDScreenStep && !intro.stage.granted,@"revoked while open");
    [intro update:7];[intro windowWillClose:[NSNotification notificationWithName:NSWindowWillCloseNotification object:panel]];
    require(!intro.clock && !intro.advance && !intro.poll,@"dismiss cancels queued progress");
    [panel orderOut:nil];[mock orderOut:nil];
}

static void motionChecks(void) {
    NSPoint tile=NSMakePoint(301,46),marker=NSMakePoint(410,740);
    DDRoute up={tile,marker,41,25,YES,NO},down={marker,tile,25,41,NO,NO};
    for(int i=0;i<2;i++){
        DDRoute r=i?up:down;
        NSPoint prev=r.start;
        for(NSInteger f=0;f<=120;f++){
            CGFloat t=f/120.;
            NSPoint p=DDFlightPoint(r,t);
            require(isfinite(p.x) && isfinite(p.y) && (p.y-prev.y)*(r.end.y-r.start.y)>=0,@"trajectory");
            require(hypot(p.x-prev.x,p.y-prev.y)<12,@"continuous flight");
            if(!f)require(NSEqualPoints(p,r.start) && DDFlightSize(r,t)==r.fromSize,@"departure");
            if(f==120)require(NSEqualPoints(p,r.end) && DDFlightSize(r,t)==r.toSize,@"landing");
            prev=p;
        }
        DDRoute reversed={DDFlightPoint(r,.57),r.start,DDFlightSize(r,.57),r.fromSize,!r.outbound,NO};
        require(NSEqualPoints(DDFlightPoint(reversed,0),reversed.start),@"no jump on reversal");
        r.fadeEdge=YES;
        require(DDFlightOpacity(r,r.outbound?0:1)==0 && DDFlightOpacity(r,.5)==1,@"hidden Dock fade");
    }
    NSRect frame=NSMakeRect(-1440,50,1440,900);
    require(DDReturnEdge(frame,marker,@"left").x==-1440 && DDReturnEdge(frame,marker,@"right").x==0 &&
            DDReturnEdge(frame,marker,@"bottom").y==50,@"side Dock and multi-monitor coordinates");
    for(NSInteger i=0;i<8;i++){
        NSInteger expected=!(i&1)?0:(!(i&2)?1:(!(i&4)?2:3));
        require(DDNextPermission(i)==expected,@"permission order");
    }
    NSRect capsule=NSMakeRect(12,12,240,36);
    NSPoint last=DDRimPoint(capsule,18,0);
    for(NSInteger i=1;i<=720;i++){
        NSPoint p=DDRimPoint(capsule,18,i/720.);
        CGFloat distance=hypot(p.x-last.x,p.y-last.y);
        require(fabs(distance-(408+36*M_PI)/720.)<.001,@"even rim traversal");
        last=p;
    }
}
static NSImage *motionImage(NSView *view,NSInteger scale) {
    [view layoutSubtreeIfNeeded];
    [view.window displayIfNeeded];[CATransaction flush];
    NSBitmapImageRep *rep=capture(view,scale);
    rep.size=view.bounds.size;
    NSImage *image=[[NSImage alloc]initWithSize:view.bounds.size];[image addRepresentation:rep];
    return image;
}
static void drawSample(NSImage *image,NSPoint center,CGFloat factor) {
    CGFloat w=image.size.width*factor,h=image.size.height*factor;
    [image drawInRect:NSMakeRect(center.x-w/2,center.y-h/2,w,h)];
}

static void demoDock(CGFloat t,BOOL home) {
    NSRect rect=NSMakeRect(237,10,326,72);
    NSBezierPath *dock=DDRound(rect,22);
    DDShade(dock,[NSColor.whiteColor colorWithAlphaComponent:.12],[NSColor.whiteColor colorWithAlphaComponent:.22],89);
    [[NSColor.whiteColor colorWithAlphaComponent:.34]setStroke];dock.lineWidth=.7;[dock stroke];
    for(int i=0;i<5;i++) {
        CGFloat x=276+i*62;
        NSRect tile=NSMakeRect(x-30,16,60,60);
        if(i==1) {
            CGFloat pulse=t<1.6?1-DDSmooth(fabs(t-.8)/.26):DDImpact((t-5.65)/.67);
            DDDrawTile(tile,DDBay,YES,home,pulse);
            [NSColor.whiteColor setFill];[[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(x-1.6,12.3,3.2,3.2)]fill];
            continue;
        }
        NSColor *hue=[NSColor colorWithSRGBRed:.24 green:.33 blue:.5 alpha:1];
        if(i==2)hue=[NSColor colorWithSRGBRed:.42 green:.33 blue:.54 alpha:1];
        if(i==3)hue=[NSColor colorWithSRGBRed:.27 green:.41 blue:.43 alpha:1];
        if(i==4)hue=[NSColor colorWithSRGBRed:.43 green:.42 blue:.52 alpha:1];
        NSBezierPath *base=DDRound(NSInsetRect(tile,5,5),12.8);
        DDShade(base,DDMix(hue,NSColor.blackColor,.49),DDMix(hue,NSColor.whiteColor,.19),75);
        [[NSColor.whiteColor colorWithAlphaComponent:.26]setStroke];base.lineWidth=.6;[base stroke];
        NSImage *icon=DDSymbol((@[@"folder.fill",@"",@"book.closed.fill",@"message.fill",@"gearshape.fill"])[i],22,NSFontWeightRegular);
        NSRect symbol=NSMakeRect(x-icon.size.width*.5,46-icon.size.height*.5,icon.size.width,icon.size.height);
        CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
        CGContextBeginTransparencyLayerWithRect(cg,symbol,NULL);
        [icon drawInRect:symbol];
        [[NSColor.whiteColor colorWithAlphaComponent:.83]setFill];
        NSRectFillUsingOperation(symbol,NSCompositingOperationSourceIn);
        CGContextEndTransparencyLayer(cg);
    }
}
static void demoDesktop(DDCommandBar *bar,CGFloat t) {
    CGFloat elapsed=MAX(0,t-.8);
    BOOL active=t>=.8 && t<5.65;
    BOOL task=t>=4.24 && active;
    NSString *caption=task?@"筛选并核对预览":@"";
    if(bar.voice!=active || ![bar.taskCaption isEqual:caption]){
        bar.voice=active;bar.taskCaption=caption;bar.code=task?3:(active?1:0);
        [bar updateMic];[bar refresh];[bar render:NO];[bar positionActivity];
    }
    BOOL out=t<5.65;
    CGFloat flight=out?(t-.8)/.67:(t-5.65)/.67;
    bar.mark.travelling=out && flight<1;
    bar.mark.impact=out?DDImpact(flight):0;
    bar.ring.impact=bar.mark.impact;
    if(active){
        bar.energy=DDUnit(.49+.25*sin(10*t)+.18*sin(23*t)+.21*cos(7.5*t));
        [bar sampleLight:elapsed];
    }
    [bar.mark setNeedsDisplay:YES];
    NSPoint home=NSMakePoint(338,46),at=NSMakePoint(400,406);
    CGFloat zoom=DDSmooth((t-1.62)/1.03)*(1-DDSmooth((t-4.59)/.97));
    CGFloat scale=1+1.5*zoom;
    NSPoint focus=NSMakePoint(400,250+174*zoom);
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextSaveGState(cg);
    CGContextTranslateCTM(cg,400,250);
    CGContextScaleCTM(cg,scale,scale);
    CGContextTranslateCTM(cg,-focus.x,-focus.y);
    demoDock(t,t<.8 || t>=6.32);
    NSInteger res=ceil(2*scale);
    drawSample(motionImage(bar,res),NSMakePoint(400,443),1);
    if(active)drawSample(motionImage(bar.indicator.contentView,res),at,1);
    DDRoute route=out?(DDRoute){home,at,39.6,25,YES,NO}:(DDRoute){at,home,25,39.6,NO,NO};
    DDDrawFlight(route,flight,DDBay,YES);
    CGContextRestoreGState(cg);
}
static void demoIntro(DDPermissionIntro *intro,CGFloat t) {
    CGFloat start=DDSmooth(t/.38);
    CGFloat next=DDSmooth((t-3.84)/.27);
    BOOL second=t>3.975;
    DDPermissionStep step=second?DDControlStep:DDScreenStep;
    if(intro.stage.step!=step)[intro showStep:step];
    CGFloat sequence=second?t-3.975:t;
    BOOL granted=sequence>=2.95;
    intro.stage.granted=granted;
    if(granted){
        intro.hint.stringValue=@"已开启";intro.primary.enabled=NO;
    }
    intro.stage.time=granted?sequence-2.95:sequence;
    [intro.stage setNeedsDisplay:YES];
    NSImage *card=motionImage(intro.panel.contentView,2);
    NSRect rect=NSMakeRect(172,32,456,436);
    [NSGraphicsContext saveGraphicsState];
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextTranslateCTM(cg,400,250);
    CGFloat scale=.941+.059*start;
    CGContextScaleCTM(cg,scale,scale);
    CGContextTranslateCTM(cg,-400,-250);
    NSBezierPath *shape=DDRound(rect,21);
    [NSGraphicsContext saveGraphicsState];
    CGContextSetShadowWithColor(cg,CGSizeMake(0,-10),35,[NSColor.blackColor colorWithAlphaComponent:.62].CGColor);
    [DDColor(DDCanvas)setFill];[shape fill];
    [NSGraphicsContext restoreGraphicsState];
    [NSGraphicsContext saveGraphicsState];[shape addClip];
    [card drawInRect:rect fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1-.48*sin(next*M_PI)];
    [NSGraphicsContext restoreGraphicsState];
    [[NSColor.whiteColor colorWithAlphaComponent:.21]setStroke];shape.lineWidth=.8;[shape stroke];
    [NSGraphicsContext restoreGraphicsState];
}
// A single cached backdrop ensures the animation does not benchmark
// unrelated star-field drawing, codec conversion or desktop capture.
static int proofFrames(NSString *destination,BOOL movie) {
    DDApplyBarStyle(DDBarStylePill, nil);
    DDApplyAppearance(DDBay,DDDarkMode,nil);
    gUI=[DoudiveUIController new]; [gUI setupFloatingPanel];gUI.bar.immediate=YES;
    DDPermissionIntro *intro=[DDPermissionIntro new];[intro showStep:DDScreenStep];
    int width=1600,height=1000,bytes=width*4;
    CGColorSpaceRef cs=CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef cg=CGBitmapContextCreate(NULL,width,height,8,bytes,cs,kCGImageAlphaPremultipliedLast|kCGBitmapByteOrder32Big);
    CGColorSpaceRelease(cs);
    NSGraphicsContext *context=[NSGraphicsContext graphicsContextWithCGContext:cg flipped:NO];
    NSGraphicsContext.currentContext=context;
    CGContextScaleCTM(cg,2,2);
    [NSApp.effectiveAppearance performAsCurrentDrawingAppearance:^{ DDHorizon(NSMakeRect(0,0,800,500),DDBay,YES,.223); }];
    NSData *sky=[NSData dataWithBytes:CGBitmapContextGetData(cg) length:bytes*height];
    folder=destination;
    [NSFileManager.defaultManager createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:nil error:nil];
    NSArray *times=@[@0,@69,@94,@198,@268,@354,@398,@467,@532,@602,@782,@861];
    for(int i=0;i<60*14.8;i++) @autoreleasepool {
        if(!movie && ![times containsObject:@(i)])continue;
        CGFloat t=i/60.;
        NSGraphicsContext.currentContext=context;
        [NSApp.effectiveAppearance performAsCurrentDrawingAppearance:^{
            memcpy(CGBitmapContextGetData(cg),sky.bytes,sky.length);
            if(t<6.74)demoDesktop(gUI.bar,t);
            else demoIntro(intro,t-6.74);
        }];
        if(movie){
            require(fwrite(CGBitmapContextGetData(cg),bytes,height,stdout)==height,@"movie pipe");
        }else{
            CGImageRef image=CGBitmapContextCreateImage(cg);
            savePNG([[NSBitmapImageRep alloc]initWithCGImage:image],[NSString stringWithFormat:@"frame-%03d",i]);
            CGImageRelease(image);
        }
    }
    NSGraphicsContext.currentContext=nil;CGContextRelease(cg);return 0;
}
