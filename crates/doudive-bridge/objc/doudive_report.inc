// Imported inside DoudiveUIController. Consent is per run, never a preference.
- (void)toggleVoiceReport:(id)sender {
    (void)sender;
    DoudiveCallbacks cb=doudive_get_callbacks();
    if (self.diagnosing) {
        if (cb.on_toggle_voice) cb.on_toggle_voice(false);
        return;
    }
    if (!cb.on_voice_report) return;
    if (self.voiceMode) {
        NSAlert *busy=[NSAlert new];
        busy.messageText=@"请先关麦，再开始语音诊断";
        busy.informativeText=@"诊断从一次新的开麦开始，不会补录之前的声音。";
        [busy runModal];
        return;
    }
    [NSApp activateIgnoringOtherApps:YES];
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"开始一次语音诊断？";
    alert.informativeText=@"将开麦并按当前设置共享屏幕，语音指令会正常执行。收音、发送和识别状态会写入本机日志，不含指令原文。关麦或满 90 秒后结束。\n\n勾选下方选项会另存麦克风录音、屏幕画面和指令原文，可能含有隐私信息。请先关闭敏感内容。诊断文件不会自动上传。";
    NSButton *raw=[NSButton checkboxWithTitle:@"仅本次附上原始资料（录音、画面、文字）" target:nil action:nil];
    raw.state=NSControlStateValueOff;
    [raw sizeToFit];
    alert.accessoryView=raw;
    [alert addButtonWithTitle:@"开始并开麦"];
    [alert addButtonWithTitle:@"取消"];
    if (self.lastReportPath.length) [alert addButtonWithTitle:@"显示上次日志"];
    NSModalResponse result=[alert runModal];
    if (result==NSAlertThirdButtonReturn && self.lastReportPath.length) {
        [NSWorkspace.sharedWorkspace selectFile:self.lastReportPath inFileViewerRootedAtPath:@""];
        return;
    }
    if (result!=NSAlertFirstButtonReturn || self.voiceMode || self.diagnosing) return;
    [self.settingsWindow orderOut:nil];
    [self returnKeyboardToTarget];
    cb.on_voice_report(raw.state==NSControlStateValueOn);
}

- (void)setDiagnosticActive:(BOOL)active media:(BOOL)media {
    self.diagnosing=active;
    self.diagnosticMedia=active && media;
    self.reportButton.title=self.reportItem.title=active?@"结束语音诊断":@"语音诊断…";
    for (NSMenuItem *item in self.bar.menu.itemArray) {
        if (item.action==@selector(toggleVoiceReport:)) item.title=self.reportItem.title;
    }
    self.bar.diagnosticLevel=nil;
    self.reportMeter.stringValue=active?@"正在开麦…":@"";
    NSStatusBarButton *badge=self.statusItem.button;
    self.statusItem.length=active?NSVariableStatusItemLength:NSSquareStatusItemLength;
    badge.imagePosition=active?NSImageLeft:NSImageOnly;
    badge.title=active?(media?@" 录制 90":@" 诊断 90"):@"";
    badge.toolTip=active?@"语音诊断中，点击菜单可结束":@"Doudive";
    [badge setAccessibilityLabel:badge.toolTip];
    if (active) doudive_ui_append_log(media?"语音诊断已开始 · 本次附带原始资料":"语音诊断已开始 · 仅记录状态");
}

- (void)showReport:(NSData *)payload log:(NSString *)path media:(BOOL)media {
    self.lastReportPath=path;
    doudive_ui_append_log(path.length?"语音诊断已结束 · 日志已存到本机，可在「语音诊断」中查看":"语音诊断已结束 · 未能写入日志目录");
    if (!payload.length && path.length && !media) {
        [NSWorkspace.sharedWorkspace selectFile:path inFileViewerRootedAtPath:@""];
        return;
    }
    [NSApp activateIgnoringOtherApps:YES];
    if (!payload.length) {
        NSAlert *failed=[NSAlert new];
        failed.messageText=@"未能生成诊断包";
        failed.informativeText=path.length?@"状态日志已保留，可在「语音诊断」中查看。":@"请检查可用磁盘空间和文件权限。";
        [failed runModal];
        return;
    }
    NSSavePanel *panel=[NSSavePanel savePanel];
    panel.title=@"保存语音诊断包";
    panel.message=media?@"仅保存在本机。分享前请检查录音、屏幕和指令内容。取消将丢弃原始资料。":@"仅包含本次诊断的状态日志。";
    NSDateFormatter *stamp=[NSDateFormatter new];
    stamp.locale=[NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
    stamp.dateFormat=@"yyyyMMdd-HHmmss";
    panel.nameFieldStringValue=[NSString stringWithFormat:@"Doudive-%@-%@.zip",media?@"Private":@"Log",[stamp stringFromDate:NSDate.date]];
    panel.extensionHidden=NO;
    while ([panel runModal]==NSModalResponseOK) {
        NSError *error=nil;
        if (DDWriteReport(payload,panel.URL,&error)) {
            [NSWorkspace.sharedWorkspace activateFileViewerSelectingURLs:@[panel.URL]];
            return;
        }
        [[NSAlert alertWithError:error] runModal];
    }
}
