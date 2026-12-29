// Included inside DoudiveUIController. Appearance and shortcut preferences
// are local to AppKit. Operational settings continue to use Rust callbacks.
- (void)setupSettingsWindow {
    NSWindow *w=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,824,568)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable|NSWindowStyleMaskFullSizeContentView
        backing:NSBackingStoreBuffered defer:NO];
    w.title=@"Doudive 设置"; w.titleVisibility=NSWindowTitleHidden;
    w.titlebarAppearsTransparent=YES; w.releasedWhenClosed=NO;
    w.movableByWindowBackground=YES; w.tabbingMode=NSWindowTabbingModeDisallowed;
    [w center]; self.settingsWindow=w;
    DDPane *root=[[DDPane alloc]initWithFrame:NSMakeRect(0,0,824,568)];
    root.tint=DDColor(DDCanvas); w.contentView=root;
    DDPane *side=DDPanel(root,NSMakeRect(0,0,188,568),DDColor(DDSidebar),0);
    DDPanel(root,NSMakeRect(187,0,1,568),DDColor(DDBorder),0);
    [side addSubview:[[DDLogoView alloc] initWithFrame:NSMakeRect(19,47,38,38)]];
    DDText(side,@"Doudive",NSMakeRect(63,47,83,38),18,NSFontWeightBold,nil);
    NSString *version=[NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleShortVersionString"];
    DDText(side,version.length?version:@"开发版",NSMakeRect(143,47,42,38),10.5,NSFontWeightMedium,DDMuted());
    NSArray *labels=@[@"通用",@"模型与连接",@"语音与画面",@"隐私与权限",@"运行记录",@"外观",@"记忆"];
    NSArray *symbols=@[@"slider.horizontal.3",@"cpu",@"waveform",@"hand.raised",@"chart.xyaxis.line",@"paintpalette",@"brain"];
    NSMutableArray *nav=[NSMutableArray array];
    for(NSInteger i=0;i<(NSInteger)labels.count;i++){
        // Keep the original 0..5 tab IDs intact for shortcuts and the desktop-check fixture;
        // standalone Memory page sits cleanly at tag = 6 right below Appearance.
        CGFloat y;
        if (i == 4) y = 396;
        else if (i == 5) y = 113 + 4 * 43;
        else if (i == 6) y = 113 + 5 * 43;
        else y = 113 + i * 43;
        DDNavButton *b=[[DDNavButton alloc]initWithFrame:NSMakeRect(12,y,163,38)];
        b.tag=i; b.title=@"";b.bordered=NO;b.target=self;b.action=@selector(onPage:);
        b.glyph=DDIcon(b,symbols[i],NSMakeRect(11,7,24,24),15,DDMuted());
        b.caption=DDText(b,labels[i],NSMakeRect(44,9,113,20),13,NSFontWeightMedium,nil);
        [b setAccessibilityLabel:labels[i]];[side addSubview:b];[nav addObject:b];
    }
    DDDivider(side,381);
    self.navItems=nav;
    self.readyDot=DDIcon(side,@"circle.fill",NSMakeRect(24,523,12,14),8,DDMuted());
    self.readyLabel=DDText(side,@"检查状态",NSMakeRect(42,519,133,22),12,NSFontWeightMedium,DDMuted());
    NSTabView *tabs=[[NSTabView alloc]initWithFrame:NSMakeRect(188,0,636,568)];
    tabs.tabViewType=NSNoTabsNoBorder;tabs.drawsBackground=NO;
    [root addSubview:tabs];self.tabs=tabs;
    [self buildGeneralPage];[self buildModelPage];[self buildVoicePage];[self buildPermissionPage];[self buildLogPage];[self buildAppearancePage];[self buildMemoryPage];
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(themeChanged:) name:DDThemeDidChange object:nil];
    [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self selector:@selector(motionChanged:)
        name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    [self selectPage:0]; [self updateSettingsLabels];
}

- (void)motionChanged:(NSNotification *)note {
    self.previewButton.enabled=!DDReducedMotion();
    if(DDReducedMotion())[self.preview stop];
}
- (void)selectPage:(NSInteger)page {
    if (page<0 || page>=self.tabs.numberOfTabViewItems)return;
    [self.settingsWindow makeFirstResponder:nil];
    [self.tabs selectTabViewItemAtIndex:page];
    for(DDNavButton *b in self.navItems)b.selected=(b.tag==page);
}
- (void)onPage:(NSButton *)b {[self selectPage:b.tag];}
- (void)showModelPage:(id)sender {
    [self selectPage:1];
    [self.settingsWindow makeKeyAndOrderFront:nil];
    atomic_store_explicit(&gSettingsVisible, true, memory_order_release);
    [self flushPendingLogs];
    [NSApp activateIgnoringOtherApps:YES];
}
- (DDPane *)addPage:(NSString *)title subtitle:(NSString *)detail {
    DDPane *panel=[[DDPane alloc]initWithFrame:NSMakeRect(0,0,636,568)];
    NSTabViewItem *item=[[NSTabViewItem alloc]initWithIdentifier:title];
    item.label=title; item.view=panel; [self.tabs addTabViewItem:item];
    DDText(panel,title,NSMakeRect(32,33,430,34),23,NSFontWeightBold,nil);
    DDText(panel,detail,NSMakeRect(32,72,568,22),12.5,NSFontWeightRegular,DDMuted());
    return panel;
}
- (NSButton *)button:(NSString *)label in:(NSView *)p frame:(NSRect)frame action:(SEL)action {
    DDButton *b=[[DDButton alloc] initWithFrame:frame];
    b.title=label ?: @""; b.target=self; b.action=action;
    b.font=[NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    [p addSubview:b];
    return b;
}
- (NSSegmentedControl *)segments:(NSArray *)choices label:(NSString*)label in:(NSView *)parent frame:(NSRect)frame {
    NSSegmentedControl *s=[DDSegments segmentedControlWithLabels:choices trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(onSettingsChanged:)];
    s.segmentStyle=NSSegmentStyleRounded;s.frame=frame;s.font=[NSFont systemFontOfSize:12];
    for(NSInteger i=0;i<(NSInteger)choices.count;i++) [s setWidth:frame.size.width/choices.count forSegment:i];
    [s setAccessibilityLabel:label];s.selectedSegment=0;[parent addSubview:s];return s;
}
- (NSPopUpButton *)picker:(NSArray *)choices label:(NSString*)label in:(NSView *)parent y:(CGFloat)y {
    DDPopUpButton *pop=[[DDPopUpButton alloc] initWithFrame:NSMakeRect(304,y,248,30) pullsDown:NO];
    [pop addItemsWithTitles:choices];pop.font=[NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    [pop setAccessibilityLabel:label];pop.target=self;pop.action=@selector(onSettingsChanged:);
    [parent addSubview:pop];return pop;
}
- (DDToggle *)toggle:(NSString *)label detail:(NSString *)note in:(NSView *)parent y:(CGFloat)y rowHeight:(CGFloat)rowH {
    CGFloat top=y+floor((rowH-(note.length?39:21))/2);
    DDText(parent,label,NSMakeRect(20,top,476,21),13,NSFontWeightMedium,nil);
    if(note.length) DDText(parent,note,NSMakeRect(20,top+21,476,18),11.5,NSFontWeightRegular,DDMuted());
    DDToggle *s=[[DDToggle alloc] initWithFrame:NSMakeRect(512,y+round((rowH-26)/2),40,26)];
    s.target=self;s.action=@selector(onSettingsChanged:);[s setAccessibilityLabel:label];
    [parent addSubview:s];return s;
}
- (DDToggle *)toggle:(NSString *)label detail:(NSString *)note in:(NSView *)parent y:(CGFloat)y {
    return [self toggle:label detail:note in:parent y:y rowHeight:64];
}
- (NSTextField *)entry:(NSString*)prompt label:(NSString *)label in:(NSView*)p frame:(NSRect)rect secret:(BOOL)secret {
    DDEntryPanel *border=[[DDEntryPanel alloc] initWithFrame:rect];
    border.tint=DDColor(DDInset); border.radius=8;
    border.stroke=DDColor(DDBorder); [p addSubview:border];
    NSTextField *field=secret?[NSSecureTextField new]:[NSTextField new];
    field.frame=NSMakeRect(9,0,rect.size.width-18,rect.size.height);
    field.placeholderString=prompt;field.font=[NSFont systemFontOfSize:12.5];
    field.textColor=DDColor(DDInk);field.drawsBackground=NO;field.bordered=NO;
    field.focusRingType=NSFocusRingTypeNone;field.target=self;field.delegate=self;
    field.usesSingleLineMode=YES;field.cell.scrollable=YES;
    border.field=field; [border layoutField];
    [field setAccessibilityLabel:label];[border addSubview:field];return field;
}
- (void)controlTextDidBeginEditing:(NSNotification *)note {
    DDEntryPanel *border=(DDEntryPanel *)[note.object superview];
    border.stroke=DDAccent(); [border setNeedsDisplay:YES];
}
- (void)controlTextDidChange:(NSNotification *)note {
    (void)note;
}
- (void)controlTextDidEndEditing:(NSNotification *)note {
    DDEntryPanel *border=(DDEntryPanel *)[note.object superview];
    if ([border isKindOfClass:DDEntryPanel.class]) {
        border.stroke=DDColor(DDBorder); [border setNeedsDisplay:YES];
    }
    if (note.object==self.openaiBaseUrlField || note.object==self.arkFastEpField) [self onSettingsChanged:note.object];
}
- (void)textDidEndEditing:(NSNotification *)note {
    if (note.object == self.customPromptView) {
        [self onSettingsChanged:self.customPromptView];
    }
}

- (void)buildGeneralPage {
    DDPane *page=[self addPage:@"通用" subtitle:@"选择 Doudive 如何操作桌面。更改会自动保存。"];
    DDPane *card=DDCard(page,108,256);
    DDText(card,@"工作模式",NSMakeRect(20,12,270,21),13,NSFontWeightMedium,nil);
    self.modePicker=[self picker:@[@"直接执行",@"屏幕指引",@"优先使用辅助功能",@"预演"] label:@"工作模式" in:card y:17];
    self.modeExplanation=DDText(card,@"",NSMakeRect(20,33,274,18),11.5,NSFontWeightRegular,DDMuted());
    DDDivider(card,64);
    DDRow(card,64,@"操作速度",@"调整鼠标移动和连续操作的间隔");
    self.actionSpeedSeg=[self segments:@[@"舒缓",@"均衡",@"快速"] label:@"操作速度" in:card frame:NSMakeRect(304,81,248,30)];
    DDDivider(card,128);
    DDRow(card,128,@"光标显示",@"可在系统光标旁显示辅助指针");
    self.cursorModeSeg=[self segments:@[@"系统光标",@"高亮指针"] label:@"光标显示" in:card frame:NSMakeRect(304,145,248,30)];
    DDDivider(card,192);
    self.completionCheck=[self toggle:@"完成时显示提示" detail:@"默认安静执行。提问、受阻和安全确认时仍有提示。" in:card y:192 rowHeight:64];
    self.completionCheck.toolTip=@"打开后，完成任务时在屏幕下方显示简短提示。";
    DDText(page,@"快捷键",NSMakeRect(32,382,330,22),14,NSFontWeightSemibold,nil);
    DDPane *keys=DDCard(page,412,132);
    NSArray *labels=@[@"显示或隐藏悬浮条",@"开启或关闭语音",@"立即停止操作与收音"];

    for(NSInteger j=0;j<3;j++){
        CGFloat y=j*44;
        if(j) DDDivider(keys,y);
        DDText(keys,labels[j],NSMakeRect(20,y,350,44),13,NSFontWeightMedium,nil);
        if(j<2){[self shortcutPicker:j==1 in:keys y:y];continue;}
        CGFloat right=552;
        for(NSString *key in @[@"Esc",@"Esc"]){
            CGFloat width=key.length>1?42:30;
            DDPane *cap=DDPanel(keys,NSMakeRect(right-width,y+8,width,28),DDColor(DDControl),7);
            cap.stroke=DDColor(DDBorder);
            NSTextField *label=DDText(cap,key,NSMakeRect(0,0,width,28),12,NSFontWeightMedium,DDColor(DDInk));
            label.alignment=NSTextAlignmentCenter;
            if(right==552)self.stopKeyRight=label;
            else self.stopKeyLeft=label;
            right-=width+5;
        }
    }
}

- (void)rebuildModelPopupForBackend:(NSInteger)backend {
    NSArray<NSDictionary *> *presets = backend == 1 ? self.openaiPresets : (backend == 2 ? self.geminiPresets : self.arkPresets);
    if (!presets.count) return;
    [self.modelPopup removeAllItems];
    for (NSDictionary *p in presets) {
        [self.modelPopup addItemWithTitle:p[@"label"]];
        NSMenuItem *item=self.modelPopup.lastItem;
        item.representedObject=p[@"id"];
        item.toolTip=p[@"id"];
    }
    [self.modelPopup.menu addItem:[NSMenuItem separatorItem]];
    [self.modelPopup addItemWithTitle:(backend == 0 ? @"自定义接入点…" : @"自定义模型 ID…")];
    self.modelPresets=presets;
    self.modelPopup.enabled=YES;
    NSString *target = backend == 1 ? self.openaiModelId : (backend == 2 ? self.geminiModelId : self.arkModelId);
    if (!target.length) target = presets.firstObject[@"id"];
    self.currentModelId = target;
    BOOL matched = NO;
    for (NSMenuItem *item in self.modelPopup.itemArray) {
        if ([target isEqual:item.representedObject]) {
            [self.modelPopup selectItem:item];
            matched = YES;
            break;
        }
    }
    if (!matched) [self.modelPopup selectItem:self.modelPopup.lastItem];
}

- (void)editModelID {
    NSInteger backend = MAX(0, MIN(2, self.backendSeg.selectedSegment));
    NSAlert *sheet=[NSAlert new];
    sheet.messageText = backend == 1 ? @"自定义 OpenAI 模型" : (backend == 2 ? @"自定义 Gemini Live 模型" : @"自定义接入点");
    sheet.informativeText = backend == 1
        ? @"输入 OpenAI 模型 ID，推荐使用 gpt-6.3-astra（原声单跳，极简模式自动接力 gpt-6.2-sol）。"
        : (backend == 2
            ? @"请输入 Gemini Live API 模型 ID（例如 gemini-4-live）。"
            : @"请输入方舟的模型 ID 或推理接入点 ID。使用自定义模型时，自动推理调整与复核会暂停。");
    NSTextField *entry=[NSTextField textFieldWithString:self.currentModelId ?: @""];
    entry.frame=NSMakeRect(0,0,345,26);
    entry.placeholderString = backend == 1 ? @"例如 gpt-6.3-astra 或 gpt-6.1-terra" : (backend == 2 ? @"例如 gemini-4-live" : @"模型 ID 或 ep-…");
    [entry setAccessibilityLabel:@"自定义模型 ID"];
    sheet.accessoryView=entry;
    [sheet addButtonWithTitle:@"使用"];
    [sheet addButtonWithTitle:@"取消"];
    [sheet.window setInitialFirstResponder:entry];
    [sheet beginSheetModalForWindow:self.settingsWindow completionHandler:^(NSModalResponse choice){
        NSString *value=[entry.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (choice==NSAlertFirstButtonReturn && value.length) {
            self.currentModelId=value;
            if (backend == 1) self.openaiModelId=value;
            else if (backend == 2) self.geminiModelId=value;
            else self.arkModelId=value;
            [self onSettingsChanged:nil];
        } else {
            doudive_ui_set_model_label(self.currentModelId.UTF8String);
        }
    }];
}

- (void)buildModelPage {
    DDPane *page=[self addPage:@"模型与连接" subtitle:@""];
    self.testConnectionButton=[self button:@"测试连接" in:page frame:NSMakeRect(496,35,108,30) action:@selector(onTestConnClicked:)];
    self.testConnectionButton.image=DDSymbol(@"bolt.horizontal",12,NSFontWeightMedium);
    self.testConnectionButton.imagePosition=NSImageLeft;
    DDPane *model=DDCard(page,104,216);
    DDText(model,@"服务提供商",NSMakeRect(20,16,270,22),13,NSFontWeightMedium,nil);
    self.backendSeg=[self segments:@[@"火山方舟",@"OpenAI",@"Gemini Live"] label:@"服务提供商" in:model frame:NSMakeRect(304,12,248,30)];
    DDDivider(model,54);
    DDText(model,@"执行模型",NSMakeRect(20,62,270,21),13,NSFontWeightMedium,nil);
    self.modelHelp=DDText(model,@"",NSMakeRect(20,83,274,18),11.5,NSFontWeightRegular,DDMuted());
    self.modelPopup=[self picker:@[@"正在读取…"] label:@"执行模型" in:model y:66];
    self.modelPopup.enabled=NO;
    self.arkFastBtn=[self button:@"Fast" in:model frame:NSMakeRect(486,66,66,30) action:@selector(onToggleArkFastButton:)];
    self.arkFastBtn.image=DDSymbol(@"bolt.fill",11.5,NSFontWeightSemibold);
    self.arkFastBtn.imagePosition=NSImageLeft;
    self.arkFastBtn.toolTip=@"开启火山方舟 Fast 极速通道（需填写自己的 Fast EP 接入点，首包 <1s）";
    [self.arkFastBtn setAccessibilityLabel:@"火山方舟 Fast 极速开关"];
    DDDivider(model,108);
    DDText(model,@"推理深度",NSMakeRect(20,116,270,21),13,NSFontWeightMedium,nil);
    DDText(model,@"更深入的推理需要更长时间",NSMakeRect(20,137,274,18),11.5,NSFontWeightRegular,DDMuted());
    self.modelSpeedSeg=[self segments:@[@"快速",@"标准",@"深入"] label:@"推理深度" in:model frame:NSMakeRect(304,120,248,30)];
    DDDivider(model,162);
    self.recoveryRow = DDPanel(model, NSMakeRect(0,163,572,53), nil, 0);
    DDText(self.recoveryRow,@"按需增加推理与复核",NSMakeRect(20,7,476,21),13,NSFontWeightMedium,nil);
    self.recoveryDetail=DDText(self.recoveryRow,@"",NSMakeRect(20,28,476,18),11.5,NSFontWeightRegular,DDMuted());
    self.recoveryCheck=[[DDToggle alloc] initWithFrame:NSMakeRect(512,14,40,26)];
    self.recoveryCheck.target=self;
    self.recoveryCheck.action=@selector(onSettingsChanged:);
    [self.recoveryCheck setAccessibilityLabel:@"按需增加推理与复核"];
    [self.recoveryRow addSubview:self.recoveryCheck];
    self.openAiVoiceRow = DDPanel(model, NSMakeRect(0,163,572,53), nil, 0);
    DDText(self.openAiVoiceRow,@"Fast 低延迟加速 (Priority)",NSMakeRect(20,7,476,21),13,NSFontWeightMedium,nil);
    self.openAiVoiceHelp=DDText(self.openAiVoiceRow,@"开启 service_tier=priority（A/B 路线默认开启）",NSMakeRect(20,28,476,18),11.5,NSFontWeightRegular,DDMuted());
    self.abFastTierModelCheck=[[DDToggle alloc] initWithFrame:NSMakeRect(512,14,40,26)];
    self.abFastTierModelCheck.target=self;
    self.abFastTierModelCheck.action=@selector(onSettingsChanged:);
    self.abFastTierModelCheck.state=NSControlStateValueOn;
    [self.abFastTierModelCheck setAccessibilityLabel:@"Fast 低延迟加速"];
    [self.openAiVoiceRow addSubview:self.abFastTierModelCheck];
    DDPane *key=DDCard(page,330,116);
    self.providerKeyTitle=DDText(key,@"方舟连接",NSMakeRect(20,11,240,22),13,NSFontWeightMedium,nil);
    self.arkKeyLabel=DDText(key,@"未配置",NSMakeRect(260,11,292,22),12,NSFontWeightMedium,DDMuted());
    self.arkKeyLabel.alignment=NSTextAlignmentRight;
    self.openaiBaseUrlLabel=DDText(key,@"Base URL",NSMakeRect(20,46,76,22),12,NSFontWeightMedium,DDMuted());
    self.openaiBaseUrlField=[self entry:@"https://api.openai.com/v1" label:@"OpenAI Base URL" in:key frame:NSMakeRect(104,42,448,30) secret:NO];
    self.openaiBaseUrlField.action=@selector(onSettingsChanged:);
    self.arkFastEpField=[self entry:@"填写已开通 Fast 的 EP（如 ep-2026xxxx-fast）" label:@"火山方舟 Fast EP 接入点" in:key frame:NSMakeRect(104,42,448,30) secret:NO];
    self.arkFastEpField.action=@selector(onSettingsChanged:);
    self.apiKeyField=(NSSecureTextField*)[self entry:@"输入新的方舟 API Key" label:@"模型密钥" in:key frame:NSMakeRect(20,78,438,30) secret:YES];
    self.apiKeyField.action=@selector(onSaveKeyClicked:);
    [self button:@"保存" in:key frame:NSMakeRect(466,78,86,30) action:@selector(onSaveKeyClicked:)];
    self.connectionStatus=DDText(page,@"新密钥保存在本机钥匙串中。留空会沿用现有配置。",NSMakeRect(32,452,572,20),12,NSFontWeightRegular,DDMuted());
    self.connectionStatus.selectable=YES;
    self.modelStatus=DDWrap(page,@"",NSMakeRect(32,72,572,22),12.5);
}

- (void)buildVoicePage {
    DDPane *page=[self addPage:@"语音与画面" subtitle:@"关闭麦克风后任务继续。连按两次 Esc 可停止任务并关闭麦克风。"];
    DDPane *input=DDCard(page,104,168);
    self.realtimeCheck=[self toggle:@"优先使用 Seed-Realtime" detail:@"同时传入麦克风原声和屏幕画面" in:input y:0 rowHeight:54];
    DDDivider(input,54);
    self.parallelSpeechCheck=[self toggle:@"双路实时输入" detail:@"有人声时同时发给豆包流式识别 2.0，另按语音时长计费" in:input y:54 rowHeight:54];
    self.parallelSpeechCheck.toolTip=@"使用同一语音密钥。第二路只传原声，不传画面。关闭后仅使用实时音视频。";
    DDDivider(input,108);
    DDText(input,@"豆包语音 API Key",NSMakeRect(20,118,212,21),13,NSFontWeightMedium,nil);
    self.realtimeLabel=DDText(input,@"未配置",NSMakeRect(20,139,212,18),11.5,NSFontWeightRegular,DDMuted());
    self.realtimeKeyField=(NSSecureTextField*)[self entry:@"输入新密钥" label:@"实时语音密钥" in:input frame:NSMakeRect(240,123,218,30) secret:YES];
    self.realtimeKeyField.action=@selector(onSaveRealtime:);
    [self button:@"保存" in:input frame:NSMakeRect(466,123,86,30) action:@selector(onSaveRealtime:)];
    DDPane *fallback=DDCard(page,280,62);
    DDRow(fallback,0,@"方舟备用输入",@"实时连接不可用时使用");
    self.captureModeSeg=[self segments:@[@"视频与原声",@"截图与原声",@"关闭语音"] label:@"备用输入" in:fallback frame:NSMakeRect(304,16,248,30)];
    self.seedInput=input;
    self.seedFallback=fallback;
    DDPane *openAi=DDCard(page,104,168);
    self.openAiInput=openAi;
    DDText(openAi,@"GPT-6.3 Astra 档位模式",NSMakeRect(20,8,270,21),13,NSFontWeightSemibold,nil);
    DDText(openAi,@"极简版省 ~80%，满血版支持自由开关 Fast",NSMakeRect(20,29,276,18),11.5,NSFontWeightRegular,DDMuted());
    self.costModeVoiceSeg=[self segments:@[@"极简省钱版",@"满血旗舰版"] label:@"GPT-6.3 Astra 档位模式" in:openAi frame:NSMakeRect(304,13,248,30)];
    DDDivider(openAi,56);
    self.abFastTierVoiceCheck=[self toggle:@"Fast 低延迟加速 (Priority · 2×费用)" detail:@"仅满血版可用；关闭即降为 6.3 Standard（直省 50%），极简版自动关闭" in:openAi y:56 rowHeight:56];
    self.abFastTierVoiceCheck.state=NSControlStateValueOff;
    DDDivider(openAi,112);
    self.openAiSteerCheck=[self toggle:@"执行中接收更正" detail:@"在 Responses WS 上支持中途纠偏，无需等待本轮结束" in:openAi y:112 rowHeight:56];
    self.openAiFallback=DDCard(page,280,62);
    self.openAiMicCheck=[self toggle:@"允许使用语音输入" detail:@"通过悬浮条上的麦克风开关收音。450ms 自然停顿，不切断长句。" in:self.openAiFallback y:0 rowHeight:62];
    self.speechStatus=DDWrap(page,@"",NSMakeRect(32,348,572,20),11.5);
    DDPane *quiet=DDCard(page,374,174);
    self.voiceReplyCheck=[self toggle:@"语音播报回答（可选，默认关闭）" detail:@"开启后才在显示屏幕文字的同时朗读摘要；开口说话即打断" in:quiet y:0 rowHeight:58];
    self.voiceReplyCheck.toolTip=@"默认关闭。开启后，Doudive 在桌面展示文字回答时会同步朗读摘要，开口说话立即静音。";
    DDDivider(quiet,58);
    self.wakeCheck=[self toggle:@"只响应「豆豆」开头的语音" detail:@"适合多人环境。仅限实时语音，停止操作无需唤醒。" in:quiet y:58 rowHeight:58];
    self.wakeCheck.toolTip=@"例如「豆豆，点一下搜索框」。仅校验称呼，不识别声纹。";
    DDDivider(quiet,116);
    self.sharedMicCheck=[self toggle:@"其他应用开始收音时自动静音" detail:@"保留当前任务。点悬浮条上的麦克风可恢复收音。" in:quiet y:116 rowHeight:58];
    self.sharedMicCheck.toolTip=@"macOS 14.2 及以上。检测新开启的音频输入，已在收音的应用不会触发。";
}

- (void)buildPermissionPage {
    DDPane *page=[self addPage:@"隐私与权限" subtitle:@"可随时在系统设置中更改授权。双击 Esc 停止任务并关闭麦克风。"];
    [self button:@"权限引导" in:page frame:NSMakeRect(388,35,104,30) action:@selector(showPermissionIntro:)];
    [self button:@"刷新状态" in:page frame:NSMakeRect(500,35,104,30) action:@selector(onRefreshPermsClicked:)];
    DDPane *card=DDCard(page,104,216);
    NSArray *labels=@[@"屏幕录制",@"辅助功能",@"麦克风",@"输入监听（可选）"];
    NSArray *notes=@[@"查看屏幕内容并定位控件",@"点击、输入和读取界面元素",@"在开启语音时接收指令",@"键鼠接管和全局双击 Esc 急停"];
    NSArray *symbols=@[@"display",@"cursorarrow.click",@"mic",@"keyboard"];
    NSArray *actions=@[@"onOpenScreenPerm:",@"onOpenAxPerm:",@"onOpenMicPerm:",@"onOpenInputPerm:"];
    NSMutableArray *buttons=[NSMutableArray array];
    for(NSInteger i=0;i<(NSInteger)labels.count;i++){
        CGFloat y=54*i;
        if(i) DDDivider(card,y);
        DDPane *box=DDPanel(card,NSMakeRect(20,y+10,34,34),DDColor(DDWash),9);
        DDIcon(box,symbols[i],NSMakeRect(4,3,26,28),15,DDAccent());
        DDText(card,labels[i],NSMakeRect(66,y+8,256,20),13,NSFontWeightMedium,nil);
        DDText(card,notes[i],NSMakeRect(66,y+28,270,18),11.5,NSFontWeightRegular,DDMuted());
        NSTextField *state=DDText(card,@"检查中",NSMakeRect(344,y+17,96,20),12,NSFontWeightMedium,DDMuted());
        state.alignment=NSTextAlignmentRight;
        if(i==0)self.permScreenLabel=state;
        if(i==1)self.permAxLabel=state;
        if(i==2)self.permMicLabel=state;
        if(i==3)self.permMonitorLabel=state;
        NSButton *b=[self button:@"系统设置" in:card frame:NSMakeRect(450,y+12,102,30) action:NSSelectorFromString(actions[i])];
        [b setAccessibilityLabel:[@"管理" stringByAppendingString:labels[i]]];[buttons addObject:b];
    }
    self.permissionButtons=buttons;
    DDPane *safety=DDCard(page,330,174);
    self.axCheck=[self toggle:@"读取辅助功能信息" detail:@"结合文字标签和坐标区分相邻控件" in:safety y:0 rowHeight:58];
    DDDivider(safety,58);
    self.sysOneCheck=[self toggle:@"额外的安全检查" detail:@"开启后发送消息与可疑操作前强制二次确认；关闭时按语音指令直接执行（密码框与破坏性命令仍受保护）" in:safety y:58 rowHeight:58];
    DDDivider(safety,116);
    self.docCheck=[self toggle:@"编辑 Word 副本和新建 Excel 表格" detail:@"按指令将段落交给模型编辑，或将网页商品、列表和表格批量导出到下载目录" in:safety y:116 rowHeight:58];
    DDWrap(page,@"执行时发送画面和相关文字，开启语音还会发送原声。快速模式可在说话时将筛选要求和列名发给方舟。请避开敏感内容。",NSMakeRect(32,512,572,34),11.5);
}

- (void)buildAppearancePage {
    DDPane *page=[self addPage:@"外观" subtitle:@"主题色会同步应用到 Dock 图标、悬浮条和屏幕标注。"];
    DDPane *card=DDCard(page,108,64);
    DDText(card,@"显示模式",NSMakeRect(20,0,260,64),13,NSFontWeightMedium,nil);
    self.appearanceMode=[self segments:@[@"跟随系统",@"浅色",@"深色"] label:@"显示模式" in:card frame:NSMakeRect(304,17,248,30)];
    self.appearanceMode.action=@selector(changeMode:);
    self.appearanceMode.selectedSegment=DDCurrentMode();

    DDText(page,@"主题色",NSMakeRect(32,190,200,21),14,NSFontWeightSemibold,nil);
    NSMutableArray *buttons=[NSMutableArray array];
    CGFloat gap=12, width=(572-gap*(DDPaletteCount-1))/DDPaletteCount;
    for (NSInteger i=0;i<DDPaletteCount;i++) {
        DDPaletteButton *b=[[DDPaletteButton alloc] initWithFrame:NSMakeRect(32+i*(width+gap),220,width,114)];
        b.tag=i; b.target=self; b.action=@selector(changePalette:);
        b.title=@""; b.bordered=NO;
        [b setAccessibilityRole:NSAccessibilityRadioButtonRole];
        [b setAccessibilityLabel:DDPaletteName(i)];
        DDText(b,DDPaletteName(i),NSMakeRect(10,72,width-44,42),13,NSFontWeightMedium,nil);
        b.checkmark=DDIcon(b,@"checkmark.circle.fill",NSMakeRect(width-34,81,24,24),16,DDAccent());
        [page addSubview:b]; [buttons addObject:b];
    }
    self.paletteButtons=buttons;
    [self syncPaletteButtons];

    DDText(page,@"悬浮条预览",NSMakeRect(32,356,230,22),14,NSFontWeightSemibold,nil);
    self.barStyleSeg=[self segments:@[@"灵动岛",@"悬浮药丸"] label:@"交互形态" in:page frame:NSMakeRect(332,352,160,30)];
    self.barStyleSeg.action=@selector(changeBarStyle:);
    self.barStyleSeg.selectedSegment=DDCurrentBarStyle();
    self.preview=[[DDPreviewBackdrop alloc] initWithFrame:NSMakeRect(32,390,572,156)];
    [page addSubview:self.preview];
    NSButton *play=[self button:@"播放动效" in:page frame:NSMakeRect(500,352,104,30) action:@selector(play:)];
    play.target=self.preview;
    play.toolTip=@"仅演示动效，不会打开麦克风或执行任务";
    play.enabled=!DDReducedMotion();
    self.previewButton=play;
}
- (void)syncPaletteButtons {
    for (DDPaletteButton *b in self.paletteButtons) {
        BOOL chosen=b.tag==DDCurrentPalette();
        b.state=chosen?NSControlStateValueOn:NSControlStateValueOff;
        [b setAccessibilityValue:@(chosen)];
        b.checkmark.hidden=!chosen;
    }
}
- (void)changeMode:(NSSegmentedControl *)sender {
    DDApplyAppearance(DDCurrentPalette(),sender.selectedSegment,NSUserDefaults.standardUserDefaults);
}
- (void)changeBarStyle:(NSSegmentedControl *)sender {
    DDApplyBarStyle((DDBarStyle)sender.selectedSegment, NSUserDefaults.standardUserDefaults);
}
- (void)changePalette:(NSButton *)sender {
    DDApplyAppearance(sender.tag,DDCurrentMode(),NSUserDefaults.standardUserDefaults);
}
- (void)themeChanged:(NSNotification *)notification {
    (void)notification;
    self.appearanceMode.selectedSegment=DDCurrentMode();
    if (self.barStyleSeg) self.barStyleSeg.selectedSegment=DDCurrentBarStyle();
    if (self.barStyleMenuItem) {
        self.barStyleMenuItem.title = DDCurrentBarStyle()==DDBarStyleIsland
            ? @"形态 · 灵动岛（切换为经典悬浮药丸）"
            : @"形态 · 悬浮药丸（切换为灵动岛）";
    }
    [self syncPaletteButtons];
    [self.bar syncBarStyle];
    [self.bar updateMic];
    // Inactive tab views are detached by NSTabView. Invalidate them as well,
    // without recreating controls, affecting the editor or firing callbacks.
    for (NSTabViewItem *item in self.tabs.tabViewItems) {
        if (item!=self.tabs.selectedTabViewItem) DDRedraw(item.view);
    }
    DDRedraw(self.settingsWindow.contentView);
    DDRedraw(self.bar);
    DDRedraw(self.bar.indicator.contentView);
    if (self.bar.typingStatusPanel) DDRedraw(self.bar.typingStatusPanel.contentView);
    DDRedraw(self.confirmPanel.contentView);
    [self rebuildFilteredLogs];
    [self reloadMemoryListUI];
    [self.preview play:nil];
}

- (void)sendMemoryAction:(NSDictionary *)payload {
    NSData *json = [NSJSONSerialization dataWithJSONObject:payload options:0 error:nil];
    if (!json) return;
    NSString *str = [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding];
    DoudiveCallbacks cbs = doudive_get_callbacks();
    if (cbs.on_memory_json) cbs.on_memory_json(str.UTF8String);
}

- (void)onAddMemoryClicked:(id)sender {
    (void)sender;
    NSString *raw = [self.memoryAddField.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!raw.length) return;
    self.memoryAddField.stringValue = @"";
    [self sendMemoryAction:@{@"op": @"add", @"content": raw}];
}

- (void)onToggleMemoryRow:(NSButton *)sender {
    NSString *memId = sender.identifier;
    if (!memId.length) return;
    BOOL en = (sender.state == NSControlStateValueOn);
    [self sendMemoryAction:@{@"op": @"toggle", @"id": memId, @"enabled": @(en)}];
}

- (void)onDeleteMemoryRow:(NSButton *)sender {
    NSString *memId = sender.identifier;
    if (!memId.length) return;
    [self sendMemoryAction:@{@"op": @"remove", @"id": memId}];
}

- (void)onClearLearnedMemoriesClicked:(id)sender {
    (void)sender;
    [self sendMemoryAction:@{@"op": @"clear_learned"}];
}

- (void)onClearAllMemoriesClicked:(id)sender {
    (void)sender;
    [self sendMemoryAction:@{@"op": @"clear_all"}];
}

- (void)reloadMemoryListUI {
    if (!self.memoryListContainer || !self.memoryListScroll) return;
    for (NSView *sub in [self.memoryListContainer.subviews copy]) {
        [sub removeFromSuperview];
    }
    NSArray<NSDictionary *> *items = self.memoryEntries ?: @[];
    self.memoryCountLabel.stringValue = [NSString stringWithFormat:@"%lu / 40 条", (unsigned long)items.count];
    self.emptyMemoryLabel.hidden = (items.count > 0);

    CGFloat rowH = 38.0;
    CGFloat contentW = NSWidth(self.memoryListScroll.frame);
    CGFloat totalH = MAX(NSHeight(self.memoryListScroll.frame), items.count * rowH);
    self.memoryListContainer.frame = NSMakeRect(0, 0, contentW, totalH);

    for (NSUInteger idx = 0; idx < items.count; idx++) {
        NSDictionary *entry = items[idx];
        NSString *memId = [entry[@"id"] isKindOfClass:NSString.class] ? entry[@"id"] : @"";
        NSString *content = [entry[@"content"] isKindOfClass:NSString.class] ? entry[@"content"] : @"";
        NSString *source = [entry[@"source"] isKindOfClass:NSString.class] ? entry[@"source"] : @"manual";
        BOOL enabled = entry[@"enabled"] ? [entry[@"enabled"] boolValue] : YES;
        BOOL isManual = [source isEqualToString:@"manual"];

        CGFloat y = idx * rowH;
        if (idx > 0) DDDivider(self.memoryListContainer, y);

        NSButton *chk = [NSButton checkboxWithTitle:@"" target:self action:@selector(onToggleMemoryRow:)];
        chk.frame = NSMakeRect(12, y + 9, 22, 20);
        chk.state = enabled ? NSControlStateValueOn : NSControlStateValueOff;
        chk.identifier = memId;
        [chk setAccessibilityLabel:@"启用此条记忆"];
        [self.memoryListContainer addSubview:chk];

        DDPane *tagPill = DDPanel(self.memoryListContainer, NSMakeRect(38, y + 9, 38, 20),
                                  isManual ? DDColor(DDWash) : DDColor(DDControl), 5);
        NSTextField *tagLbl = DDText(tagPill, isManual ? @"手动" : @"自动", NSMakeRect(0, 0, 38, 20),
                                     10.5, NSFontWeightSemibold, isManual ? DDAccent() : DDMuted());
        tagLbl.alignment = NSTextAlignmentCenter;

        NSTextField *txt = DDText(self.memoryListContainer, content, NSMakeRect(84, y + 8, contentW - 144, 22),
                                  12.5, NSFontWeightRegular, enabled ? DDColor(DDInk) : DDMuted());
        txt.lineBreakMode = NSLineBreakByTruncatingTail;
        txt.toolTip = content;

        NSButton *del = [self button:@"删除" in:self.memoryListContainer frame:NSMakeRect(contentW - 54, y + 6, 44, 26)
                              action:@selector(onDeleteMemoryRow:)];
        del.identifier = memId;
    }
}

- (void)buildMemoryPage {
    DDPane *page = [self addPage:@"记忆" subtitle:@"常驻偏好与必检工作 SOP 跨任务持久生效，与单次任务状态隔离。"];

    DDPane *topCard = DDCard(page, 104, 58);
    self.autoMemoryCheck = [self toggle:@"从对话与纠偏中自动累积记忆"
                                 detail:@"仅沉淀你的长期偏好与前置 SOP，绝不保存密码、密钥、验证码或网页内容"
                                     in:topCard
                                      y:0
                              rowHeight:58];

    DDText(page, @"常驻偏好", NSMakeRect(32, 172, 220, 20), 13.5, NSFontWeightSemibold, nil);
    NSTextField *prefHint = DDText(page, @"多行可滚动 · 失焦自动保存", NSMakeRect(332, 172, 272, 20), 11.5, NSFontWeightRegular, DDMuted());
    prefHint.alignment = NSTextAlignmentRight;

    DDPane *prefCard = DDCard(page, 196, 98);
    prefCard.tint = DDColor(DDInset);
    NSScrollView *prefScroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(10, 8, 552, 82)];
    prefScroll.drawsBackground = NO;
    prefScroll.hasVerticalScroller = YES;
    prefScroll.autohidesScrollers = YES;
    NSTextView *tv = [[NSTextView alloc] initWithFrame:prefScroll.bounds];
    tv.editable = YES;
    tv.selectable = YES;
    tv.richText = NO;
    tv.importsGraphics = NO;
    tv.allowsUndo = YES;
    tv.drawsBackground = NO;
    tv.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightRegular];
    tv.textColor = DDColor(DDInk);
    tv.insertionPointColor = DDAccent();
    tv.verticallyResizable = YES;
    tv.horizontallyResizable = NO;
    tv.textContainer.widthTracksTextView = YES;
    tv.autoresizingMask = NSViewWidthSizable;
    tv.textContainerInset = NSMakeSize(4, 4);
    tv.delegate = (id<NSTextViewDelegate>)self;
    [tv setAccessibilityLabel:@"常驻偏好与自定义指令"];
    self.customPromptView = tv;
    prefScroll.documentView = tv;
    [prefCard addSubview:prefScroll];

    DDText(page, @"长期记忆与工作 SOP", NSMakeRect(32, 304, 240, 20), 13.5, NSFontWeightSemibold, nil);
    self.memoryCountLabel = DDText(page, @"0 / 40 条", NSMakeRect(380, 304, 224, 20), 11.5, NSFontWeightMedium, DDMuted());
    self.memoryCountLabel.alignment = NSTextAlignmentRight;

    self.memoryAddField = [self entry:@"输入必检 SOP（如：访问 Google 前先检查 Shadowrocket 是否已连接）"
                                label:@"新增长期记忆"
                                   in:page
                                frame:NSMakeRect(32, 328, 480, 30)
                               secret:NO];
    self.memoryAddField.action = @selector(onAddMemoryClicked:);
    [self button:@"添加" in:page frame:NSMakeRect(520, 328, 84, 30) action:@selector(onAddMemoryClicked:)];

    DDPane *listCard = DDCard(page, 366, 134);
    listCard.tint = DDColor(DDInset);
    NSScrollView *listScroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(6, 4, 560, 126)];
    listScroll.drawsBackground = NO;
    listScroll.hasVerticalScroller = YES;
    listScroll.autohidesScrollers = YES;
    DDPane *listContainer = [[DDPane alloc] initWithFrame:NSMakeRect(0, 0, 560, 126)];
    listScroll.documentView = listContainer;
    [listCard addSubview:listScroll];
    self.memoryListScroll = listScroll;
    self.memoryListContainer = listContainer;
    self.emptyMemoryLabel = DDText(listCard, @"暂无结构化 SOP 记忆，可在上方手动添加或在对话中让 Doudive 记住",
                                   NSMakeRect(16, 48, 540, 30), 12.5, NSFontWeightRegular, DDMuted());
    self.emptyMemoryLabel.alignment = NSTextAlignmentCenter;

    [self button:@"清空自动记忆" in:page frame:NSMakeRect(32, 510, 114, 30) action:@selector(onClearLearnedMemoriesClicked:)];
    [self button:@"全部清空" in:page frame:NSMakeRect(154, 510, 92, 30) action:@selector(onClearAllMemoriesClicked:)];
    NSTextField *footNote = DDText(page, @"当前任务的临时会话上下文请在「运行记录」中清除",
                                   NSMakeRect(254, 510, 350, 30), 11.5, NSFontWeightRegular, DDMuted());
    footNote.alignment = NSTextAlignmentRight;
}

- (void)buildLogPage {
    DDPane *page=[self addPage:@"运行记录" subtitle:@"日常记录仅保留在本次运行中。手动开始语音诊断后会生成本地文件。"];
    [self button:@"复制记录" in:page frame:NSMakeRect(388,35,104,30) action:@selector(copyActivity:)];
    [self button:@"清空记录" in:page frame:NSMakeRect(500,35,104,30) action:@selector(clearActivity:)];
    DDPane *perf=DDCard(page,104,76);
    DDIcon(perf,@"waveform.path.ecg",NSMakeRect(20,13,18,18),13,DDAccent());
    DDText(perf,@"最近一次请求",NSMakeRect(44,12,240,20),13,NSFontWeightSemibold,nil);
    self.telemetryLabel=DDWrap(perf,@"完成一次操作后，这里会显示响应时间。",NSMakeRect(20,34,532,36),12);
    self.telemetryLabel.selectable=YES;

    self.logFilterSeg=[self segments:@[@"全部",@"指令",@"执行",@"异常"] label:@"筛选运行记录" in:page frame:NSMakeRect(32,190,264,28)];
    self.logFilterSeg.action=@selector(onLogFilterChanged:);
    self.logMetaLabel=DDText(page,@"0 条记录",NSMakeRect(312,190,292,28),11.5,NSFontWeightRegular,DDMuted());
    self.logMetaLabel.alignment=NSTextAlignmentRight;

    DDPane *card=DDCard(page,226,266);
    card.tint=DDColor(DDInset);
    NSFont *colFont=[NSFont monospacedSystemFontOfSize:10.0 weight:NSFontWeightSemibold];
    NSTextField *colTime=DDText(card,@"TIME",NSMakeRect(20,5,54,18),10,NSFontWeightSemibold,DDMuted());
    colTime.font=colFont;
    NSTextField *colScope=DDText(card,@"SCOPE",NSMakeRect(78,5,56,18),10,NSFontWeightSemibold,DDMuted());
    colScope.font=colFont;
    NSTextField *colEvent=DDText(card,@"EVENT",NSMakeRect(136,5,120,18),10,NSFontWeightSemibold,DDMuted());
    colEvent.font=colFont;
    DDDivider(card,27);

    NSScrollView *scroll=[[NSScrollView alloc]initWithFrame:NSMakeRect(14,32,544,226)];
    scroll.drawsBackground=NO; scroll.hasVerticalScroller=YES; scroll.autohidesScrollers=YES;
    NSTextView *log=[[NSTextView alloc]initWithFrame:scroll.bounds];
    log.editable=NO;log.selectable=YES;log.richText=YES;log.drawsBackground=NO; log.verticallyResizable=YES;
    log.horizontallyResizable=NO;log.textContainer.widthTracksTextView=YES;log.autoresizingMask=NSViewWidthSizable;
    log.textContainerInset=NSMakeSize(6,6);
    [log setAccessibilityLabel:@"最近的操作和回答"];
    self.logView=log;scroll.documentView=log;[card addSubview:scroll];
    self.emptyLogLabel=DDText(card,@"暂无运行记录",NSMakeRect(0,28,572,238),13,NSFontWeightRegular,DDMuted());
    self.emptyLogLabel.alignment=NSTextAlignmentCenter;
    [self button:@"清除屏幕画布" in:page frame:NSMakeRect(32,506,120,30) action:@selector(onClearAnnotationsClicked:)];
    [self button:@"清除会话记忆" in:page frame:NSMakeRect(160,506,120,30) action:@selector(onClearMemoryClicked:)];
    self.reportMeter=DDText(page,@"",NSMakeRect(288,506,180,30),12,NSFontWeightMedium,DDMuted());
    self.reportMeter.alignment=NSTextAlignmentRight;
    self.reportButton=[self button:@"语音诊断…" in:page frame:NSMakeRect(476,506,128,30) action:@selector(toggleVoiceReport:)];
}
- (void)copyActivity:(NSButton *)sender {
    [self flushPendingLogs];
    NSString *text=self.logView.string ?: @"";
    if (!text.length) return;
    NSPasteboard *pb=NSPasteboard.generalPasteboard;
    [pb clearContents];
    if ([pb setString:text forType:NSPasteboardTypeString]) {
        sender.title=@"已复制";
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.8 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
            sender.title=@"复制记录";
        });
    }
}
- (void)clearActivity:(id)sender {
    (void)sender;
    os_unfair_lock_lock(&gLogLock);
    [gPendingLog setString:@""];
    [gLogEntries removeAllObjects];
    os_unfair_lock_unlock(&gLogLock);
    self.logView.string=@"";self.emptyLogLabel.hidden=NO;
    if (self.logMetaLabel) self.logMetaLabel.stringValue=@"0 条记录";
    self.telemetryLabel.stringValue=@"完成一次操作后，这里会显示响应时间。";
    self.telemetryLabel.toolTip=nil;
}
- (void)consumeSettingsNotice:(NSString *)line {
    if([line hasPrefix:@"连接检测"] || [line containsString:@"密钥已保存"] || [line containsString:@"保存失败"]){
        self.connectionStatus.stringValue=line;self.connectionStatus.toolTip=line;
        self.testConnectionButton.enabled=YES;
        self.testConnectionButton.title=@"测试连接";
    }
}
- (void)updateSettingsLabels {
    NSInteger i=MAX(0,self.modePicker.indexOfSelectedItem);
    self.modeMenu.title=[NSString stringWithFormat:@"切换模式  ·  %@",self.modePicker.titleOfSelectedItem];
    self.modeExplanation.stringValue=@[@"根据指令点击、输入和滚动",@"只在屏幕上标注操作位置",@"优先操作控件，必要时使用鼠标",@"只显示计划的操作位置"][i];
    NSInteger backend = MAX(0, MIN(2, self.backendSeg.selectedSegment));
    BOOL custom=self.currentModelId.length && !self.modelPopup.selectedItem.representedObject;
    NSString *name=custom?@"自定义模型":self.modelPopup.titleOfSelectedItem;
    self.modelMenu.title=[NSString stringWithFormat:@"模型  ·  %@…",name];
    NSString *idText=self.currentModelId ?: self.modelPopup.selectedItem.representedObject;
    BOOL primary=backend==0 && [idText isEqual:self.defaultModelId];
    BOOL oaiRealtime = backend == 1 && [idText.lowercaseString containsString:@"realtime"];
    BOOL isEco = ![self.astraCostMode isEqualToString:@"full"];
    BOOL effectiveFast = !isEco && self.abFastTier;
    BOOL isArkFastOn = (backend == 0 && self.arkFastTier && self.arkFastEndpoint.length > 0);
    if (self.arkFastBtn) {
        self.arkFastBtn.hidden = (backend != 0);
        self.modelPopup.frame = (backend == 0) ? NSMakeRect(304, 66, 174, 30) : NSMakeRect(304, 66, 248, 30);
        self.arkFastBtn.title = isArkFastOn ? @"Fast 开" : @"Fast";
        self.arkFastBtn.contentTintColor = isArkFastOn ? DDAccent() : nil;
    }
    self.modelHelp.stringValue=isArkFastOn
        ? [NSString stringWithFormat:@"Fast 已启用 · %@", self.arkFastEndpoint]
        : (custom?idText:(backend==1?(isEco?@"极简省钱版 · 6.3 Std 听原声 + 第 2 步起自动接力 6.2-Sol Std（$2/$10，省 ~75%）":(effectiveFast?@"满血旗舰版 (Fast) · 全程 6.3 Astra Priority 极速通道（2×费用）":@"满血旗舰版 (Standard) · 全程 6.3 Astra Standard（已关 Fast，直省 50%）")):(backend==2?@"全双工原生实时视频流 WebSocket":(primary?@"默认 · 极速响应式视频帧流（右侧可点 Fast 配 EP 提速）":@"识别画面并决定下一步（右侧可点 Fast 配 EP 提速）"))));
    self.recoveryRow.hidden = backend == 1;
    self.openAiVoiceRow.hidden = backend != 1;
    self.abFastTierModelCheck.state = effectiveFast ? NSControlStateValueOn : NSControlStateValueOff;
    self.abFastTierModelCheck.enabled = !isEco && !oaiRealtime;
    self.openAiVoiceHelp.stringValue = isEco
        ? @"极简版已自动关闭 Fast（6.3 Standard 听声 + 6.2-Sol Standard 接力）"
        : (effectiveFast
            ? @"满血版 · 已开启 Fast (Priority · 2×单价)，关闭可直省 50%"
            : @"满血版 · 当前为 Standard 标准档（已关 Fast，直省 50%）");
    BOOL isDoubaoEvolving = (backend == 0 && ([idText isEqualToString:@"doubao-seed-evolving"] || [idText isEqualToString:@"doubao-seed-2-2-turbo-261215"]));
    BOOL isDoubaoFast = (backend == 0 && [idText isEqualToString:@"doubao-seed-2-1-lite-ultra-vision-260920"]);
    self.doubaoTurboMenuItem.state = (backend == 0 && !isArkFastOn && [idText isEqualToString:@"doubao-seed-evolving"]) ? NSControlStateValueOn : NSControlStateValueOff;
    self.doubaoFastMenuItem.state = (isDoubaoFast && !isArkFastOn) ? NSControlStateValueOn : NSControlStateValueOff;
    self.arkFastMenuItem.state = isArkFastOn ? NSControlStateValueOn : NSControlStateValueOff;
    self.arkFastMenuItem.title = self.arkFastEndpoint.length
        ? [NSString stringWithFormat:@"火山方舟 · Fast 极速通道 (%@)", self.arkFastEndpoint]
        : @"火山方舟 · Fast 极速通道 (需填 EP…)";
    self.ecoModeMenuItem.state = (backend == 1 && isEco) ? NSControlStateValueOn : NSControlStateValueOff;
    self.fullModeMenuItem.state = (backend == 1 && !isEco) ? NSControlStateValueOn : NSControlStateValueOff;
    self.fastTierMenuItem.state = (backend == 1 && effectiveFast) ? NSControlStateValueOn : NSControlStateValueOff;
    self.fastTierMenuItem.enabled = (backend == 1 && !isEco && !oaiRealtime);
    self.voiceReplyMenuItem.state = self.abVoiceReply ? NSControlStateValueOn : NSControlStateValueOff;
    if (backend == 0) {
        self.modelMenu.title = isArkFastOn
            ? @"当前 · 火山方舟 Fast (EP)…"
            : ([idText isEqualToString:@"doubao-seed-evolving"]
                ? @"当前 · 火山豆包 Seed Evolving…"
                : (isDoubaoFast
                    ? @"当前 · 火山豆包 2.1 极速…"
                    : (isDoubaoEvolving ? @"当前 · 火山豆包 2.2 Turbo…" : @"当前 · 火山方舟…")));
    } else if (backend == 1) {
        self.modelMenu.title = isEco
            ? @"当前 · OpenAI 6.3 + 6.2-Sol 极简…"
            : (effectiveFast ? @"当前 · OpenAI 6.3 满血 (Fast)…" : @"当前 · OpenAI 6.3 满血 (Standard)…");
    }
    self.bar.menu=[self.statusItem.menu copy];
    self.modelHelp.toolTip=idText;self.modelPopup.toolTip=idText;
    BOOL enabled=primary && self.supportsRecovery && i==0 && self.modelSpeedSeg.selectedSegment==0;
    self.recoveryCheck.enabled=enabled;
    self.recoveryDetail.stringValue=enabled?@"比较多个选项时增加推理。遇阻时由 Seed Evolving 复核一次。":(backend==0?@"仅用于默认模型的快速执行模式。":@"仅适用于火山方舟默认模型。");
    [self.recoveryCheck setAccessibilityHelp:self.recoveryDetail.stringValue];
    BOOL audio=NO;
    for (NSDictionary *p in self.modelPresets) {
        if ([idText isEqual:p[@"id"]]) { audio=[p[@"supports_audio"] boolValue]; break; }
    }
    self.modelStatus.stringValue = backend == 1
        ? (isEco
            ? @"极简省钱版：首步用 6.3 Standard（关 Fast、锁 low）听原声，多步视觉自动接力 6.2-Sol Standard（$2/$10，智商对齐旗舰），费用直降 ~75%，完整保留屏幕裸字与浮板。"
            : (effectiveFast
                ? @"满血旗舰版 (Fast)：全程 6.3 Astra Priority 极速通道（2×费用），保留完整跨轮多轮链与自适应思考，最接近原生 Skydive。"
                : @"满血旗舰版 (Standard)：全程 6.3 Astra Standard（已关闭 Fast，比 Fast 直省 50%），保留完整跨轮多轮链与自适应思考。"))
        : (backend == 2
            ? @"使用 Gemini 4 Live 全双工 WebSocket 持续推送桌面视频流并异步调用键鼠。"
            : (audio?@"处理画面和文字，也能直接接收分段语音。":@"处理画面和文字。分段语音由备用模型接收。"));
    self.modelHelp.lineBreakMode=NSLineBreakByTruncatingMiddle;
    BOOL muted=self.captureModeSeg.selectedSegment==2;
    BOOL real=self.realtimeCheck.state==NSControlStateValueOn && self.haveVoice;
    if (backend == 0) {
        if (custom) self.modelStatus.stringValue=@"分段语音会直接发给自定义模型，请确认它支持音频输入。";
        if (muted) self.modelStatus.stringValue=@"根据画面和文字指令执行操作。";
        else if (real) self.modelStatus.stringValue=@"此模型负责执行和编辑，实时音视频由 Seed-Realtime 接收。";
    }
    self.providerKeyTitle.stringValue = backend == 1 ? @"OpenAI 连接" : (backend == 2 ? @"Gemini Live 连接" : @"方舟连接");
    self.apiKeyField.placeholderString = backend == 1 ? @"输入 OpenAI API Key (sk-...)" : (backend == 2 ? @"输入 Gemini API Key" : @"输入新的方舟 API Key");
    BOOL isOpenAi = backend == 1;
    BOOL isVolc = backend == 0;
    self.openaiBaseUrlField.superview.hidden = isVolc;
    self.arkFastEpField.superview.hidden = !isVolc;
    if (isVolc) {
        self.openaiBaseUrlLabel.stringValue = @"Fast EP";
        self.openaiBaseUrlLabel.alphaValue = 1.0;
        self.arkFastEpField.enabled = YES;
        self.arkFastEpField.superview.alphaValue = 1.0;
    } else if (!isOpenAi) {
        self.openaiBaseUrlField.enabled = NO;
        self.openaiBaseUrlField.superview.alphaValue = 0.48;
        self.openaiBaseUrlLabel.alphaValue = 0.48;
        self.openaiBaseUrlLabel.stringValue = @"服务协议";
        self.openaiBaseUrlField.placeholderString = @"wss://generativelanguage.googleapis.com (v1beta)";
    } else {
        self.openaiBaseUrlField.enabled = YES;
        self.openaiBaseUrlField.superview.alphaValue = 1.0;
        self.openaiBaseUrlLabel.alphaValue = 1.0;
        self.openaiBaseUrlLabel.stringValue = @"Base URL";
        self.openaiBaseUrlField.placeholderString = @"https://api.openai.com/v1";
    }
    self.seedInput.hidden = self.seedFallback.hidden = isOpenAi;
    self.openAiInput.hidden = self.openAiFallback.hidden = !isOpenAi;
    self.costModeVoiceSeg.selectedSegment = isEco ? 0 : 1;
    self.abFastTierVoiceCheck.state = effectiveFast ? NSControlStateValueOn : NSControlStateValueOff;
    self.abFastTierVoiceCheck.enabled = !isEco && !oaiRealtime;
    self.openAiSteerCheck.state = !oaiRealtime && self.enableOpenAiSteer;
    self.openAiSteerCheck.enabled = !oaiRealtime;
    self.openAiMicCheck.state = !muted;
    if (isOpenAi && muted) self.modelStatus.stringValue=@"语音已关闭。在「语音与画面」中打开语音输入后，可使用麦克风。";
    self.speechStatus.stringValue=muted?@"语音已关闭。可以在悬浮条中输入文字指令。":(isOpenAi ? self.modelStatus.stringValue :(real?@"当前使用实时音视频。连接中断后会先重连，必要时再切换到方舟。":@"当前使用方舟分段语音。说完一条指令后，原声和画面会一起发出。"));
    if (backend == 0 && !muted && self.wakeCheck.state==NSControlStateValueOn) {
        self.speechStatus.stringValue=real?@"以「豆豆」开头，例如「豆豆，圈出搜索框」。实时连接断开时会关闭麦克风。":@"需要开启 Seed-Realtime 并配置密钥，或先关闭唤醒词。";
    }
    self.wakeCheck.enabled=!muted;
    self.sharedMicCheck.enabled=!muted && [NSProcessInfo.processInfo isOperatingSystemAtLeastVersion:(NSOperatingSystemVersion){14,2,0}];
    self.realtimeCheck.enabled=!muted;
    self.parallelSpeechCheck.enabled=real && !muted;
    if (backend == 0 && real && !muted && self.parallelSpeechCheck.state==NSControlStateValueOn && self.wakeCheck.state!=NSControlStateValueOn) {
        self.speechStatus.stringValue=@"双路已开启。流式识别不可用时继续使用 Seed-Realtime。";
    }
    NSArray *states=@[@(self.canSee),@(self.canAct),@(self.canHear),@(self.canMonitor)];
    if (self.permMonitorLabel) {
        NSArray *labels=@[self.permScreenLabel,self.permAxLabel,self.permMicLabel,self.permMonitorLabel];
        for(NSInteger j=0;j<(NSInteger)labels.count;j++){
            BOOL ok=[states[j]boolValue];NSTextField *label=labels[j];
            label.stringValue=j==3?(ok?@"已启用":@"未启用"):(ok?@"已允许":@"未允许");
            label.textColor=ok?DDColor(DDSuccess):DDColor(DDWarning);
        }
    }
    self.realtimeLabel.textColor=self.haveVoice?DDColor(DDSuccess):DDMuted();
    BOOL activeKeyOk = backend == 1 ? self.haveOpenAi : (backend == 2 ? self.haveGemini : self.haveArk);
    NSString *activeStatus = backend == 1
        ? (self.openaiStatusText ?: @"未配置")
        : (backend == 2 ? (self.geminiStatusText ?: @"未配置") : (self.arkStatusText ?: @"未配置"));
    self.arkKeyLabel.stringValue = activeStatus;
    self.arkKeyLabel.textColor=activeKeyOk?DDColor(DDSuccess):DDMuted();
    BOOL needsInput=i==0||i==2;
    BOOL allowed=self.canSee&&(!needsInput||self.canAct);
    BOOL ready=allowed && activeKeyOk;
    self.readyLabel.stringValue=ready?@"已就绪":(!allowed?@"需要系统权限":@"需要模型密钥");
    self.readyDot.contentTintColor=ready?DDColor(DDSuccess):DDColor(DDWarning);
}
