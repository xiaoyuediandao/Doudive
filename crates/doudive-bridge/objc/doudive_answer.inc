// A response is plain selectable text. Never activate Doudive or take
// keyboard focus from the work the user is discussing.
- (void)positionAnswer:(NSRect)bar {
    NSPanel *panel=self.answerPanel;
    if (!panel) return;
    NSRect safe=NSInsetRect((self.floatingPanel.screen ?: NSScreen.mainScreen).visibleFrame,12,12);
    CGFloat w=NSWidth(panel.frame),h=NSHeight(panel.frame);
    CGFloat gap=self.bar.active?38:1;
    CGFloat x=MIN(MAX(NSMinX(safe),round(NSMidX(bar)-w/2)),NSMaxX(safe)-w);
    CGFloat below=NSMinY(bar)-gap-h, above=NSMaxY(bar)+gap;
    CGFloat y=below;
    if (y<NSMinY(safe)) y=above;
    if (y+h>NSMaxY(safe)) y=below;
    [panel setFrameOrigin:NSMakePoint(x,MIN(MAX(y,NSMinY(safe)),NSMaxY(safe)-h))];
}

- (void)dismissAnswer:(id)sender {
    (void)sender;
    NSPanel *panel=self.answerPanel;
    self.answerPanel=nil;
    [panel orderOut:nil];
}
- (void)scheduleAnswerAutoHideForVersion:(NSUInteger)version delay:(double)seconds {
    __weak typeof(self) weak=self;
    int64_t ns=(int64_t)(seconds * (double)NSEC_PER_SEC);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, ns), dispatch_get_main_queue(), ^{
        if (!weak || weak.answerVersion!=version || !weak.answerPanel) return;
        // Pause auto-hide while the user's cursor is hovering over the answer card (reading/copying).
        NSRect hot=NSInsetRect(weak.answerPanel.frame,-8,-8);
        if (NSPointInRect(NSEvent.mouseLocation, hot)) {
            [weak scheduleAnswerAutoHideForVersion:version delay:1.5];
            return;
        }
        NSPanel *panel=weak.answerPanel;
        [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx){
            ctx.duration=0.24;
            panel.animator.alphaValue=0.0;
        } completionHandler:^{
            if (weak && weak.answerVersion==version && weak.answerPanel==panel) {
                [weak dismissAnswer:nil];
            }
        }];
    });
}
- (void)copyAnswer:(NSButton *)sender {
    if (!self.lastAnswer.length) return;
    NSPasteboard *pb=NSPasteboard.generalPasteboard;
    [pb clearContents];
    NSString *visible=[self styledAnswer:self.lastAnswer].string;
    if ([pb setString:visible forType:NSPasteboardTypeString]) {
        sender.image=DDSymbol(@"checkmark",13,NSFontWeightMedium);
        sender.toolTip=@"已复制";
        NSUInteger v=++self.answerVersion;
        [self scheduleAnswerAutoHideForVersion:v delay:2.5];
    }
}
- (void)reopenAnswer:(id)sender {
    (void)sender;
    if (!self.lastAnswer.length) {
        doudive_overlay_tip("本次会话还没有可查看的回答");
        return;
    }
    [self.floatingPanel orderFrontRegardless];
    [self displayAnswer:self.lastAnswer];
}
// Style only paired inline emphasis. Never parse HTML, load attachments,
// make remote links actionable, or change code examples.
- (NSAttributedString *)styledAnswer:(NSString *)text {
    NSMutableParagraphStyle *p=[NSMutableParagraphStyle new];
    p.lineSpacing=3;
    p.paragraphSpacing=5;
    p.lineBreakMode=NSLineBreakByWordWrapping;
    NSMutableAttributedString *value=[[NSMutableAttributedString alloc] initWithString:text
        attributes:@{NSFontAttributeName:[NSFont systemFontOfSize:14],
            NSForegroundColorAttributeName:DDColor(DDInk), NSParagraphStyleAttributeName:p}];
    if (![text containsString:@"**"] || [text containsString:@"`"]) return value;
    static NSRegularExpression *emphasis;
    static dispatch_once_t once;
    dispatch_once(&once,^{
        emphasis=[NSRegularExpression regularExpressionWithPattern:@"(?<![*\\\\])[*]{2}([^*\r\n]{1,180})[*]{2}(?![*])" options:0 error:nil];
    });
    NSArray *pairs=[emphasis matchesInString:text options:0 range:NSMakeRange(0,text.length)];
    for (NSTextCheckingResult *hit in pairs.reverseObjectEnumerator) {
        NSRange label=[hit rangeAtIndex:1];
        [value addAttribute:NSFontAttributeName value:[NSFont systemFontOfSize:14 weight:NSFontWeightSemibold] range:label];
        [value deleteCharactersInRange:NSMakeRange(NSMaxRange(label),2)];
        [value deleteCharactersInRange:NSMakeRange(hit.range.location,2)];
    }
    return value;
}
- (void)displayAnswer:(NSString *)text {
    [self dismissAnswer:nil];
    NSUInteger version=++self.answerVersion;
    if (!text.length) return;
    self.lastAnswer=text;
    // Length-adaptive reading duration: short confirmations dismiss quickly (~3.5-5s),
    // longer explanations remain visible proportionally up to 16s (paused on hover).
    double autoHideSeconds=fmin(16.0, fmax(3.5, 2.8 + (double)text.length * 0.085));
    [self scheduleAnswerAutoHideForVersion:version delay:autoHideSeconds];
    if (self.confirmPanel.visible || !self.floatingPanel.visible) return;
    NSScreen *screen=self.floatingPanel.screen ?: NSScreen.mainScreen;
    CGFloat width=MIN(text.length>100?460:374, NSWidth(screen.visibleFrame)-32);
    CGFloat contentWidth=width-38;
    NSAttributedString *answer=[self styledAnswer:text];
    NSRect ink=[answer boundingRectWithSize:NSMakeSize(contentWidth-8,CGFLOAT_MAX)
        options:NSStringDrawingUsesLineFragmentOrigin|NSStringDrawingUsesFontLeading];
    CGFloat textHeight=MAX(24,ceil(NSHeight(ink))+7);
    CGFloat viewport=MIN(textHeight,MIN(340,floor(NSHeight(screen.visibleFrame)*.4)));
    NSRect frame=NSMakeRect(0,0,width,viewport+54);
    DoudiveFloatingPanel *panel=[[DoudiveFloatingPanel alloc]initWithContentRect:frame
        styleMask:NSWindowStyleMaskBorderless|NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.title=@"Doudive 回答";
    panel.becomesKeyOnlyIfNeeded=YES;
    panel.hidesOnDeactivate=NO;
    panel.level=NSFloatingWindowLevel+1;
    panel.opaque=NO;panel.backgroundColor=NSColor.clearColor;panel.hasShadow=YES;
    panel.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary;
    DDPane *body=[[DDPane alloc]initWithFrame:frame];
    body.radius=18;body.tint=DDColor(DDSurface);body.stroke=DDColor(DDBorder);
    DDIcon(body,@"text.bubble.fill",NSMakeRect(17,11,18,18),13,DDAccent());
    DDText(body,@"Doudive",NSMakeRect(41,8,width-129,23),12,NSFontWeightSemibold,DDMuted());
    for (NSInteger i=0;i<2;i++) {
        NSString *label=i?@"收起回答":@"复制回答";
        NSButton *button=[NSButton buttonWithImage:DDSymbol(i?@"xmark":@"doc.on.doc",13,NSFontWeightMedium)
            target:self action:i?@selector(dismissAnswer:):@selector(copyAnswer:)];
        button.frame=NSMakeRect(width-(i?38:68),6,28,27);
        button.bordered=NO;button.contentTintColor=DDMuted();button.toolTip=label;
        [button setAccessibilityLabel:label];[body addSubview:button];
    }
    NSScrollView *scroll=[[NSScrollView alloc]initWithFrame:NSMakeRect(15,38,width-26,viewport)];
    scroll.drawsBackground=NO;scroll.hasVerticalScroller=YES;scroll.autohidesScrollers=YES;
    scroll.scrollerStyle=NSScrollerStyleOverlay;
    NSTextView *value=[[NSTextView alloc]initWithFrame:NSMakeRect(0,0,contentWidth,textHeight)];
    value.editable=NO;value.selectable=YES;value.richText=NO;value.drawsBackground=NO;
    value.textContainer.lineFragmentPadding=3;
    value.textContainer.widthTracksTextView=YES;
    value.verticallyResizable=YES;
    value.autoresizingMask=NSViewWidthSizable;
    [value.textStorage setAttributedString:answer];
    [value setAccessibilityLabel:@"回答内容"];
    scroll.documentView=value;
    [body addSubview:scroll];
    panel.contentView=body;
    self.answerPanel=panel;
    [self positionAnswer:self.floatingPanel.frame];
    [panel orderFrontRegardless];
}
