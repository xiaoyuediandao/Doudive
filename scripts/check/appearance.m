// Render the production AppKit views into bitmaps, without ordering a
// window on screen, capturing a desktop or connecting to a model.
#import "doudive_ui.m"
#import "doudive_guide.m"
#import "doudive_overlay.m"
int32_t doudive_mic_permission_status(void) { return 0; }
void doudive_mic_request_permission(void) { abort(); }

static void require(BOOL ok, NSString *reason) {
    if (!ok) { fprintf(stderr,"FAIL %s\n",reason.UTF8String); exit(1); }
}
static CGFloat linear(CGFloat channel) {
    return channel<=.04045 ? channel/12.92 : pow((channel+.055)/1.055,2.4);
}
static CGFloat brightness(NSColor *color) {
    NSColor *rgb=[color colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    return .2126*linear(rgb.redComponent)+.7152*linear(rgb.greenComponent)+.0722*linear(rgb.blueComponent)+.05;
}
static void contrast(DDPalette palette, BOOL dark) {
    DDColorRole pairs[][2]={
        {DDInk,DDSurface},{DDInk,DDCanvas},{DDInk,DDInset},{DDSecondary,DDSurface},
        {DDSecondary,DDCanvas},{DDSecondary,DDSidebar},{DDAccentInk,DDSelection},
        {DDAccentInk,DDWash},{DDAccentFill,DDOnAccent},{DDSuccess,DDSurface},
        {DDWarning,DDWarningWash},{DDDanger,DDOnAccent}
    };
    for (NSUInteger i=0;i<sizeof(pairs)/sizeof(pairs[0]);i++) {
        CGFloat a=brightness(DDPaletteColor(palette,pairs[i][0],dark));
        CGFloat b=brightness(DDPaletteColor(palette,pairs[i][1],dark));
        require(MAX(a,b)/MIN(a,b)>=4.5,[NSString stringWithFormat:@"contrast pair %lu in %@",i,DDPaletteName(palette)]);
    }
}

// Read only the rendered ink inside each sample, ignoring the glass edges.
// Coordinates and tolerance are in points so this works at 1x and 2x.
static CGFloat inkCenter(NSBitmapImageRep *rep, NSRect box, BOOL dark) {
    CGFloat scale=rep.pixelsWide/rep.size.width;
    NSInteger lo=rep.pixelsHigh,hi=-1;
    for (NSInteger y=ceil(NSMinY(box)*scale);y<NSMaxY(box)*scale;y++) {
        for (NSInteger x=ceil(NSMinX(box)*scale);x<NSMaxX(box)*scale;x++) {
            NSColor *c=[[rep colorAtX:x y:y] colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
            CGFloat r=c.redComponent,g=c.greenComponent,b=c.blueComponent;
            if (c.alphaComponent>.5 && (dark ? MAX(r,MAX(g,b))>.41 : MIN(r,MIN(g,b))<.68)) {
                lo=MIN(lo,y); hi=MAX(hi,y);
                break;
            }
        }
    }
    require(hi>=lo,@"missing ink");
    return (lo+hi+1)/(2.*scale);
}
static void alignment(NSBitmapImageRep *rep, NSString *name, BOOL dark) {
    if ([name isEqual:@"guide"]) {
        CGFloat field=inkCenter(rep,NSMakeRect(48,60,160,30),dark);
        CGFloat label=inkCenter(rep,NSMakeRect(326,62,62,26),dark);
        require(fabs(field-75)<=1 && fabs(label-75)<=1,@"guide alignment");
    }
    if ([name isEqual:@"task-label"]) {
        CGFloat mark=inkCenter(rep,NSMakeRect(5,4,22,24),dark);
        CGFloat text=inkCenter(rep,NSMakeRect(31,5,rep.size.width-42,22),dark);
        require(fabs(mark-16)<=.5 && fabs(text-16)<=.5 && fabs(text-mark)<=.5,@"task label alignment");
        printf(" label %.2f / %.2f",mark,text);
    }
    if ([@[@"command",@"editing",@"working",@"listening",@"paused"] containsObject:name]) {
        BOOL active=![@[@"command",@"editing"] containsObject:name];
        CGFloat text=inkCenter(rep,NSMakeRect(22,13,147,28),dark);
        CGFloat mic=inkCenter(rep,NSMakeRect(active?186:216,13,26,28),dark);
        require(fabs(text-mic)<=1 && fabs(mic-27)<=1,
            [NSString stringWithFormat:@"%@ alignment %.2f / %.2f",name,text,mic]);
        if (active) {
            CGFloat stop=inkCenter(rep,NSMakeRect(217,13,27,28),dark);
            require(fabs(mic-stop)<=1 && fabs(text-stop)<=1,@"stop alignment");
        }
    }
}
static void preferences(void) {
    NSString *suite=[@"DoudiveCheck." stringByAppendingString:NSUUID.UUID.UUIDString];
    NSUserDefaults *prefs=[[NSUserDefaults alloc] initWithSuiteName:suite];
    DDApplyAppearance(DDJade,DDDarkMode,prefs);
    DDApplyAppearance(DDBay,DDFollowSystem,nil);
    require(!NSApp.appearance,@"follow system");
    DDRestoreAppearance(prefs);
    require(DDCurrentPalette()==DDJade && DDDark(NSApp.effectiveAppearance),@"persisted mode");
    [prefs removePersistentDomainForName:suite];
    DDRestoreAppearance(prefs);
    require(DDCurrentPalette()==DDBay && !NSApp.appearance,@"default preset");
}
static DDGuideView *guideSample(void) {
    DDGuideView *guide=[[DDGuideView alloc] initWithFrame:NSMakeRect(0,0,470,150)];
    guide.target=NSMakeRect(40,55,208,40);
    guide.tip=@"项目名称"; guide.style=3;
    guide.nearby=@[];
    [guide layoutMarker];
    require(!NSIntersectsRect(guide.target,guide.badge) && NSContainsRect(guide.bounds,guide.badge),@"guide placement");
    return guide;
}

static NSString *folder;
static void shot(NSView *view, NSString *name) {
    [view layoutSubtreeIfNeeded];
    [view setNeedsDisplay:YES];
    [view.window displayIfNeeded]; [CATransaction flush];
    [view.effectiveAppearance performAsCurrentDrawingAppearance:^{
        NSBitmapImageRep *rep=[view bitmapImageRepForCachingDisplayInRect:view.bounds];
        [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
        alignment(rep,name,DDDark(view.effectiveAppearance));
        // Normalize the capture to the same sRGB space as the source tokens.
        NSBitmapImageRep *rgb=[rep bitmapImageRepByConvertingToColorSpace:NSColorSpace.sRGBColorSpace
            renderingIntent:NSColorRenderingIntentRelativeColorimetric];
        NSData *png=[rgb representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        NSString *file=[folder stringByAppendingPathComponent:[name stringByAppendingPathExtension:@"png"]];
        if (![png writeToFile:file atomically:YES]) abort();
    }];
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc!=2) return 2;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        preferences();
        gUI=[DoudiveUIController new];
        [gUI setupFloatingPanel];
        [gUI setupConfirmPillPanel];
        [gUI setupSettingsWindow];
        [gUI.modelPopup removeAllItems];
        [gUI.modelPopup addItemWithTitle:@"DeepSeek V4.1 Flash"];
        gUI.modelPopup.lastItem.representedObject=@"flash";
        gUI.modelPopup.enabled=YES;
        gUI.currentModelId=gUI.defaultModelId=@"flash";
        gUI.actionSpeedSeg.selectedSegment=2;
        gUI.captureModeSeg.selectedSegment=1;
        gUI.realtimeCheck.state=gUI.sharedMicCheck.state=gUI.axCheck.state=gUI.sysOneCheck.state=1;
        gUI.recoveryCheck.state=gUI.docCheck.state=1;
        gUI.supportsRecovery=YES;
        gUI.haveVoice=gUI.haveArk=gUI.canSee=gUI.canAct=YES;
        gUI.canHear=NO;
        gUI.arkKeyLabel.stringValue=gUI.realtimeLabel.stringValue=@"已配置 · macOS 钥匙串";
        gUI.customPromptField.stringValue=@"在目标应用内完成操作，保留结果供检查。只在我提问时简短回答。";
        [(DDEntryPanel *)gUI.customPromptField.superview layoutField];
        [gUI updateSettingsLabels];
        require(gUI.tabs.numberOfTabViewItems==6,@"six tabs");
        require(gUI.appearanceMode.segmentCount==DDModeCount,@"mode choices");
        require(gUI.paletteButtons.count==DDPaletteCount,@"palette choices");
        require(fabs(NSMidY(gUI.customPromptField.frame)-NSMidY(gUI.customPromptField.superview.bounds))<.1,@"prompt alignment");
        require(DDMenuMark().isTemplate,@"menu template");
        require(gUI.appearanceMode.action==@selector(changeMode:),@"mode target");
        [gUI.completionCheck performClick:nil];
        require(gUI.completionCheck.state==NSControlStateValueOn,@"toggle action");
        [gUI.completionCheck performClick:nil];
        require(gUI.completionCheck.state==NSControlStateValueOff,@"toggle reset");
        DDCommandBar *bar=gUI.bar;
        DoudiveOverlayView *overlay=[[DoudiveOverlayView alloc] initWithFrame:NSMakeRect(0,0,470,200)];
        NSWindow *overlayWindow=[[NSWindow alloc] initWithContentRect:overlay.frame
             styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
        overlayWindow.contentView=overlay;
        CALayer *bubble=[overlay makeSpeechBubble:@"已停在预览页" atPoint:NSMakePoint(125,100)];
        [overlay.annotationsRoot addSublayer:bubble];
        NSWindow *sample=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,470,150)
            styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
        sample.contentView=[[DDPane alloc] initWithFrame:NSMakeRect(0,0,470,150)];
        DDPane *root=(DDPane *)sample.contentView;
        root.tint=DDColor(DDCanvas);
        DDGuideView *guide=guideSample();
        DDPane *field=DDPanel(root,guide.target,DDColor(DDSurface),8);
        field.stroke=DDColor(DDBorder);
        DDText(field,@"请输入项目名称",NSInsetRect(field.bounds,10,0),13,NSFontWeightRegular,DDMuted());
        [root addSubview:guide];
        DDLogoView *logo=[[DDLogoView alloc] initWithFrame:NSMakeRect(0,0,150,150)];
        NSWindow *markWindow=[[NSWindow alloc] initWithContentRect:logo.bounds
              styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
        markWindow.contentView=logo;
        bar.immediate=YES;
        NSArray *names=@[@"general",@"models",@"voice",@"privacy",@"logs",@"appearance"];
        for(NSInteger dark=0;dark<=1;dark++) {
            for(NSInteger palette=0;palette<DDPaletteCount;palette++) @autoreleasepool {
                DDApplyAppearance(palette,dark?DDDarkMode:DDLight,nil);
                contrast(palette,dark);
                printf("%s %s",DDPaletteName(palette).UTF8String,dark?"dark":"light");
                require(gUI.appearanceMode.selectedSegment==DDCurrentMode(),@"mode sync");
                require(DDDark(gUI.settingsWindow.effectiveAppearance)==dark,@"window appearance");
                for (DDPaletteButton *b in gUI.paletteButtons) {
                    require((b.tag==palette)==(b.state==NSControlStateValueOn) && b.checkmark.hidden==(b.tag!=palette),@"swatch sync");
                }
                [overlayWindow displayIfNeeded];
                require(CGColorEqualToColor(overlay.borderFlashLayer.strokeColor,DDPaletteColor(palette,DDAccentInk,dark).CGColor),
                        @"overlay accent");
                require(CGColorEqualToColor(bubble.backgroundColor,DDPaletteColor(palette,DDSurface,dark).CGColor),@"bubble color");
                folder=[[NSString stringWithUTF8String:argv[1]] stringByAppendingPathComponent:
                    [NSString stringWithFormat:@"%@-%@",@[@"bay",@"jade",@"dusk"][palette],dark?@"dark":@"light"]];
                [NSFileManager.defaultManager createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:nil error:nil];
                for (NSInteger i=0;i<(NSInteger)names.count;i++) {
                    DDNavButton *nav=gUI.navItems[i];
                    [nav sendAction:nav.action to:nav.target];
                    require(nav.selected && [gUI.tabs indexOfTabViewItem:gUI.tabs.selectedTabViewItem]==i,@"tab selection");
                    shot(gUI.settingsWindow.contentView,names[i]);
                }
                shot(logo,@"mark");
                [gUI configureConfirmation:@"要移除这一行吗？" detail:@"请核对资料中要移除的行\n「基础远程巡检维护包」" remaining:8];
                shot(gUI.confirmPanel.contentView,@"confirm");
                [gUI configureConfirmation:@"允许这次操作吗？" detail:@"确认后将提交当前表单。" remaining:8];
                shot(gUI.confirmPanel.contentView,@"approval");
                shot(root,@"guide");
                bar.taskCaption=@"筛选并核对预览";
                bar.code=3; bar.voice=NO; bar.held=NO; bar.editor.string=@"";
                [bar updateMic]; [bar refresh]; [bar render:NO]; [bar positionActivity];
                shot(bar.indicator.contentView,@"task-label");
                shot(bar,@"working");
                bar.taskCaption=@"核对项目名称和预算，按表格顺序逐行检查已经选中的项目";
                [bar positionActivity];
                require(NSWidth(bar.indicator.frame)<=NSWidth(bar.window.frame)-16,@"long label cap");
                bar.taskCaption=@""; bar.code=0;
                [bar refresh]; [bar render:NO];
                shot(bar,@"command");
                bar.voice=YES;
                [bar updateMic]; [bar refresh]; [bar render:NO];
                shot(bar,@"listening");
                [bar positionActivity];
                shot(bar.indicator.contentView,@"waveform");
                bar.voice=NO; bar.held=YES;
                [bar updateMic]; [bar refresh]; [bar render:NO]; shot(bar,@"paused");
                bar.held=NO; [bar refresh];
                bar.editor.string=@"帮我打开项目周报";
                [bar render:NO]; bar.ring.focused=YES; [bar.ring setNeedsDisplay:YES]; shot(bar,@"editing");
                bar.editor.string=@"先把项目名称填成「海风」，备注保留原文。\n填好后停在预览页，等我检查。";
                [bar render:NO]; shot(bar,@"multiline");
                bar.ring.focused=NO; [bar.ring setNeedsDisplay:YES];
                puts(" PASS");
            }
        }
    }
    return 0;
}
