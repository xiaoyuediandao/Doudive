// The swatches, preview and permission illustration share one light source.
// Drawing coordinates point up. Keep the glare clear of the content above it.
#pragma once
static void DDHorizon(NSRect rect,DDPalette palette,BOOL dark,CGFloat height) {
    [NSGraphicsContext saveGraphicsState];
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextClipToRect(cg,rect);
    CGContextTranslateCTM(cg,NSMinX(rect),NSMinY(rect));
    CGFloat w=NSWidth(rect),h=NSHeight(rect);
    NSColor *base=DDPaletteColor(palette,DDCanvas,dark);
    NSColor *cold=DDPaletteColor(palette,DDGlint,dark);
    NSColor *hot=DDPaletteColor(palette,DDBrandLight,dark);
    NSColor *deep=DDPaletteColor(palette,DDBrandDeep,dark);
    NSColor *air=DDMix(base,deep,dark?.10:.18);
    NSColor *night=DDMix(base,dark?NSColor.blackColor:NSColor.whiteColor,.48);
    NSColor *haze=DDMix(hot,NSColor.whiteColor,dark?.55:.81);
    [[[NSGradient alloc]initWithStartingColor:air endingColor:night]drawInRect:NSMakeRect(0,0,w,h) angle:82];
    CGFloat x=w*(palette==DDBay?.46:(palette==DDJade?.35:(palette==DDDusk?.55:.68)));
    CGFloat y=h*height;
    for(NSInteger i=1;i<=w*.065;i++){
        CGFloat px=fmod(.61803399*i,1)*w,py=y+fmod(.371559*i,1)*(h-y);
        CGFloat d=i%4==0?1.25:.78;
        [[(dark?NSColor.whiteColor:deep) colorWithAlphaComponent:i%3?.26:.55]setFill];
        [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(px,py,d,d)]fill];
    }
    CGContextTranslateCTM(cg,x,y);
    CGContextRotateCTM(cg,palette==DDBay?-.036:(palette==DDJade?.125:(palette==DDDusk?.035:-.12)));
    DDGlow(NSZeroPoint,w*.9,h*.76,deep,dark?.68:.42);
    DDGlow(NSMakePoint(w*.19,-h*.08),w*.42,h*.54,cold,dark?.52:.66);
    DDGlow(NSZeroPoint,w*.38,h*.54,hot,dark?.92:.65);
    DDGlow(NSZeroPoint,w*.23,h*.29,haze,.95);
    CGFloat radius=MAX(w*.93,1.8*h);
    NSBezierPath *planet=[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(-radius,-radius*2,2*radius,2*radius)];
    [NSGraphicsContext saveGraphicsState];
    [planet addClip];
    NSRect ground=NSMakeRect(-w,-h*1.4,2*w,1.4*h);
    [night setFill];NSRectFill(ground);
    DDGlow(NSZeroPoint,w*.7,h*.47,deep,dark?.36:.22);
    DDGlow(NSZeroPoint,w*.43,h*.19,hot,.49);
    [NSGraphicsContext restoreGraphicsState];
    CGContextSaveGState(cg);
    CGContextAddPath(cg,planet.CGPath);CGContextSetLineWidth(cg,MAX(.8,h*.008));
    CGContextReplacePathWithStrokedPath(cg);CGContextClip(cg);
    [[[NSGradient alloc]initWithColors:@[deep,cold,NSColor.whiteColor,hot,deep]]
        drawFromPoint:NSMakePoint(-w*.55,0) toPoint:NSMakePoint(w*.55,0)
        options:NSGradientDrawsBeforeStartingLocation|NSGradientDrawsAfterEndingLocation];
    CGContextRestoreGState(cg);
    DDGlow(NSZeroPoint,w*.245,MAX(h*.055,2),haze,.95);
    DDGlow(NSZeroPoint,w*.092,MAX(h*.023,1),NSColor.whiteColor,1);
    [NSGraphicsContext restoreGraphicsState];
}

@interface DDPaletteButton : NSButton
@property(nonatomic,strong) NSImageView *checkmark;
@end
@implementation DDPaletteButton
- (BOOL)isFlipped { return YES; }
- (NSView *)hitTest:(NSPoint)p { return [super hitTest:p] ? self : nil; }
- (void)drawRect:(NSRect)rect {
    BOOL selected=self.state==NSControlStateValueOn;
    NSBezierPath *card=DDRound(NSInsetRect(self.bounds,1,1),13);
    [DDColor(DDSurface) setFill]; [card fill];
    [NSGraphicsContext saveGraphicsState];
    [card addClip];
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextTranslateCTM(cg,0,72);CGContextScaleCTM(cg,1,-1);
    DDHorizon(NSMakeRect(0,0,NSWidth(self.bounds),72),self.tag,DDDark(self.effectiveAppearance),.39);
    [NSGraphicsContext restoreGraphicsState];
    if (self.highlighted) { [[DDColor(DDInk) colorWithAlphaComponent:.07] setFill]; [card fill]; }
    [DDColor(selected?DDAccentInk:DDBorder) setStroke];
    card.lineWidth=selected?2:1; [card stroke];
}
- (void)drawFocusRingMask { [DDRound(self.bounds,13) fill]; }
@end

// A single, explicitly bounded preview. No recording, permissions, actual Dock
// changes, or commands are needed to try a palette.
@interface DDPreviewBackdrop : NSView
@property(nonatomic,strong) DDRing *ring;
@property(nonatomic,strong) DDActivityMark *mark;
@property(nonatomic,strong) DDMicButton *mic;
@property(nonatomic,strong) DDPointerCanvas *transit;
@property(nonatomic,strong) DDGlassSurface *label;
@property(nonatomic,strong) CADisplayLink *clock;
@property(nonatomic) CFTimeInterval begin;
@property(nonatomic) CGFloat time;
@end
@implementation DDPreviewBackdrop
- (instancetype)initWithFrame:(NSRect)frame {
    if(!(self=[super initWithFrame:frame]))return nil;
    DDGlassSurface *pill=[[DDGlassSurface alloc]initWithFrame:NSMakeRect(166,79,240,36)];
    [self addSubview:pill];
    DDText(pill,@"正在聆听",NSMakeRect(12,0,150,36),13.5,NSFontWeightRegular,nil);
    _mic=[[DDMicButton alloc] initWithFrame:NSMakeRect(174,2,32,32)];
    _mic.enabled=NO;_mic.bordered=NO;_mic.listening=YES;
    [_mic setAccessibilityElement:NO]; [pill addSubview:_mic];
    DDCommandButton *stop=[[DDCommandButton alloc] initWithFrame:NSMakeRect(207,3,30,30)];
    stop.enabled=NO;stop.bordered=NO;stop.listening=YES;
    [stop setAccessibilityElement:NO];[pill addSubview:stop];
    _ring=[[DDRing alloc]initWithFrame:NSInsetRect(pill.frame,-DDGlassMargin,-DDGlassMargin)];
    _ring.active=YES;_ring.phase=.555;_ring.energy=.56;[self addSubview:_ring];
    DDGlassSurface *task=[[DDGlassSurface alloc]initWithFrame:NSMakeRect(221,40,130,30)];
    _label=task;[self addSubview:task];
    _mark=[[DDActivityMark alloc] initWithFrame:NSMakeRect(5,4,22,22)];
    _mark.bounds=NSMakeRect(0,0,32,32);[task addSubview:_mark];
    DDText(task,@"筛选并核对预览",NSMakeRect(30,0,94,30),12.5,NSFontWeightMedium,nil);
    _transit=[[DDPointerCanvas alloc]initWithFrame:self.bounds];_transit.hidden=YES;_transit.wantsLayer=YES;
    [_transit setAccessibilityElement:NO];[self addSubview:_transit];
    _time=-1;
    return self;
}
- (void)drawRect:(NSRect)dirty {
    [NSGraphicsContext saveGraphicsState];
    [DDRound(self.bounds,14) addClip];
    BOOL dark=DDDark(self.effectiveAppearance);
    DDHorizon(self.bounds,DDCurrentPalette(),dark,.16);
    if(self.time>=0){
        CGFloat t=self.time;
        NSPoint home=NSMakePoint(74,46);
        BOOL out=t<2.25;
        CGFloat u=self.transit.progress;
        BOOL docked=out?u<0:u>=1;
        CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
        CGContextSetAlpha(cg,DDSmooth(t/.18)*(1-DDSmooth((t-3.29)/.22)));
        CGContextBeginTransparencyLayerWithRect(cg,NSMakeRect(home.x-26,home.y-26,52,52),NULL);
        DDDrawTile(NSMakeRect(home.x-24,home.y-24,48,48),DDCurrentPalette(),dark,docked,
                   out?1-DDSmooth(fabs(u)/.45):DDImpact(u));
        CGContextEndTransparencyLayer(cg);
    }
    [NSGraphicsContext restoreGraphicsState];
}
- (void)showTime:(CGFloat)t {
    self.time=t;
    BOOL out=t<2.25;
    NSPoint home=NSMakePoint(74,46),at=NSMakePoint(237,55);
    self.transit.route=out?(DDRoute){home,at,32,17,YES,NO}:(DDRoute){at,home,17,32,NO,NO};
    self.transit.progress=out?(t-.32)/.65:(t-2.35)/.65;
    self.transit.hidden=self.transit.progress<0 || self.transit.progress>=1;
    [self.transit setNeedsDisplay:YES];
    self.label.alphaValue=t<0?1:MAX(DDSmooth((t-.39)/.29)*(1-DDSmooth((t-2.35)/.22)),DDSmooth((t-3.45)/.2));
    self.ring.phase=.555+(t<0?0:t/3.65);
    CGFloat volume=t<0?0:.44+.26*sin(t*15.)+.16*cos(t*23.);
    self.ring.energy=t<0?.56:volume;self.mic.level=volume;self.mic.phase=t*1.85;
    self.mark.travelling=t>=0 && (t<.97 || (t>=2.35 && t<3.45));
    self.mark.impact=DDImpact((t-.32)/.65);
    self.ring.landingX=83;self.ring.impact=self.mark.impact;
    self.mark.phase=t<0?0:t*.68;
    [self.ring setNeedsDisplay:YES];[self.mic setNeedsDisplay:YES];
    [self.mark setNeedsDisplay:YES];[self setNeedsDisplay:YES];
}
- (void)stop {
    [self.clock invalidate];self.clock=nil;
    [self showTime:-1];
}
- (void)viewDidMoveToWindow { [super viewDidMoveToWindow];if(!self.window)[self stop]; }
- (void)play:(id)sender {
    if(!self.window.visible || DDReducedMotion())return;
    self.begin=CACurrentMediaTime();
    [self showTime:0];
    if(!self.clock){
        self.clock=[self displayLinkWithTarget:self selector:@selector(tick:)];
        self.clock.preferredFrameRateRange=CAFrameRateRangeMake(24,30,30);
        [self.clock addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
    }
}
- (void)tick:(CADisplayLink *)clock {
    CGFloat t=clock.targetTimestamp-self.begin;
    if(t>=3.65 || DDReducedMotion() || !self.window.visible){[self stop];return;}
    [self showTime:MAX(0,t)];
}
@end
