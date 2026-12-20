// Illustrated, opt-in permission walkthrough. All status comes back through
// the existing bridge. Drawing a switch never changes the corresponding grant.
#pragma once

typedef NS_ENUM(NSInteger, DDPermissionStep) {
    DDScreenStep, DDControlStep, DDMicStep, DDReadyStep
};
static DDPermissionStep DDNextPermission(NSUInteger permissions) {
    for(NSInteger i=DDScreenStep;i<DDReadyStep;i++)if(!(permissions&(1u<<i)))return i;
    return DDReadyStep;
}
static NSString *const DDIntroFinished=@"DoudivePermissionIntroDismissed";
static NSRect DDDragSource(void) {return NSMakeRect(30,60,70,70);}
static void DDHintLine(NSString *text,CGFloat x,CGFloat center,CGFloat size,NSColor *ink) {
    NSDictionary *attrs=@{NSFontAttributeName:[NSFont systemFontOfSize:size weight:NSFontWeightMedium],
                           NSForegroundColorAttributeName:ink};
    CGFloat h=[text sizeWithAttributes:attrs].height;
    [text drawAtPoint:NSMakePoint(x,center-h/2) withAttributes:attrs];
}
static void DDPing(NSPoint center,CGFloat t,NSColor *color) {
    if(t<=0 || t>=1)return;
    CGFloat r=12+23*(1-pow(1-t,2));
    [[color colorWithAlphaComponent:(1-t)*.81]setStroke];
    NSBezierPath *wave=[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(center.x-r,center.y-r,2*r,2*r)];
    wave.lineWidth=.7+1.1*(1-t);[wave stroke];
}

@interface DDPermissionStage : NSView <NSDraggingSource>
@property(nonatomic) DDPermissionStep step;
@property(nonatomic) CGFloat time;
@property(nonatomic) BOOL granted,canDrag;
@property(nonatomic,copy) void (^didDrag)(void);
@property(nonatomic) NSPoint down;
@end
@implementation DDPermissionStage
- (BOOL)hasSource {
    return !self.granted && self.step<DDMicStep &&
        [NSBundle.mainBundle.bundleURL.pathExtension isEqualToString:@"app"];
}
- (void)resetCursorRects {
    [super resetCursorRects];if(self.hasSource)[self addCursorRect:DDDragSource() cursor:NSCursor.openHandCursor];
}
- (void)mouseDown:(NSEvent *)event {
    self.down=[self convertPoint:event.locationInWindow fromView:nil];
    self.canDrag=self.hasSource && NSPointInRect(self.down,DDDragSource());
}
- (void)mouseDragged:(NSEvent *)event {
    NSPoint p=[self convertPoint:event.locationInWindow fromView:nil];
    if(!self.canDrag || !self.hasSource || hypot(p.x-self.down.x,p.y-self.down.y)<4)return;
    self.canDrag=NO;
    NSURL *app=NSBundle.mainBundle.bundleURL;
    NSDraggingItem *item=[[NSDraggingItem alloc]initWithPasteboardWriter:app];
    [item setDraggingFrame:DDDragSource() contents:[NSWorkspace.sharedWorkspace iconForFile:app.path]];
    [self beginDraggingSessionWithItems:@[item] event:event source:self];
}
- (NSDragOperation)draggingSession:(NSDraggingSession *)session sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    return context==NSDraggingContextOutsideApplication?NSDragOperationCopy:NSDragOperationNone;
}
- (void)draggingSession:(NSDraggingSession *)session endedAtPoint:(NSPoint)point operation:(NSDragOperation)operation {
    if(operation!=NSDragOperationNone && self.didDrag)self.didDrag();
}
- (void)drawRect:(NSRect)dirty {
    [NSGraphicsContext saveGraphicsState];
    [DDRound(self.bounds,18)addClip];
    DDPalette palette=DDCurrentPalette();
    BOOL dark=DDDark(self.effectiveAppearance);
    DDHorizon(self.bounds,palette,dark,.105);
    CGFloat t=self.time;
    NSColor *light=DDColor(DDBrandLight),*glint=DDColor(DDGlint);
    NSColor *accent=DDAccent();
    if(self.step==DDReadyStep) {
        NSPoint center=NSMakePoint(NSMidX(self.bounds),NSMidY(self.bounds));
        CGFloat glow=1-DDSmooth(t/1.15);
        DDGlow(center,112,93,light,.42+.54*glow);
        DDOrb(NSMakeRect(center.x-49,center.y-49,98,98),palette,dark,NO,1,glow);
        NSPoint badge=NSMakePoint(center.x+35,center.y-28);
        [DDColor(DDSignal)setFill];
        [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(badge.x-15,badge.y-15,30,30)]fill];
        NSBezierPath *check=[NSBezierPath bezierPath];
        [check moveToPoint:NSMakePoint(badge.x-6,badge.y)];[check lineToPoint:NSMakePoint(badge.x-2,badge.y-4)];
        [check lineToPoint:NSMakePoint(badge.x+6,badge.y+5)];check.lineWidth=2.6;
        check.lineCapStyle=NSLineCapStyleRound;check.lineJoinStyle=NSLineJoinStyleRound;
        [DDColor(DDOnSignal)setStroke];[check stroke];DDPing(badge,t,DDColor(DDSignal));
        [NSGraphicsContext restoreGraphicsState];return;
    }
    BOOL voice=self.step==DDMicStep;
    CGFloat add=self.granted||voice?1:DDSmooth((t-.41)/1.1);
    CGFloat press=self.granted?1:DDSmooth((t-1.66)/.79);
    CGFloat pulse=self.granted?0:.5+.5*cos(3.4*t);
    NSPoint source=NSMakePoint(65,95),dest=NSMakePoint(199,77),toggle=NSMakePoint(342,77);
    NSColor *signal=DDColor(DDSuccess);
    NSRect panel=NSMakeRect(160,45,218,100);
    DDGlassFill(panel,18,dark);
    DDDrawRim(panel,18,.555+t*.13,self.granted?.85:.36+.35*press,dark,NO,0,0);
    NSString *header=(@[@"屏幕录制",@"辅助功能",@"麦克风"])[self.step];
    DDHintLine(header,183,120,12,DDMuted());
    [DDColor(DDSeparator)setFill];NSRectFill(NSMakeRect(180,102,178,1));
    DDHintLine(@"Doudive",224,77,14,DDColor(DDInk));
    CGFloat after=self.granted?DDSmooth(t/.24):0;
    NSColor *track=DDMix(DDColor(DDSecondary),signal,after);
    if(press>0 || self.granted)
        DDGlow(toggle,41,26,self.granted?signal:light,self.granted?.41:press*.35);
    [[track colorWithAlphaComponent:self.granted?1:.45]setFill];[DDRound(NSMakeRect(324,66,36,22),11)fill];
    [NSColor.whiteColor setFill];
    [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(326.5+14*after,68.5,17,17)]fill];
    DDGlow(source,60,60,light,.37+.32*pulse);
    DDDrawTile(DDDragSource(),palette,dark,1,pulse*.74);
    if(voice) {
        for(int i=0;i<7;i++) {
            CGFloat h=3+(4-ABS(3-i))*(2.6+2.25*cos(5*t+i*1.17));
            [DDMix(glint,light,i/6.)setFill];
            [DDRound(NSMakeRect(106+6*i,95-h/2,3,h),1.5)fill];
        }
    }else{
        NSBezierPath *trackLine=[NSBezierPath bezierPath];
        [trackLine moveToPoint:NSMakePoint(105,96)];
        [trackLine curveToPoint:NSMakePoint(179,77)
            controlPoint1:NSMakePoint(137,109) controlPoint2:NSMakePoint(148,81)];
        CGFloat dash[]={1.6,5};[trackLine setLineDash:dash count:2 phase:-t*16];
        trackLine.lineCapStyle=NSLineCapStyleRound;trackLine.lineWidth=1.7;
        [[accent colorWithAlphaComponent:.77]setStroke];[trackLine stroke];
    }
    NSPoint copy=DDMixPoint(source,dest,add);
    copy.y+=sin(add*M_PI)*21;
    if(add>0) {
        CGFloat size=56-22*add;
        DDGlow(copy,29,29,glint,sin(add*M_PI)*.62);
        DDDrawTile(NSMakeRect(copy.x-size/2,copy.y-size/2,size,size),palette,dark,1,0);
    } else {
        [[accent colorWithAlphaComponent:.24]setStroke];[DDRound(NSMakeRect(186,64,26,26),7)stroke];
    }
    if(!self.granted) {
        NSPoint pointer=DDMixPoint(voice?dest:copy,toggle,press);
        pointer.x+=11;pointer.y-=12+sin(press*M_PI)*20;
        CGFloat size=37-9*exp(-pow((t-2.57)*11,2));
        [NSGraphicsContext saveGraphicsState];
        CGContextSetAlpha(NSGraphicsContext.currentContext.CGContext,1-DDSmooth((t-3.33)/.42));
        DDGlow(pointer,25,25,light,.58);
        DDMarkTransform(NSMakeRect(pointer.x-size/2,pointer.y-size/2,size,size),NO);
        NSBezierPath *arrow=DDPointer();
        [NSColor.whiteColor setStroke];arrow.lineWidth=1.6;[arrow stroke];
        [DDColor(DDOnSignal)setFill];[arrow fill];
        [NSGraphicsContext restoreGraphicsState];
    }
    DDPing(toggle,(t-(self.granted?0:2.55))/.78,self.granted?signal:accent);
    [NSGraphicsContext restoreGraphicsState];
}
@end

@interface DDIntroButton : NSButton
@end
@implementation DDIntroButton
- (void)drawRect:(NSRect)dirty {
    NSColor *fill=DDColor(DDAccentFill);
    if(self.highlighted)fill=DDMix(fill,NSColor.blackColor,.17);
    if(!self.enabled)fill=DDColor(DDControl);
    [fill setFill];[DDRound(self.bounds,12)fill];
    NSDictionary *attrs=@{NSFontAttributeName:[NSFont systemFontOfSize:13 weight:NSFontWeightSemibold],
                          NSForegroundColorAttributeName:self.enabled?DDColor(DDOnAccent):DDMuted()};
    NSSize size=[self.title sizeWithAttributes:attrs];
    [self.title drawAtPoint:NSMakePoint(NSMidX(self.bounds)-size.width/2,NSMidY(self.bounds)-size.height/2) withAttributes:attrs];
}
- (void)drawFocusRingMask { [DDRound(self.bounds,12)fill]; }
@end

@interface DDPermissionIntro : NSObject <NSWindowDelegate>
@property(nonatomic,strong) NSPanel *panel;
@property(nonatomic,strong) DDPermissionStage *stage;
@property(nonatomic,strong) NSTextField *heading,*detail,*hint;
@property(nonatomic,strong) NSButton *primary,*later,*retry;
@property(nonatomic,strong) CADisplayLink *clock;
@property(nonatomic,strong) NSTimer *poll,*advance;
@property(nonatomic) CFTimeInterval begin;
@property(nonatomic) NSUInteger permissions;
@property(nonatomic,strong) NSUserDefaults *preferences;
@property(nonatomic,copy) void (^request)(DDPermissionStep);
@property(nonatomic,copy) void (^refresh)(void);
@end
@implementation DDPermissionIntro
- (instancetype)init {
    if(!(self=[super init]))return nil;
    NSPanel *panel=[[NSPanel alloc]initWithContentRect:NSMakeRect(0,0,456,436)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskFullSizeContentView
        backing:NSBackingStoreBuffered defer:NO];
    panel.title=@"Doudive 权限引导";
    panel.releasedWhenClosed=NO;panel.hidesOnDeactivate=NO;panel.movableByWindowBackground=YES;
    panel.titlebarAppearsTransparent=YES;panel.titleVisibility=NSWindowTitleHidden;
    panel.delegate=self;
    DDPane *root=[[DDPane alloc]initWithFrame:NSMakeRect(0,0,456,436)];
    root.tint=DDColor(DDCanvas);panel.contentView=root;_panel=panel;
    _heading=DDText(root,@"权限引导",NSMakeRect(18,38,420,33),22,NSFontWeightBold,nil);
    _heading.alignment=NSTextAlignmentCenter;
    _detail=DDWrap(root,@"",NSMakeRect(20,77,416,43),13);_detail.alignment=NSTextAlignmentCenter;
    _stage=[[DDPermissionStage alloc]initWithFrame:NSMakeRect(24,137,408,184)];
    [root addSubview:_stage];[_stage setAccessibilityElement:YES];[_stage setAccessibilityRole:NSAccessibilityImageRole];
    __weak typeof(self) weak=self;
    _stage.didDrag=^{[weak startChecking];};
    _hint=DDWrap(root,@"",NSMakeRect(20,326,416,41),12);
    _hint.alignment=NSTextAlignmentCenter;
    _primary=[[DDIntroButton alloc]initWithFrame:NSMakeRect(255,373,177,38)];
    _primary.bordered=NO;_primary.target=self;_primary.action=@selector(open:);
    [root addSubview:_primary];
    _later=[NSButton buttonWithTitle:@"稍后设置" target:self action:@selector(dismiss:)];
    _later.font=[NSFont systemFontOfSize:13 weight:NSFontWeightMedium];
    _later.frame=NSMakeRect(22,373,100,38);_later.bordered=NO;_later.keyEquivalent=@"\e";
    [root addSubview:_later];
    _retry=[NSButton buttonWithTitle:@"重新检查" target:self action:@selector(check:)];
    _retry.font=[NSFont systemFontOfSize:12];_retry.frame=NSMakeRect(127,373,104,38);
    _retry.bordered=NO; _retry.hidden=YES; [root addSubview:_retry];
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(redraw:) name:DDThemeDidChange object:nil];
    [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self selector:@selector(redraw:)
        name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    return self;
}
- (void)redraw:(NSNotification *)note {
    if(!self.panel.visible)return;
    DDRedraw(self.panel.contentView);
    [self animate];
}
- (void)showStep:(DDPermissionStep)step {
    [self cancelTimers];
    self.stage.step=step;self.stage.granted=step==DDReadyStep;
    self.stage.time=2.65;
    self.heading.stringValue=(@[@"让 Doudive 看见屏幕",@"允许点击和输入",@"要用语音下指令吗？",@"准备好了"])[step];
    self.detail.stringValue=(@[
        @"在系统设置的屏幕录制列表中打开 Doudive。\n执行任务时，屏幕画面会发送给你配置的模型。",
        @"在「辅助功能」里打开 Doudive。\n授权后，它能读取界面元素、点击按钮和输入文字。",
        @"使用语音时，麦克风原声会发送给模型。\n只用文字也可以，之后随时能在设置里开启语音。",
        @"点击屏幕顶部的悬浮条，输入想做的事。\n需要停止时，连续按两次 Esc。"])[step];
    self.hint.stringValue=step<DDMicStep?@"列表里找不到 Doudive？将左侧图标拖入系统设置的列表。":
         (step==DDMicStep?@"点击下方按钮后，请在 macOS 中允许使用麦克风。":@"你可以随时在「隐私与权限」中管理授权。");
    NSString *action=step==DDReadyStep?@"开始使用":(step==DDMicStep && doudive_mic_permission_status()==0?@"请求麦克风权限":@"打开系统设置");
    self.primary.title=action;self.primary.enabled=YES;
    self.later.title=step==DDMicStep?@"跳过麦克风":@"稍后设置";
    self.later.hidden=step==DDReadyStep;self.retry.hidden=YES;
    [self.stage setAccessibilityLabel:step==DDReadyStep?@"权限已就绪":
        [@"操作演示，" stringByAppendingString:self.hint.stringValue]];
    [self.panel invalidateCursorRectsForView:self.stage];
    DDRedraw(self.panel.contentView);
    [self animate];
}
- (void)present:(NSUInteger)permissions {
    self.permissions=permissions;
    [self.panel center];
    [self.panel makeKeyAndOrderFront:nil];
    [self showStep:DDNextPermission(permissions)];
}
- (void)animate {
    [self.clock invalidate];self.clock=nil;
    if(!self.panel.visible || DDReducedMotion()) {
        self.stage.time=2.65;[self.stage setNeedsDisplay:YES];return;
    }
    self.stage.time=0;self.begin=CACurrentMediaTime();
    self.clock=[self.stage displayLinkWithTarget:self selector:@selector(tick:)];
    self.clock.preferredFrameRateRange=CAFrameRateRangeMake(24,60,60);
    [self.clock addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
}
- (void)tick:(CADisplayLink *)sender {
    CGFloat t=MAX(0,sender.targetTimestamp-self.begin);
    if(!self.panel.visible || DDReducedMotion() || t>(self.stage.granted?1.2:12.6)){
        [self.clock invalidate];self.clock=nil;self.stage.time=2.65;
    }else self.stage.time=fmod(t,4.2);
    [self.stage setNeedsDisplay:YES];
}
- (void)windowDidChangeOcclusionState:(NSNotification *)note {
    if(self.panel.occlusionState&NSWindowOcclusionStateVisible)[self animate];
    else {[self.clock invalidate];self.clock=nil;}
}
- (void)open:(id)sender {
    if(!self.panel.visible || !self.primary.enabled)return;
    if(self.stage.step==DDReadyStep){[self dismiss:nil];return;}
    // Move alongside System Settings. Keep the illustration usable for drag
    // and drop, and let the system own the grant dialog and input focus.
    NSRect visible=(self.panel.screen?:NSScreen.mainScreen).visibleFrame;
    NSRect frame=self.panel.frame;
    if(NSWidth(visible)>1.9*NSWidth(frame)){
        frame.origin.x=NSMinX(visible)+12;
        [self.panel setFrame:frame display:YES animate:!DDReducedMotion()];
    }
    if(self.request)self.request(self.stage.step);
    [self startChecking];
}
- (void)check:(id)sender { if(self.refresh)self.refresh(); }
- (void)startChecking {
    if(!self.panel.visible || self.stage.granted)return;
    [self.poll invalidate];
    [self animate];self.retry.hidden=NO;
    __weak typeof(self) weak=self;
    __block NSInteger ticks=0;
    self.poll=[NSTimer scheduledTimerWithTimeInterval:1. repeats:YES block:^(NSTimer *timer){
        __strong typeof(self) s=weak;
        if(!s || !s.panel.visible || s.stage.granted || ++ticks>45){[timer invalidate];return;}
        [s check:nil];
        if(ticks==9)s.hint.stringValue=@"开关已打开？点「重新检查」。若系统提示重新启动，请按提示操作。";
    }];
}
- (void)update:(NSUInteger)permissions {
    self.permissions=permissions;
    if(!self.panel.visible)return;
    DDPermissionStep next=DDNextPermission(permissions);
    if(next<=self.stage.step){
        if(next!=self.stage.step || (self.stage.granted && next!=DDReadyStep))[self showStep:next];
        return;
    }
    if(self.stage.granted)return;
    [self.poll invalidate];self.poll=nil;
    self.stage.granted=YES;
    [self.panel invalidateCursorRectsForView:self.stage];
    self.hint.stringValue=@"已开启";
    self.primary.enabled=NO;self.retry.hidden=YES;
    [self.stage setAccessibilityLabel:@"已开启"];
    [self animate];
    __weak typeof(self) weak=self;
    self.advance=[NSTimer scheduledTimerWithTimeInterval:DDReducedMotion()?.3:.94 repeats:NO block:^(NSTimer *timer){
        (void)timer;
        if(weak.panel.visible)[weak showStep:DDNextPermission(weak.permissions)];
    }];
}
- (void)cancelTimers {
    [self.clock invalidate]; self.clock=nil;
    [self.poll invalidate];self.poll=nil;
    [self.advance invalidate];self.advance=nil;
}
- (void)dismiss:(id)sender { [self.panel close]; }
- (void)windowWillClose:(NSNotification *)note {
    [self cancelTimers];[self.preferences setBool:YES forKey:DDIntroFinished];
}
@end
