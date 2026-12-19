// The same NSTextView stays attached throughout the task. Only the glass
// footprint and the trailing controls change. The separate, non-interactive
// activity window cannot intercept a click on the page behind it.
#import <AppKit/AppKit.h>

static BOOL DDReducedMotion(void) {
    return NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion;
}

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
@property(nonatomic) BOOL dismiss;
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
        [DDColor(DDInk) setFill]; [circle fill]; [paper setFill];
        [[NSBezierPath bezierPathWithRoundedRect:NSMakeRect(x-4.5,y-4.5,9,9) xRadius:1.8 yRadius:1.8] fill];
    }
}
@end

@interface DDActivityMark : NSView
@property(nonatomic) CGFloat energy;
@property(nonatomic) int32_t stateCode;
@property(nonatomic) CGFloat phase;
@property(nonatomic,strong) NSTimer *timer;
@end
@implementation DDActivityMark
- (void)animate:(BOOL)active {
    if(!active || DDReducedMotion() || self.stateCode==6){
        [self.timer invalidate];self.timer=nil;
        [self setNeedsDisplay:YES];return;
    }
    if(self.timer) return;
    __weak typeof(self) weakSelf=self;
    self.timer=[NSTimer scheduledTimerWithTimeInterval:1./30. repeats:YES block:^(NSTimer *t){
        DDActivityMark *s=weakSelf;
        if(!s || !s.window.visible){[t invalidate];s.timer=nil;return;}
        s.phase+=.095;[s setNeedsDisplay:YES];
    }];
    self.timer.tolerance=.004;
}
- (void)dealloc {[_timer invalidate];}
- (void)drawRect:(NSRect)dirty {
    CGFloat amp=MIN(1.,MAX(0.,self.energy)),p=self.phase;
    BOOL voice=self.stateCode==1, paused=self.stateCode==6;
    NSColor *base=DDColor(self.stateCode==5 ? DDWarning : (paused ? DDSecondary : DDAccentFill));
    CGFloat x=NSMidX(self.bounds),y=NSMidY(self.bounds);
    // Scale about the centre; the pointer and the label share a fixed midline.
    CGFloat radius=12.35+(voice ? amp*1.6 : (paused ? 0 : .65*sin(p)));
    [NSGraphicsContext saveGraphicsState];
    DDMarkTransform(NSMakeRect(x-radius,y-radius,2*radius,2*radius),NO);
    [base setFill]; [DDPetals() fill];
    [NSGraphicsContext restoreGraphicsState];
    [(paused || self.stateCode==5 ? DDColor(DDSurface) : DDColor(DDOnAccent)) setFill];
    if(voice || paused){
        for(int j=0;j<(paused?2:3);j++){
            CGFloat h=paused?9:((j==1?7:4)+amp*(5+3*sin(p+j*1.7)));
            CGFloat dx=paused?(j?2.1:-2.1):3.3*(j-1);
            [[NSBezierPath bezierPathWithRoundedRect:NSMakeRect(x+dx-1,y-h/2,2,h) xRadius:1 yRadius:1]fill];
        }
    }else{
        [NSGraphicsContext saveGraphicsState];
        DDMarkTransform(NSMakeRect(x-13,y-13,26,26),NO);
        [DDPointer() fill];
        [NSGraphicsContext restoreGraphicsState];
    }
}
@end

@interface DDRing : NSView
@property(nonatomic) BOOL focused;
@end
@implementation DDRing
- (NSView *)hitTest:(NSPoint)p { return nil; }
- (void)drawRect:(NSRect)rect {
    BOOL contrast=NSWorkspace.sharedWorkspace.accessibilityDisplayShouldIncreaseContrast;
    CGFloat weight=self.focused?2:(contrast?1.5:.7);
    NSColor *stroke=self.focused?DDAccent():(contrast?DDColor(DDInk):[DDColor(DDSecondary) colorWithAlphaComponent:.28]);
    [stroke setStroke];
    CGFloat inset=self.focused?weight/2:(2.+weight/2);
    CGFloat r=MIN(20,NSHeight(self.bounds)*.5)-inset;
    NSBezierPath *path=[NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds,inset,inset) xRadius:r yRadius:r];
    path.lineWidth=weight;[path stroke];
}
@end

@interface DDCommandBar : NSView <NSTextViewDelegate>
@property(nonatomic,strong) DDCommandEditor *editor;
@property(nonatomic,strong) NSScrollView *scroll;
@property(nonatomic,strong) NSTextField *placeholder;
@property(nonatomic,strong) NSView *glass;
@property(nonatomic,strong) DDRing *ring;
@property(nonatomic,strong) NSView *content;
@property(nonatomic,strong) NSButton *mic;
@property(nonatomic,strong) DDCommandButton *stop;
@property(nonatomic,strong) DDCommandButton *dismiss;
@property(nonatomic,strong) DDActivityMark *mark;
@property(nonatomic,strong) NSPanel *indicator;
@property(nonatomic,strong) NSView *badge;
@property(nonatomic,strong) NSTextField *captionView;
@property(nonatomic,copy) NSString *taskCaption;
@property(nonatomic,copy) NSString *voicePrompt;
@property(nonatomic,copy) NSString *diagnosticLevel;
@property(nonatomic,strong) NSTrackingArea *tracking;
@property(nonatomic,strong) NSTimer *transition;
@property(nonatomic,copy) void (^moved)(NSRect);
@property(nonatomic,copy) void (^editorFocus)(BOOL);
@property(nonatomic,copy) void (^tapped)(NSInteger);
@property(nonatomic) BOOL hovering,editing,voice,held,active,wrapped,immediate;
@property(nonatomic) int32_t code;
@property(nonatomic) NSInteger alignment;
@property(nonatomic) CGFloat micOffset;
@property(nonatomic) NSSize desired;
- (void)render:(BOOL)animated;
- (void)syncActivity;
- (void)setStatusCode:(int32_t)code;
- (void)setVoiceProgress:(uint32_t)characters ended:(BOOL)ended;
- (void)position;
@end


@implementation DDCommandBar
- (instancetype)initWithFrame:(NSRect)frame {
    if(!(self=[super initWithFrame:frame]))return nil;
    self.wantsLayer=YES;
    _content=[[NSView alloc]initWithFrame:NSMakeRect(0,0,240,36)];
    _glass=makeLiquidGlassContainer(NSMakeRect(9,3,240,36),18.,NO,_content);
    [self addSubview:_glass];

    _placeholder=[NSTextField labelWithString:@"操作电脑"];
    _placeholder.font=[NSFont systemFontOfSize:13.5 weight:NSFontWeightRegular];
    _placeholder.textColor=DDMuted();
    _placeholder.lineBreakMode=NSLineBreakByTruncatingTail;
    [_placeholder setAccessibilityElement:NO];
    [_content addSubview:_placeholder];

    _scroll=[[NSScrollView alloc]initWithFrame:NSMakeRect(14,8,187,20)];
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
    _editor.textContainer.containerSize=NSMakeSize(187,CGFLOAT_MAX);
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

    _mic=[[NSButton alloc]initWithFrame:NSMakeRect(205,2,32,32)];
    _mic.target=self;_mic.action=@selector(onButton:);_mic.tag=1;
    _mic.title=@"";_mic.bordered=NO;_mic.imagePosition=NSImageOnly;
    [_content addSubview:_mic];
    _stop=[[DDCommandButton alloc]initWithFrame:NSMakeRect(208,3,30,30)];
    _stop.title=@"";_stop.bordered=NO;_stop.hidden=YES;_stop.alphaValue=0.;
    _stop.target=self;_stop.action=@selector(onButton:);_stop.tag=2;
    _stop.toolTip=@"停止任务与收音（双击 Esc）";
    [_stop setAccessibilityLabel:@"停止任务与收音"];
    [_content addSubview:_stop];
    _ring=[[DDRing alloc]initWithFrame:NSMakeRect(7,1,244,40)];
    [self addSubview:_ring];
    _dismiss=[[DDCommandButton alloc]initWithFrame:NSMakeRect(0,26,22,22)];
    _dismiss.title=@"";_dismiss.bordered=NO;_dismiss.dismiss=YES;_dismiss.hidden=YES;
    _dismiss.toolTip=@"停止并隐藏";[_dismiss setAccessibilityLabel:@"停止并隐藏"];
    _dismiss.target=self;_dismiss.action=@selector(onButton:);_dismiss.tag=3;
    [self addSubview:_dismiss];

    _indicator=[[NSPanel alloc]initWithContentRect:NSMakeRect(0,0,32,32)
        styleMask:NSWindowStyleMaskNonactivatingPanel|NSWindowStyleMaskBorderless
        backing:NSBackingStoreBuffered defer:NO];
    _indicator.backgroundColor=NSColor.clearColor;_indicator.opaque=NO;
    _indicator.hasShadow=YES;_indicator.ignoresMouseEvents=YES;
    _indicator.hidesOnDeactivate=NO;_indicator.animationBehavior=NSWindowAnimationBehaviorNone;
    _indicator.level=NSFloatingWindowLevel+2;
    _indicator.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary|NSWindowCollectionBehaviorIgnoresCycle;
    _mark=[[DDActivityMark alloc]initWithFrame:NSMakeRect(0,0,32,32)];
    NSView *canvas=[[NSView alloc]initWithFrame:NSMakeRect(0,0,32,32)];
    _indicator.contentView=canvas;
    NSView *paper=[[NSView alloc]initWithFrame:canvas.bounds];
    _badge=makeLiquidGlassContainer(NSMakeRect(0,1,32,30),15.,NO,paper);
    _badge.hidden=YES;
    [canvas addSubview:_badge];
    _captionView=[NSTextField labelWithString:@""];
    _captionView.font=[NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    _captionView.textColor=DDColor(DDInk);
    _captionView.lineBreakMode=NSLineBreakByTruncatingTail;
    _captionView.maximumNumberOfLines=1;
    [_captionView setAccessibilityElement:NO];
    [paper addSubview:_captionView];
    [canvas addSubview:_mark];
    _taskCaption=@"";
    _desired=NSMakeSize(240,36);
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
    if(!self.window)return;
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
// This separate, non-activating window never changes the editor's
// layout, key state, hit target, or the location of the stop button.
- (void)positionActivity {
    NSRect f=self.window.frame;
    BOOL detail=self.taskCaption.length>0;
    CGFloat width=detail?MIN(NSWidth(f)-16,ceil(self.captionView.intrinsicContentSize.width)+43):32;
    NSRect frame=NSMakeRect(round(NSMidX(f)-width*.5),NSMinY(f)-33,width,32);
    BOOL changed=!NSEqualRects(self.indicator.frame,frame) || self.badge.hidden==detail;
    if(!changed)return;
    [CATransaction begin];[CATransaction setDisableActions:YES];
    if(!NSEqualRects(self.indicator.frame,frame))[self.indicator setFrame:frame display:NO];
    self.badge.hidden=!detail;
    if(detail){
        self.badge.frame=NSMakeRect(0,1,width,30);
        self.captionView.frame=DDCenteredLine(self.captionView,NSMakeRect(30,0,width-39,NSHeight(self.badge.frame)));
    }
    self.mark.frame=detail?NSMakeRect(5,5,22,22):NSMakeRect(0,0,32,32);
    self.mark.bounds=NSMakeRect(0,0,32,32);
    [self.indicator invalidateShadow];
    [CATransaction commit];
}
- (void)syncActivity {
    BOOL show=self.active && self.window.visible;
    if(show){
        self.indicator.appearance=self.window.appearance;
        [self positionActivity];
        if(!self.indicator.visible)[self.indicator orderFrontRegardless];
    }else if(self.indicator.visible) [self.indicator orderOut:nil];
    [self.mark animate:show];
}
- (void)position {
    NSWindow *window=self.window;
    if(!window)return;
    NSScreen *screen=window.screen ?: NSScreen.mainScreen;
    NSRect bounds=screen.visibleFrame;
    NSRect f=window.frame;
    CGFloat width=NSWidth(self.glass.frame)+18, height=NSHeight(self.glass.frame)+12;
    CGFloat left=self.alignment<0?NSMinX(bounds)+6:(self.alignment>0?NSMaxX(bounds)-width-6:NSMidX(bounds)-width*.5);
    f=NSMakeRect(round(left),NSMaxY(bounds)-height-5,width,height);
    if(!NSEqualRects(f,window.frame))[window setFrame:f display:YES];
    [self positionActivity];
    if(self.moved)self.moved(f);
}
- (void)updateMic {
    self.mic.image=DDSymbol(self.voice?@"waveform":@"mic",self.voice?15:14.5,NSFontWeightMedium);
    self.mic.contentTintColor=self.voice?DDAccent():DDColor(DDInk);
    self.mic.toolTip=DDVoiceToolTip(self.voice);
    [self.mic setAccessibilityLabel:self.voice?@"关闭麦克风":@"开启语音并共享屏幕"];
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
    if(!self.voicePrompt && code==self.code && self.active==(self.held || self.voice || self.taskCaption.length>0 || code>0))return;
    self.voicePrompt=nil;
    self.code=code; [self refresh];
}
- (void)setVoiceProgress:(uint32_t)characters ended:(BOOL)ended {
    if(!self.voice || self.held || self.taskCaption.length)return;
    NSString *prompt=characters?[NSString stringWithFormat:@"已识别 %u 字",characters]:(ended?@"正在识别…":@"收音中…");
    int32_t code=ended?2:1;
    if(self.code==code && [self.voicePrompt isEqual:prompt])return;
    self.voicePrompt=prompt;
    self.code=code;
    [self refresh];
}
- (void)refresh {
    BOOL was=self.active;
    self.active=self.held || self.voice || self.taskCaption.length>0 || self.code>0;
    int32_t state=self.held?6:(self.taskCaption.length && self.code<2?2:(self.code?:self.voice));
    self.mark.stateCode=state;
    NSString *info=@[@"就绪",@"正在聆听",@"正在处理",@"正在操作",@"正在标注",@"等待确认",@"已暂停"][MAX(0,MIN(state,6))];
    NSString *listening=self.voicePrompt?:self.diagnosticLevel?:@"正在聆听";
    if(self.voice && !self.held && !self.taskCaption.length && self.voicePrompt)info=listening;
    if(self.taskCaption.length)info=[NSString stringWithFormat:@"%@，%@",info,self.taskCaption];
    [self.mark setAccessibilityLabel:info];[self.mark setNeedsDisplay:YES];
    self.placeholder.textColor=self.held?DDColor(DDWarning):(self.voice?DDAccent():DDMuted());
    self.placeholder.stringValue=self.held?@"已暂停，输入「继续」":(self.voice?listening:@"操作电脑");
    [self.editor setAccessibilityPlaceholderValue:self.placeholder.stringValue];
    if(was!=self.active) [self render:YES];
    [self syncActivity];
}
- (void)textDidChange:(NSNotification *)note { [self render:YES]; }


// Short text grows from the centre. Once a paragraph wraps, give it
// the whole line and put the buttons below it. The first six lines stay
// visible, then the native editor scrolls to the insertion point.
- (void)render:(BOOL)animated {
    NSString *text=self.editor.string;
    self.placeholder.hidden=text.length>0;
    CGFloat accessory=self.active?30:0;
    CGFloat trailing=39+accessory;
    CGFloat measured=0;
    NSDictionary *attrs=@{NSFontAttributeName:self.editor.font};
    BOOL paragraph=[text rangeOfCharacterFromSet:NSCharacterSet.newlineCharacterSet].location!=NSNotFound;
    if(text.length && !paragraph && text.length<128) measured=ceil([text sizeWithAttributes:attrs].width);
    CGFloat cap=MIN(430,MAX(240,NSWidth((self.window.screen?:NSScreen.mainScreen).visibleFrame)-40));
    self.wrapped=paragraph || text.length>=128 || measured+14+trailing+5>cap;
    CGFloat width=self.wrapped?cap:MAX(240,measured+14+trailing+5);
    CGFloat height=36.;
    if(self.wrapped) {
        CGFloat lh=ceil([self.editor.layoutManager defaultLineHeightForFont:self.editor.font]);
        // Do not lay out an entire pasted document just to size a popup.
        CGFloat lines=6;
        if(text.length<1024){
            NSRect box=[text boundingRectWithSize:NSMakeSize(width-28,lh*7)
                options:NSStringDrawingUsesLineFragmentOrigin|NSStringDrawingUsesFontLeading
                attributes:attrs];
            lines=MAX(2,MIN(6,round(box.size.height/lh)+([text hasSuffix:@"\n"]?1:0)));
        }
        height=ceil((lines==6?43.:46.)+lh*lines);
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
    self.transition=[NSTimer timerWithTimeInterval:1./60. repeats:YES block:^(NSTimer *t){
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
    self.glass.frame=NSMakeRect(9,3,w,h);
    self.content.frame=NSMakeRect(0,0,w,h);
    self.ring.frame=NSInsetRect(self.glass.frame,-2,-2);
    self.dismiss.frame=NSMakeRect(0,h-10,22,22);
    self.placeholder.frame=DDCenteredLine(self.placeholder,NSMakeRect(12,h-36,MAX(0,w-53-offset),36));
    self.stop.frame=NSMakeRect(w-33,3,30,30);
    self.stop.hidden=offset<.5;
    self.stop.enabled=self.active;
    self.stop.alphaValue=MIN(1.,offset/30.);
    self.mic.frame=NSMakeRect(round(w-35-offset),2,32,32);
    BOOL multi=self.wrapped && h>54;
    // The text container is top aligned. Centre its first line against
    // the same 36-point track as the microphone, placeholder and stop.
    CGFloat line=[self.editor.layoutManager defaultLineHeightForFont:self.editor.font];
    CGFloat topInset=(36-line)/2;
    NSRect field=multi?NSMakeRect(14,35,w-28,h-43):NSMakeRect(14,h-topInset-20,MAX(1,w-53-offset),20);
    if(!NSEqualRects(field,self.scroll.frame))self.scroll.frame=field;
    if(final){
        // Force the new wrapping width before measuring the document.
        // A clip view can still report the previous width on this tick.
        [self.editor setFrameSize:NSMakeSize(NSWidth(field),NSHeight(self.editor.frame))];
        NSLayoutManager *layout=self.editor.layoutManager;
        [layout ensureLayoutForTextContainer:self.editor.textContainer];
        CGFloat height=ceil(NSMaxY([layout usedRectForTextContainer:self.editor.textContainer]));
        height=MAX(height,ceil(NSMaxY(layout.extraLineFragmentRect)));
        [self.editor setFrameSize:NSMakeSize(NSWidth(field),MAX(NSHeight(field),height))];
        if(self.editing) [self.editor scrollRangeToVisible:self.editor.selectedRange];
    }
    [self position];
    if(final)[self.window invalidateShadow];
    [CATransaction commit];
}
- (void)dealloc { [_transition invalidate]; [_indicator orderOut:nil]; }
@end

