// The same NSTextView stays attached throughout the task. Only the glass
// footprint and the trailing controls change. The separate, non-interactive
// activity window cannot intercept a click on the page behind it.
#import <AppKit/AppKit.h>

@interface DDCommandEditor : NSTextView
@property(nonatomic,copy) void (^submit)(void);
@property(nonatomic,copy) void (^escape)(void);
@property(nonatomic,copy) void (^focusChanged)(BOOL);
@end

@implementation DDCommandEditor
- (BOOL)needsPanelToBecomeKey { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)becomeFirstResponder {
    BOOL ok=[super becomeFirstResponder];
    if(ok && self.focusChanged) self.focusChanged(YES);
    return ok;
}
- (BOOL)resignFirstResponder {
    BOOL ok=[super resignFirstResponder];
    if(ok && self.focusChanged) self.focusChanged(NO);
    return ok;
}
// Let the input method handle composition first. A candidate selection
// must not also send a half-composed command to the desktop.
- (void)keyDown:(NSEvent *)event {
    if((event.keyCode==36 || event.keyCode==76)
       && !self.hasMarkedText
       && (event.modifierFlags & (NSEventModifierFlagShift | NSEventModifierFlagOption))){
        [self insertText:@"\n" replacementRange:self.selectedRange];return;
    }
    [super keyDown:event];
}
- (void)insertNewline:(id)sender {
    if (self.hasMarkedText) return;
    if(self.submit) self.submit();
}
- (void)cancelOperation:(id)sender {
    if(self.hasMarkedText) [super cancelOperation:sender];
    else if(self.escape) self.escape();
}
@end

// Draw the two simple round controls at the backing scale of the display.
@interface DDCommandButton : NSButton
@property(nonatomic) BOOL dismiss,listening;
@end
@implementation DDCommandButton
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (void)viewDidChangeEffectiveAppearance {
    [super viewDidChangeEffectiveAppearance]; [self setNeedsDisplay:YES];
}
- (void)drawRect:(NSRect)rect {
    CGFloat x=NSMidX(self.bounds), y=NSMidY(self.bounds);
    CGFloat r=(self.dismiss?10.:12.)-(self.highlighted?.8:0.);
    NSColor *ink=DDColor(DDInk);
    NSColor *paper=DDColor(DDSurface);
    NSBezierPath *circle=[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(x-r,y-r,r*2,r*2)];
    if(self.dismiss) {
        [[paper colorWithAlphaComponent:.97] setFill];[circle fill];
        [[ink colorWithAlphaComponent:.16] setStroke];circle.lineWidth=.7;[circle stroke];
        NSBezierPath *cross=[NSBezierPath bezierPath];
        [cross moveToPoint:NSMakePoint(x-3.2,y-3.2)];[cross lineToPoint:NSMakePoint(x+3.2,y+3.2)];
        [cross moveToPoint:NSMakePoint(x-3.2,y+3.2)];[cross lineToPoint:NSMakePoint(x+3.2,y-3.2)];
        cross.lineWidth=1.45;cross.lineCapStyle=NSLineCapStyleRound;
        [[ink colorWithAlphaComponent:.76] setStroke];[cross stroke];
    }else{
        NSColor *fill=self.listening?DDColor(DDSignal):ink;
        if(self.listening) DDGlow(NSMakePoint(x,y),15,15,fill,.68);
        [fill setFill]; [circle fill]; [(self.listening?DDColor(DDOnSignal):paper) setFill];
        [[NSBezierPath bezierPathWithRoundedRect:NSMakeRect(x-4.5,y-4.5,9,9) xRadius:1.8 yRadius:1.8] fill];
    }
}
@end

@interface DDActivityMark : NSView
@property(nonatomic) CGFloat energy,phase,impact;
@property(nonatomic) BOOL travelling;
@property(nonatomic) int32_t stateCode;
@end
@implementation DDActivityMark
- (void)drawRect:(NSRect)dirty {
    BOOL dark=DDDark(self.effectiveAppearance);
    BOOL paused=self.stateCode==6;
    CGFloat x=NSMidX(self.bounds),y=NSMidY(self.bounds);
    CGFloat pulse=paused?0:.5+.5*sin(self.phase*2*M_PI);
    CGFloat size=25+(self.stateCode==1?self.energy*2.:0)+self.impact*2.6;
    NSRect rect=NSMakeRect(x-size/2,y-size/2,size,size);
    DDGlow(NSMakePoint(x,y),16,16,DDColor(DDBrandLight),.42+pulse*.26+self.impact*.44);
    DDOrb(rect,DDCurrentPalette(),dark,self.isFlipped,!paused && !self.travelling,pulse*.32+self.impact*.64);
    if(paused) {
        [DDColor(DDOnSignal) setFill];
        for(int j=-1;j<=1;j+=2) [DDRound(NSMakeRect(x+j*2.1-1,y-4.5,2,9),1) fill];
    }
}
@end

// Preserve native microphone hit testing and VoiceOver, with a live, centred
// waveform. A silent microphone stays flat even while the edge is moving.
@interface DDMicButton : NSButton
@property(nonatomic) BOOL listening;
@property(nonatomic) CGFloat level,phase;
@end
@implementation DDMicButton
- (void)drawRect:(NSRect)dirty {
    if(!self.listening){[super drawRect:dirty];return;}
    CGFloat cx=NSMidX(self.bounds),cy=NSMidY(self.bounds);
    NSColor *ink=DDDark(self.effectiveAppearance)?DDColor(DDSignal):DDAccent();
    CGFloat energy=DDReducedMotion()?.42:DDUnit(self.level);
    DDGlow(NSMakePoint(cx,cy),15,14,ink,.06+.16*energy);
    [[ink colorWithAlphaComponent:self.highlighted?.65:1]setFill];
    for(int i=-2;i<=2;i++){
        CGFloat h=MAX(2.,(3-ABS(i))*2.2+energy*(6+4*cos(2*M_PI*self.phase+i*1.84)));
        [DDRound(NSMakeRect(cx+i*3.5-1,cy-h*.5,2,h),1)fill];
    }
}
@end

@interface DDGlassSurface : NSView
@end
@implementation DDGlassSurface
- (void)drawRect:(NSRect)dirty {
    DDGlassFill(self.bounds,MIN(18,NSHeight(self.bounds)/2),DDDark(self.effectiveAppearance));
}
@end

static const CGFloat DDGlassMargin=12;
@interface DDRing : NSView
@property(nonatomic) BOOL focused,active,hovering,paused;
@property(nonatomic) CGFloat phase,energy,impact,landingX;
@end
@implementation DDRing
- (NSView *)hitTest:(NSPoint)p { return nil; }
- (void)drawRect:(NSRect)dirty {
    NSRect r=NSInsetRect(self.bounds,DDGlassMargin,DDGlassMargin);
    CGFloat power=self.paused?.45:(self.active?.79+self.energy*.21:(self.focused?.86:(self.hovering?.59:.14)));
    DDDrawRim(r,MIN(18,NSHeight(r)/2),self.phase,power,DDDark(self.effectiveAppearance),
              self.paused,self.paused?0:self.impact,self.landingX?:NSMidX(r));
}
@end
static const CGFloat DDCommandLeading=14, DDCommandTrailing=39;
static const CGFloat DDCommandMinWidth=268;
static const CGFloat DDParagraphInset=12;

@interface DDCommandBar : NSView <NSTextViewDelegate>
@property(nonatomic,strong) DDCommandEditor *editor;
@property(nonatomic,strong) NSScrollView *scroll;
@property(nonatomic,strong) NSTextField *placeholder;
@property(nonatomic,strong) NSView *glass;
@property(nonatomic,strong) DDRing *ring;
@property(nonatomic,strong) NSView *content;
@property(nonatomic,strong) DDMicButton *mic;
@property(nonatomic,strong) CADisplayLink *lights;
@property(nonatomic) CGFloat energy;
@property(nonatomic) CFTimeInterval lightTime;
@property(nonatomic) CFTimeInterval lastLightDraw;
@property(nonatomic,copy) void (^activityChanged)(BOOL present);
@property(nonatomic,strong) DDCommandButton *stop;
@property(nonatomic,strong) DDCommandButton *dismiss;
@property(nonatomic,strong) DDActivityMark *mark;
@property(nonatomic,strong) NSPanel *indicator;
@property(nonatomic,strong) NSPanel *typingStatusPanel;
@property(nonatomic,strong) NSTextField *typingStatusLabel;
@property(nonatomic,strong) NSView *badge;
@property(nonatomic,strong) NSTextField *captionView;
@property(nonatomic,copy) NSString *taskCaption;
@property(nonatomic,copy) NSString *statusStage;
@property(nonatomic,copy) NSString *waiting;
@property(nonatomic) BOOL openingMic;
@property(nonatomic,copy) NSString *voicePrompt;
@property(nonatomic,copy) NSString *voiceRoute;
@property(nonatomic) BOOL sharingScreen;
@property(nonatomic,copy) NSString *voiceNotice;
@property(nonatomic) NSUInteger voiceNoticeID;
@property(nonatomic,copy) NSString *diagnosticLevel;
@property(nonatomic,strong) NSTrackingArea *tracking;
@property(nonatomic,strong) NSTimer *transition;
@property(nonatomic,copy) void (^moved)(NSRect);
@property(nonatomic,copy) void (^editorFocus)(BOOL);
@property(nonatomic,copy) void (^taskActivityChanged)(void);
@property(nonatomic,copy) void (^tapped)(NSInteger);
@property(nonatomic) BOOL hovering,editing,voice,held,active,wrapped,immediate;
@property(nonatomic) int32_t code;
@property(nonatomic) NSInteger alignment;
@property(nonatomic) CGFloat micOffset;
@property(nonatomic) NSSize desired;
- (void)render:(BOOL)animated;
- (void)syncActivity;
- (void)setStatusCode:(int32_t)code;
- (void)setStatusCode:(int32_t)code stage:(NSString *)stage;
- (void)setVoiceProgress:(uint32_t)characters ended:(BOOL)ended;
- (void)setVoiceStage:(uint32_t)stage;
- (void)position;
@end


@implementation DDCommandBar
- (void)drawRect:(NSRect)dirty {
    // Cast a single, stationary shadow from the glass silhouette. It never
    // includes the moving lights, the close button or the indicator panel.
    NSRect rect=self.glass.frame;
    if(NSIsEmptyRect(rect))return;
    NSBezierPath *capsule=DDRound(rect,MIN(18,NSHeight(rect)/2));
    [NSGraphicsContext saveGraphicsState];
    NSBezierPath *outside=[NSBezierPath bezierPathWithRect:self.bounds];
    [outside appendBezierPath:capsule];
    outside.windingRule=NSWindingRuleEvenOdd;[outside addClip];
    NSShadow *shadow=[NSShadow new];
    shadow.shadowOffset=NSMakeSize(0,-1.5);shadow.shadowBlurRadius=7;
    shadow.shadowColor=[DDColor(DDShadow)colorWithAlphaComponent:DDDark(self.effectiveAppearance)?.32:.17];
    [shadow set];[DDColor(DDShadow)setFill];[capsule fill];
    [NSGraphicsContext restoreGraphicsState];
}
- (instancetype)initWithFrame:(NSRect)frame {
    if(!(self=[super initWithFrame:frame]))return nil;
    self.wantsLayer=YES;
    _content=[[DDGlassSurface alloc]initWithFrame:NSMakeRect(0,0,DDCommandMinWidth,36)];
    _glass=makeLiquidGlassContainer(NSMakeRect(DDGlassMargin,DDGlassMargin,DDCommandMinWidth,36),18.,NO,_content);
    [self addSubview:_glass];

    _placeholder=[NSTextField labelWithString:@"操作电脑"];
    _placeholder.font=[NSFont systemFontOfSize:13.5 weight:NSFontWeightRegular];
    _placeholder.textColor=DDMuted();
    _placeholder.lineBreakMode=NSLineBreakByTruncatingTail;
    [_placeholder setAccessibilityElement:NO];
    [_content addSubview:_placeholder];

    _scroll=[[NSScrollView alloc]initWithFrame:NSMakeRect(DDCommandLeading,8,DDCommandMinWidth-DDCommandLeading-DDCommandTrailing,20)];
    _scroll.drawsBackground=NO;_scroll.borderType=NSNoBorder;
    _scroll.automaticallyAdjustsContentInsets=NO;
    _scroll.verticalScrollElasticity=NSScrollElasticityNone;
    _editor=[[DDCommandEditor alloc]initWithFrame:_scroll.contentView.bounds];
    _editor.font=[NSFont systemFontOfSize:13.5 weight:NSFontWeightRegular];
    _editor.textColor=DDColor(DDInk);_editor.insertionPointColor=DDAccent();
    _editor.drawsBackground=NO; _editor.focusRingType=NSFocusRingTypeNone;
    _editor.richText=NO;_editor.importsGraphics=NO;_editor.allowsUndo=YES;
    _editor.automaticQuoteSubstitutionEnabled=NO;_editor.automaticDashSubstitutionEnabled=NO;
    _editor.automaticTextReplacementEnabled=NO;_editor.automaticSpellingCorrectionEnabled=NO;
    _editor.continuousSpellCheckingEnabled=NO;_editor.grammarCheckingEnabled=NO;
    _editor.minSize=NSZeroSize;
    _editor.maxSize=NSMakeSize(CGFLOAT_MAX,CGFLOAT_MAX);
    _editor.horizontallyResizable=NO;_editor.verticallyResizable=YES;
    _editor.autoresizingMask=NSViewWidthSizable;
    _editor.textContainerInset=NSZeroSize;
    _editor.textContainer.lineFragmentPadding=0;
    _editor.textContainer.widthTracksTextView=YES;
    _editor.textContainer.heightTracksTextView=NO;
    _editor.textContainer.containerSize=NSMakeSize(DDCommandMinWidth-DDCommandLeading-DDCommandTrailing,CGFLOAT_MAX);
    _editor.delegate=self;
    [_editor setAccessibilityLabel:@"Doudive 指令"];
    [_editor setAccessibilityHelp:@"回车执行，按住 Shift 回车换行。"];
    _scroll.documentView=_editor;[_content addSubview:_scroll];
    __weak typeof(self) weakSelf=self;
    _editor.focusChanged=^(BOOL editing){
        __strong typeof(self) s=weakSelf;
        s.editing=editing;
        [s updateFocus];
    };
    _editor.submit=^{[weakSelf trigger:0];};
    _editor.escape=^{[weakSelf trigger:4];};

    _mic=[[DDMicButton alloc]initWithFrame:NSMakeRect(DDCommandMinWidth-35,2,32,32)];
    _mic.target=self;_mic.action=@selector(onButton:);_mic.tag=1;
    _mic.title=@"";_mic.bordered=NO;_mic.imagePosition=NSImageOnly;
    [_content addSubview:_mic];
    _stop=[[DDCommandButton alloc]initWithFrame:NSMakeRect(DDCommandMinWidth-33,3,30,30)];
    _stop.title=@"";_stop.bordered=NO;_stop.hidden=YES;_stop.alphaValue=0.;
    _stop.target=self;_stop.action=@selector(onButton:);_stop.tag=2;
    _stop.toolTip=@"停止任务与收音（双击 Esc）";
    [_stop setAccessibilityLabel:@"停止任务与收音"];
    [_content addSubview:_stop];
    _ring=[[DDRing alloc]initWithFrame:self.bounds];
    _ring.phase=.555;
    [self addSubview:_ring];
    _dismiss=[[DDCommandButton alloc]initWithFrame:NSMakeRect(0,26,22,22)];
    _dismiss.title=@"";_dismiss.bordered=NO;_dismiss.dismiss=YES;_dismiss.hidden=YES;
    _dismiss.toolTip=@"停止并隐藏";[_dismiss setAccessibilityLabel:@"停止并隐藏"];
    _dismiss.target=self;_dismiss.action=@selector(onButton:);_dismiss.tag=3;
    [self addSubview:_dismiss];

    // Standalone 32x32 floating Doudive Logo centered below the command pill
    // when active/focused. Never expands into a hanging step/subtitle text badge.
    _indicator=[[NSPanel alloc]initWithContentRect:NSMakeRect(0,0,32,32)
        styleMask:NSWindowStyleMaskNonactivatingPanel|NSWindowStyleMaskBorderless
        backing:NSBackingStoreBuffered defer:NO];
    _indicator.backgroundColor=NSColor.clearColor;_indicator.opaque=NO;
    _indicator.hasShadow=NO;_indicator.ignoresMouseEvents=YES;
    _indicator.hidesOnDeactivate=NO;_indicator.animationBehavior=NSWindowAnimationBehaviorNone;
    _indicator.level=NSFloatingWindowLevel+2;
    _indicator.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary|NSWindowCollectionBehaviorIgnoresCycle;
    _mark=[[DDActivityMark alloc]initWithFrame:NSMakeRect(0,0,32,32)];
    NSView *canvas=[[NSView alloc]initWithFrame:NSMakeRect(0,0,32,32)];
    _indicator.contentView=canvas;
    [canvas addSubview:_mark];
    _captionView=[NSTextField labelWithString:@""];
    _taskCaption=@"";
    _statusStage=nil;

    // Non-interactive secondary status capsule shown beneath the 32x32 orb ONLY when the user is
    // typing in the editor while a task is actively Working / Paused / Done, so task progress stays
    // visible without altering the main bar or the standalone 32x32 indicator geometry.
    _typingStatusPanel=[[NSPanel alloc]initWithContentRect:NSMakeRect(0,0,156,22)
        styleMask:NSWindowStyleMaskNonactivatingPanel|NSWindowStyleMaskBorderless
        backing:NSBackingStoreBuffered defer:NO];
    _typingStatusPanel.backgroundColor=NSColor.clearColor;_typingStatusPanel.opaque=NO;
    _typingStatusPanel.hasShadow=NO;_typingStatusPanel.ignoresMouseEvents=YES;
    _typingStatusPanel.hidesOnDeactivate=NO;_typingStatusPanel.animationBehavior=NSWindowAnimationBehaviorNone;
    _typingStatusPanel.level=NSFloatingWindowLevel+2;
    _typingStatusPanel.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary|NSWindowCollectionBehaviorIgnoresCycle;
    DDPane *chip=[[DDPane alloc]initWithFrame:NSMakeRect(0,0,156,22)];
    chip.tint=[DDColor(DDSurface) colorWithAlphaComponent:0.92];
    chip.stroke=DDColor(DDBorder);
    chip.radius=11;
    _typingStatusLabel=[NSTextField labelWithString:@""];
    _typingStatusLabel.font=[NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium];
    _typingStatusLabel.textColor=DDColor(DDInk);
    _typingStatusLabel.alignment=NSTextAlignmentCenter;
    _typingStatusLabel.frame=NSMakeRect(8,2,140,18);
    [chip addSubview:_typingStatusLabel];
    _typingStatusPanel.contentView=chip;

    _desired=NSMakeSize(DDCommandMinWidth,36);
    [self updateMic];
    return self;
}
- (void)trigger:(NSInteger)index { if(self.tapped) self.tapped(index); }
- (void)onButton:(NSButton *)sender { [self trigger:sender.tag]; }

- (void)viewDidMoveToWindow {
    [super viewDidMoveToWindow];
    NSNotificationCenter *c=NSNotificationCenter.defaultCenter;
    // NSTextView subscribes its delegate to NSTextDidChangeNotification.
    // Removing *all* observers here also removes that subscription as the
    // bar joins its window. Only replace our own window notifications.
    for(NSNotificationName name in @[NSWindowDidBecomeKeyNotification,NSWindowDidResignKeyNotification]){
        [c removeObserver:self name:name object:nil];
        if(self.window)[c addObserver:self selector:@selector(keyChanged:) name:name object:self.window];
    }
    [c removeObserver:self name:NSApplicationDidChangeScreenParametersNotification object:nil];
    NSNotificationCenter *wc=NSWorkspace.sharedWorkspace.notificationCenter;
    [wc removeObserver:self name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    if(!self.window){[self.lights invalidate];self.lights=nil;[self.indicator orderOut:nil];[self.typingStatusPanel orderOut:nil];return;}
    [wc addObserver:self selector:@selector(keyChanged:) name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    [c addObserver:self selector:@selector(screenChanged:) name:NSApplicationDidChangeScreenParametersNotification object:nil];
}
- (void)screenChanged:(NSNotification *)note { [self render:NO]; }
- (void)keyChanged:(NSNotification *)note { [self updateFocus]; }
- (void)updateFocus {
    BOOL focus=self.editing && self.window.isKeyWindow;
    if(self.ring.focused!=focus){
        self.ring.focused=focus;[self.ring setNeedsDisplay:YES];
        if(self.editorFocus)self.editorFocus(focus);
    }
    self.dismiss.hidden=!self.hovering;
    [self syncActivity];
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if(self.tracking)[self removeTrackingArea:self.tracking];
    self.tracking=[[NSTrackingArea alloc]initWithRect:self.bounds
        options:NSTrackingMouseEnteredAndExited|NSTrackingActiveAlways|NSTrackingInVisibleRect owner:self userInfo:nil];
    [self addTrackingArea:self.tracking];
}
- (void)mouseEntered:(NSEvent *)event { self.hovering=YES;[self updateFocus]; }
- (void)mouseExited:(NSEvent *)event { self.hovering=NO;[self updateFocus]; }
- (NSView *)hitTest:(NSPoint)point {
    NSView *v=[super hitTest:point];
    if(!v || [v isKindOfClass:NSButton.class])return v;
    if(NSApp.currentEvent.modifierFlags & NSEventModifierFlagOption)return self;
    if(v==self.editor || [v isDescendantOf:self.scroll])return v;
    return self;
}
- (void)mouseDown:(NSEvent *)event {
    // Drag from the glass edge, or Option-drag anywhere on the editor.
    if(!(event.modifierFlags & NSEventModifierFlagOption)
       && NSPointInRect(event.locationInWindow,NSInsetRect(self.glass.frame,10,4))){
        [self.window makeKeyWindow];[self.window makeFirstResponder:self.editor];
        [self.editor setSelectedRange:NSMakeRange(self.editor.string.length,0)];
        return;
    }
    [self.window performWindowDragWithEvent:event];
    NSScreen *screen=self.window.screen ?: NSScreen.mainScreen;
    CGFloat pos=(NSMidX(self.window.frame)-NSMinX(screen.visibleFrame))/NSWidth(screen.visibleFrame);
    self.alignment=pos<.34?-1:(pos>.66?1:0);[self position];
}
// Always position ONLY the standalone 32x32 floating Doudive Logo centered
// directly beneath the main pill (no hanging step/subtitle text ribbon).
- (void)positionActivity {
    NSRect f=self.window.frame;
    NSRect frame=NSMakeRect(round(NSMidX(f)-16),NSMinY(f)-33+DDGlassMargin-3,32,32);
    if (!NSEqualRects(self.indicator.frame,frame)) {
        [CATransaction begin];[CATransaction setDisableActions:YES];
        [self.indicator setFrame:frame display:NO];
        [CATransaction commit];
    }
    self.mark.frame=NSMakeRect(0,0,32,32);
    self.mark.bounds=NSMakeRect(0,0,32,32);
    self.ring.landingX=NSMinX(frame)-NSMinX(f)+NSMidX(self.mark.frame);
    if (self.typingStatusPanel) {
        CGFloat chipW=MIN(220,MAX(124,ceil(self.typingStatusLabel.intrinsicContentSize.width)+20));
        NSRect chipFrame=NSMakeRect(round(NSMidX(f)-chipW*0.5),NSMinY(frame)-25,chipW,22);
        [self.typingStatusPanel setFrame:chipFrame display:NO];
        self.typingStatusPanel.contentView.frame=NSMakeRect(0,0,chipW,22);
        self.typingStatusLabel.frame=NSMakeRect(10,2,chipW-20,18);
    }
    DDUpdatePillGeometryCache(self.window,self.indicator,self.ring.focused);
}
- (void)syncActivity {
    BOOL show=(self.active || self.ring.focused) && self.window.visible;
    if(show){
        self.indicator.appearance=self.window.appearance;
        [self positionActivity];
        if(!self.indicator.visible)[self.indicator orderFrontRegardless];
    }else if(self.indicator.visible) [self.indicator orderOut:nil];
    BOOL showTypingChip=show && self.editor.string.length>0 && (self.held || self.code>=2 || [self.statusStage hasPrefix:@"Done ·"]);
    if(showTypingChip){
        self.typingStatusPanel.appearance=self.window.appearance;
        DDPane *chip=(DDPane *)self.typingStatusPanel.contentView;
        chip.tint=[DDColor(DDSurface) colorWithAlphaComponent:0.94];
        chip.stroke=DDColor(DDBorder);
        self.typingStatusLabel.textColor=self.held?DDColor(DDWarning):DDColor(DDInk);
        [chip setNeedsDisplay:YES];
        if(!self.typingStatusPanel.visible)[self.typingStatusPanel orderFrontRegardless];
    }else if(self.typingStatusPanel.visible){
        [self.typingStatusPanel orderOut:nil];
    }
    DDUpdatePillGeometryCache(self.window,self.indicator,self.ring.focused);
    if(self.activityChanged)self.activityChanged(show);
    self.ring.active=self.active;
    self.ring.hovering=self.hovering;
    self.ring.paused=self.held;
    [self.ring setNeedsDisplay:YES];
    // Run the animation display link ONLY while a task or voice session is active (0Hz when idle!).
    BOOL animate=self.active && self.window.visible && !self.held && !DDReducedMotion();
    if(animate && !self.lights && !self.immediate){
        self.lightTime=CACurrentMediaTime();
        self.lastLightDraw=0;
        self.lights=[self displayLinkWithTarget:self selector:@selector(advanceLight:)];
        self.lights.preferredFrameRateRange=CAFrameRateRangeMake(24,30,30);
        [self.lights addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
    }else if(!animate){
        [self.lights invalidate];self.lights=nil;
        self.ring.energy=0;self.energy=0;self.mic.level=0;
        self.mark.energy=0;self.ring.phase=.555;
        [self.mic setNeedsDisplay:YES];
    }
}
- (void)advanceLight:(CADisplayLink *)clock {
    if(DDReducedMotion() || !self.window.visible || !self.active){[self syncActivity];return;}
    CFTimeInterval ts=clock.targetTimestamp;
    // Cap CPU draw cadence strictly to <= 30Hz even on 120Hz ProMotion panels.
    if(self.lastLightDraw>0 && (ts-self.lastLightDraw)<(1./30.-.002))return;
    self.lastLightDraw=ts;
    [self sampleLight:ts-self.lightTime];
}
- (void)sampleLight:(CFTimeInterval)elapsed {
    CGFloat energy=self.voice?DDUnit(self.energy):0;
    CGFloat delta=energy-self.ring.energy;
    self.ring.energy+=delta*(delta>0?.42:.16);
    self.ring.phase=.555+elapsed/(self.active?2.65:4.5);
    self.mark.phase=elapsed*.68;self.mark.energy=self.ring.energy;
    self.mic.level=self.ring.energy;self.mic.phase=elapsed*1.85;
    [self.ring setNeedsDisplay:YES];
    if(self.indicator.visible)[self.mark setNeedsDisplay:YES];
    if(self.voice)[self.mic setNeedsDisplay:YES];
}
- (void)position {
    NSWindow *window=self.window;
    if(!window)return;
    NSScreen *screen=window.screen ?: NSScreen.mainScreen;
    NSRect bounds=screen.visibleFrame;
    NSRect f=window.frame;
    CGFloat width=NSWidth(self.glass.frame)+2*DDGlassMargin, height=NSHeight(self.glass.frame)+2*DDGlassMargin;
    CGFloat left=self.alignment<0?NSMinX(bounds)+6:(self.alignment>0?NSMaxX(bounds)-width-6:NSMidX(bounds)-width*.5);
    f=NSMakeRect(round(left),NSMaxY(bounds)-height-2,width,height);
    if(!NSEqualRects(f,window.frame))[window setFrame:f display:YES];
    [self positionActivity];
    DDUpdatePillGeometryCache(window,self.indicator,self.ring.focused);
    if(self.moved)self.moved(f);
}
- (void)updateMic {
    if (!self.voice) {
        self.openingMic=NO;
        self.voiceNoticeID++;
        self.voiceRoute=nil;
        self.sharingScreen=NO;
        self.voiceNotice=nil;
        self.voicePrompt=nil;
    }
    self.mic.listening=self.voice;
    self.stop.listening=self.voice;
    [self.stop setNeedsDisplay:YES];
    self.mic.image=DDSymbol(self.voice?(self.sharingScreen?@"rectangle.inset.filled.and.person.filled":@"waveform"):@"mic",self.voice?15:14.5,NSFontWeightMedium);
    self.mic.contentTintColor=self.voice?DDAccent():DDColor(DDInk);
    self.mic.toolTip=self.voice && self.voiceRoute.length ?
        [NSString stringWithFormat:@"%@ · 点击关麦并停止共享", self.voiceRoute] : DDVoiceToolTip(self.voice);
    [self.mic setAccessibilityLabel:self.voice?(self.sharingScreen?@"关麦并停止共享屏幕":@"关闭麦克风"):@"开启语音"];
}
- (void)setTaskCaption:(NSString *)caption {
    if(!caption)caption=@"";
    if([_taskCaption isEqualToString:caption])return;
    _taskCaption=[caption copy];
    self.captionView.stringValue=caption;
    [self.captionView invalidateIntrinsicContentSize];
    [self refresh];
}
- (void)setStatusCode:(int32_t)code {
    [self setStatusCode:code stage:nil];
}
- (void)setStatusCode:(int32_t)code stage:(NSString *)stage {
    NSString *cleanStage = stage.length ? [stage copy] : nil;
    if(!self.voicePrompt && code==self.code && ((cleanStage==self.statusStage) || [cleanStage isEqualToString:self.statusStage])
       && self.active==(self.held || self.voice || self.taskCaption.length>0 || code>0)) return;
    if (code <= 1) self.voicePrompt = nil;
    self.code = code;
    self.statusStage = (code >= 2 || [cleanStage hasPrefix:@"Done ·"]) ? cleanStage : nil;
    [self refresh];
}
- (void)micInputReady {
    if (!self.voice || !self.openingMic) return;
    self.openingMic=NO;
    [self refresh];
}
- (void)setVoiceProgress:(uint32_t)characters ended:(BOOL)ended {
    if(!self.voice)return;
    if(!characters && !ended)self.voiceNotice=nil;
    // Never overwrite an active task stage (code >= 2), a Done flash, or a Paused state!
    if(self.held || self.taskCaption.length || self.code>=2){[self refresh];return;}
    NSString *prompt=characters?[NSString stringWithFormat:ended?@"已识别 %u 字":@"正在听 · %u 字",characters]:(ended?@"正在识别…":(self.voiceRoute?:@"Listening · 聆听中"));
    int32_t code=1;
    if(self.code==code && [self.voicePrompt isEqual:prompt])return;
    self.voicePrompt=prompt;
    self.code=code;
    [self refresh];
}
- (void)setVoiceStage:(uint32_t)stage {
    if(!self.voice)return;
    NSArray<NSString *> *labels=@[@"", @"接着听上一句", @"正在核对整句", @"已收到，正在规划",
        @"已收到，正在操作", @"没听清，请再说一次", @"前一句未执行，正在听", @"执行中，可直接说新指令",
        @"已暂停，说「继续」或新指令", @"第二路暂不可用", @"没听全，未操作", @"未识别到操作指令"];
    if(!stage || stage>=labels.count)return;
    NSUInteger notice=++self.voiceNoticeID;
    self.voiceNotice=labels[stage];
    [self refresh];
    NSTimeInterval delay=stage==1 || stage==6 ? .85 : (stage==3 || stage==4 ? 1.2 : 2.6);
    __weak DDCommandBar *bar=self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(int64_t)(delay*NSEC_PER_SEC)),dispatch_get_main_queue(),^{
        if(!bar || bar.voiceNoticeID!=notice)return;
        bar.voiceNotice=nil;
        [bar refresh];
    });
}
- (void)refresh {
    BOOL was=self.active;
    self.active=self.held || self.voice || self.taskCaption.length>0 || self.code>0;
    int32_t state=self.held?6:(self.taskCaption.length && self.code<2?2:(self.code?:(self.voice?1:0)));
    self.mark.stateCode=state;

    // Generate visible status text and accessibility label from ONE unified sanitized state source.
    // Task state (Paused / Confirming / Working / Guiding / Done) ALWAYS takes precedence over open-mic Listening!
    NSString *listening=self.voicePrompt?:self.diagnosticLevel?:self.voiceRoute?:@"Listening · 聆听中";
    NSString *taskText=nil;
    if (state == 5) {
        taskText = self.waiting.length ? [NSString stringWithFormat:@"Paused · %@", self.waiting] : @"Paused · 需要确认";
    } else if (state == 6) {
        taskText = self.waiting.length ? [NSString stringWithFormat:@"Paused · %@", self.waiting] : @"Paused · 需要确认";
    } else if (self.statusStage.length && (state >= 2 || [self.statusStage hasPrefix:@"Done ·"])) {
        taskText = self.statusStage;
    } else if (state == 3) {
        taskText = @"Working · 执行操作";
    } else if (state == 4) {
        taskText = @"Guiding · 屏幕领航";
    } else if (state == 2) {
        taskText = @"Working · 处理指令";
    }

    NSString *displayStatus = nil;
    if (self.voice && self.openingMic && !self.held && state < 2) {
        displayStatus = @"正在开麦…";
    } else if (self.voice && self.voiceNotice.length && !self.held && state < 2) {
        displayStatus = self.voiceNotice;
    } else if (taskText.length) {
        displayStatus = taskText;
    } else if (self.voice && self.voiceNotice.length) {
        displayStatus = [NSString stringWithFormat:@"%@ · %@", taskText ?: @"Listening", self.voiceNotice];
    } else if (self.voice) {
        displayStatus = listening;
    } else {
        displayStatus = @"待命";
    }

    NSString *a11yInfo = displayStatus;
    if (self.taskCaption.length && ![a11yInfo containsString:self.taskCaption]) {
        a11yInfo = [NSString stringWithFormat:@"%@，%@", a11yInfo, self.taskCaption];
    }
    [self.mark setAccessibilityLabel:a11yInfo];
    [self.mark setNeedsDisplay:YES];
    self.placeholder.textColor=(self.held || state==5)?DDColor(DDWarning):(self.active?DDColor(DDInk):DDMuted());
    self.placeholder.stringValue=displayStatus;
    [self.editor setAccessibilityPlaceholderValue:displayStatus];
    if (self.typingStatusLabel) {
        self.typingStatusLabel.stringValue = taskText ?: displayStatus;
    }
    if(was!=self.active) {
        if(self.taskActivityChanged)self.taskActivityChanged();
        [self render:YES];
    }
    [self syncActivity];
}
- (void)textDidChange:(NSNotification *)note { [self render:YES]; [self syncActivity]; }


// Reserve the trailing controls at every height. Short commands grow
// horizontally, then the editor expands to six lines and scrolls.
- (void)render:(BOOL)animated {
    NSString *text=self.editor.string;
    self.placeholder.hidden=text.length>0;
    CGFloat accessory=self.active?30:0;
    CGFloat insets=DDCommandLeading+DDCommandTrailing+accessory;
    CGFloat measured=0;
    NSDictionary *attrs=@{NSFontAttributeName:self.editor.font};
    BOOL paragraph=[text rangeOfCharacterFromSet:NSCharacterSet.newlineCharacterSet].location!=NSNotFound;
    if(text.length && !paragraph && text.length<128) measured=ceil([text sizeWithAttributes:attrs].width);
    CGFloat cap=MIN(430,MAX(DDCommandMinWidth,NSWidth((self.window.screen?:NSScreen.mainScreen).visibleFrame)-40));
    self.wrapped=paragraph || text.length>=128 || measured+insets>cap;
    CGFloat width=self.wrapped?cap:MIN(cap,MAX(DDCommandMinWidth,measured+insets+5));
    CGFloat height=36.;
    if(self.wrapped) {
        CGFloat lh=ceil([self.editor.layoutManager defaultLineHeightForFont:self.editor.font]);
        // Do not lay out an entire pasted document just to size a popup.
        CGFloat lines=6;
        if(text.length<1024){
            NSRect box=[text boundingRectWithSize:NSMakeSize(width-insets,lh*7)
                options:NSStringDrawingUsesLineFragmentOrigin|NSStringDrawingUsesFontLeading
                attributes:attrs];
            lines=MAX(2,MIN(6,round(box.size.height/lh)+([text hasSuffix:@"\n"]?1:0)));
        }
        height=MAX(70,2*DDParagraphInset+lh*lines);
    }
    NSSize target=NSMakeSize(ceil(width),height);
    CGFloat end=accessory;
    if(animated && self.transition && NSEqualSizes(self.desired,target) && self.stop.enabled==self.active) return;
    self.stop.enabled=self.active;
    self.desired=target;
    [self.transition invalidate];self.transition=nil;
    NSSize start=self.glass.frame.size;
    CGFloat from=self.micOffset;
    if(!animated || self.immediate || DDReducedMotion() || !self.window.visible ||
        (NSEqualSizes(target,start) && end==from)){
        [self layoutSize:target offset:end final:YES];return;
    }
    // Retarget from the currently presented frame if input arrives mid-flight.
    // No sleeps on the input path. Returning focus precedes every animation.
    CFTimeInterval begin=CACurrentMediaTime();
    __weak typeof(self) weakSelf=self;
    self.transition=[NSTimer timerWithTimeInterval:1./30. repeats:YES block:^(NSTimer *t){
        __strong typeof(self) s=weakSelf;
        if(!s || s.transition!=t){ [t invalidate];return; }
        CGFloat time=(CACurrentMediaTime()-begin)/.165;
        if(time>=1){
            [t invalidate];s.transition=nil;[s layoutSize:target offset:end final:YES];return;
        }
        CGFloat p=1-pow(1-time,3);
        [s layoutSize:NSMakeSize(round(start.width+(target.width-start.width)*p),
                                 round(start.height+(target.height-start.height)*p))
                  offset:from+(end-from)*p final:NO];
    }];
    [NSRunLoop.mainRunLoop addTimer:self.transition forMode:NSRunLoopCommonModes];
}
- (void)layoutSize:(NSSize)size offset:(CGFloat)offset final:(BOOL)final {
    CGFloat w=size.width,h=size.height;
    self.micOffset=offset;
    [CATransaction begin];[CATransaction setDisableActions:YES];
    self.glass.frame=NSMakeRect(DDGlassMargin,DDGlassMargin,w,h);
    self.content.frame=NSMakeRect(0,0,w,h);
    self.ring.frame=NSInsetRect(self.glass.frame,-DDGlassMargin,-DDGlassMargin);
    self.dismiss.frame=NSMakeRect(DDGlassMargin-10,h+DDGlassMargin-12,22,22);
    CGFloat textWidth=MAX(1,w-DDCommandLeading-DDCommandTrailing-offset);
    self.placeholder.frame=DDCenteredLine(self.placeholder,NSMakeRect(DDCommandLeading-2,0,textWidth,h));
    self.stop.frame=NSMakeRect(w-33,h/2-15,30,30);
    self.stop.hidden=offset<.5;
    self.stop.enabled=self.active;
    self.stop.alphaValue=MIN(1.,offset/30.);
    self.mic.frame=NSMakeRect(round(w-35-offset),h/2-16,32,32);
    BOOL multi=self.wrapped && h>54;
    // NSTextView starts at the top of its clip view. Keep the visible
    // text block and both buttons centred on the glass through resizing.
    CGFloat line=[self.editor.layoutManager defaultLineHeightForFont:self.editor.font];
    CGFloat visible=multi?h-2*DDParagraphInset:20;
    NSRect field=NSMakeRect(DDCommandLeading,multi?DDParagraphInset:(h+line)/2-visible,textWidth,visible);
    if(!NSEqualRects(field,self.scroll.frame))self.scroll.frame=field;
    if(final){
        // Force the new wrapping width before measuring the document.
        // A clip view can still report the previous width on this tick.
        [self.editor setFrameSize:NSMakeSize(NSWidth(field),NSHeight(self.editor.frame))];
        NSLayoutManager *layout=self.editor.layoutManager;
        [layout ensureLayoutForTextContainer:self.editor.textContainer];
        CGFloat height=ceil(NSMaxY([layout usedRectForTextContainer:self.editor.textContainer]));
        height=MAX(height,ceil(NSMaxY(layout.extraLineFragmentRect)));
        if(multi && height<visible){
            field.size.height=MAX(line,height);
            field.origin.y=round((h-NSHeight(field))/2);
            self.scroll.frame=field;
        }
        [self.editor setFrameSize:NSMakeSize(NSWidth(field),MAX(NSHeight(field),height))];
        if(self.editing) [self.editor scrollRangeToVisible:self.editor.selectedRange];
    }
    [self position];
    [self setNeedsDisplay:YES];
    [CATransaction commit];
}
- (void)dealloc { [_transition invalidate]; [_indicator orderOut:nil]; [_typingStatusPanel orderOut:nil]; }
@end

