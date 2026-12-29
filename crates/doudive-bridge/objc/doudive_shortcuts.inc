// Two fixed physical keys. Only their modifiers are configurable, so
// Escape and ordinary typing can never turn into a microphone shortcut.
- (NSPopUpButton *)shortcutPicker:(BOOL)voice in:(NSView *)keys y:(CGFloat)y {
    NSArray *options=voice?
        @[@(NSEventModifierFlagCommand),@(NSEventModifierFlagShift|NSEventModifierFlagCommand),
          @(NSEventModifierFlagControl|NSEventModifierFlagOption),@0]:
        @[@(NSEventModifierFlagControl),@(NSEventModifierFlagControl|NSEventModifierFlagOption),
          @(NSEventModifierFlagShift|NSEventModifierFlagCommand),@0];
    DDPopUpButton *picker=[[DDPopUpButton alloc]initWithFrame:NSMakeRect(402,y+8,150,28) pullsDown:NO];
    picker.font=[NSFont systemFontOfSize:12 weight:NSFontWeightMedium];
    for(NSNumber *mods in options){
        [picker addItemWithTitle:DDShortcutName(mods.unsignedLongLongValue,voice)];
        picker.lastItem.representedObject=mods;
    }
    NSUserDefaults *defaults=NSUserDefaults.standardUserDefaults;
    NSString *prefKey=DDPreference(voice);
    // Fresh installs must never hijack Ctrl+Space (macOS Chinese/English IME switch)
    // or Cmd+D (Safari bookmark / editor multi-cursor). Default safely to Ctrl+Opt+Space / Ctrl+Opt+D.
    NSInteger defaultIdx=voice ? 2 : 1;
    NSInteger selected=[defaults objectForKey:prefKey]!=nil ? [defaults integerForKey:prefKey] : defaultIdx;
    [picker selectItemAtIndex:selected>=0 && selected<picker.numberOfItems ? selected:defaultIdx];
    picker.target=self;
    picker.action=@selector(changeShortcut:);
    picker.toolTip=voice?@"⌘D 也用于 Safari 添加书签。可换键或关闭全局快捷键。":@"⌃空格 也用于切换输入法。可换键或关闭全局快捷键。";
    [picker setAccessibilityLabel:voice?@"语音输入快捷键":@"悬浮条快捷键"];
    [keys addSubview:picker];
    NSTextField *status=DDText(keys,@"",NSMakeRect(246,y+12,148,20),12,NSFontWeightMedium,DDColor(DDWarning));
    status.alignment=NSTextAlignmentRight;
    if(voice){self.voiceKey=picker;self.voiceKeyStatus=status;}
    else {self.panelKey=picker;self.panelKeyStatus=status;}
    return picker;
}

- (void)applyShortcut:(BOOL)voice {
    NSPopUpButton *picker=voice?self.voiceKey:self.panelKey;
    NSTextField *warning=voice?self.voiceKeyStatus:self.panelKeyStatus;
    DDShortcutSlot *slot=&gBindings[voice?1:0];
    uint32_t flags=[picker.selectedItem.representedObject unsignedIntValue];
    if(slot->handle){
        // Retire the ID first. A key-down already queued for an earlier
        // assignment must never switch a newly configured microphone.
        slot->identifier=0;
        UnregisterEventHotKey(slot->handle);
        slot->handle=NULL;
    }
    slot->flags=0;
    DDPublishShortcuts();
    if(flags && gShortcutSupport) {
        UInt32 mods=0;
        if(flags & NSEventModifierFlagCommand)mods|=cmdKey;
        if(flags & NSEventModifierFlagControl)mods|=controlKey;
        if(flags & NSEventModifierFlagShift)mods|=shiftKey;
        if(flags & NSEventModifierFlagOption)mods|=optionKey;
        EventHotKeyID hk={'DOUD',++gNextKeyID};
        EventHotKeyRef ref=NULL;
        OSStatus result=RegisterEventHotKey(voice?kVK_ANSI_D:kVK_Space,mods,hk,GetApplicationEventTarget(),0,&ref);
        if(result==noErr && ref){
            slot->identifier=hk.id;
            slot->handle=ref;
            slot->flags=flags;
        }
    }
    DDPublishShortcuts();
    warning.stringValue=flags && !slot->flags?@"快捷键不可用":@"";
    warning.toolTip=@"可能已被系统或其他应用占用，请选择另一组按键。";
    NSArray<NSMenuItem *> *items=voice?@[self.mainVoiceItem,self.statusVoiceItem]:@[self.statusPanelItem];
    for(NSMenuItem *item in items) {
        item.keyEquivalent=slot->flags?(voice?@"d":@" "):@"";
        item.keyEquivalentModifierMask=slot->flags;
    }
    [self.bar updateMic];
}
- (void)changeShortcut:(NSPopUpButton *)sender {
    BOOL voice=sender==self.voiceKey;
    if(!voice && sender!=self.panelKey)return;
    [NSUserDefaults.standardUserDefaults setInteger:sender.indexOfSelectedItem forKey:DDPreference(voice)];
    [self applyShortcut:voice];
}
// Carbon delivers only this chord. It does not need a keyboard listener.
// Reserve nothing while idle and never replace another app's shortcut.
- (void)syncStopShortcut {
    BOOL want=self.bar.active && !self.canMonitor && gShortcutSupport;
    if(!want && gStopKey.handle){
        gStopKey.identifier=0;
        UnregisterEventHotKey(gStopKey.handle);
        gStopKey.handle=NULL;
    } else if(want && !gStopKey.handle) {
        EventHotKeyID hk={'DOUD',++gNextKeyID};
        EventHotKeyRef ref=NULL;
        if(RegisterEventHotKey(kVK_ANSI_Period,cmdKey|optionKey|controlKey,hk,
                               GetApplicationEventTarget(),0,&ref)==noErr && ref){
            gStopKey.identifier=hk.id;
            gStopKey.handle=ref;
        }
    }
    DDPublishShortcuts();
    BOOL unavailable=!gShortcutSupport || (self.bar.active && !gStopKey.handle);
    self.stopKeyLeft.stringValue=self.canMonitor?@"Esc":(unavailable?@"点":@"⌃⌥⌘");
    self.stopKeyRight.stringValue=self.canMonitor?@"Esc":(unavailable?@"停止":@".");
    self.bar.stop.toolTip=self.canMonitor?@"停止任务与收音（双击 Esc）":
        (gStopKey.handle?@"停止任务与收音（⌃⌥⌘.）":@"停止任务与收音");
}
- (void)registerGlobalHotkeys {
    EventTypeSpec spec={kEventClassKeyboard,kEventHotKeyPressed};
    gShortcutSupport=InstallApplicationEventHandler(&hotKeyHandler,1,&spec,NULL,NULL)==noErr;
    [self applyShortcut:NO];
    [self applyShortcut:YES];
    [self syncStopShortcut];
    // Settings remains an app-local command. Never intercept a disabled
    // or conflicting voice shortcut in an editor or settings field.
    __weak typeof(self) weakSelf=self;
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *ev) {
        NSEventModifierFlags mods=ev.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
        if(mods==NSEventModifierFlagCommand && [ev.charactersIgnoringModifiers isEqualToString:@","]){
            [weakSelf menuOpenSettings:nil];
            return nil;
        }
        return ev;
    }];
}
