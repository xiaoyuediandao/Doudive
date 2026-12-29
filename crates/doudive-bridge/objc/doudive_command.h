// The same NSTextView stays attached throughout the task. Only the glass
// footprint and the trailing controls change. The separate, non-interactive
// activity window cannot intercept a click on the page behind it.
#import <AppKit/AppKit.h>
#import "doudive_island.h"

extern NSView *DDCreateBlossomMetalView(NSRect frame);
extern void DDBlossomMetalUpdateBands(NSView *view, const float *bars16);
extern void DDBlossomMetalSetActive(NSView *view, BOOL active, CGFloat cornerRadius);
extern void DDBlossomMetalTriggerSubmit(NSView *view);

@interface DDCommandEditor : NSTextView
@property(nonatomic,copy) void (^prepareEdit)(void);
@property(nonatomic,copy) void (^submit)(void);
@property(nonatomic,copy) void (^escape)(void);
@property(nonatomic,copy) void (^focusChanged)(BOOL);
@end

@implementation DDCommandEditor
- (BOOL)needsPanelToBecomeKey { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { (void)event; return YES; }
- (void)mouseDown:(NSEvent *)event {
    // Ensure NSApp activates before AppKit routes the click into NSTextView so macOS
    // IMKInputSession (Apple Pinyin / Sogou / WeChat IME / Rime) binds cleanly.
    if (self.prepareEdit) self.prepareEdit();
    [super mouseDown:event];
}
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
    (void)sender;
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
- (BOOL)acceptsFirstMouse:(NSEvent *)event { (void)event; return YES; }
- (void)viewDidChangeEffectiveAppearance {
    [super viewDidChangeEffectiveAppearance]; [self setNeedsDisplay:YES];
}
- (void)drawRect:(NSRect)rect {
    (void)rect;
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
@property(nonatomic) BOOL travelling,onObsidian,idleDim;
@property(nonatomic) int32_t stateCode;
@end
@implementation DDActivityMark
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    BOOL dark=self.onObsidian ? YES : DDDark(self.effectiveAppearance);
    BOOL paused=self.stateCode==6 || self.stateCode==5;
    CGFloat x=NSMidX(self.bounds),y=NSMidY(self.bounds);
    CGFloat dim=MIN(NSWidth(self.bounds),NSHeight(self.bounds));
    CGFloat scale=dim<30.0 ? (dim/32.0) : 1.0;
    CGFloat pulse=(paused || self.idleDim)?0:.5+.5*sin(self.phase*2*M_PI);
    CGFloat size=(25+(self.stateCode==1?self.energy*2.:0)+self.impact*2.6)*scale;
    NSRect rect=NSMakeRect(x-size/2,y-size/2,size,size);
    NSColor *glowCol=paused ? DDPaletteColor(DDCurrentPalette(), DDWarning, dark) : DDPaletteColor(DDCurrentPalette(), DDBrandLight, dark);
    CGFloat glowStr=self.idleDim ? .14 : (.42+pulse*.26+self.impact*.44);
    DDGlow(NSMakePoint(x,y),16*scale,16*scale,glowCol,glowStr);
    [NSGraphicsContext saveGraphicsState];
    if (self.idleDim) CGContextSetAlpha(NSGraphicsContext.currentContext.CGContext, 0.74);
    DDOrb(rect,DDCurrentPalette(),dark,self.isFlipped,!paused && !self.travelling,pulse*.32+self.impact*.64);
    if(paused) {
        [DDPaletteColor(DDCurrentPalette(), DDOnSignal, dark) setFill];
        CGFloat bw=2.0*scale, bh=9.0*scale, dx=2.1*scale;
        for(int j=-1;j<=1;j+=2) [DDRound(NSMakeRect(x+j*dx-bw*.5,y-bh*.5,bw,bh),1*scale) fill];
    }
    [NSGraphicsContext restoreGraphicsState];
}
@end

@interface DDIslandCanvas : NSView
@property(nonatomic) CGFloat xL, xR, bodyH, earR, botR;
@property(nonatomic) CGFloat expand, phase, glowPower, impact, hitX;
@property(nonatomic) BOOL paused, doneFlash;
@end
@implementation DDIslandCanvas
- (BOOL)isFlipped { return YES; }
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    DDDrawIslandShell(self.bounds, self.xL, self.xR, self.bodyH, self.earR, self.botR,
                      self.expand, self.phase, self.glowPower, self.paused, self.doneFlash,
                      self.impact, self.hitX);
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
    (void)dirty;
    DDGlassFill(self.bounds,MIN(18,NSHeight(self.bounds)/2),DDDark(self.effectiveAppearance));
}
@end

static const CGFloat DDGlassMargin=12;
@interface DDRing : NSView
@property(nonatomic) BOOL focused,active,hovering,paused;
@property(nonatomic) CGFloat phase,energy,impact,landingX;
@end
@implementation DDRing
- (NSView *)hitTest:(NSPoint)p { (void)p; return nil; }
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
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
@property(nonatomic,strong) NSView *blossomMetal;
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
@property(nonatomic,copy) void (^activateForEdit)(void);
@property(nonatomic,copy) void (^editorFocus)(BOOL);
@property(nonatomic,copy) void (^taskActivityChanged)(void);
@property(nonatomic,copy) void (^tapped)(NSInteger);
@property(nonatomic,copy) void (^islandResume)(void);
@property(nonatomic) BOOL hovering,editing,voice,held,active,wrapped,immediate;
@property(nonatomic) CFTimeInterval lastImeActivity;
@property(nonatomic) int32_t code;
@property(nonatomic) NSInteger alignment;
@property(nonatomic) CGFloat micOffset;
@property(nonatomic) NSSize desired;

// Minimal Dynamic Island state & subviews (active when DDCurrentBarStyle() == DDBarStyleIsland)
@property(nonatomic) BOOL islandMode;
@property(nonatomic) BOOL islandExpanded;
@property(nonatomic) CGFloat islandExpand;
@property(nonatomic,strong) DDIslandCanvas *islandCanvas;
@property(nonatomic,strong) NSTextField *islandShortStatus;
@property(nonatomic,strong) NSTextField *islandStageDetail;
@property(nonatomic,strong) DDIslandButton *islandStartBtn;
@property(nonatomic,strong) DDIslandButton *islandWaveBtn;
@property(nonatomic,strong) DDIslandButton *islandStopBtn;
@property(nonatomic,strong) DDIslandButton *islandResumeBtn;
@property(nonatomic,strong) NSView *islandDrawer;
@property(nonatomic,strong) DDIslandWell *islandInputWell;
@property(nonatomic,strong) NSTextField *islandPlaceholder;
@property(nonatomic,strong) NSView *islandInputDivider;
@property(nonatomic,strong) NSTextField *islandFooterHint;
@property(nonatomic,strong) NSTextField *islandCharCount;
@property(nonatomic,strong) DDIslandButton *islandSendBtn;
@property(nonatomic,strong) NSTimer *hoverInTimer;
@property(nonatomic,strong) NSTimer *hoverOutTimer;
@property(nonatomic,strong) NSTimer *islandAnimTimer;
@property(nonatomic) NSRect islandVisualRect;
@property(nonatomic) NSRect islandButtonSafeRect;

- (void)render:(BOOL)animated;
- (void)syncActivity;
- (void)syncBarStyle;
- (void)setIslandExpanded:(BOOL)expanded animated:(BOOL)animated focusEditor:(BOOL)focusEditor;
- (void)collapseIslandImmediately;
- (void)focusEditorImmediately;
- (BOOL)isIslandLockedOpen;
- (void)setStatusCode:(int32_t)code;
- (void)setStatusCode:(int32_t)code stage:(NSString *)stage;
- (void)setVoiceProgress:(uint32_t)characters ended:(BOOL)ended;
- (void)setVoiceStage:(uint32_t)stage;
- (void)position;
@end


@implementation DDCommandBar
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    if (self.islandMode) return;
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
    _editor.prepareEdit=^{
        __strong typeof(self) s=weakSelf;
        if (!s) return;
        if (s.activateForEdit) s.activateForEdit();
    };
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
    _blossomMetal = DDCreateBlossomMetalView(_ring.frame);
    if (_blossomMetal) {
        [self addSubview:_blossomMetal positioned:NSWindowAbove relativeTo:_ring];
    }
    _dismiss=[[DDCommandButton alloc]initWithFrame:NSMakeRect(0,26,22,22)];
    _dismiss.title=@"";_dismiss.bordered=NO;_dismiss.dismiss=YES;_dismiss.hidden=YES;
    _dismiss.toolTip=@"停止并隐藏";[_dismiss setAccessibilityLabel:@"停止并隐藏"];
    _dismiss.target=self;_dismiss.action=@selector(onButton:);_dismiss.tag=3;
    [self addSubview:_dismiss];

    // Standalone 32x32 floating Doudive Logo centered below the classic pill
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

    // Non-interactive secondary status capsule shown beneath the 32x32 orb ONLY in classic pill mode
    // when the user is typing while a task is actively Working / Paused / Done.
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
    [self setupIslandViews];
    [self updateMic];
    [self syncBarStyle];
    return self;
}

- (DDIslandButton *)makeIslandBtn:(DDIslandBtnKind)kind action:(SEL)act {
    DDIslandButton *b = [[DDIslandButton alloc] initWithFrame:NSZeroRect];
    b.kind = kind;
    b.target = self;
    b.action = act;
    return b;
}

- (void)setupIslandViews {
    _islandCanvas = [[DDIslandCanvas alloc] initWithFrame:self.bounds];
    _islandCanvas.hidden = YES;
    [self addSubview:_islandCanvas];

    // Top-Left Wing: concise status (hovering here or on center notch expands the big editor)
    _islandShortStatus = [NSTextField labelWithString:@"待命"];
    _islandShortStatus.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    _islandShortStatus.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.76];
    _islandShortStatus.lineBreakMode = NSLineBreakByTruncatingTail;
    _islandShortStatus.maximumNumberOfLines = 1;
    _islandShortStatus.usesSingleLineMode = YES;
    [_islandCanvas addSubview:_islandShortStatus];

    _islandStageDetail = [NSTextField labelWithString:@""];
    _islandStageDetail.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightRegular];
    _islandStageDetail.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.48];
    _islandStageDetail.lineBreakMode = NSLineBreakByTruncatingTail;
    _islandStageDetail.maximumNumberOfLines = 1;
    _islandStageDetail.usesSingleLineMode = YES;
    _islandStageDetail.hidden = YES;
    [_islandCanvas addSubview:_islandStageDetail];

    // Top-Right Wing (NO-EXPAND SAFE ZONE): pure symbol icons ONLY — zero text, zero keyboard icon
    _islandStartBtn = [self makeIslandBtn:DDIslandBtnStartCircle action:@selector(onIslandStart:)];
    _islandStartBtn.toolTip = @"开始工作（⌘D）";
    [_islandStartBtn setAccessibilityLabel:@"开始工作"];
    [_islandCanvas addSubview:_islandStartBtn];

    _islandWaveBtn = [self makeIslandBtn:DDIslandBtnWaveMic action:@selector(onButton:)];
    _islandWaveBtn.tag = 1;
    _islandWaveBtn.hidden = YES;
    [_islandCanvas addSubview:_islandWaveBtn];

    _islandStopBtn = [self makeIslandBtn:DDIslandBtnStopCircle action:@selector(onButton:)];
    _islandStopBtn.tag = 2;
    _islandStopBtn.toolTip = @"停止（双击 Esc）";
    [_islandStopBtn setAccessibilityLabel:@"停止任务与收音"];
    _islandStopBtn.hidden = YES;
    [_islandCanvas addSubview:_islandStopBtn];

    _islandResumeBtn = [self makeIslandBtn:DDIslandBtnStartCircle action:@selector(onIslandResume:)];
    _islandResumeBtn.toolTip = @"继续任务";
    [_islandResumeBtn setAccessibilityLabel:@"继续任务"];
    _islandResumeBtn.hidden = YES;
    [_islandCanvas addSubview:_islandResumeBtn];

    // Expanded Drawer: ULTRA-MINIMAL — ONLY one spacious multi-line text input box!
    _islandDrawer = [[DDPane alloc] initWithFrame:NSZeroRect];
    _islandDrawer.hidden = YES;
    [_islandCanvas addSubview:_islandDrawer];

    _islandInputWell = [[DDIslandWell alloc] initWithFrame:NSZeroRect];
    _islandInputWell.radius = 16.0;
    [_islandDrawer addSubview:_islandInputWell];

    _islandPlaceholder = [NSTextField labelWithString:@"输入指令，支持大量文字与自由换行（Shift+Enter 换行，Enter 执行）"];
    _islandPlaceholder.font = [NSFont systemFontOfSize:13.5 weight:NSFontWeightRegular];
    _islandPlaceholder.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.36];
    _islandPlaceholder.lineBreakMode = NSLineBreakByTruncatingTail;
    _islandPlaceholder.usesSingleLineMode = YES;
    [_islandPlaceholder setAccessibilityElement:NO];
    [_islandInputWell addSubview:_islandPlaceholder];

    _islandInputDivider = [[DDPane alloc] initWithFrame:NSZeroRect];
    ((DDPane *)_islandInputDivider).tint = [NSColor.whiteColor colorWithAlphaComponent:0.065];
    [_islandInputWell addSubview:_islandInputDivider];

    _islandFooterHint = [NSTextField labelWithString:@"Enter 执行 · Shift+Enter 换行 · Esc 收起"];
    _islandFooterHint.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightRegular];
    _islandFooterHint.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.38];
    _islandFooterHint.usesSingleLineMode = YES;
    [_islandInputWell addSubview:_islandFooterHint];

    _islandCharCount = [NSTextField labelWithString:@""];
    _islandCharCount.font = [NSFont monospacedDigitSystemFontOfSize:11.0 weight:NSFontWeightRegular];
    _islandCharCount.textColor = [NSColor.whiteColor colorWithAlphaComponent:0.38];
    _islandCharCount.alignment = NSTextAlignmentRight;
    _islandCharCount.usesSingleLineMode = YES;
    _islandCharCount.hidden = YES;
    [_islandInputWell addSubview:_islandCharCount];

    _islandSendBtn = [self makeIslandBtn:DDIslandBtnPrimarySend action:@selector(onIslandSend:)];
    _islandSendBtn.toolTip = @"执行指令（Enter）";
    [_islandSendBtn setAccessibilityLabel:@"执行指令"];
    [_islandInputWell addSubview:_islandSendBtn];
}

- (void)onIslandStart:(id)sender {
    (void)sender;
    [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
    [self trigger:1];
}
- (void)onIslandResume:(id)sender {
    (void)sender;
    [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
    if (self.islandResume) self.islandResume();
}
- (void)focusEditorImmediately {
    if (!self.window) return;
    BOOL wasEditing = self.editing;
    if (self.activateForEdit) self.activateForEdit();
    [self.window makeKeyAndOrderFront:nil];
    if (self.window.firstResponder != self.editor) {
        [self.window makeFirstResponder:self.editor];
    }
    if (!wasEditing && !self.editor.hasMarkedText) {
        [self.editor setSelectedRange:NSMakeRange(self.editor.string.length, 0)];
    }
    [self updateFocus];
}
- (void)onIslandSend:(id)sender {
    (void)sender;
    if (self.editor.hasMarkedText) {
        // Explicit Send button click commits any pending IME marked text before submitting.
        [self.editor unmarkText];
    }
    if (self.editor.string.length > 0) {
        [self trigger:0];
    } else {
        [self focusEditorImmediately];
    }
}

- (BOOL)isIslandLockedOpen {
    BOOL recentIme = (CACurrentMediaTime() - self.lastImeActivity) < 0.35;
    return (self.editing && self.window.isKeyWindow) ||
           self.editor.string.length > 0 ||
           self.editor.hasMarkedText ||
           recentIme;
}

- (NSPoint)currentMouseInIslandCanvas {
    if (!self.window) return NSMakePoint(-9999, -9999);
    NSPoint winPt = [self.window convertPointFromScreen:NSEvent.mouseLocation];
    return [self.islandCanvas convertPoint:winPt fromView:nil];
}

- (BOOL)isMouseInsideIslandVisual {
    if (!self.window || !self.window.visible) return NO;
    NSPoint p = [self currentMouseInIslandCanvas];
    NSRect hit = NSInsetRect(self.islandVisualRect, -6.0, -8.0);
    hit.origin.y = MIN(0.0, hit.origin.y);
    return NSPointInRect(p, hit);
}

- (BOOL)isPointInRightButtonSafeZone:(NSPoint)canvasPt {
    return NSPointInRect(canvasPt, self.islandButtonSafeRect);
}

- (void)evaluateIslandHoverAtCanvasPoint:(NSPoint)p {
    if (!self.islandMode) return;
    [self.hoverOutTimer invalidate]; self.hoverOutTimer = nil;

    // Right-wing action button zone NEVER triggers hover-expand — and immediately cancels
    // any pending expand timer if the pointer swept across the notch on its way to the button.
    if ([self isPointInRightButtonSafeZone:p]) {
        [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
        return;
    }

    if (!self.islandExpanded && NSPointInRect(p, self.islandVisualRect)) {
        if (!self.hoverInTimer) {
            __weak typeof(self) weakSelf = self;
            self.hoverInTimer = [NSTimer scheduledTimerWithTimeInterval:0.16 repeats:NO block:^(NSTimer *t) {
                (void)t;
                __strong typeof(self) s = weakSelf;
                if (!s) return;
                s.hoverInTimer = nil;
                if (!s.islandMode || s.islandExpanded) return;
                NSPoint cur = [s currentMouseInIslandCanvas];
                if (NSPointInRect(cur, s.islandVisualRect) && ![s isPointInRightButtonSafeZone:cur]) {
                    [s setIslandExpanded:YES animated:YES focusEditor:NO];
                }
            }];
        }
    } else if (!self.islandExpanded) {
        [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
    }
}

- (void)syncBarStyle {
    BOOL wantIsland = (DDCurrentBarStyle() == DDBarStyleIsland);
    self.islandMode = wantIsland;
    [self.transition invalidate]; self.transition = nil;
    [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
    [self.hoverOutTimer invalidate]; self.hoverOutTimer = nil;
    [self.islandAnimTimer invalidate]; self.islandAnimTimer = nil;
    if (self.window && self.window.firstResponder == self.editor) {
        [self.window makeFirstResponder:nil];
    }
    if ([self.window isKindOfClass:DoudiveFloatingPanel.class]) {
        ((DoudiveFloatingPanel *)self.window).allowMenuBarOverlap = wantIsland;
    }

    if (wantIsland) {
        if (self.glass.superview) [self.glass removeFromSuperview];
        if (self.ring.superview) [self.ring removeFromSuperview];
        if (self.dismiss.superview) [self.dismiss removeFromSuperview];
        self.glass.hidden = YES;
        self.ring.hidden = YES;
        self.blossomMetal.hidden = YES;
        if (self.blossomMetal) DDBlossomMetalSetActive(self.blossomMetal, NO, 18.0);
        self.dismiss.hidden = YES;
        [self.indicator orderOut:nil];
        [self.typingStatusPanel orderOut:nil];
        self.islandCanvas.hidden = NO;

        if (self.scroll.superview != self.islandInputWell) {
            [self.scroll removeFromSuperview];
            [self.islandInputWell addSubview:self.scroll];
        }
        self.scroll.hasVerticalScroller = YES;
        self.scroll.autohidesScrollers = YES;
        if (self.mark.superview != self.islandCanvas) {
            [self.mark removeFromSuperview];
            [self.islandCanvas addSubview:self.mark];
        }
        self.mark.onObsidian = YES;
        self.editor.textColor = [NSColor colorWithSRGBRed:0.955 green:0.965 blue:0.985 alpha:1.0];
        self.editor.insertionPointColor = DDPaletteColor(DDCurrentPalette(), DDBrandLight, YES);
        if (self.window) {
            self.window.level = NSStatusWindowLevel + 1;
            self.window.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorStationary;
        }
        self.islandExpanded = NO;
        self.islandExpand = 0.0;
    } else {
        self.islandExpanded = NO;
        self.islandExpand = 0.0;
        self.islandCanvas.hidden = YES;
        // Restore Pill subviews in strict z-order (glass < ring < blossomMetal < dismiss)
        // so repeated Island <-> Pill toggles never bury blossomMetal or scramble hit-testing.
        if (!self.glass.superview) {
            [self addSubview:self.glass positioned:NSWindowBelow relativeTo:self.islandCanvas];
        }
        if (!self.ring.superview) {
            [self addSubview:self.ring positioned:NSWindowAbove relativeTo:self.glass];
        }
        if (self.blossomMetal) {
            [self.blossomMetal removeFromSuperview];
            [self addSubview:self.blossomMetal positioned:NSWindowAbove relativeTo:self.ring];
        }
        if (!self.dismiss.superview) {
            [self addSubview:self.dismiss positioned:NSWindowAbove relativeTo:(self.blossomMetal ?: self.ring)];
        }
        self.glass.hidden = NO;
        self.ring.hidden = NO;
        self.blossomMetal.hidden = NO;
        if (self.scroll.superview != self.content) {
            [self.scroll removeFromSuperview];
            [self.content addSubview:self.scroll];
        }
        self.scroll.hasVerticalScroller = NO;
        if (self.mark.superview != self.indicator.contentView) {
            [self.mark removeFromSuperview];
            [self.indicator.contentView addSubview:self.mark];
        }
        self.mark.onObsidian = NO;
        self.mark.idleDim = NO;
        self.editor.textColor = DDColor(DDInk);
        self.editor.insertionPointColor = DDAccent();
        if (self.window) {
            self.window.level = NSFloatingWindowLevel + 2;
            self.window.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                NSWindowCollectionBehaviorFullScreenAuxiliary;
        }
    }
    [self refresh];
    [self render:NO];
    if (self.window) {
        [self.window invalidateShadow];
    }
    [self setNeedsDisplay:YES];
    [self updateTrackingAreas];
}

- (void)setIslandExpanded:(BOOL)expanded animated:(BOOL)animated focusEditor:(BOOL)focusEditor {
    if (!self.islandMode) return;
    [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
    [self.hoverOutTimer invalidate]; self.hoverOutTimer = nil;

    self.islandExpanded = expanded;
    CGFloat target = expanded ? 1.0 : 0.0;
    [self.islandAnimTimer invalidate]; self.islandAnimTimer = nil;

    // Focus immediately before animation starts so zero opening pinyin keystrokes are dropped
    // and macOS IME attaches synchronously.
    if (expanded && focusEditor && self.window) {
        [self focusEditorImmediately];
    }

    void (^finish)(void) = ^{
        self.islandExpand = target;
        // Restore status-bar window level BEFORE final frame placement when collapsing so
        // AppKit never constrains the collapsed notch downward below the menu bar.
        if (!expanded && self.window) {
            self.window.level = NSStatusWindowLevel + 1;
        }
        [self layoutIslandAnimatedStep:YES];
        if (expanded && focusEditor && self.window) {
            [self focusEditorImmediately];
        }
    };

    if (!animated || self.immediate || DDReducedMotion() || !self.window.visible ||
        fabs(self.islandExpand - target) < 0.005) {
        finish();
        return;
    }

    CGFloat start = self.islandExpand;
    CFTimeInterval begin = CACurrentMediaTime();
    CFTimeInterval dur = expanded ? 0.22 : 0.18;
    __weak typeof(self) weakSelf = self;
    self.islandAnimTimer = [NSTimer timerWithTimeInterval:1.0 / 60.0 repeats:YES block:^(NSTimer *t) {
        __strong typeof(self) s = weakSelf;
        if (!s || s.islandAnimTimer != t) { [t invalidate]; return; }
        CGFloat u = (CACurrentMediaTime() - begin) / dur;
        if (u >= 1.0) {
            [t invalidate];
            s.islandAnimTimer = nil;
            finish();
            return;
        }
        CGFloat p = 1.0 - pow(1.0 - u, 3.0);
        s.islandExpand = start + (target - start) * p;
        [s layoutIslandAnimatedStep:NO];
    }];
    [NSRunLoop.mainRunLoop addTimer:self.islandAnimTimer forMode:NSRunLoopCommonModes];
}

- (void)collapseIslandImmediately {
    if (!self.islandMode) return;
    [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
    [self.hoverOutTimer invalidate]; self.hoverOutTimer = nil;
    [self setIslandExpanded:NO animated:YES focusEditor:NO];
}

- (void)trigger:(NSInteger)index { if(self.tapped) self.tapped(index); }
- (void)onButton:(NSButton *)sender {
    [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
    [self trigger:sender.tag];
}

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
    if(!self.window){
        [self.lights invalidate];self.lights=nil;
        [self.hoverInTimer invalidate];self.hoverInTimer=nil;
        [self.hoverOutTimer invalidate];self.hoverOutTimer=nil;
        [self.islandAnimTimer invalidate];self.islandAnimTimer=nil;
        [self.indicator orderOut:nil];[self.typingStatusPanel orderOut:nil];
        return;
    }
    if ([self.window isKindOfClass:DoudiveFloatingPanel.class]) {
        ((DoudiveFloatingPanel *)self.window).allowMenuBarOverlap = self.islandMode;
    }
    if (self.islandMode) {
        self.window.level = NSStatusWindowLevel + 1;
        self.window.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
            NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorStationary;
        [self layoutIslandAnimatedStep:YES];
    }
    [wc addObserver:self selector:@selector(keyChanged:) name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    [c addObserver:self selector:@selector(screenChanged:) name:NSApplicationDidChangeScreenParametersNotification object:nil];
}
- (void)screenChanged:(NSNotification *)note { (void)note; [self render:NO]; }
- (void)keyChanged:(NSNotification *)note {
    (void)note;
    [self updateFocus];
    if (self.islandMode && self.islandExpanded && !self.window.isKeyWindow &&
        ![self isIslandLockedOpen] && ![self isMouseInsideIslandVisual]) {
        [self setIslandExpanded:NO animated:YES focusEditor:NO];
    }
}
- (void)updateFocus {
    BOOL focus=self.editing && self.window.isKeyWindow;
    if(self.ring.focused!=focus){
        self.ring.focused=focus;[self.ring setNeedsDisplay:YES];
        if(self.editorFocus)self.editorFocus(focus);
    }
    self.dismiss.hidden=self.islandMode || !self.hovering;
    if (self.islandMode) {
        self.islandInputWell.focused = focus;
        [self.islandInputWell setNeedsDisplay:YES];
    }
    [self syncActivity];
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if(self.tracking)[self removeTrackingArea:self.tracking];
    NSRect trackRect = self.bounds;
    NSTrackingAreaOptions opts = NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways;
    if (self.islandMode && !NSIsEmptyRect(self.islandVisualRect)) {
        CGFloat h = NSHeight(self.bounds);
        NSRect vr = self.islandVisualRect;
        trackRect = NSMakeRect(NSMinX(vr), MAX(0, h - NSMaxY(vr) - (self.islandExpanded ? 6.0 : 2.0)),
                               NSWidth(vr), NSHeight(vr) + (self.islandExpanded ? 6.0 : 2.0));
        // Track cursor moves inside the narrow island so crossing into the right-wing button
        // safe zone immediately cancels hover-expand without ever dropping the drawer.
        opts |= NSTrackingMouseMoved;
    } else {
        opts |= NSTrackingInVisibleRect;
    }
    self.tracking=[[NSTrackingArea alloc]initWithRect:trackRect options:opts owner:self userInfo:nil];
    [self addTrackingArea:self.tracking];
}
- (void)mouseEntered:(NSEvent *)event {
    self.hovering=YES;
    if (self.islandMode) {
        NSPoint p = [self.islandCanvas convertPoint:event.locationInWindow fromView:nil];
        [self evaluateIslandHoverAtCanvasPoint:p];
        [self syncActivity];
        return;
    }
    [self updateFocus];
}
- (void)mouseMoved:(NSEvent *)event {
    if (self.islandMode) {
        NSPoint p = [self.islandCanvas convertPoint:event.locationInWindow fromView:nil];
        [self evaluateIslandHoverAtCanvasPoint:p];
        return;
    }
    [super mouseMoved:event];
}
- (void)mouseExited:(NSEvent *)event {
    (void)event;
    self.hovering=NO;
    if (self.islandMode) {
        [self.hoverInTimer invalidate]; self.hoverInTimer = nil;
        if (self.islandExpanded && ![self isIslandLockedOpen] && !self.hoverOutTimer) {
            __weak typeof(self) weakSelf = self;
            self.hoverOutTimer = [NSTimer scheduledTimerWithTimeInterval:0.28 repeats:NO block:^(NSTimer *t) {
                (void)t;
                __strong typeof(self) s = weakSelf;
                if (!s) return;
                s.hoverOutTimer = nil;
                if (s.islandMode && s.islandExpanded && ![s isIslandLockedOpen] && ![s isMouseInsideIslandVisual]) {
                    [s setIslandExpanded:NO animated:YES focusEditor:NO];
                }
            }];
        }
        [self syncActivity];
        return;
    }
    [self updateFocus];
}
- (NSView *)hitTest:(NSPoint)point {
    if (self.islandMode) {
        NSPoint cp = [self.islandCanvas convertPoint:point fromView:self.superview];
        NSRect hit = self.islandVisualRect;
        if (self.islandExpanded) hit = NSInsetRect(hit, -4.0, -4.0);
        if (!NSPointInRect(cp, hit)) return nil;
        NSView *v = [super hitTest:point];
        if (!v || [v isKindOfClass:NSButton.class]) return v;
        if (v == self.editor || [v isDescendantOf:self.scroll]) return v;
        return self;
    }
    NSView *v=[super hitTest:point];
    if(!v || [v isKindOfClass:NSButton.class])return v;
    if(NSApp.currentEvent.modifierFlags & NSEventModifierFlagOption)return self;
    if(v==self.editor || [v isDescendantOf:self.scroll])return v;
    return self;
}
- (void)mouseDown:(NSEvent *)event {
    if (self.islandMode) {
        NSPoint p = [self.islandCanvas convertPoint:event.locationInWindow fromView:nil];
        // Clicking the right-wing safe zone background never expands the drawer.
        if ([self isPointInRightButtonSafeZone:p]) return;
        if (!self.islandExpanded) {
            [self setIslandExpanded:YES animated:YES focusEditor:YES];
            return;
        }
        NSRect wellInCanvas = [self.islandCanvas convertRect:self.islandInputWell.bounds fromView:self.islandInputWell];
        if (NSPointInRect(p, wellInCanvas)) {
            [self focusEditorImmediately];
            return;
        }
        if (p.y <= 42.0) {
            [self.window makeFirstResponder:nil];
            [self setIslandExpanded:NO animated:YES focusEditor:NO];
        }
        return;
    }
    // Drag from the glass edge, or Option-drag anywhere on the editor.
    if(!(event.modifierFlags & NSEventModifierFlagOption)
       && NSPointInRect(event.locationInWindow,NSInsetRect(self.glass.frame,10,4))){
        [self focusEditorImmediately];
        return;
    }
    [self.window performWindowDragWithEvent:event];
    NSScreen *screen=self.window.screen ?: NSScreen.mainScreen;
    CGFloat pos=(NSMidX(self.window.frame)-NSMinX(screen.visibleFrame))/NSWidth(screen.visibleFrame);
    self.alignment=pos<.34?-1:(pos>.66?1:0);[self position];
}
// Always position ONLY the standalone 32x32 floating Doudive Logo centered
// directly beneath the classic pill (no hanging step/subtitle text ribbon).
- (void)positionActivity {
    if (self.islandMode) {
        DDUpdatePillGeometryCache(self.window, nil, self.ring.focused);
        return;
    }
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
    if (self.islandMode) {
        if (self.indicator.visible) [self.indicator orderOut:nil];
        if (self.typingStatusPanel.visible) [self.typingStatusPanel orderOut:nil];
        BOOL doneFlash = [self.statusStage hasPrefix:@"Done ·"];
        BOOL isWarn = self.held || self.code == 5;
        self.mark.idleDim = (!self.active && !self.ring.focused);
        self.islandCanvas.paused = isWarn;
        self.islandCanvas.doneFlash = doneFlash;
        self.islandCanvas.glowPower = isWarn ? 0.72 : (doneFlash ? 0.90 : (self.active ? 0.82 + self.ring.energy * 0.18 : (self.ring.focused ? 0.72 : 0.0)));
        self.islandCanvas.impact = self.ring.impact;
        self.islandCanvas.hitX = NSMidX(self.mark.frame);
        self.editor.insertionPointColor = DDPaletteColor(DDCurrentPalette(), DDBrandLight, YES);
        [self.islandCanvas setNeedsDisplay:YES];
        [self.mark setNeedsDisplay:YES];
        DDUpdatePillGeometryCache(self.window, nil, self.ring.focused);
    } else {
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
    }
    if(self.activityChanged)self.activityChanged(show);
    self.ring.active=self.active;
    self.ring.hovering=self.hovering;
    self.ring.paused=self.held;
    if (!self.islandMode) [self.ring setNeedsDisplay:YES];
    if (self.blossomMetal && !self.islandMode) {
        DDBlossomMetalSetActive(self.blossomMetal, self.active && self.window.visible && !self.held, MIN(18.0, NSHeight(self.glass.frame) * 0.5));
    }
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
        if (self.islandMode) {
            self.islandWaveBtn.level = 0;
            [self.islandWaveBtn setNeedsDisplay:YES];
        } else {
            [self.mic setNeedsDisplay:YES];
        }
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
    self.ring.phase=.555+elapsed/(self.active?2.45:4.5);
    self.mark.phase=elapsed*.68;self.mark.energy=self.ring.energy;
    self.mic.level=self.ring.energy;self.mic.phase=elapsed*1.85;
    if (self.islandMode) {
        self.islandCanvas.phase = self.ring.phase;
        self.islandCanvas.glowPower = (self.held || self.code == 5) ? 0.72 : (0.82 + self.ring.energy * 0.18);
        self.islandCanvas.impact = self.ring.impact;
        self.islandWaveBtn.level = self.ring.energy;
        self.islandWaveBtn.phase = self.mic.phase;
        [self.islandCanvas setNeedsDisplay:YES];
        [self.mark setNeedsDisplay:YES];
        if (self.voice) [self.islandWaveBtn setNeedsDisplay:YES];
    } else {
        [self.ring setNeedsDisplay:YES];
        if(self.indicator.visible)[self.mark setNeedsDisplay:YES];
        if(self.voice)[self.mic setNeedsDisplay:YES];
    }
}
- (void)position {
    NSWindow *window=self.window;
    if(!window)return;
    if (self.islandMode) {
        [self layoutIslandAnimatedStep:YES];
        return;
    }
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
    NSString *tip = self.voice && self.voiceRoute.length ?
        [NSString stringWithFormat:@"%@ · 点击关麦并停止共享", self.voiceRoute] : DDVoiceToolTip(self.voice);
    self.mic.toolTip = tip;
    [self.mic setAccessibilityLabel:self.voice?(self.sharingScreen?@"关麦并停止共享屏幕":@"关闭麦克风"):@"开启语音"];
    if (self.islandWaveBtn) {
        self.islandWaveBtn.listening = self.voice;
        self.islandWaveBtn.toolTip = tip;
        self.islandStopBtn.listening = self.voice;
        [self.islandWaveBtn setNeedsDisplay:YES];
        [self.islandStopBtn setNeedsDisplay:YES];
    }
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
    if (self.islandShortStatus) {
        BOOL doneFlash = [self.statusStage hasPrefix:@"Done ·"];
        BOOL isWarn = self.held || state == 5;
        NSString *detail = @"";
        if (self.active && ![displayStatus isEqualToString:@"待命"]) {
            detail = displayStatus;
            for (NSString *prefix in @[@"Working · ", @"Listening · ", @"Paused · ", @"Guiding · ", @"Done · "]) {
                if ([detail hasPrefix:prefix]) {
                    detail = [detail substringFromIndex:prefix.length];
                    break;
                }
            }
            if ([detail isEqualToString:@"聆听中"] || [detail isEqualToString:@"核对画面"]
                || [detail isEqualToString:@"处理指令"] || [detail isEqualToString:@"执行操作"]) {
                detail = @"";
            }
        }
        NSString *shortText = @"待命";
        if (state == 5) shortText = @"待确认";
        else if (self.held || state == 6) shortText = @"已暂停";
        else if (doneFlash) shortText = @"已完成";
        else if (state == 4) shortText = detail.length ? detail : @"指引中";
        else if (state == 2 || state == 3) shortText = detail.length ? detail : @"工作中";
        else if (self.voice && self.openingMic) shortText = @"开麦中";
        else if (self.voice || state == 1) shortText = @"聆听中";

        self.islandShortStatus.stringValue = shortText;
        self.islandShortStatus.textColor = isWarn
            ? DDPaletteColor(DDCurrentPalette(), DDWarning, YES)
            : (doneFlash
                ? DDPaletteColor(DDCurrentPalette(), DDSuccess, YES)
                : (self.active ? NSColor.whiteColor : [NSColor.whiteColor colorWithAlphaComponent:0.74]));
        self.islandStageDetail.stringValue = (detail.length && ![detail isEqualToString:shortText])
            ? [NSString stringWithFormat:@"· %@", detail]
            : @"";
    }
    if(was!=self.active) {
        if(self.taskActivityChanged)self.taskActivityChanged();
        [self render:YES];
    } else if (self.islandMode) {
        [self render:NO];
    }
    [self syncActivity];
}
- (void)textDidChange:(NSNotification *)note {
    (void)note;
    self.lastImeActivity = CACurrentMediaTime();
    if (self.editor.hasMarkedText) {
        // Never resize window/scroll/trackingAreas mid-IME composition; doing so breaks
        // macOS IMK candidate popup anchoring and causes dropped Chinese candidates.
        BOOL hasAny = self.editor.string.length > 0 || self.editor.hasMarkedText;
        self.placeholder.hidden = hasAny;
        if (self.islandMode) {
            self.islandPlaceholder.hidden = hasAny;
            self.islandSendBtn.activeState = hasAny;
            [self.islandSendBtn setNeedsDisplay:YES];
        }
        return;
    }
    [self render:YES];
    [self syncActivity];
}

// Spacious multi-line editor height: starts generously at 116pt (5-6 lines) and
// expands smoothly up to 240pt before scrolling for large multi-paragraph input.
- (CGFloat)islandEditorAreaHeightForWidth:(CGFloat)textW {
    NSString *text = self.editor.string;
    CGFloat minH = 116.0;
    CGFloat maxH = 240.0;
    if (!text.length) return minH;
    CGFloat lh = ceil([self.editor.layoutManager defaultLineHeightForFont:self.editor.font]);
    if (text.length >= 2048) return maxH;
    NSDictionary *attrs = @{NSFontAttributeName: self.editor.font};
    NSRect box = [text boundingRectWithSize:NSMakeSize(MAX(80.0, textW), maxH + lh)
        options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading
        attributes:attrs];
    CGFloat needed = ceil(box.size.height) + ([text hasSuffix:@"\n"] ? lh : 0.0) + 12.0;
    return MIN(maxH, MAX(minH, needed));
}

- (void)layoutIslandAnimatedStep:(BOOL)final {
    if (!self.islandMode || !self.islandCanvas) return;
    NSScreen *screen = self.window.screen ?: NSScreen.mainScreen;
    DDNotchMetrics m = DDProbeNotchMetrics(screen);
    CGFloat screenW = NSWidth(m.screenFrame);
    CGFloat e = DDUnit(self.islandExpand);

    // Compact wings when collapsed, gently widening on demand to fit crisp micro-intent
    // labels (4-6 CJK chars like "查找附件" / "标注要点") without ellipsis; spacious 560pt
    // wide editor when expanded.
    NSString *shortStr = self.islandShortStatus.stringValue ?: @"";
    CGFloat shortTextW = ceil([shortStr sizeWithAttributes:@{NSFontAttributeName: self.islandShortStatus.font}].width) + 8.0;
    CGFloat minWingW = MAX(92.0, MIN(132.0, 38.0 + shortTextW + 8.0));
    CGFloat collapsedW = m.hasNotch
        ? MIN(screenW - 48.0, m.notchWidth + minWingW * 2.0)
        : MIN(screenW - 48.0, MAX(224.0, 126.0 + MIN(96.0, shortTextW)));
    CGFloat collapsedH = m.notchHeight;
    CGFloat expandedW = MIN(560.0, MAX(420.0, screenW - 56.0));
    CGFloat expHeaderH = MAX(38.0, m.notchHeight);

    CGFloat wellPadX = 14.0;
    CGFloat innerWellW = expandedW - wellPadX * 2.0;
    CGFloat textPadX = 14.0;
    CGFloat textAreaH = [self islandEditorAreaHeightForWidth:innerWellW - textPadX * 2.0];
    CGFloat wellFooterH = 38.0;
    CGFloat wellH = 12.0 + textAreaH + 8.0 + wellFooterH;
    CGFloat yWellTop = expHeaderH + 6.0;
    CGFloat expandedH = yWellTop + wellH + 14.0;

    CGFloat bodyW = round(collapsedW + (expandedW - collapsedW) * e);
    // Preserve exact 0.5pt sub-point precision in collapsed state so the black island bottom
    // seals flush over the menu bar's bottom hairline with zero blue sliver.
    CGFloat bodyH = (e < 0.001) ? collapsedH : round(collapsedH + (expandedH - collapsedH) * e);
    CGFloat earR = 13.0 + 3.0 * e;
    CGFloat botR = 14.0 + 10.0 * e;
    CGFloat padX = round(10.0 + 8.0 * e);
    CGFloat padBottom = round(6.0 + 20.0 * e);
    CGFloat winW = bodyW + 2.0 * earR + 2.0 * padX;
    CGFloat winH = ceil(bodyH) + padBottom;
    CGFloat xL = padX + earR;
    CGFloat xR = xL + bodyW;

    [CATransaction begin];
    [CATransaction setDisableActions:YES];

    if (self.window) {
        if ([self.window isKindOfClass:DoudiveFloatingPanel.class]) {
            ((DoudiveFloatingPanel *)self.window).allowMenuBarOverlap = YES;
        }
        CGFloat left = round(m.centerX - winW * 0.5);
        CGFloat top = NSMaxY(m.screenFrame);
        NSRect wf = NSMakeRect(left, top - winH, winW, winH);
        if (!NSEqualRects(wf, self.window.frame)) {
            [self.window setFrame:wf display:final];
        }
    } else {
        self.frame = NSMakeRect(0, 0, winW, winH);
    }

    self.islandCanvas.frame = self.bounds;
    self.islandCanvas.xL = xL;
    self.islandCanvas.xR = xR;
    self.islandCanvas.bodyH = bodyH;
    self.islandCanvas.earR = earR;
    self.islandCanvas.botR = botR;
    self.islandCanvas.expand = e;
    self.islandVisualRect = NSMakeRect(xL - earR, 0, bodyW + 2.0 * earR, bodyH);

    // Top Row (Left Status | Center Notch | Right Pure-Icon Button Safe Zone)
    CGFloat topH = round(collapsedH + (expHeaderH - collapsedH) * e);
    CGFloat deadW = m.hasNotch ? m.notchWidth : (e < 0.3 ? 16.0 : 20.0);
    CGFloat rightZoneMinX = m.hasNotch
        ? round(xL + (bodyW + deadW) * 0.5)
        : round(xR - 74.0);
    CGFloat leftMaxX = m.hasNotch
        ? round(xL + (bodyW - deadW) * 0.5 - 6.0)
        : round(rightZoneMinX - 8.0);
    // Strict no-expand safe zone covering the entire right-wing action button region!
    self.islandButtonSafeRect = NSMakeRect(rightZoneMinX, 0, (xR + earR) - rightZoneMinX, topH);

    CGFloat orbSize = 22.0;
    CGFloat orbX = round(xL + 10.0 + 4.0 * e);
    CGFloat orbY = round((topH - orbSize) * 0.5);
    self.mark.frame = NSMakeRect(orbX, orbY, orbSize, orbSize);
    self.islandCanvas.hitX = NSMidX(self.mark.frame);

    CGFloat statusX = NSMaxX(self.mark.frame) + 6.0;
    CGFloat shortW = MIN(MAX(24.0, leftMaxX - statusX), shortTextW);
    CGFloat shortH = ceil(self.islandShortStatus.intrinsicContentSize.height);
    self.islandShortStatus.frame = NSMakeRect(statusX, round((topH - shortH) * 0.5), shortW, shortH);

    CGFloat detailX = NSMaxX(self.islandShortStatus.frame) + 2.0;
    CGFloat detailW = MAX(0.0, leftMaxX - detailX);
    CGFloat detailH = ceil(self.islandStageDetail.intrinsicContentSize.height);
    self.islandStageDetail.frame = NSMakeRect(detailX, round((topH - detailH) * 0.5), detailW, detailH);
    self.islandStageDetail.hidden = (e < 0.25 || detailW < 18.0 || !self.islandStageDetail.stringValue.length);
    self.islandStageDetail.alphaValue = DDUnit((e - 0.25) / 0.72);

    // Right Wing Pure-Icon Buttons: ALWAYS stationary at top-right in both collapsed & expanded states!
    BOOL doneFlash = [self.statusStage hasPrefix:@"Done ·"];
    BOOL isIdleVisual = (!self.active || doneFlash);
    CGFloat rightEdge = xR - (10.0 + 4.0 * e);
    CGFloat btnY = round((topH - 24.0) * 0.5);

    self.islandStartBtn.hidden = !isIdleVisual;
    self.islandResumeBtn.hidden = !(!isIdleVisual && self.held);
    self.islandWaveBtn.hidden = !(!isIdleVisual && !self.held);
    self.islandStopBtn.hidden = isIdleVisual;

    self.islandStartBtn.frame = NSMakeRect(rightEdge - 24.0, btnY, 24.0, 24.0);
    self.islandStopBtn.frame = NSMakeRect(rightEdge - 24.0, btnY, 24.0, 24.0);
    self.islandResumeBtn.frame = NSMakeRect(NSMinX(self.islandStopBtn.frame) - 6.0 - 24.0, btnY, 24.0, 24.0);
    self.islandWaveBtn.frame = NSMakeRect(NSMinX(self.islandStopBtn.frame) - 6.0 - 28.0, btnY, 28.0, 24.0);

    // Expanded Drawer: ONLY the spacious multi-line text input box
    CGFloat curWellW = MAX(1.0, bodyW - wellPadX * 2.0);
    CGFloat curDrawerH = MAX(0.0, bodyH - yWellTop - 10.0);
    self.islandDrawer.frame = NSMakeRect(xL + wellPadX, yWellTop, curWellW, curDrawerH);
    self.islandDrawer.wantsLayer = YES;
    self.islandDrawer.layer.masksToBounds = YES;
    self.islandDrawer.hidden = (e < 0.12);
    self.islandDrawer.alphaValue = DDUnit((e - 0.12) / 0.78);

    self.islandInputWell.frame = NSMakeRect(0, 0, curWellW, wellH);
    BOOL hasDraft = self.editor.string.length > 0;
    self.islandPlaceholder.hidden = hasDraft;
    CGFloat textW = MAX(60.0, curWellW - textPadX * 2.0);
    self.islandPlaceholder.frame = NSMakeRect(textPadX, 12.0, textW, 20.0);

    NSRect field = NSMakeRect(textPadX, 12.0, textW, textAreaH);
    if (!NSEqualRects(field, self.scroll.frame)) self.scroll.frame = field;
    if (final || e > 0.85) {
        [self.editor setFrameSize:NSMakeSize(NSWidth(field), NSHeight(self.editor.frame))];
        NSLayoutManager *layout = self.editor.layoutManager;
        [layout ensureLayoutForTextContainer:self.editor.textContainer];
        CGFloat usedH = ceil(NSMaxY([layout usedRectForTextContainer:self.editor.textContainer]));
        usedH = MAX(usedH, ceil(NSMaxY(layout.extraLineFragmentRect)));
        [self.editor setFrameSize:NSMakeSize(NSWidth(field), MAX(NSHeight(field), usedH))];
        if (self.editing) [self.editor scrollRangeToVisible:self.editor.selectedRange];
    }

    CGFloat divY = 12.0 + textAreaH + 8.0;
    self.islandInputDivider.frame = NSMakeRect(12.0, divY, MAX(1.0, curWellW - 24.0), 1.0);
    CGFloat footMidY = divY + wellFooterH * 0.5;
    self.islandFooterHint.frame = NSMakeRect(textPadX, round(footMidY - 8.0), MAX(1.0, curWellW - 120.0), 16.0);
    self.islandSendBtn.frame = NSMakeRect(curWellW - 10.0 - 28.0, round(footMidY - 14.0), 28.0, 28.0);
    self.islandSendBtn.activeState = hasDraft;
    [self.islandSendBtn setNeedsDisplay:YES];

    if (hasDraft) {
        self.islandCharCount.stringValue = [NSString stringWithFormat:@"%lu 字", (unsigned long)self.editor.string.length];
        self.islandCharCount.hidden = NO;
        self.islandCharCount.frame = NSMakeRect(NSMinX(self.islandSendBtn.frame) - 8.0 - 68.0, round(footMidY - 8.0), 68.0, 16.0);
    } else {
        self.islandCharCount.hidden = YES;
    }

    [self.islandCanvas setNeedsDisplay:YES];
    if (final) [self updateTrackingAreas];
    if (self.window) {
        DDUpdatePillGeometryCache(self.window, nil, self.ring.focused);
        if (self.moved) self.moved(self.window.frame);
    }
    [CATransaction commit];
}

// Reserve the trailing controls at every height. Short commands grow
// horizontally, then the editor expands to six lines and scrolls.
- (void)render:(BOOL)animated {
    if (self.islandMode) {
        self.placeholder.hidden = YES;
        self.islandPlaceholder.hidden = self.editor.string.length > 0;
        if (animated && self.islandAnimTimer) return;
        [self layoutIslandAnimatedStep:YES];
        return;
    }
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
    if (self.blossomMetal) self.blossomMetal.frame = self.ring.frame;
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
- (void)dealloc {
    [_transition invalidate];
    [_hoverInTimer invalidate];
    [_hoverOutTimer invalidate];
    [_islandAnimTimer invalidate];
    [_indicator orderOut:nil];
    [_typingStatusPanel orderOut:nil];
}
@end
