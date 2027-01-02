// Native, non-activating and offscreen. The strings are a visual fixture.
// Count marks in the rendered left column, not entries in the source array.
static NSInteger renderedChecks(NSBitmapImageRep *image) {
    BOOL inside=NO;
    NSInteger count=0;
    for (NSInteger y=0; y<image.pixelsHigh; ++y) {
        BOOL green=NO;
        for (NSInteger x=34; x<66; ++x) {
            NSColor *pixel=[[image colorAtX:x y:y] colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
            if (pixel.alphaComponent>.9 && pixel.redComponent<.34 && pixel.greenComponent>.64) {
                green=YES;
                break;
            }
        }
        if (!inside && green) count++;
        inside=green;
    }
    return count;
}

// Call the owner of the installed tracking area with local NSEvents. No
// event is posted to the window server and the real pointer need not move.
static void cardHover(DDSkydivePlatterPanel *panel, BOOL entering) {
    NSTrackingArea *area=panel.hoverArea;
    NSTrackingAreaOptions flags=NSTrackingMouseEnteredAndExited|NSTrackingActiveAlways|NSTrackingInVisibleRect;
    require(area.owner==panel && (area.options & flags)==flags &&
            [panel.contentView.trackingAreas containsObject:area],@"card must track the whole visible surface");
    NSEvent *event=[NSEvent enterExitEventWithType:entering?NSEventTypeMouseEntered:NSEventTypeMouseExited
        location:NSMakePoint(12,12) modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
        windowNumber:panel.windowNumber context:nil eventNumber:1 trackingNumber:1 userData:NULL];
    require(event!=nil,@"local tracking event");
    if (entering) [area.owner mouseEntered:event]; else [area.owner mouseExited:event];
    // Allow AppKit's native fade, including the reduced-motion path.
    double until=CACurrentMediaTime()+.7;
    for (NSButton *button in @[panel.foldButton,panel.clipButton,panel.closeButton]) {
        CGFloat expected=entering ? 1 : 0;
        while (fabs(button.alphaValue-expected)>.01 && CACurrentMediaTime()<until)
            [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.01]];
        require(fabs(button.alphaValue-expected)<=.01,@"hover must affect all three controls");
    }
}

static void cardPress(DDSkydivePlatterPanel *panel, NSButton *button, SEL expected) {
    require(button.enabled && !button.hidden && button.alphaValue>.95 && button.target==panel &&
            button.action==expected,@"card control is not wired to its action");
    NSPoint middle=NSMakePoint(NSMidX(button.bounds),NSMidY(button.bounds));
    NSPoint p=[button convertPoint:middle toView:panel.contentView.superview];
    NSView *hit=[panel.contentView hitTest:p];
    require(hit==button || [hit isDescendantOf:button],@"another view intercepts the control");
    require([button sendAction:button.action to:button.target],@"card control failed to dispatch");
}

// Replay the native JSON bridge as well as the layout helper. The window
// is never ordered in this test, even for a completed streaming response.
static BOOL cardStream(NSDictionary *spec) {
    require(!testOrderMarkerWindow,@"card stream must stay hidden");
    NSMutableDictionary *element=[spec mutableCopy];
    element[@"id"]=@"answer";
    element[@"streaming"]=@YES;
    element[@"x2"]=@390;
    NSDictionary *batch=@{@"group_id":@"test-card-stream",@"elements":@[element]};
    submitMarks(batch);
    DDSkydivePlatterPanel *panel=gSkyElements[@"answer"].platterPanel;
    require(panel && !panel.visible,@"expected one hidden JSON result");
    CGFloat initialWidth=NSWidth(panel.frame);
    cardHover(panel,YES);
    cardPress(panel,panel.foldButton,@selector(onFoldTapped:));
    element[@"items"]=[spec[@"items"] arrayByAddingObject:@"补充 · 回放"];
    submitMarks(batch);
    element[@"streaming"]=@NO;
    element[@"x2"]=spec[@"x2"];
    submitMarks(batch);
    require(NSWidth(panel.frame)>initialWidth+90,@"settled content must not inherit the narrow preview width");
    require(gSkyElements[@"answer"].platterPanel==panel && panel.collapsed && panel.bodyScroll.hidden
            && [panel.copyableText hasSuffix:@"补充 · 回放"],@"stream settlement replaced or reopened a collapsed card");
    cardPress(panel,panel.closeButton,@selector(onCloseTapped:));
    submitMarks(batch);
    require(!gSkyElements[@"answer"],@"closed answer reappeared on a late fragment");
    submitMarks(@{@"group_id":@"next-card",@"elements":@[element]});
    require(gSkyElements[@"answer"].platterPanel && !gSkyElements[@"answer"].platterPanel.collapsed,
            @"a new answer inherited the previous collapse or dismissal");
    DDSkydivePlatterPanel *next=gSkyElements[@"answer"].platterPanel;
    panel.onDismiss(@"answer");
    BOOL owned=gSkyElements[@"answer"].platterPanel==next;
    if (!owned) submitMarks(@{@"group_id":@"third-card",@"elements":@[element]});
    next=gSkyElements[@"answer"].platterPanel;
    submitMarks(@{@"group_id":@"test-card-stream",@"clear":@YES,@"elements":@[element]});
    BOOL kept=next && gSkyElements[@"answer"].platterPanel==next;
    fprintf(stderr,"oldCloseIgnored=%d dismissedClearIgnored=%d\n",owned,kept);
    DDSkydiveClearAllNow();
    gSkyDismissed=nil;
    return owned && kept;
}

static CGFloat cardFont(NSAttributedString *text, NSString *token) {
    NSRange r=[text.string rangeOfString:token];
    require(r.location!=NSNotFound,@"missing card content");
    NSFont *face=[text attribute:NSFontAttributeName atIndex:r.location effectiveRange:nil];
    return face.pointSize;
}

static void readableCardChecks(void) {
    NSDictionary *api = @{
        @"kind": @"platter", @"x1": @160, @"y1": @100, @"x2": @740, @"y2": @425,
        @"title": @"Kimi-K3.2-Flash API 接入方式",
        @"subtitle": @"端点 `https://ark.cn-beijing.volces.com/api/v3/chat/completions`",
        @"body": @"• Model ID： `kimi-k3-2-flash-261221`\n• 走火山方舟 Chat Completions 接口\n• 控制台先创建 API Key，再带 Bearer 鉴权调用"
    };
    DDSkydivePlatterPanel *example = DDSkydiveBuildPlatter(api, @"example", 0, @"", 0, YES);
    [example.contentView layoutSubtreeIfNeeded];
    savePNG(capture(example.contentView,2),@"card-api");
    savePNG(capture(example.contentView,1),@"card-api-1x");
    NSAttributedString *text=example.bodyField.attributedStringValue;
    require(cardFont(example.headerField.attributedStringValue,@"接入方式")>=21 &&
            cardFont(text,@"端点")>=17 && cardFont(text,@"Model ID")>=18 && cardFont(text,@"kimi-k3")>=17,
            @"default title, subtitle, body and inline code must remain readable");
    require([text.string containsString:@"https://ark.cn-beijing.volces.com/api/v3/chat/completions"] &&
            ![text.string containsString:@"`"] &&
            [example.copyableText isEqual:[@[api[@"title"],api[@"subtitle"],api[@"body"]] componentsJoinedByString:@"\n"]],
            @"inline code styling should not replace literals or change copied source");
    require(!example.bodyScroll.hasVerticalScroller && NSHeight(example.bodyField.frame)<140 &&
            NSWidth(example.frame)>500 && NSWidth(example.frame)<=600, @"endpoint and three bullets should fit on four lines");
    require(NSMaxY(example.headerField.frame)<NSMinY(example.bodyScroll.frame) &&
            NSMaxX(example.headerField.frame)<NSMinX(example.clipButton.frame) &&
            NSWidth(example.closeButton.frame)>=28,@"text and the three buttons need separate space");
    NSAttributedString *literal=DDCardText(@"`**a** [[sf:star]]` / `unclosed",
        [NSFont systemFontOfSize:18], NSColor.whiteColor, YES);
    require([literal.string isEqual:@"**a** [[sf:star]] / `unclosed"],@"code and incomplete streaming syntax remain literal");
    NSMutableDictionary *narrow=[api mutableCopy];
    narrow[@"x2"]=@392;
    DDSkydiveLayoutPlatter(example,narrow,NO);
    require(NSWidth(example.frame)<=232 && NSHeight(example.frame)<=440 &&
            NSHeight(example.bodyField.frame)>145,@"narrow cards reflow at the same type size");
    savePNG(capture(example.contentView,2),@"card-narrow");
    narrow[@"title"]=[@"长标题测试" stringByPaddingToLength:180 withString:@"合成标题" startingAtIndex:0];
    DDSkydiveLayoutPlatter(example,narrow,NO);
    require(example.bodyScroll.hasVerticalScroller && [example.bodyField.stringValue hasPrefix:narrow[@"title"]] &&
            [example.bodyField.stringValue hasSuffix:@"鉴权调用"],@"oversized headings must scroll with the full content");
    NSAttributedString *attr=DDSkydiveBuildLabelAttributed(@{@"text":@"在这里查看详情"},NULL,NULL);
    NSSize size=DDSkydiveLabelSize(@{},attr);
    require(cardFont(attr,@"详情")>=16 && size.height>=44,@"spatial tags should not shrink");
    DDSkydiveLabelView *tag=[[DDSkydiveLabelView alloc] initWithFrame:NSMakeRect(0,0,size.width,size.height)];
    tag.attributed=attr;
    [example.contentView addSubview:tag];
    savePNG(capture(tag,2),@"card-tag");
    [example orderOut:nil];
}

static void cardChecks(void) {
    readableCardChecks();
    NSDictionary *spec = @{
        @"kind": @"platter", @"x1": @160, @"y1": @100, @"x2": @636, @"y2": @425,
        @"title": @"模型广场最新模型",
        @"items": @[@"Doubao-Seedance-2.6 · 视频生成", @"Doubao-Seed-Evolving · Coding&Agent",
                    @"Doubao-Seedream-5.5 · 图像生成", @"Doubao-Seed-2.2-turbo · 通用模型",
                    @"Coze-2.2-turbo · 企业增强", @"DeepSeek-V4.1-Flash · 混合推理"]
    };
    DDSkydivePlatterPanel *panel = DDSkydiveBuildPlatter(spec, @"items", 0, @"", 0, YES);
    [panel.contentView layoutSubtreeIfNeeded];
    NSBitmapImageRep *image=capture(panel.contentView,2);
    savePNG(image, @"card-list");
    require(renderedChecks(image)==6,@"last row and all six checkmarks must render");
    require(cardFont(panel.bodyField.attributedStringValue,@"企业增强")>=18,@"catalog rows must not shrink");
    require(!panel.bodyScroll.hasVerticalScroller,@"six short descriptions fit");
    require(!panel.foldButton.hidden && !panel.foldButton.alphaValue && !panel.clipButton.alphaValue && !panel.closeButton.alphaValue,@"quiet at rest");
    require(NSMaxX(panel.headerField.frame)<=NSMinX(panel.clipButton.frame),@"hover controls cannot overlap header");
    NSRect expanded=panel.frame;
    cardHover(panel,YES);
    savePNG(capture(panel.contentView,2),@"card-hover");
    cardPress(panel,panel.foldButton,@selector(onFoldTapped:));
    require(panel.collapsed && panel.bodyScroll.hidden && NSHeight(panel.frame)==52 && NSMaxY(panel.frame)==NSMaxY(expanded),@"fold keeps anchor");
    savePNG(capture(panel.contentView,2),@"card-fold");
    cardHover(panel,NO);
    NSMutableDictionary *update=[spec mutableCopy];
    update[@"items"]=[spec[@"items"] arrayByAddingObject:@"补充 · 回放"];
    DDSkydiveLayoutPlatter(panel,update,YES);
    require(panel.collapsed && panel.bodyScroll.hidden,@"stream update must not reopen the card");
    cardHover(panel,YES);
    testAnswerPasteboard=[NSPasteboard pasteboardWithUniqueName];
    cardPress(panel,panel.clipButton,@selector(onCopyTapped:));
    NSString *copy=[testAnswerPasteboard stringForType:NSPasteboardTypeString];
    [testAnswerPasteboard releaseGlobally];
    testAnswerPasteboard=nil;
    NSArray *expected=[@[spec[@"title"]] arrayByAddingObjectsFromArray:update[@"items"]];
    require([copy isEqual:[expected componentsJoinedByString:@"\n"]],@"copy while collapsed includes all plain text");
    cardPress(panel,panel.foldButton,@selector(onFoldTapped:));
    require(!panel.collapsed && !panel.bodyScroll.hidden && NSHeight(panel.frame)>NSHeight(expanded),@"reopen shows latest rows");
    NSMutableArray *longList=[NSMutableArray array];
    for(int i=0;i<35;i++) [longList addObject:[NSString stringWithFormat:@"第 %d 项 · 用于测试多行排版和滚动的合成内容，窗口不能遮住下方操作",i]];
    update[@"items"]=longList;
    DDSkydiveLayoutPlatter(panel,update,NO);
    require(panel.bodyScroll.hasVerticalScroller && NSHeight(panel.bodyField.frame)>NSHeight(panel.bodyScroll.frame) && NSHeight(panel.frame)<=440,@"long cards scroll");
    [panel.bodyField scrollRectToVisible:NSMakeRect(0,NSHeight(panel.bodyField.frame)-4,4,4)];
    require(NSMaxY(panel.bodyScroll.documentVisibleRect)>=NSHeight(panel.bodyField.frame)-4,@"last row reachable");
    testAnswerPasteboard=[NSPasteboard pasteboardWithUniqueName];
    cardPress(panel,panel.clipButton,@selector(onCopyTapped:));
    NSString *allRows=[testAnswerPasteboard stringForType:NSPasteboardTypeString];
    [testAnswerPasteboard releaseGlobally];
    testAnswerPasteboard=nil;
    NSArray *full=[@[spec[@"title"]] arrayByAddingObjectsFromArray:longList];
    require([allRows isEqual:[full componentsJoinedByString:@"\n"]] && [panel.clipButton.toolTip isEqual:@"已复制"],
            @"copy must include all 35 rows in order");
    cardPress(panel,panel.clipButton,@selector(onCopyTapped:)); // nil simulates an unavailable pasteboard
    BOOL honestCopy=[panel.clipButton.toolTip containsString:@"失败"]
        && [panel.clipButton.accessibilityLabel containsString:@"失败"];
    testAnswerPasteboard=[NSPasteboard pasteboardWithUniqueName];
    cardPress(panel,panel.clipButton,@selector(onCopyTapped:));
    require([panel.clipButton.toolTip isEqual:@"已复制"] &&
        [[testAnswerPasteboard stringForType:NSPasteboardTypeString] isEqual:allRows],@"copy can recover");
    [testAnswerPasteboard releaseGlobally];
    testAnswerPasteboard=nil;
    [update removeObjectForKey:@"title"];
    update[@"items"]=@[@"[ ] 待确认 · 模拟操作",@"未完成 · 网络中断"];
    DDSkydiveLayoutPlatter(panel,update,NO);
    require(renderedChecks(capture(panel.contentView,2))==0,@"a pending operation never receives a green checkmark");
    for (NSString *state in @[@"待审核", @"未保存", @"暂未核实", @"已拦截", @"blocked", @"not verified"]) {
        update[@"items"]=@[[state stringByAppendingString:@" · 模拟任务"],@"合成记录 · 只读"];
        DDSkydiveLayoutPlatter(panel,update,NO);
        require(renderedChecks(capture(panel.contentView,2))==0,@"unknown results must not look complete");
    }
    update[@"items"]=@[@"[x] 已完成",@"[ ] 待确认"];
    DDSkydiveLayoutPlatter(panel,update,NO);
    require(renderedChecks(capture(panel.contentView,2))==1,@"keep the completed row distinct from the pending one");
    NSMutableArray *falseChecks=[NSMutableArray array];
    for (NSString *state in @[@"未测", @"未知", @"无法核实", @"需确认", @"权限不足", @"未获授权", @"[x] 未完成", @"not tested"]) {
        update[@"items"]=@[[state stringByAppendingString:@" · 模拟任务"],@"合成记录 · 只读"];
        DDSkydiveLayoutPlatter(panel,update,NO);
        if (renderedChecks(capture(panel.contentView,2))) [falseChecks addObject:state];
    }
    cardPress(panel,panel.foldButton,@selector(onFoldTapped:));
    require(!panel.headerField.hidden && panel.headerField.stringValue.length,@"titleless card has a folded label");
    cardPress(panel,panel.foldButton,@selector(onFoldTapped:));
    require(panel.headerField.hidden,@"expanded titleless card has no invented header");
    DDSkydiveLayoutPlatter(panel,spec,NO);
    DDSkydiveElementRecord *card=[DDSkydiveElementRecord new], *linked=[DDSkydiveElementRecord new], *other=[DDSkydiveElementRecord new];
    card.elementId=@"items"; card.drawGroup=@"same"; card.platterPanel=panel;
    linked.elementId=@"marker"; linked.drawGroup=@"same";
    other.elementId=@"other"; other.drawGroup=@"separate";
    gSkyElements=[@{card.elementId:card,linked.elementId:linked,other.elementId:other} mutableCopy];
    cardPress(panel,panel.closeButton,@selector(onCloseTapped:));
    require(gSkyElements.count==1 && gSkyElements[other.elementId]==other,@"only linked marks are dismissed");
    DDSkydiveClearAllNow();
    gSkyDismissed=nil;
    require(!panel.visible && !panel.canBecomeKeyWindow && !panel.canBecomeMainWindow,@"no focus theft");
    printf("native list %.1fx%.1f pt\n", NSWidth(panel.frame), NSHeight(panel.frame));
    [panel orderOut:nil];
    BOOL isolated=cardStream(spec);
    fprintf(stderr,"stream=1 longCopy=1 rejectedCopy=%d falseChecks=%s\n",
        honestCopy,[falseChecks componentsJoinedByString:@"/"].UTF8String);
    require(isolated && honestCopy && !falseChecks.count,@"unverified state or failed copy looks successful");
    printf("native card checks, tracking enter/exit, hit testing, button actions, collapse, copy, streaming, overflow, pending and close PASS\n");
}
