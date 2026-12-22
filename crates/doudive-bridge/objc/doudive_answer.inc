// A response is selectable rich text rendered natively via AppKit.
// Never parse HTML, load remote attachments, or make links auto-executable.
- (void)positionAnswer:(NSRect)bar {
    NSPanel *panel=self.answerPanel;
    if (!panel) return;
    NSRect safe=NSInsetRect((self.floatingPanel.screen ?: NSScreen.mainScreen).visibleFrame,12,12);
    CGFloat w=NSWidth(panel.frame),h=NSHeight(panel.frame);
    CGFloat gap=self.bar.active?38:4;
    CGFloat x=MIN(MAX(NSMinX(safe),round(NSMidX(bar)-w/2)),NSMaxX(safe)-w);
    CGFloat below=NSMinY(bar)-gap-h, above=NSMaxY(bar)+gap;
    CGFloat y=below;
    if (y<NSMinY(safe)) y=above;
    if (y+h>NSMaxY(safe)) y=below;
    [panel setFrameOrigin:NSMakePoint(x,MIN(MAX(y,NSMinY(safe)),NSMaxY(safe)-h))];
}

- (void)dismissAnswer:(id)sender {
    (void)sender;
    [self.answerProgressTimer invalidate];
    self.answerProgressTimer=nil;
    self.answerProgressFill=nil;
    NSPanel *panel=self.answerPanel;
    self.answerPanel=nil;
    [panel orderOut:nil];
}
- (void)scheduleAnswerAutoHideForVersion:(NSUInteger)version delay:(double)seconds {
    [self.answerProgressTimer invalidate];
    self.answerProgressTimer=nil;
    self.answerAutoHideTotal=MAX(1.0, seconds);
    self.answerAutoHideRemaining=self.answerAutoHideTotal;
    __weak typeof(self) weak=self;
    self.answerProgressTimer=[NSTimer scheduledTimerWithTimeInterval:0.2 repeats:YES block:^(NSTimer *timer) {
        __strong typeof(self) s=weak;
        if (!s || s.answerVersion!=version || !s.answerPanel) {
            [timer invalidate];
            return;
        }
        NSRect hot=NSInsetRect(s.answerPanel.frame,-8,-8);
        BOOL hovered=NSPointInRect(NSEvent.mouseLocation, hot);
        if (!hovered) {
            s.answerAutoHideRemaining=MAX(0.0, s.answerAutoHideRemaining - 0.2);
        }
        if (s.answerProgressFill && s.answerProgressFill.superview) {
            CGFloat totalW=NSWidth(s.answerProgressFill.superview.bounds);
            CGFloat ratio=s.answerAutoHideTotal > 0 ? (s.answerAutoHideRemaining / s.answerAutoHideTotal) : 0;
            NSRect pf=s.answerProgressFill.frame;
            pf.size.width=round(totalW * MIN(1.0, MAX(0.0, ratio)));
            s.answerProgressFill.frame=pf;
            s.answerProgressFill.alphaValue=hovered ? 1.0 : 0.68;
        }
        if (s.answerAutoHideRemaining <= 0.01) {
            [timer invalidate];
            s.answerProgressTimer=nil;
            NSPanel *panel=s.answerPanel;
            [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx){
                ctx.duration=0.22;
                panel.animator.alphaValue=0.0;
            } completionHandler:^{
                if (s && s.answerVersion==version && s.answerPanel==panel) {
                    [s dismissAnswer:nil];
                }
            }];
        }
    }];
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

// Inline Markdown formatter for a single logical line (outside fenced code blocks).
// Renders `inline code` pills, **bold**, and readable [label](url) links cleanly.
static NSMutableAttributedString *DDStyleInlineMarkdown(NSString *line, NSFont *baseFont, NSColor *baseColor, NSParagraphStyle *para) {
    static NSRegularExpression *inlineCodeRe, *boldRe, *linkRe;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        inlineCodeRe=[NSRegularExpression regularExpressionWithPattern:@"`([^`\r\n]{1,240})`" options:0 error:nil];
        boldRe=[NSRegularExpression regularExpressionWithPattern:@"(?<![*\\\\])[*]{2}([^*\r\n]{1,180})[*]{2}(?![*])" options:0 error:nil];
        linkRe=[NSRegularExpression regularExpressionWithPattern:@"\\[([^\\]\r\n]{1,120})\\]\\((https?://[^)\\s]{1,240})\\)" options:0 error:nil];
    });
    NSDictionary *baseAttrs=@{
        NSFontAttributeName: baseFont,
        NSForegroundColorAttributeName: baseColor,
        NSParagraphStyleAttributeName: para
    };
    NSDictionary *codeAttrs=@{
        NSFontAttributeName: [NSFont monospacedSystemFontOfSize:MAX(11.5, baseFont.pointSize - 1.0) weight:NSFontWeightRegular],
        NSForegroundColorAttributeName: DDColor(DDInk),
        NSBackgroundColorAttributeName: DDColor(DDControl),
        NSParagraphStyleAttributeName: para
    };
    NSFont *boldFont=[NSFont systemFontOfSize:baseFont.pointSize weight:NSFontWeightSemibold];

    // Split on inline code spans first so `**foo**` inside code stays literal.
    NSMutableAttributedString *out=[[NSMutableAttributedString alloc] init];
    NSArray<NSTextCheckingResult *> *codes=[inlineCodeRe matchesInString:line options:0 range:NSMakeRange(0, line.length)];
    NSUInteger cursor=0;

    void (^appendProse)(NSString *) = ^(NSString *seg) {
        if (!seg.length) return;
        NSMutableAttributedString *part=[[NSMutableAttributedString alloc] initWithString:seg attributes:baseAttrs];
        NSArray<NSTextCheckingResult *> *links=[linkRe matchesInString:part.string options:0 range:NSMakeRange(0, part.length)];
        for (NSTextCheckingResult *hit in links.reverseObjectEnumerator) {
            NSString *label=[part.string substringWithRange:[hit rangeAtIndex:1]];
            NSAttributedString *styledLabel=[[NSAttributedString alloc] initWithString:label attributes:@{
                NSFontAttributeName: [NSFont systemFontOfSize:baseFont.pointSize weight:NSFontWeightMedium],
                NSForegroundColorAttributeName: DDAccent(),
                NSParagraphStyleAttributeName: para
            }];
            [part replaceCharactersInRange:hit.range withAttributedString:styledLabel];
        }
        NSArray<NSTextCheckingResult *> *bolds=[boldRe matchesInString:part.string options:0 range:NSMakeRange(0, part.length)];
        for (NSTextCheckingResult *hit in bolds.reverseObjectEnumerator) {
            NSRange inner=[hit rangeAtIndex:1];
            [part addAttribute:NSFontAttributeName value:boldFont range:inner];
            [part deleteCharactersInRange:NSMakeRange(NSMaxRange(inner), 2)];
            [part deleteCharactersInRange:NSMakeRange(hit.range.location, 2)];
        }
        [out appendAttributedString:part];
    };

    for (NSTextCheckingResult *hit in codes) {
        if (hit.range.location > cursor) {
            appendProse([line substringWithRange:NSMakeRange(cursor, hit.range.location - cursor)]);
        }
        NSString *code=[line substringWithRange:[hit rangeAtIndex:1]];
        NSString *padded=[NSString stringWithFormat:@" %@ ", code];
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:padded attributes:codeAttrs]];
        cursor=NSMaxRange(hit.range);
    }
    if (cursor < line.length) {
        appendProse([line substringFromIndex:cursor]);
    }
    return out;
}

// Structured native Markdown renderer: headings, bullets, numbered lists,
// inline code pills, fenced code blocks, and bold emphasis. Safe & theme-aware.
- (NSAttributedString *)styledAnswer:(NSString *)text {
    NSString *clean=[[text ?: @"" stringByReplacingOccurrencesOfString:@"\r\n" withString:@"\n"]
        stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!clean.length) return [[NSAttributedString alloc] initWithString:@""];

    static NSRegularExpression *headingRe, *bulletRe, *orderedRe;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        headingRe=[NSRegularExpression regularExpressionWithPattern:@"^#{1,4}\\s+(.+)$" options:0 error:nil];
        bulletRe=[NSRegularExpression regularExpressionWithPattern:@"^(\\s*)[-*•]\\s+(.+)$" options:0 error:nil];
        orderedRe=[NSRegularExpression regularExpressionWithPattern:@"^(\\s*)(\\d+[\\.、])\\s*(.+)$" options:0 error:nil];
    });

    NSFont *bodyFont=[NSFont systemFontOfSize:13.5 weight:NSFontWeightRegular];
    NSFont *headingFont=[NSFont systemFontOfSize:14.5 weight:NSFontWeightSemibold];
    NSFont *codeBlockFont=[NSFont monospacedSystemFontOfSize:12.0 weight:NSFontWeightRegular];
    NSColor *ink=DDColor(DDInk);
    NSColor *accent=DDAccent();
    NSColor *codeBg=DDColor(DDInset);

    NSMutableParagraphStyle *bodyPara=[NSMutableParagraphStyle new];
    bodyPara.lineSpacing=5.5;
    bodyPara.paragraphSpacing=7.5;
    bodyPara.lineBreakMode=NSLineBreakByWordWrapping;

    NSMutableParagraphStyle *headingPara=[NSMutableParagraphStyle new];
    headingPara.lineSpacing=4.0;
    headingPara.paragraphSpacingBefore=6.0;
    headingPara.paragraphSpacing=4.5;
    headingPara.lineBreakMode=NSLineBreakByWordWrapping;

    NSMutableParagraphStyle *codePara=[NSMutableParagraphStyle new];
    codePara.lineSpacing=3.5;
    codePara.paragraphSpacing=3.0;
    codePara.firstLineHeadIndent=10.0;
    codePara.headIndent=10.0;
    codePara.tailIndent=-8.0;
    codePara.lineBreakMode=NSLineBreakByCharWrapping;

    NSArray<NSString *> *lines=[clean componentsSeparatedByString:@"\n"];
    NSMutableAttributedString *result=[[NSMutableAttributedString alloc] init];
    BOOL inCodeBlock=NO;
    BOOL hasContent=NO;
    BOOL pendingGap=NO;

    for (NSString *rawLine in lines) {
        NSString *trimmed=[rawLine stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
        if ([trimmed hasPrefix:@"```"]) {
            inCodeBlock=!inCodeBlock;
            if (!inCodeBlock && hasContent) pendingGap=YES;
            continue;
        }
        if (inCodeBlock) {
            if (hasContent) {
                [result appendAttributedString:[[NSAttributedString alloc] initWithString:(pendingGap ? @"\n\n" : @"\n") attributes:@{
                    NSFontAttributeName: [NSFont systemFontOfSize:(pendingGap ? 5.0 : 12.0)],
                    NSParagraphStyleAttributeName: codePara
                }]];
            }
            NSString *codeLine=rawLine.length ? rawLine : @" ";
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:codeLine attributes:@{
                NSFontAttributeName: codeBlockFont,
                NSForegroundColorAttributeName: ink,
                NSBackgroundColorAttributeName: codeBg,
                NSParagraphStyleAttributeName: codePara
            }]];
            hasContent=YES;
            pendingGap=NO;
            continue;
        }
        if (!trimmed.length) {
            if (hasContent) pendingGap=YES;
            continue;
        }

        if (hasContent) {
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:(pendingGap ? @"\n\n" : @"\n") attributes:@{
                NSFontAttributeName: [NSFont systemFontOfSize:(pendingGap ? 6.0 : 13.5)],
                NSParagraphStyleAttributeName: bodyPara
            }]];
        }
        pendingGap=NO;

        NSRange fullRange=NSMakeRange(0, rawLine.length);
        NSTextCheckingResult *hMatch=[headingRe firstMatchInString:trimmed options:0 range:NSMakeRange(0, trimmed.length)];
        NSTextCheckingResult *bMatch=hMatch ? nil : [bulletRe firstMatchInString:rawLine options:0 range:fullRange];
        NSTextCheckingResult *oMatch=(hMatch || bMatch) ? nil : [orderedRe firstMatchInString:rawLine options:0 range:fullRange];

        if (hMatch) {
            NSString *title=[trimmed substringWithRange:[hMatch rangeAtIndex:1]];
            [result appendAttributedString:DDStyleInlineMarkdown(title, headingFont, ink, headingPara)];
        } else if (bMatch) {
            NSUInteger spaces=[bMatch rangeAtIndex:1].length;
            CGFloat level=MIN(2.0, floor((CGFloat)spaces / 2.0));
            NSMutableParagraphStyle *listPara=[NSMutableParagraphStyle new];
            listPara.lineSpacing=5.0;
            listPara.paragraphSpacing=5.0;
            listPara.firstLineHeadIndent=4.0 + level * 12.0;
            listPara.headIndent=16.0 + level * 12.0;
            listPara.lineBreakMode=NSLineBreakByWordWrapping;
            NSString *item=[rawLine substringWithRange:[bMatch rangeAtIndex:2]];
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:@"• " attributes:@{
                NSFontAttributeName: [NSFont systemFontOfSize:13.5 weight:NSFontWeightBold],
                NSForegroundColorAttributeName: accent,
                NSParagraphStyleAttributeName: listPara
            }]];
            [result appendAttributedString:DDStyleInlineMarkdown(item, bodyFont, ink, listPara)];
        } else if (oMatch) {
            NSUInteger spaces=[oMatch rangeAtIndex:1].length;
            CGFloat level=MIN(2.0, floor((CGFloat)spaces / 2.0));
            NSString *marker=[rawLine substringWithRange:[oMatch rangeAtIndex:2]];
            NSString *item=[rawLine substringWithRange:[oMatch rangeAtIndex:3]];
            NSMutableParagraphStyle *numPara=[NSMutableParagraphStyle new];
            numPara.lineSpacing=5.0;
            numPara.paragraphSpacing=5.5;
            numPara.firstLineHeadIndent=2.0 + level * 12.0;
            numPara.headIndent=22.0 + level * 12.0;
            numPara.lineBreakMode=NSLineBreakByWordWrapping;
            NSString *prefix=[marker hasSuffix:@"、"] ? marker : [marker stringByAppendingString:@" "];
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:prefix attributes:@{
                NSFontAttributeName: [NSFont monospacedDigitSystemFontOfSize:13.0 weight:NSFontWeightSemibold],
                NSForegroundColorAttributeName: accent,
                NSParagraphStyleAttributeName: numPara
            }]];
            [result appendAttributedString:DDStyleInlineMarkdown(item, bodyFont, ink, numPara)];
        } else {
            [result appendAttributedString:DDStyleInlineMarkdown(trimmed, bodyFont, ink, bodyPara)];
        }
        hasContent=YES;
    }

    return result;
}

- (void)displayAnswer:(NSString *)text {
    [self dismissAnswer:nil];
    NSUInteger version=++self.answerVersion;
    if (!text.length) return;
    self.lastAnswer=text;
    // Length-adaptive reading duration: short replies fade quickly (~4-6s),
    // structured/longer answers stay readable up to 22s (always paused on hover).
    double autoHideSeconds=fmin(22.0, fmax(4.0, 3.2 + (double)text.length * 0.095));
    if (self.confirmPanel.visible || !self.floatingPanel.visible) return;
    NSScreen *screen=self.floatingPanel.screen ?: NSScreen.mainScreen;
    BOOL structured=[text containsString:@"\n"] || text.length > 75;
    CGFloat width=MIN(structured ? 520 : 396, NSWidth(screen.visibleFrame) - 32);
    CGFloat contentWidth=width - 42;
    NSAttributedString *answer=[self styledAnswer:text];
    NSRect ink=[answer boundingRectWithSize:NSMakeSize(contentWidth - 8, CGFLOAT_MAX)
        options:NSStringDrawingUsesLineFragmentOrigin|NSStringDrawingUsesFontLeading];
    CGFloat textHeight=MAX(28, ceil(NSHeight(ink)) + 20);
    CGFloat viewport=MIN(textHeight, MIN(420, floor(NSHeight(screen.visibleFrame) * 0.48)));
    CGFloat headerH=40;
    NSRect frame=NSMakeRect(0, 0, width, headerH + viewport + 16);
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
    [body addSubview:[[DDLogoView alloc] initWithFrame:NSMakeRect(16,10,20,20)]];
    NSString *headerTitle=text.length > 45 ? @"Doudive  ·  悬停暂停收起" : @"Doudive";
    DDText(body,headerTitle,NSMakeRect(43,9,width-126,22),12.5,NSFontWeightSemibold,DDColor(DDInk));
    for (NSInteger i=0;i<2;i++) {
        NSString *label=i?@"收起回答":@"复制回答";
        NSButton *button=[NSButton buttonWithImage:DDSymbol(i?@"xmark":@"doc.on.doc",13,NSFontWeightMedium)
            target:self action:i?@selector(dismissAnswer:):@selector(copyAnswer:)];
        button.frame=NSMakeRect(width-(i?38:68),6.5,28,27);
        button.bordered=NO;button.contentTintColor=DDMuted();button.toolTip=label;
        [button setAccessibilityLabel:label];[body addSubview:button];
    }
    DDDivider(body, headerH - 1);
    NSScrollView *scroll=[[NSScrollView alloc]initWithFrame:NSMakeRect(16, headerH + 6, width - 28, viewport)];
    scroll.drawsBackground=NO;scroll.hasVerticalScroller=YES;scroll.autohidesScrollers=YES;
    scroll.scrollerStyle=NSScrollerStyleOverlay;
    NSTextView *value=[[NSTextView alloc]initWithFrame:NSMakeRect(0, 0, contentWidth, textHeight)];
    value.editable=NO;value.selectable=YES;value.richText=YES;value.drawsBackground=NO;
    value.textContainerInset=NSMakeSize(2, 6);
    value.textContainer.lineFragmentPadding=4;
    value.textContainer.widthTracksTextView=YES;
    value.verticallyResizable=YES;
    value.autoresizingMask=NSViewWidthSizable;
    [value.textStorage setAttributedString:answer];
    [value setAccessibilityLabel:@"回答内容"];
    scroll.documentView=value;
    [body addSubview:scroll];
    DDPane *progressTrack=DDPanel(body,NSMakeRect(18,NSHeight(frame)-4,width-36,2),DDColor(DDSeparator),1);
    DDPane *progressFill=DDPanel(progressTrack,progressTrack.bounds,DDColor(DDBrandLight),1);
    progressFill.alphaValue=0.68;
    self.answerProgressFill=progressFill;
    panel.contentView=body;
    self.answerPanel=panel;
    [self positionAnswer:self.floatingPanel.frame];
    [panel orderFrontRegardless];
    [self scheduleAnswerAutoHideForVersion:version delay:autoHideSeconds];
}
