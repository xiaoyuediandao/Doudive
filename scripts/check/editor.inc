// Local control + recovery fixture only. No NSDocument, TextEdit, Apple Events,
// system clipboard, key window or event injection. The second title collides.
static void editorChecks(void) {
    NSString *text=@"你好，星球！  0123\n编号：0042。";
    NSMutableArray<NSPanel *> *panels=[NSMutableArray array];
    NSMutableArray<NSTextView *> *editors=[NSMutableArray array];
    for (NSUInteger i=0; i<2; i++) {
        NSRect rect=NSMakeRect(0,0,320,120);
        NSPanel *panel=[[NSPanel alloc] initWithContentRect:rect
                                                 styleMask:NSWindowStyleMaskNonactivatingPanel
                                                   backing:NSBackingStoreBuffered defer:YES];
        panel.title=@"未命名2";
        NSTextView *editor=[[NSTextView alloc] initWithFrame:rect];
        editor.automaticTextReplacementEnabled=NO;
        editor.automaticSpellingCorrectionEnabled=NO;
        editor.automaticQuoteSubstitutionEnabled=NO;
        panel.contentView=editor;
        require([panel makeFirstResponder:editor],@"editor must be focusable");
        [panels addObject:panel];
        [editors addObject:editor];
    }
    require([panels[0].title isEqual:panels[1].title] && panels[0]!=panels[1],@"same name, distinct windows");
    require(panels[0].firstResponder==editors[0] && panels[1].firstResponder==editors[1],@"own first responders");
    require(!panels[0].visible && !panels[1].visible && !NSApp.keyWindow,@"no real focus");
    NSTextView *target=(NSTextView *)panels[0].firstResponder;
    [target insertText:text replacementRange:NSMakeRange(0,0)];
    require([target.string isEqualToString:text] && !editors[1].string.length,@"exact two lines in target only");
    require([target.string componentsSeparatedByString:@"\n"].count==2 && target.selectedRange.location==text.length,@"line count and insertion point");
    // Query the same native line metadata without a selection change.
    // NSTextView speaks AppKit coordinates. The system AX client separately
    // tests top-left screen coordinates and display scaling.
    NSRange selected=target.selectedRange;
    [target.layoutManager ensureLayoutForTextContainer:target.textContainer];
    NSRange range=[target accessibilityRangeForLine:0];
    NSRange second=[target accessibilityRangeForLine:1];
    NSRange visible=[target accessibilityVisibleCharacterRange];
    NSString *raw=[target accessibilityStringForRange:range];
    NSString *first=[raw stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    NSRange body=[raw rangeOfString:first];
    NSRect firstBox=[target accessibilityFrameForRange:body];
    require([first isEqualToString:@"你好，星球！  0123"] && firstBox.size.width<target.bounds.size.width-18,
            @"line marker excludes the terminating line break");
    NSRect secondBox=[target accessibilityFrameForRange:second];
    printf("first range %lu+%lu second %lu+%lu visible %lu+%lu first %.1fx%.1f second %.1fx%.1f\n",
        (unsigned long)range.location,(unsigned long)range.length,(unsigned long)second.location,(unsigned long)second.length,
        (unsigned long)visible.location,(unsigned long)visible.length,
        firstBox.size.width,firstBox.size.height,secondBox.size.width,secondBox.size.height);
    require(range.location==0 && range.length>0 && NSMaxRange(range)<=second.location && visible.location==0
        && NSMaxRange(visible)>=NSMaxRange(range) && firstBox.size.width>0 && firstBox.size.height>0
        && secondBox.size.width>0 && NSMidY(firstBox)>NSMidY(secondBox),@"native first line accessibility metadata");
    require(NSEqualRanges(selected,target.selectedRange) && [target.string isEqualToString:text],@"line read must not select or edit");
    NSData *rtf=[target RTFFromRange:NSMakeRange(0,target.string.length)];
    require(rtf.length>0,@"synthetic recovery data");
    // Simulate an independent autosave, even though the command never saved.
    NSFileManager *fm=NSFileManager.defaultManager;
    NSURL *dir=[fm.temporaryDirectory URLByAppendingPathComponent:NSUUID.UUID.UUIDString isDirectory:YES];
    require([fm createDirectoryAtURL:dir withIntermediateDirectories:NO attributes:nil error:nil],@"own unique temporary directory");
    NSURL *draft=[dir URLByAppendingPathComponent:@"recovery.rtf"];
    BOOL written=[rtf writeToURL:draft options:NSDataWritingAtomic error:nil];
    NSData *restored=written ? [NSData dataWithContentsOfURL:draft] : nil;
    BOOL removed=[fm removeItemAtURL:dir error:nil];
    require(removed && ![fm fileExistsAtPath:dir.path],@"remove only own temporary fixture");
    require([restored isEqualToData:rtf],@"temporary copy can survive without manual save");
    NSAttributedString *read=[[NSAttributedString alloc] initWithRTF:restored documentAttributes:NULL];
    require([read.string isEqualToString:text],@"RTF round trip preserves exact Unicode and LF");
    puts("PASS offscreen text, identical window titles, separate first responders, two exact lines, simulated RTF recovery and cleanup");
}

// Inspect only event objects in memory. No CGEventPost or NSApp delivery.
static void consentChecks(void) {
    for (int pointer=0;pointer<2;++pointer) {
        for (int tagged=0;tagged<2;++tagged) {
            CGEventSourceRef source=CGEventSourceCreate(pointer ? kCGEventSourceStateHIDSystemState : kCGEventSourceStatePrivate);
            require(source!=NULL,@"event source");
            CGEventRef event=pointer
                ? CGEventCreateMouseEvent(source,kCGEventLeftMouseUp,CGPointMake(52,32),kCGMouseButtonLeft)
                : CGEventCreateKeyboardEvent(source,48,true);
            CFRelease(source);
            require(event!=NULL,@"synthetic event");
            // Set the source tag once per event, just as the input controller does.
            if (tagged) CGEventSetIntegerValueField(event,kCGEventSourceUserData,INT64_C(0x444F554449564501));
            NSEvent *local=[NSEvent eventWithCGEvent:event];
            require(local.CGEvent && DDIsAgentInput(event)==tagged && DDIsAgentInput(local.CGEvent)==tagged,
                    @"AppKit identifies tagged events only");
            CFRelease(event);
        }
    }
    puts("PASS synthetic consent events, tagged Tab and click, no delivery");
}
