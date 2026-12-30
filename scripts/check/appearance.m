// Exercise real AppKit views (including visible mount checks) without
// capturing the desktop or connecting to a model.
#import <AppKit/AppKit.h>
static NSPasteboard *testAnswerPasteboard;
#define DD_ANSWER_TEST_PASTEBOARD testAnswerPasteboard
static NSDictionary *lastBriefEvent;
static void captureBriefEvent(const char *raw) {
    NSData *data = [[NSString stringWithUTF8String:raw] dataUsingEncoding:NSUTF8StringEncoding];
    lastBriefEvent = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
}
static NSDictionary *lastSettingsEvent;
static void captureSettingsEvent(const char *raw) {
    NSData *data = [[NSString stringWithUTF8String:raw] dataUsingEncoding:NSUTF8StringEncoding];
    lastSettingsEvent = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
}
// Exercise the real WindowServer mount on an offscreen, non-key window.
// Regular negative tests never order a window at all.
static BOOL testOrderMarkerWindow = NO;
static void orderTestMarkerWindow(NSWindow *w) {
    if (!testOrderMarkerWindow) return;
    CGFloat edge = 0;
    for (NSScreen *s in NSScreen.screens) edge=MAX(edge,NSMaxX(s.frame));
    [w setFrameOrigin:NSMakePoint(edge+512,-512)];
    [w setLevel:kCGDesktopWindowLevel-1];
    [w orderFrontRegardless];
}
#define DD_PRESENT_MARKER_WINDOW(window) orderTestMarkerWindow(window)
#import "doudive_ui.m"
#import "doudive_guide.m"
#import "doudive_overlay.m"
#import "doudive_skydive_canvas.m"
int32_t doudive_mic_permission_status(void) { return 0; }
void doudive_mic_request_permission(void) { abort(); }
void doudive_audio_play_cue(int32_t cue_kind) { (void)cue_kind; }
void doudive_capture_include_window(uint32_t window_id) { (void)window_id; }
void doudive_capture_exclude_window(uint32_t window_id) { (void)window_id; }

static void require(BOOL ok, NSString *reason) {
    if (!ok) { fprintf(stderr,"FAIL %s\n",reason.UTF8String); exit(1); }
}
#import "annotations.inc"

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
        {DDWarning,DDWarningWash},{DDDanger,DDOnAccent},{DDOnSignal,DDSignal}
    };
    for (NSUInteger i=0;i<sizeof(pairs)/sizeof(pairs[0]);i++) {
        CGFloat a=brightness(DDPaletteColor(palette,pairs[i][0],dark));
        CGFloat b=brightness(DDPaletteColor(palette,pairs[i][1],dark));
        require(MAX(a,b)/MIN(a,b)>=4.5,[NSString stringWithFormat:@"contrast pair %lu in %@",i,DDPaletteName(palette)]);
    }
}

// Read only the rendered ink inside each sample, ignoring the glass edges.
// Coordinates and tolerance are in points so this works at 1x and 2x.
static CGFloat measuredInk(NSBitmapImageRep *rep, NSRect box, BOOL dark, BOOL whiteOnAccent) {
    CGFloat scale=rep.pixelsWide/rep.size.width;
    NSInteger lo=rep.pixelsHigh,hi=-1;
    // Normalized sRGB, eight-bit channels. Reading the integer samples avoids
    // allocating and converting a separate NSColor for every pixel.
    require(rep.samplesPerPixel==4 && rep.bitsPerSample==8 && rep.hasAlpha,@"expected RGBA capture");
    require(NSContainsRect((NSRect){NSZeroPoint,rep.size},box),@"alignment sample out of bounds");
    for (NSInteger y=ceil(NSMinY(box)*scale);y<NSMaxY(box)*scale;y++) {
        for (NSInteger x=ceil(NSMinX(box)*scale);x<NSMaxX(box)*scale;x++) {
            NSUInteger rgba[4];
            [rep getPixel:rgba atX:x y:y];
            if (rgba[3]<128) continue;
            NSUInteger low=MIN(rgba[0],MIN(rgba[1],rgba[2]));
            NSUInteger high=MAX(rgba[0],MAX(rgba[1],rgba[2]));
            if (whiteOnAccent ? low>214 : (dark ? high>104 : low<174)) {
                lo=MIN(lo,y); hi=MAX(hi,y);
                break;
            }
        }
    }
    require(hi>=lo,@"missing ink");
    return (lo+hi+1)/(2.*scale);
}
static CGFloat inkCenter(NSBitmapImageRep *rep, NSRect box, BOOL dark) {
    return measuredInk(rep,box,dark,NO);
}
// Measure exact painted vertical height (top-most to bottom-most non-background pixel)
// inside a sample box to guarantee buttons, popups, segments and inputs match height.
static CGFloat paintedHeight(NSBitmapImageRep *rep, NSRect box, NSColor *bg) {
    CGFloat scale=rep.pixelsWide/rep.size.width;
    NSColor *srgb=[bg colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    NSInteger bgR=lround(srgb.redComponent*255), bgG=lround(srgb.greenComponent*255), bgB=lround(srgb.blueComponent*255);
    NSInteger lo=rep.pixelsHigh, hi=-1;
    for (NSInteger y=ceil(NSMinY(box)*scale);y<NSMaxY(box)*scale;y++) {
        for (NSInteger x=ceil(NSMinX(box)*scale);x<NSMaxX(box)*scale;x++) {
            NSUInteger rgba[4]; [rep getPixel:rgba atX:x y:y];
            NSInteger d=MAX(labs((NSInteger)rgba[0]-bgR),MAX(labs((NSInteger)rgba[1]-bgG),labs((NSInteger)rgba[2]-bgB)));
            if (d>4) { lo=MIN(lo,y); hi=MAX(hi,y); break; }
        }
    }
    require(hi>=lo,@"missing control pixels");
    return (hi-lo+1)/scale;
}

static void alignment(NSBitmapImageRep *rep, NSString *name, BOOL dark) {
    // Sample each element separately against its row, not just its neighbour:
    // two elements that drift together would otherwise still pass.
    void (^check)(NSString *, CGFloat, CGFloat, CGFloat, CGFloat, BOOL) =
    ^(NSString *part, CGFloat midY, CGFloat x, CGFloat width, CGFloat height, BOOL solid) {
        NSRect box=NSMakeRect(x,midY-height/2,width,height);
        CGFloat actual=measuredInk(rep,box,dark,solid);
        require(fabs(actual-midY)<=1, [NSString stringWithFormat:
            @"%@ %@ at x=%.1f: ink centre %.2f, expected %.2f",name,part,x,actual,midY]);
    };
    if ([name isEqual:@"appearance"]) {
        check(@"brand",66,17,42,42,NO);
        check(@"name",66,64,80,42,NO);
        check(@"version",66,145,28,42,NO);
        check(@"ready dot",530,24,12,20,NO);
        check(@"ready status",530,42,120,20,NO);
        for (DDNavButton *item in gUI.navItems) {
            CGFloat row=NSMidY(item.frame);
            check(@"navigation symbol",row,22,25,24,NO);
            check(item.caption.stringValue,row,54,112,22,NO);
        }
        check(@"display mode",140,240,100,24,NO);
        for (NSInteger i=0;i<DDModeCount;i++) {
            check(@"mode choice",140,528+i*82,76,20,i==gUI.appearanceMode.selectedSegment);
        }
        for (DDPaletteButton *button in gUI.paletteButtons) {
            CGFloat left=188+NSMinX(button.frame);
            check(@"palette label",313,left+10,82,24,NO);
            if (!button.checkmark.hidden) check(@"selected palette",313,left+NSMinX(button.checkmark.frame),24,24,NO);
        }
        check(@"preview text",446,384,127,20,NO);
        check(@"preview mic",446,574,24,22,NO);
        check(@"preview stop",446,607,24,28,NO);
        check(@"preview mark",488,494,24,24,NO);
    }
    if([name hasPrefix:@"permission-"]){
        check(@"heading",54.5,18,420,30,NO);
        check(@"description",98.5,20,416,42,NO);
        check(@"hint",346.5,20,416,39,NO);
        check(@"primary action",392,265,157,28,YES);
        if(![name isEqual:@"permission-ready"]){
            check(@"later",392,22,100,28,NO);
            check(@"illustration name",244,247,78,25,dark);
        }
    }
    if ([name isEqual:@"general"]) {
        check(@"mode and description",140,240,256,47,NO);
        check(@"mode picker",140,530,180,19,NO);
        check(@"mode arrow",140,746,20,20,NO);
        check(@"show shortcut",434,240,245,22,NO);
        check(@"voice shortcut",478,240,245,22,NO);
        check(@"stop shortcut",522,240,245,22,NO);
        check(@"first Esc",522,688,30,20,NO);
        check(@"second Esc",522,735,30,20,NO);
    }
    if ([name isEqual:@"models"]) {
        check(@"test symbol",50,698,24,20,NO);
        check(@"test connection",50,720,60,20,NO);
        check(@"provider label",131,240,160,24,NO);
        check(@"model and description",186,240,235,44,NO);
        check(@"selected model",185,530,150,19,NO);
        check(@"key state",352,635,137,20,NO);
        check(@"key input",423,247,198,26,NO);
        check(@"save key",423,696,66,19,NO);
        NSColor *cardBg=DDPaletteColor(DDCurrentPalette(),DDSurface,dark);
        CGFloat segH=paintedHeight(rep,NSMakeRect(520,112,256,38),cardBg);
        CGFloat popH=paintedHeight(rep,NSMakeRect(520,166,184,38),cardBg);
        CGFloat inpH=paintedHeight(rep,NSMakeRect(238,404,442,38),cardBg);
        CGFloat btnH=paintedHeight(rep,NSMakeRect(684,404,92,38),cardBg);
        require(fabs(segH-30)<=1 && fabs(popH-30)<=1 && fabs(inpH-30)<=1 && fabs(btnH-30)<=1 && fabs(inpH-btnH)<=.5,
            [NSString stringWithFormat:@"models control height mismatch seg=%.1f pop=%.1f inp=%.1f btn=%.1f",segH,popH,inpH,btnH]);
    }
    if ([name isEqual:@"voice"]) {
        check(@"voice and description",131,240,246,45,NO);
        check(@"parallel speech and cost",185,240,378,45,NO);
        check(@"key and status",242,240,209,46,NO);
        check(@"key input",242,468,171,25,NO);
        check(@"save key",242,696,66,19,NO);
        check(@"fallback and description",311,240,223,46,NO);
        check(@"voice reply",403,240,370,46,NO);
        check(@"wake word",461,240,370,46,NO);
        check(@"automatic mute",519,240,360,46,NO);
        NSColor *cardBg=DDPaletteColor(DDCurrentPalette(),DDSurface,dark);
        CGFloat inpH=paintedHeight(rep,NSMakeRect(458,223,222,38),cardBg);
        CGFloat btnH=paintedHeight(rep,NSMakeRect(684,223,92,38),cardBg);
        require(fabs(inpH-30)<=1 && fabs(btnH-30)<=1 && fabs(inpH-btnH)<=.5,
            [NSString stringWithFormat:@"voice key/save height mismatch inp=%.1f btn=%.1f",inpH,btnH]);
    }
    if ([name isEqual:@"logs"]) {
        check(@"copy history",50,584,88,19,NO);
        check(@"clear history",50,696,88,19,NO);
        check(@"request symbol",126,238,22,22,NO);
        check(@"request heading",126,264,136,22,NO);
        check(@"filter bar",204,228,248,24,NO);
        check(@"empty history",373,433,147,23,NO);
        check(@"clear marks",521,228,104,18,NO);
        check(@"clear memory",521,356,104,18,NO);
    }
    if ([name isEqual:@"memory"]) {
        check(@"auto memory toggle",133,240,390,46,NO);
        check(@"preferences heading",182,220,160,22,NO);
        check(@"sop heading",314,220,200,22,NO);
        check(@"add memory input",343,230,280,26,NO);
        check(@"add memory button",343,716,68,20,NO);
        check(@"clear learned",525,230,96,20,NO);
        check(@"clear all",525,350,76,20,NO);
    }
    if ([name isEqual:@"mark"] || [name isEqual:@"waveform"]) {
        check(name,rep.size.height/2,0,rep.size.width,rep.size.height,NO);
    }
    if ([name isEqual:@"privacy"]) {
        for (NSInteger i=0;i<4;i++) {
            CGFloat row=131+54*i;
            check(@"permission icon",row,244,25,27,NO);
            check(@"title and description",row,286,205,44,NO);
            check(@"status",row,580,80,21,NO);
            check(@"system settings",row,678,79,19,NO);
        }
    }
    if ([name isEqual:@"confirm"] || [name isEqual:@"approval"]) {
        void (^checkDark)(NSString *, CGFloat, CGFloat, CGFloat, CGFloat, BOOL) =
        ^(NSString *part, CGFloat midY, CGFloat x, CGFloat width, CGFloat height, BOOL solid) {
            NSRect box=NSMakeRect(x,midY-height/2,width,height);
            CGFloat actual=measuredInk(rep,box,YES,solid);
            require(fabs(actual-midY)<=2.5, [NSString stringWithFormat:
                @"%@ %@ at x=%.1f: ink centre %.2f, expected %.2f",name,part,x,actual,midY]);
        };
        checkDark(@"hand",36,24,32,32,NO);
        checkDark(@"heading",34,66,300,28,NO);
        checkDark(@"detail",68,66,320,40,NO);
        checkDark(@"clock",119.5,24,16,17,NO);
        checkDark(@"time left",119.5,45,150,21,NO);
        checkDark(@"cancel",120,212,76,32,NO);
        checkDark(@"action",120,296,100,32,YES);
    }
    if ([name isEqual:@"guide"]) {
        CGFloat field=inkCenter(rep,NSMakeRect(48,60,160,30),dark);
        CGFloat label=inkCenter(rep,NSMakeRect(326,62,62,26),dark);
        require(fabs(field-75)<=1 && fabs(label-75)<=1,@"guide alignment");
    }
    if ([name isEqual:@"multiline"] || [name isEqual:@"multiline-active"]) {
        BOOL active=[name isEqual:@"multiline-active"];
        CGFloat mid=rep.size.height/2;
        check(@"paragraph",mid,25,340,52,NO);
        check(@"mic",mid,active?377:407,26,26,NO);
        if (active) check(@"stop",mid,409,27,26,NO);
    }
    if ([@[@"command",@"editing",@"working",@"listening",@"paused"] containsObject:name]) {
        BOOL active=![@[@"command",@"editing"] containsObject:name];
        CGFloat text=inkCenter(rep,NSMakeRect(25,18,174,24),dark);
        CGFloat mic=inkCenter(rep,NSMakeRect(active?217:247,18,26,24),dark);
        require(fabs(text-mic)<=1 && fabs(mic-30)<=1 && fabs(text-30)<=1,
            [NSString stringWithFormat:@"%@ alignment text=%.2f mic=%.2f",name,text,mic]);
        if (active) {
            CGFloat stop=inkCenter(rep,NSMakeRect(248,17,27,26),dark);
            require(fabs(mic-stop)<=1 && fabs(text-stop)<=1,@"stop alignment");
        }
    }
}
static void preferences(void) {
    NSString *suite=[@"DoudiveCheck." stringByAppendingString:NSUUID.UUID.UUIDString];
    NSUserDefaults *prefs=[[NSUserDefaults alloc] initWithSuiteName:suite];
    [prefs setObject:@"bay" forKey:@"DoudivePalette"];
    DDRestoreAppearance(prefs);
    require(DDCurrentPalette()==DDBay && [DDPaletteName(DDBay) isEqual:@"海湾蓝"],@"existing blue theme must stay blue");
    NSColor *blue=[NSColor colorWithSRGBRed:20./255 green:86./255 blue:240./255 alpha:1];
    require(CGColorEqualToColor(DDPaletteColor(DDBay,DDAccentFill,NO).CGColor,blue.CGColor),@"Feishu 2026 primary blue");
    for(NSInteger i=0;i<DDPaletteCount;i++){
        DDApplyAppearance(i,DDLight,prefs);
        DDApplyAppearance(DDBay,DDFollowSystem,nil);
        DDRestoreAppearance(prefs);
        require(DDCurrentPalette()==i && DDCurrentMode()==DDLight,@"palette round trip");
    }
    DDApplyAppearance(DDJade,DDDarkMode,prefs);
    DDApplyAppearance(DDBay,DDFollowSystem,nil);
    require(!NSApp.appearance,@"follow system");
    DDRestoreAppearance(prefs);
    require(DDCurrentPalette()==DDJade && DDDark(NSApp.effectiveAppearance),@"persisted mode");
    [prefs removePersistentDomainForName:suite];
    DDRestoreAppearance(prefs);
    require(DDCurrentPalette()==DDBay && !NSApp.appearance && DDCurrentBarStyle()==DDBarStyleIsland,@"default preset");
    DDApplyBarStyle(DDBarStylePill, prefs);
    DDApplyBarStyle(DDBarStyleIsland, nil);
    DDRestoreAppearance(prefs);
    require(DDCurrentBarStyle()==DDBarStylePill, @"bar style round trip");
    [prefs removePersistentDomainForName:suite];
    DDRestoreAppearance(prefs);
    require(DDCurrentBarStyle()==DDBarStyleIsland, @"default bar style is dynamic island");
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
static NSBitmapImageRep *bitmap(NSSize points, NSInteger scale) {
    NSBitmapImageRep *rep=[[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL
        pixelsWide:round(points.width*scale) pixelsHigh:round(points.height*scale)
        bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO
        colorSpaceName:NSCalibratedRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
    rep.size=points;
    return rep;
}
static NSBitmapImageRep *inSRGB(NSBitmapImageRep *rep) {
    return [rep bitmapImageRepByConvertingToColorSpace:NSColorSpace.sRGBColorSpace
        renderingIntent:NSColorRenderingIntentRelativeColorimetric];
}
static void savePNG(NSBitmapImageRep *rep, NSString *name) {
    NSData *png=[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    NSString *file=[folder stringByAppendingPathComponent:[name stringByAppendingPathExtension:@"png"]];
    require([png writeToFile:file atomically:YES],file);
}
static void bubbleAlignment(DoudiveOverlayView *view, CALayer *live, BOOL dark) {
    // The first layer survives theme switches. Also cover manual and soft
    // breaks, fallback fonts, and short strings with Latin descenders.
    NSArray *cards=@[live,
        [view makeSpeechBubble:@"请在这里填写项目名称。修改时请保留备注里的原文，填好后先不要提交。" atPoint:NSZeroPoint],
        [view makeSpeechBubble:@"Doudive，按 ⌘D 打开麦克风。" atPoint:NSZeroPoint],
        [view makeSpeechBubble:@"Agjpq / English" atPoint:NSZeroPoint],
        [view makeSpeechBubble:@"第一行\n第二行\n第三行\n第四行\n第五行\n第六行\n第七行\n第八行" atPoint:NSZeroPoint]];
    for (NSUInteger i=0;i<cards.count;i++) {
        CALayer *card=cards[i];
        // The gallery draws the full shadow outside the exported bounds.
        card.shadowOpacity=0;
        [card removeAllAnimations];
        NSSize size=card.bounds.size;
        if (i==1 || i==4) require(size.height>=(i==1?60:180),@"bubble lost a line");
        for (NSInteger scale=1;scale<=2;scale++) @autoreleasepool {
            card.contentsScale=scale;
            [card setNeedsDisplay]; [card displayIfNeeded];
            NSBitmapImageRep *rep=bitmap(size,scale);
            [card renderInContext:[NSGraphicsContext graphicsContextWithBitmapImageRep:rep].CGContext];
            NSBitmapImageRep *rgb=inSRGB(rep);
            if (scale==2 && i<2) savePNG(rgb,i==0?@"bubble":@"wrapped");
            rgb.size=size;
            CGFloat offset=inkCenter(rgb,NSInsetRect(card.bounds,12,4),dark)-NSMidY(card.bounds);
            require(fabs(offset)<=.5,[NSString stringWithFormat:@"bubble %lu at %ldx shifted %.2f pt",i,scale,offset]);
        }
    }
}
// Exercise both rounding paths even if the only attached display is Retina.
// Keep the native backing when it already has the requested resolution.
static NSBitmapImageRep *capture(NSView *view, NSInteger scale) {
    NSSize points=view.bounds.size;
    NSBitmapImageRep *rep;
    if (view.window.backingScaleFactor==scale) {
        rep=[view bitmapImageRepForCachingDisplayInRect:view.bounds];
    } else {
        rep=bitmap(points,scale);
    }
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
    return inSRGB(rep);
}

static void shot(NSView *view, NSString *name) {
    [view layoutSubtreeIfNeeded];
    [view setNeedsDisplay:YES];
    [view.window displayIfNeeded]; [CATransaction flush];
    [view.effectiveAppearance performAsCurrentDrawingAppearance:^{
        for (NSInteger scale=1;scale<=2;scale++) @autoreleasepool {
            NSBitmapImageRep *rgb=capture(view,scale);
            require(rgb.pixelsWide==round(NSWidth(view.bounds)*scale),@"capture resolution");
            // Color conversion can reset the logical size to pixels. Measure in points.
            NSSize imageSize=rgb.size;
            rgb.size=view.bounds.size;
            alignment(rgb,name,DDDark(view.effectiveAppearance));
            if (scale==2) {
                rgb.size=imageSize;
                savePNG(rgb,name);
            }
        }
    }];
}

static void editorAlignment(DDCommandBar *bar) {
    // Changing the number of trailing actions also changes where text wraps.
    // Check the actual clip view and caret after widening and shrinking it.
    DDCommandEditor *editor=bar.editor;
    bar.editing=YES;
    for (NSInteger state=0;state<=3;state+=3) {
        [bar setStatusCode:(int32_t)state];
        for (NSString *text in @[@"先核对预算。\n", @"请填写项目名称，并检查日期。备注里已有的内容请保留，不要自动提交。",
                                  @"第一行\n第二行\n第三行\n第四行\n第五行\n第六行",
                                  [@"备注\n" stringByPaddingToLength:1024 withString:@"保留原文。\n" startingAtIndex:0]]) {
            editor.string=text;
            editor.selectedRange=NSMakeRange(text.length,0);
            [bar render:NO];
            require(bar.wrapped && NSHeight(bar.glass.frame)<=180,@"bounded multiline editor");
            require(fabs(NSMidY(bar.scroll.frame)-NSMidY(bar.content.bounds))<=.5,@"centred editor");
            require(NSMaxX(bar.scroll.frame)<=NSMinX(bar.mic.frame),@"editor overlaps mic");
            require(NSMaxY(bar.scroll.documentVisibleRect)>=NSHeight(editor.frame)-1,@"caret in view");
            require((NSHeight(editor.frame)>NSHeight(bar.scroll.frame))==(text.length==1024),@"six visible lines");
        }
    }
    [bar setStatusCode:0];
    editor.string=@"短指令";
    [bar render:NO];
    require(NSEqualSizes(bar.glass.frame.size,NSMakeSize(DDCommandMinWidth,36)),@"restore single line");
    bar.editing=NO;
}

// Rasterise each size from the same paths used in NSDockTile.
static void exportDockIcon(void) {
    for(NSInteger points=16;points<=512;points*=2){
        if(points==64)continue;
        for(NSInteger scale=1;scale<=2;scale++)@autoreleasepool {
            NSInteger size=points*scale;
            NSBitmapImageRep *rep=bitmap(NSMakeSize(size,size),1);
            [NSGraphicsContext saveGraphicsState];
            NSGraphicsContext.currentContext=[NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
            DDDrawTile(NSMakeRect(0,0,size,size),DDBay,YES,1,0);
            [NSGraphicsContext restoreGraphicsState];
            savePNG(inSRGB(rep),[NSString stringWithFormat:@"icon_%ldx%ld%@",points,points,scale==2?@"@2x":@""]);
        }
    }
}

// A compact side-by-side for the README. Draw off the same native bitmaps
// that passed centring checks, including transparency and 2x scaling.
static void comparisonSheet(NSString *base) {
    NSSize size=NSMakeSize(18+354*DDPaletteCount,464);
    NSBitmapImageRep *out=bitmap(NSMakeSize(size.width*2,size.height*2),1);
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext=[NSGraphicsContext graphicsContextWithBitmapImageRep:out];
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextScaleCTM(cg,2,2);
    [DDPaletteColor(DDBay,DDCanvas,YES)setFill];NSRectFill((NSRect){NSZeroPoint,size});
    for(NSInteger i=0;i<DDPaletteCount;i++) for(NSInteger d=0;d<=1;d++) @autoreleasepool {
        NSString *dir=[base stringByAppendingPathComponent:
            [NSString stringWithFormat:@"%@-%@",DDPaletteID(i),d?@"dark":@"light"]];
        [NSGraphicsContext saveGraphicsState];
        CGContextTranslateCTM(cg,16+i*354,16+d*222);
        NSRect rect=NSMakeRect(0,0,340,210);
        NSBezierPath *shape=DDRound(rect,17);[shape addClip];
        DDHorizon(rect,i,d,.118);
        DDOrb(NSMakeRect(20,163,25,25),i,d,NO,1,0);
        DDHintLine(DDPaletteName(i),53,175,15,DDPaletteColor(i,DDInk,d));
        DDHintLine(d?@"深色":@"浅色",289,175,12,DDPaletteColor(i,DDSecondary,d));
        for(NSString *name in @[@"listening",@"waveform"]) {
            NSImage *im=[[NSImage alloc]initWithContentsOfFile:[dir stringByAppendingPathComponent:[name stringByAppendingString:@".png"]]];
            require(im!=nil,@"native sample missing");
            NSImageRep *rep=im.representations.firstObject;
            CGFloat w=rep.pixelsWide/2.,h=rep.pixelsHigh/2.;
            CGFloat center=[name isEqual:@"listening"]?110:70;
            [im drawInRect:NSMakeRect(170-w*.5,center-h*.5,w,h)];
        }
        [[DDPaletteColor(i,DDBrandLight,d)colorWithAlphaComponent:.28]setStroke];
        shape.lineWidth=1.5;[shape stroke];
        [NSGraphicsContext restoreGraphicsState];
    }
    [NSGraphicsContext restoreGraphicsState];
    folder=base;savePNG(inSRGB(out),@"overview");
}

#include "motion.inc"

// Regression for the moving grey crescents caused by window shadows on a
// changing alpha mask. Sweep both corners and straight runs on clear pixels.
static void checkHalo(void) {
    for(NSInteger scale=1;scale<=2;scale++) @autoreleasepool{
        NSBitmapImageRep *reference=nil;
        NSUInteger changed=0;
        for(NSInteger n=0;n<24;n++)@autoreleasepool{
            NSBitmapImageRep *rep=bitmap(NSMakeSize(264*scale,60*scale),1);
            [NSGraphicsContext saveGraphicsState];
            NSGraphicsContext.currentContext=[NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
            CGContextScaleCTM(NSGraphicsContext.currentContext.CGContext,scale,scale);
            DDDrawRim(NSMakeRect(12,12,240,36),18,n/24.,.86,YES,NO,n==14,132);
            [NSGraphicsContext restoreGraphicsState];
            if(!reference){reference=rep;continue;}
            for(NSInteger y=0;y<rep.pixelsHigh;y++){
                const unsigned char *a=reference.bitmapData+y*reference.bytesPerRow;
                const unsigned char *b=rep.bitmapData+y*rep.bytesPerRow;
                for(NSInteger x=0;x<rep.pixelsWide;x++,a+=4,b+=4){
                    CGFloat dx=MAX(0,fabs((x+.5)/scale-132)-102);
                    CGFloat dy=(y+.5)/scale-30;
                    if(dx*dx+dy*dy>20*20)require(abs(a[3]-b[3])<=1,@"moving halo changed the outer silhouette");
                    if(abs(a[0]-b[0])>32 || abs(a[1]-b[1])>32 || abs(a[2]-b[2])>32)changed++;
                }
            }
        }
        require(changed>1000,@"edge must still move");
    }
}
static void whitePanel(DDCommandBar *bar,NSString *base) {
    // Match the 620 x 244 capture with hover and standalone glowing logo below the pill.
    [bar positionActivity];
    bar.dismiss.hidden=NO;bar.ring.focused=YES;bar.ring.phase=.86;
    [bar.ring setNeedsDisplay:YES];
    NSImage *capsule=motionImage(bar,2),*mark=motionImage(bar.indicator.contentView,2);
    NSBitmapImageRep *rep=bitmap(NSMakeSize(620,244),1);
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext=[NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
    [NSColor.whiteColor setFill];NSRectFill(NSMakeRect(0,0,620,244));
    [capsule drawInRect:NSMakeRect(18,88,584,120)];[mark drawInRect:NSMakeRect(278,40,64,64)];
    [NSGraphicsContext restoreGraphicsState];
    NSString *saved=folder;folder=base;
    savePNG(inSRGB(rep),@"white-panel");folder=saved;
    bar.dismiss.hidden=YES;bar.ring.focused=NO;bar.ring.phase=.555;
    [bar.ring setNeedsDisplay:YES];
}


#import "markers.inc"
#import "marker_pixels.inc"
#import "cards.inc"
#import "editor.inc"

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc!=2 && argc!=3) return 2;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        if(argc==3 && !strcmp(argv[2],"--pixel-fixture")){
            folder=[NSString stringWithUTF8String:argv[1]];
            generateLabels();
            return 0;
        }
        if(argc==3 && !strcmp(argv[2],"--pixel-render")){
            folder=[NSString stringWithUTF8String:argv[1]];
            renderLabel(@"paper");
            renderLabel(@"shifted");
            puts("PASS offscreen arrows on measured labels");
            return 0;
        }
        if(argc==2 || !strcmp(argv[2],"--consent")){
            consentChecks();
            if(argc==3) return 0;
        }
        if(argc==2 || !strcmp(argv[2],"--editor")){
            editorChecks();
            if(argc==3) return 0;
        }
        if(argc==2 || !strcmp(argv[2],"--cards")){
            folder=[NSString stringWithUTF8String:argv[1]];
            cardChecks();
            if(argc==3) return 0;
        }
        if(argc==2 || !strcmp(argv[2],"--markers")){
            folder=[NSString stringWithUTF8String:argv[1]];
            markerChecks();
            if(argc==3) {
                guidePositions();
                denseGuidePositions();
                puts("PASS 720 caption layouts and dense-screen placement");
                return 0;
            }
        }
        if(argc==3 && !strcmp(argv[2],"--icon")){
            folder=[NSString stringWithUTF8String:argv[1]];
            exportDockIcon();
            return 0;
        }
        motionChecks();
        if(argc==3)return proofFrames([NSString stringWithUTF8String:argv[1]],strcmp(argv[2],"--movie")==0);
        annotationChecks();
        checkHalo();
        transitionChecks();
        preferences();
        DDApplyBarStyle(DDBarStylePill, nil);
        gUI=[DoudiveUIController new];
        [gUI setupFloatingPanel];
        [gUI setupConfirmPillPanel];
        [gUI setupSettingsWindow];
        gUI.arkPresets=@[
            @{@"id":@"doubao-seed-2-1-lite-ultra-vision-260920",@"label":@"Seed 2.1 Lite Ultra Vision"},
            @{@"id":@"doubao-seed-2-2-turbo-261215",@"label":@"Seed 2.2 Turbo"},
            @{@"id":@"doubao-seed-evolving",@"label":@"Seed Evolving"},
            @{@"id":@"deepseek-v4-1-flash-261214",@"label":@"DeepSeek V4.1 Flash"}
        ];
        gUI.arkModelId=gUI.currentModelId=gUI.defaultModelId=@"doubao-seed-2-1-lite-ultra-vision-260920";
        gUI.arkFastTier=YES;
        gUI.arkFastEndpoint=@"ep-2026xxxx-fast";
        if (gUI.arkFastEpField) {
            gUI.arkFastEpField.stringValue=gUI.arkFastEndpoint;
            [(DDEntryPanel *)gUI.arkFastEpField.superview layoutField];
        }
        [gUI rebuildModelPopupForBackend:0];
        gUI.actionSpeedSeg.selectedSegment=2;
        gUI.captureModeSeg.selectedSegment=1;
        gUI.realtimeCheck.state=gUI.sharedMicCheck.state=gUI.axCheck.state=gUI.sysOneCheck.state=1;
        gUI.recoveryCheck.state=gUI.docCheck.state=1;
        gUI.supportsRecovery=YES;
        gUI.haveVoice=gUI.haveArk=gUI.canSee=gUI.canAct=gUI.canMonitor=YES;
        gUI.canHear=NO;
        gUI.arkStatusText=@"已配置 · macOS 钥匙串";
        gUI.arkKeyLabel.stringValue=gUI.realtimeLabel.stringValue=@"已配置 · macOS 钥匙串";
        gUI.autoMemoryCheck.state=NSControlStateValueOn;
        gUI.customPromptView.string=@"在目标应用内完成操作，保留结果供检查。只在我提问时简短回答。\n访问 Google 前先检查 Shadowrocket 是否已连接。";
        gUI.memoryEntries=@[
            @{@"id": @"mem_1", @"content": @"访问 Google 前先检查 Shadowrocket 是否已连接", @"source": @"manual", @"enabled": @YES},
            @{@"id": @"mem_2", @"content": @"修改 Word 文档后先展示修订稿，未经明确要求不自动发送", @"source": @"learned", @"enabled": @YES},
        ];
        [gUI reloadMemoryListUI];
        [gUI updateSettingsLabels];
        require(gUI.parallelSpeechCheck.enabled,@"parallel speech with configured live key");
        gUI.parallelSpeechCheck.state=NSControlStateValueOn;
        [gUI updateSettingsLabels];
        require([gUI.speechStatus.stringValue containsString:@"双路已开启"],@"dual input is identified");
        gUI.captureModeSeg.selectedSegment=2;
        [gUI updateSettingsLabels];
        require(!gUI.parallelSpeechCheck.enabled && [gUI.speechStatus.stringValue containsString:@"语音已关闭"],@"muted input");
        gUI.captureModeSeg.selectedSegment=1;
        gUI.parallelSpeechCheck.state=NSControlStateValueOff;
        [gUI updateSettingsLabels];
        require(gUI.tabs.numberOfTabViewItems==7,@"seven tabs");
        require(gUI.appearanceMode.segmentCount==DDModeCount,@"mode choices");
        require(gUI.paletteButtons.count==DDPaletteCount,@"palette choices");
        require(gUI.customPromptView.isVerticallyResizable && gUI.memoryListContainer.subviews.count>=6,@"scrollable memory views");
        require(DDMenuMark().isTemplate,@"menu template");
        require(gUI.appearanceMode.action==@selector(changeMode:),@"mode target");
        [gUI.completionCheck performClick:nil];
        require(gUI.completionCheck.state==NSControlStateValueOn,@"toggle action");
        [gUI.completionCheck performClick:nil];
        require(gUI.completionCheck.state==NSControlStateValueOff,@"toggle reset");
        DDCommandBar *bar=gUI.bar;
        require(!bar.window.hasShadow && !bar.indicator.hasShadow,@"never derive system shadows from the bloom's alpha mask");
        bar.immediate=YES;
        editorAlignment(bar);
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
        DDPermissionIntro *intro=[DDPermissionIntro new];
        DDLogoView *logo=[[DDLogoView alloc] initWithFrame:NSMakeRect(0,0,150,150)];
        NSWindow *markWindow=[[NSWindow alloc] initWithContentRect:logo.bounds
              styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
        markWindow.contentView=logo;
        NSArray *names=@[@"general",@"models",@"voice",@"privacy",@"logs",@"appearance",@"memory"];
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
                    [NSString stringWithFormat:@"%@-%@",DDPaletteID(palette),dark?@"dark":@"light"]];
                [NSFileManager.defaultManager createDirectoryAtPath:folder withIntermediateDirectories:YES attributes:nil error:nil];
                bubbleAlignment(overlay,bubble,dark);
                for (NSInteger i=0;i<(NSInteger)names.count;i++) {
                    DDNavButton *nav=gUI.navItems[i];
                    [nav sendAction:nav.action to:nav.target];
                    require(nav.selected && [gUI.tabs indexOfTabViewItem:gUI.tabs.selectedTabViewItem]==i,@"tab selection");
                    shot(gUI.settingsWindow.contentView,names[i]);
                }
                shot(logo,@"mark");
                [intro showStep:DDScreenStep];
                shot(intro.panel.contentView,@"permission-screen");
                [intro showStep:DDControlStep];
                shot(intro.panel.contentView,@"permission-control");
                [intro showStep:DDMicStep];
                shot(intro.panel.contentView,@"permission-mic");
                [intro showStep:DDReadyStep];
                shot(intro.panel.contentView,@"permission-ready");
                [gUI configureConfirmation:@"要移除这一行吗？" detail:@"请核对资料中要移除的行\n「基础远程巡检维护包」" remaining:8];
                shot(gUI.confirmPanel.contentView,@"confirm");
                [gUI configureConfirmation:@"允许这次操作吗？" detail:@"确认后将提交当前表单。" remaining:8];
                shot(gUI.confirmPanel.contentView,@"approval");
                shot(root,@"guide");
                bar.taskCaption=@"筛选并核对预览";
                bar.code=3; bar.voice=NO; bar.held=NO; bar.editor.string=@"";
                [bar updateMic]; [bar refresh]; [bar render:NO]; [bar positionActivity];
                require(NSEqualSizes(bar.indicator.frame.size,NSMakeSize(32,32)),@"indicator stays standalone 32x32 logo with no step ribbon");
                shot(bar,@"working");
                bar.taskCaption=@""; bar.code=0;
                [bar refresh]; [bar render:NO];
                shot(bar,@"command");
                if(palette==DDBay && !dark)whitePanel(bar,[NSString stringWithUTF8String:argv[1]]);
                bar.voice=YES; bar.openingMic=YES;
                [bar updateMic]; [bar refresh]; [bar render:NO];
                [bar setVoiceProgress:0 ended:NO];
                require([bar.placeholder.stringValue isEqual:@"正在开麦…"],@"route alone cannot promise a live mic");
                [bar micInputReady];
                require(!bar.openingMic && [bar.placeholder.stringValue containsString:@"聆听"],@"first audio block opens mic");
                [bar setStatusCode:0];
                bar.mic.level=.54;bar.ring.energy=.54;[bar.mic setNeedsDisplay:YES];[bar.ring setNeedsDisplay:YES];
                require(NSEqualSizes(bar.indicator.frame.size,NSMakeSize(32,32)),@"listening indicator stays standalone 32x32 logo");
                shot(bar,@"listening");
                for (uint32_t stage=1;stage<=11;stage++) {
                    [bar setVoiceStage:stage];
                    NSString *shown=bar.placeholder.stringValue;
                    require(shown.length && [shown isEqualToString:bar.voiceNotice],@"voice notice");
                    CGFloat width=[shown sizeWithAttributes:@{NSFontAttributeName:bar.placeholder.font}].width;
                    require(width+4 <= NSWidth(bar.placeholder.frame),[NSString stringWithFormat:@"voice notice width %u",stage]);
                }
                [bar positionActivity];
                shot(bar.indicator.contentView,@"waveform");
                bar.openingMic=YES; bar.voice=NO; bar.held=YES;
                [bar updateMic]; [bar refresh]; [bar render:NO]; shot(bar,@"paused");
                [bar micInputReady];
                require(!bar.openingMic && !bar.voice && !bar.voiceNotice && !bar.voicePrompt,
                        @"late input cannot restore listening after mute");
                bar.held=NO; [bar refresh];
                bar.editor.string=@"帮我打开项目周报";
                [bar render:NO]; bar.ring.focused=YES; [bar.ring setNeedsDisplay:YES]; shot(bar,@"editing");
                bar.editor.string=@"先把项目名称填成「海风」，备注保留原文。\n填好后停在预览页，等我检查。";
                [bar render:NO]; shot(bar,@"multiline");
                [bar setStatusCode:3]; [bar render:NO]; shot(bar,@"multiline-active");
                [bar setStatusCode:0];
                bar.ring.focused=NO; [bar.ring setNeedsDisplay:YES];
                puts(" PASS");
            }
        }
        comparisonSheet([NSString stringWithUTF8String:argv[1]]);

        {
            // Render OpenAI GPT-6.3 Astra (Eco / Full + Fast) & v2.0.31 Logs in flagship Bay Dark.
            DDApplyAppearance(DDBay, DDDarkMode, nil);
            gCallbacks.on_settings_json = captureSettingsEvent;
            gUI.openaiPresets=@[
                @{@"id":@"gpt-6.3-astra",@"label":@"GPT-6.3 Astra (原声单跳 · 旗舰)"}
            ];
            gUI.openaiModelId=@"gpt-6.3-astra";
            gUI.astraCostMode=@"eco";
            gUI.abFastTier=YES;
            gUI.openaiBaseUrlField.stringValue=@"https://api.openai.com/v1";
            gUI.openaiStatusText=@"已配置 · macOS 钥匙串";
            gUI.haveOpenAi=YES;
            gUI.haveVoice=NO;
            gUI.backendSeg.selectedSegment=1;
            [gUI onSettingsChanged:gUI.backendSeg];
            flushAnnotations();
            [gUI selectPage:1];
            require(!gUI.openAiVoiceRow.hidden && gUI.recoveryRow.hidden,
                    @"OpenAI Astra controls visible");
            folder=[NSString stringWithUTF8String:argv[1]];
            savePNG(inSRGB(capture(gUI.settingsWindow.contentView,2)),@"live-model");

            [gUI selectPage:2];
            gUI.costModeVoiceSeg.selectedSegment=1;
            [gUI onSettingsChanged:gUI.costModeVoiceSeg];
            gUI.openAiSteerCheck.state=NSControlStateValueOn;
            [gUI onSettingsChanged:gUI.openAiSteerCheck];
            flushAnnotations();
            require([lastSettingsEvent[@"astra_cost_mode"] isEqual:@"full"]
                && [lastSettingsEvent[@"enable_openai_steer"] boolValue]
                && !gUI.openAiInput.hidden && gUI.seedInput.hidden, @"Astra Full + steer switches");
            savePNG(inSRGB(capture(gUI.settingsWindow.contentView,2)),@"live-voice");
            gUI.costModeVoiceSeg.selectedSegment=0;
            [gUI onSettingsChanged:gUI.costModeVoiceSeg];
            flushAnnotations();
            require([lastSettingsEvent[@"astra_cost_mode"] isEqual:@"eco"], @"Eco mode toggle");

            // Populate synthetic v2.0.31 runtime logs in memory (zero disk writes) & capture (tab index 4 = logs).
            [gUI selectPage:4];
            gUI.telemetryLabel.stringValue=@"gpt-6.3-astra (WS · Eco 接力 6.2-sol) · 首字 380 ms · 会话费用 $0.014";
            os_unfair_lock_lock(&gLogLock);
            gLogEntries = [@[
                @"21:14:02\t[NET] OpenAI Responses WS 预热就绪 · 复用长连接（RTT 218ms）",
                @"21:14:05\t[VOICE] 神经 VAD 原声收音（earshot + VPIO 硬件回声消除 · 16kHz）",
                @"21:14:07\t[ACT] 4层 AX 吸附 + 原生菜单栏感知 · 触发「表格 > 插入行」",
                @"21:14:09\t[ACT] 电子表格 TSV 原子粘贴 · 18行×6列 · Numbers 精准分列",
                @"21:14:12\t[VOICE] 开口打断已生效 · 接住最新语音指令就地重规划",
                @"21:14:16\t[WATCH] 零费用盯屏检测到对方新回复 · 自动唤醒接续操作",
                @"21:14:19\t[DONE] 任务完成 · 深色液态玻璃浮板已边缘停靠呈现结果"
            ] mutableCopy];
            if (gPendingLog) [gPendingLog setString:@""];
            os_unfair_lock_unlock(&gLogLock);
            [gUI rebuildFilteredLogs];
            savePNG(inSRGB(capture(gUI.settingsWindow.contentView,2)),@"logs-hero");
            gCallbacks.on_settings_json = NULL;
            puts("native-astra-route-and-logs PASS");
        }

        // Real AppKit verification of persistent in-place brief lifecycle:
        // in-place reuse preserving scroll & text selection, monotonic display_rev/session_gen,
        // collapse/reopen, copy without auto-hide, and hard session clear rejecting late replay!
        {
            [gUI.floatingPanel orderFrontRegardless];
            NSString *longBody = [@"第一段分析内容保留用于测试滚动和选区保持。\n" stringByPaddingToLength:1400 withString:@"详细比对条款与依据说明内容。\n" startingAtIndex:0];
            NSDictionary *snap1 = @{
                @"session_gen": @1,
                @"display_rev": @1,
                @"task_id": @21,
                @"brief_id": @"brief_1_1",
                @"list_rev": @1,
                @"title": @"两版区别",
                @"style": @{ @"font_scale": @1.0, @"theme": @"light", @"anchor": @"right" },
                @"sections": @[ @{ @"heading": @"核心结论", @"body": longBody } ],
                @"checklist": @[
                    @{ @"id": @"item_1", @"number": @1, @"label": @"改写开头段落", @"detail": @"", @"status": @"selected" },
                    @{ @"id": @"item_2", @"number": @2, @"label": @"加粗交付日期", @"detail": @"", @"status": @"in_progress" },
                    @{ @"id": @"item_3", @"number": @3, @"label": @"统一落款格式", @"detail": @"", @"status": @"skipped" }
                ],
                @"sources": @[ @{ @"id": @"s1", @"number": @1, @"label": @"第一行报价单" } ],
                @"status_note": @"只读了列表，未打开或修改文件。",
                @"ephemeral": @NO,
                @"collapsed": @NO
            };
            NSString *json1 = [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:snap1 options:0 error:nil] encoding:NSUTF8StringEncoding];
            [gUI presentBriefFromJson:json1 forceReopen:NO];
            require(gUI.answerPanel != nil && gUI.answerTextView != nil, @"persistent brief panel created");
            require(gUI.briefPersistent && gUI.answerProgressTimer == nil, @"persistent brief must not auto-hide");
            NSPanel *origPanel = gUI.answerPanel;
            NSTextView *origText = gUI.answerTextView;
            gCallbacks.on_brief_action=captureBriefEvent;
            NSRange sourceRange=[origText.string rangeOfString:@"第一行报价单"];
            require(sourceRange.location!=NSNotFound,@"source caption is visible");
            id sourceLink=[origText.textStorage attribute:NSLinkAttributeName atIndex:sourceRange.location effectiveRange:NULL];
            require(sourceLink && origText.delegate==gUI,@"source is a local AppKit action");
            [gUI textView:origText clickedOnLink:sourceLink atIndex:sourceRange.location];
            require([lastBriefEvent[@"source_id"] isEqual:@"s1"] && [lastBriefEvent[@"task_id"] isEqual:@21]
                && !lastBriefEvent[@"ids"] && [lastBriefEvent[@"display_rev"] isEqual:@1],@"source sends immutable identity only");
            lastBriefEvent=nil;
            [gUI textView:origText clickedOnLink:@"https://example.invalid/" atIndex:sourceRange.location];
            require(!lastBriefEvent,@"arbitrary links may not invoke a source");
            printf("native-source-link PASS\n");
            NSRange chosenSel = NSMakeRange(10, 12);
            [origText setSelectedRange:chosenSel];
            [gUI.answerScrollView.contentView scrollToPoint:NSMakePoint(0, 60)];
            [gUI.answerScrollView reflectScrolledClipView:gUI.answerScrollView.contentView];
            CGFloat scrollBefore = gUI.answerScrollView.contentView.bounds.origin.y;

            // In-place update (display_rev=2): same panel & textView reused, scroll & selection preserved!
            NSMutableDictionary *snap2 = [snap1 mutableCopy];
            snap2[@"display_rev"] = @2;
            snap2[@"checklist"] = @[
                @{ @"id": @"item_1", @"number": @1, @"label": @"改写开头段落", @"detail": @"", @"status": @"saved_revision" },
                @{ @"id": @"item_2", @"number": @2, @"label": @"加粗交付日期", @"detail": @"", @"status": @"cancelled" },
                @{ @"id": @"item_3", @"number": @3, @"label": @"统一落款格式", @"detail": @"", @"status": @"skipped" }
            ];
            NSString *json2 = [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:snap2 options:0 error:nil] encoding:NSUTF8StringEncoding];
            [gUI presentBriefFromJson:json2 forceReopen:NO];
            require(gUI.answerPanel == origPanel && gUI.answerTextView == origText, @"in-place update must reuse panel without rebuild");
            require(NSEqualRanges(gUI.answerTextView.selectedRange, chosenSel), @"in-place update must preserve selection");
            require(fabs(gUI.answerScrollView.contentView.bounds.origin.y - scrollBefore) < 2.0, @"in-place update must preserve scroll offset");
            require([gUI.answerTextView.string containsString:@"修订稿已保存"], @"verified tick rendered");
            require([gUI.answerTextView.string containsString:@"已取消"], @"cancelled item rendered");

            // Real copyAnswer: click copies text to pasteboard AND keeps persistent brief visible!
            NSButton *copyBtn = [[NSButton alloc] initWithFrame:NSMakeRect(0, 0, 24, 24)];
            testAnswerPasteboard = [NSPasteboard pasteboardWithUniqueName];
            [gUI copyAnswer:copyBtn];
            NSString *copied = [testAnswerPasteboard stringForType:NSPasteboardTypeString];
            [testAnswerPasteboard releaseGlobally];
            require(copied.length > 0 && [copied containsString:@"修订稿已保存"], @"copyAnswer must populate pasteboard");
            require(gUI.answerPanel != nil && gUI.answerPanel.isVisible && gUI.answerProgressTimer == nil, @"copyAnswer must never auto-hide persistent brief");

            // Stale out-of-order display_rev=1 must be ignored!
            [gUI presentBriefFromJson:json1 forceReopen:NO];
            require(gUI.briefDisplayRev == 2 && [gUI.answerTextView.string containsString:@"修订稿已保存"], @"stale display_rev dropped");

            // Snapshot collapse (rev=3, collapsed=YES) -> snapshot reopen (rev=4, collapsed=NO) restores visibility!
            NSMutableDictionary *snapCollapse = [snap2 mutableCopy];
            snapCollapse[@"display_rev"] = @3;
            snapCollapse[@"collapsed"] = @YES;
            NSString *jsonCollapse = [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:snapCollapse options:0 error:nil] encoding:NSUTF8StringEncoding];
            [gUI presentBriefFromJson:jsonCollapse forceReopen:NO];
            require(!gUI.answerPanel.isVisible && gUI.briefCollapsedByUser && gUI.briefDisplayRev == 3, @"snapshot collapse hides panel");

            NSMutableDictionary *snapReopen = [snap2 mutableCopy];
            snapReopen[@"display_rev"] = @4;
            snapReopen[@"collapsed"] = @NO;
            snapReopen[@"reopen"] = @YES;
            NSString *jsonReopen = [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:snapReopen options:0 error:nil] encoding:NSUTF8StringEncoding];
            [gUI presentBriefFromJson:jsonReopen forceReopen:NO];
            require(gUI.answerPanel != nil && gUI.answerPanel.isVisible && !gUI.briefCollapsedByUser && gUI.briefDisplayRev == 4, @"snapshot reopen restores visibility");

            // Local close-button collapse -> background update (reopen=NO) stays hidden -> explicit reopen (reopen=YES) & menu reopen restore!
            [gUI dismissAnswer:gUI.answerPanel];
            require(gUI.briefCollapsedByUser && gUI.answerPanel == nil, @"user collapse sets collapsed flag");
            NSMutableDictionary *snapBg = [snap2 mutableCopy];
            snapBg[@"display_rev"] = @5;
            snapBg[@"collapsed"] = @NO;
            snapBg[@"reopen"] = @NO;
            snapBg[@"status_note"] = @"后台更新已保存";
            NSString *jsonBg = [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:snapBg options:0 error:nil] encoding:NSUTF8StringEncoding];
            [gUI presentBriefFromJson:jsonBg forceReopen:NO];
            require(gUI.answerPanel == nil && gUI.briefDisplayRev == 5, @"locally collapsed brief stays hidden on background update");
            [gUI reopenAnswer:nil];
            require(gUI.answerPanel != nil && gUI.answerPanel.isVisible && [gUI.answerTextView.string containsString:@"后台更新已保存"], @"menu reopen restores latest brief");

            gCallbacks.on_brief_action = captureBriefEvent;
            NSMutableDictionary *ask = [snap1 mutableCopy];
            ask[@"display_rev"] = @6;
            ask[@"task_id"] = @21;
            ask[@"list_rev"] = @3;
            ask[@"title"] = @"选择一份报价单";
            ask[@"sections"] = @[];
            ask[@"checklist"] = @[];
            ask[@"sources"] = @[];
            ask[@"status_note"] = @"";
            ask[@"pending_question"] = @{@"task_id":@21,@"question_id":@7,
                @"question":@"找到两份同名文件，你想查看哪一份？",
                @"options":@[@{@"id":@"v1", @"label":@"产品组 · 报价单.docx"},
                             @{@"id":@"v2", @"label":@"项目组 · 报价单.docx"}]};
            void (^renderBrief)(NSDictionary *) = ^(NSDictionary *brief) {
                NSString *doc = [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:brief options:0 error:nil] encoding:NSUTF8StringEncoding];
                doudive_ui_present_brief(doc.UTF8String);
                flushAnnotations();
            };
            renderBrief(ask);
            require(gUI.briefButtons.count == 2 && doudive_brief_mounted(1,6), @"mounted native choices");
            NSButton *second = gUI.briefButtons.lastObject;
            require([second.accessibilityLabel containsString:@"项目组"] && [second.keyEquivalent isEqual:@"2"], @"choice is accessible by name and keyboard");
            require(!NSIntersectsRect(gUI.answerScrollView.frame, gUI.briefControls.frame), @"choice footer overlaps text");
            [gUI.answerPanel.contentView layoutSubtreeIfNeeded];
            savePNG(inSRGB(capture(gUI.answerPanel.contentView,2)),@"question");
            [second performClick:nil];
            require([lastBriefEvent[@"ids"] isEqual:@[@"v2"]] && [lastBriefEvent[@"question_id"] isEqual:@7]
                && [lastBriefEvent[@"task_id"] isEqual:@21] && [lastBriefEvent[@"display_rev"] isEqual:@6], @"choice sends only bound identifiers");
            lastBriefEvent = nil;
            [ask removeObjectForKey:@"pending_question"];
            ask[@"display_rev"] = @7;
            ask[@"title"] = @"报价单修改建议";
            ask[@"sections"] = @[@{@"heading":@"交付条款", @"body":@"两处条款需要核对。可以只修改选中的段落。"}];
            ask[@"checklist"] = @[
                @{@"id":@"a", @"number":@1, @"label":@"精简报价说明", @"detail":@"第 2 段的有效期重复了两次。", @"status":@"proposed", @"kind":@"rewrite", @"doc_target":@"doc1", @"paragraph":@2},
                @{@"id":@"b", @"number":@2, @"label":@"加粗交付日期", @"detail":@"突出第 4 段的交付期限。", @"status":@"proposed", @"kind":@"format_bold", @"doc_target":@"doc1", @"paragraph":@4}];
            renderBrief(ask);
            require(![gUI.answerTextView.string containsString:@"精简报价说明"] && [gUI.lastAnswer containsString:@"精简报价说明"]
                && [gUI.briefButtons.firstObject.accessibilityHelp containsString:@"有效期"], @"no duplicate label, keep details and copyable text");
            [second performClick:nil];
            require(!lastBriefEvent && gUI.briefButtons.count == 2 && !gUI.applySelection.enabled, @"stale controls cannot submit");
            [gUI.briefButtons.firstObject performClick:nil];
            require(!lastBriefEvent && gUI.applySelection.enabled, @"selection alone never dispatches");
            [gUI.answerPanel.contentView layoutSubtreeIfNeeded];
            savePNG(inSRGB(capture(gUI.answerPanel.contentView,2)),@"checklist");
            [gUI.applySelection performClick:nil];
            require([lastBriefEvent[@"ids"] isEqual:@[@"a"]] && !lastBriefEvent[@"question_id"], @"only chosen item submitted");
            gCallbacks.on_brief_action = NULL;
            puts("native-choice-checklist PASS");

            // Session clear -> wipes reopenable state AND blocks late replay from old session_gen=1!
            [gUI clearSessionBriefAndAnswers:2];
            require(gUI.answerPanel == nil && gUI.lastAnswer == nil && gUI.lastBriefJson == nil, @"session clear wipes brief & lastAnswer");
            NSMutableDictionary *staleReplay = [snapBg mutableCopy];
            staleReplay[@"session_gen"] = @1;
            staleReplay[@"display_rev"] = @99;
            NSString *staleJson = [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:staleReplay options:0 error:nil] encoding:NSUTF8StringEncoding];
            [gUI presentBriefFromJson:staleJson forceReopen:NO];
            require(gUI.answerPanel == nil && gUI.lastBriefJson == nil, @"stale session_gen replay rejected");
            puts("persistent-brief-lifecycle PASS");
        }

        // Native AppKit minimal Dynamic Island verification: collapsed pure-icon notch bar,
        // strict right-wing no-expand safe zone, spectral flowing rim light, and spacious multi-line editor.
        {
            folder = [NSString stringWithUTF8String:argv[1]];
            DDApplyAppearance(DDBay, DDDarkMode, nil);
            DDApplyBarStyle(DDBarStyleIsland, nil);
            DDCommandBar *bar = gUI.bar;
            bar.immediate = YES;
            [gUI.floatingPanel orderFrontRegardless];
            require(bar.islandMode && !bar.islandCanvas.hidden && bar.glass.hidden && !bar.indicator.visible,
                    @"island mode hides classic pill and detached indicator");
            require(bar.editor.window == gUI.floatingPanel && bar.scroll.superview == bar.islandInputWell,
                    @"editor mounted inside island input well");
            require(bar.mark.superview == bar.islandCanvas && bar.mark.onObsidian,
                    @"orb mounted inside island left wing");
            require(!bar.islandExpanded && !bar.islandStartBtn.hidden && bar.islandDrawer.hidden,
                    @"collapsed idle shows pure start symbol only");
            require(NSPointInRect(NSMakePoint(NSMidX(bar.islandStartBtn.frame), NSMidY(bar.islandStartBtn.frame)), bar.islandButtonSafeRect),
                    @"start button sits strictly inside right-wing no-expand safe zone");
            require(!NSPointInRect(NSMakePoint(NSMidX(bar.mark.frame), NSMidY(bar.mark.frame)), bar.islandButtonSafeRect),
                    @"left wing status triggers hover expand outside safe zone");
            [bar layoutSubtreeIfNeeded];
            savePNG(inSRGB(capture(bar, 2)), @"island-collapsed-idle");

            // Active working state (collapsed): flowing rim light + waveform + pure stop symbol
            bar.voice = YES;
            bar.code = 3;
            bar.statusStage = @"Working · 查找附件";
            [bar updateMic];
            [bar refresh];
            [bar sampleLight:0.35];
            [bar render:NO];
            require(!bar.islandWaveBtn.hidden && !bar.islandStopBtn.hidden && bar.islandStartBtn.hidden,
                    @"active collapsed right wing shows wave + stop");
            require([bar.islandShortStatus.stringValue isEqualToString:@"查找附件"],
                    @"collapsed left wing shows live contextual micro-intent");
            savePNG(inSRGB(capture(bar, 2)), @"island-collapsed-working");

            // Expanded spacious multi-line editor (zero extra tabs/menus!)
            [bar setIslandExpanded:YES animated:NO focusEditor:NO];
            require(bar.islandExpanded && !bar.islandDrawer.hidden && NSHeight(bar.scroll.frame) >= 112.0,
                    @"expanded island opens spacious multi-line editor");
            bar.editor.string = @"第一行：打开项目发布台检查版本号\n第二行：核对所有交付日期并保留原编号\n第三行：整理改动摘要，停在预览页等我确认";
            [bar render:NO];
            require([bar isIslandLockedOpen] && bar.islandSendBtn.activeState, @"draft locks island and enables send");
            savePNG(inSRGB(capture(bar, 2)), @"island-expanded-typing");
            bar.editor.string = @"";
            [bar collapseIslandImmediately];
            require(!bar.islandExpanded, @"collapse returns to compact notch");
            puts("native-dynamic-island PASS");

            // Render README v2.0.31 hero shots using real production AppKit views:
            // 1) `island-showcase.png`: 3 Notch Dynamic Island states side-by-side/stacked.
            // 2) `overlay-hero.png`: Top Notch Dynamic Island + center video/workspace + peripheral Dark Obsidian Liquid Glass platter + curved arc arrow.
            // 3) `platter-closeup.png`: Dark Obsidian Liquid Glass platter over split light/dark backdrop.
            NSImage *imgIdle = [[NSImage alloc] initWithContentsOfFile:[folder stringByAppendingPathComponent:@"island-collapsed-idle.png"]];
            NSImage *imgWork = [[NSImage alloc] initWithContentsOfFile:[folder stringByAppendingPathComponent:@"island-collapsed-working.png"]];
            NSImage *imgType = [[NSImage alloc] initWithContentsOfFile:[folder stringByAppendingPathComponent:@"island-expanded-typing.png"]];
            require(imgIdle && imgWork && imgType, @"island bitmaps present");

            // --- 1. Island 3-state showcase (1200x490 @ 2x) ---
            {
                NSSize sz = NSMakeSize(1200, 490);
                NSBitmapImageRep *out = bitmap(NSMakeSize(sz.width * 2, sz.height * 2), 1);
                [NSGraphicsContext saveGraphicsState];
                NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:out];
                CGContextRef cg = NSGraphicsContext.currentContext.CGContext;
                CGContextScaleCTM(cg, 2, 2);
                NSGradient *bgGrad = [[NSGradient alloc] initWithStartingColor:[NSColor colorWithSRGBRed:0.06 green:0.08 blue:0.12 alpha:1]
                                                                   endingColor:[NSColor colorWithSRGBRed:0.03 green:0.04 blue:0.07 alpha:1]];
                [bgGrad drawInRect:NSMakeRect(0, 0, sz.width, sz.height) angle:-90];
                // Subtle top macOS menu-bar strip
                [[NSColor colorWithSRGBRed:0.12 green:0.16 blue:0.24 alpha:0.55] setFill];
                NSRectFill(NSMakeRect(0, sz.height - 34, sz.width, 34));

                // Left column: Idle & Working collapsed states
                void (^drawCard)(NSRect, NSString *, NSString *, NSImage *) = ^(NSRect cardR, NSString *title, NSString *sub, NSImage *im) {
                    NSBezierPath *cp = DDRound(cardR, 18);
                    [[NSColor colorWithSRGBRed:0.10 green:0.12 blue:0.17 alpha:0.86] setFill];
                    [cp fill];
                    [[NSColor colorWithWhite:1.0 alpha:0.10] setStroke];
                    cp.lineWidth = 1.0;
                    [cp stroke];
                    DDHintLine(title, NSMinX(cardR) + 22, NSMaxY(cardR) - 30, 15, [NSColor colorWithWhite:0.98 alpha:0.96]);
                    DDHintLine(sub, NSMinX(cardR) + 22, NSMaxY(cardR) - 52, 12.5, [NSColor colorWithWhite:0.78 alpha:0.78]);
                    NSImageRep *r = im.representations.firstObject;
                    CGFloat iw = r.pixelsWide / 2.0, ih = r.pixelsHigh / 2.0;
                    CGFloat maxW = NSWidth(cardR) - 36.0, maxH = NSHeight(cardR) - 78.0;
                    CGFloat sc = MIN(1.0, MIN(maxW / MAX(1.0, iw), maxH / MAX(1.0, ih)));
                    CGFloat dw = iw * sc, dh = ih * sc;
                    [im drawInRect:NSMakeRect(NSMidX(cardR) - dw * 0.5, NSMinY(cardR) + (maxH - dh) * 0.5 + 14.0, dw, dh)];
                };
                drawCard(NSMakeRect(34, 248, 550, 184), @"待命态 · 贴合刘海", @"纯图标收起、零打扰，右侧安全区一键开麦", imgIdle);
                drawCard(NSMakeRect(34, 34, 550, 194), @"聆听 / 执行中 · 流光声波", @"实时音频波形 + 状态提示 + 一键急停", imgWork);
                drawCard(NSMakeRect(606, 34, 560, 398), @"展开多行指令输入", @"悬停左翼展开宽敞编辑区，支持执行中随时追加改口", imgType);
                [NSGraphicsContext restoreGraphicsState];
                savePNG(inSRGB(out), @"island-showcase");
            }

            // Build real production Dark Obsidian Liquid Glass platter via DDSkydiveBuildPlatter
            NSDictionary *heroPlatterSpec = @{
                @"kind": @"platter",
                @"x1": @820, @"y1": @80, @"x2": @1152, @"y2": @240,
                @"dark_bg": @YES,
                @"radius": @18,
                @"title": @"核心要点 · 边缘停靠",
                @"subtitle": @"视频与主工作区完全无遮挡",
                @"items": @[
                    @"[[sf:checkmark.circle.fill]] **原声单跳**：GPT-6.3 / 豆包直连",
                    @"[[sf:checkmark.circle.fill]] **热图避让**：自动停靠周边角落",
                    @"[[sf:arrow.down.right.circle.fill]] **导出入口**：弯弧箭头精准指向"
                ]
            };
            DDSkydivePlatterPanel *heroPlatter = DDSkydiveBuildPlatter(heroPlatterSpec, @"readme_hero_platter", 0, @"", 0, YES);
            heroPlatter.closeButton.alphaValue = 0.85;
            heroPlatter.clipButton.alphaValue = 0.85;
            [heroPlatter.contentView layoutSubtreeIfNeeded];
            NSBitmapImageRep *platterRep = capture(heroPlatter.contentView, 2);
            [heroPlatter orderOut:nil];

            // --- 2. Hero Desktop Scene: Notch Island + Video Workspace + Peripheral Obsidian Platter + Curved Arc (1200x700 @ 2x) ---
            {
                NSSize sz = NSMakeSize(1200, 700);
                NSBitmapImageRep *out = bitmap(NSMakeSize(sz.width * 2, sz.height * 2), 1);
                [NSGraphicsContext saveGraphicsState];
                NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:out];
                CGContextRef cg = NSGraphicsContext.currentContext.CGContext;
                CGContextScaleCTM(cg, 2, 2);

                // Sleek macOS Sequoia/Tahoe deep midnight wallpaper gradient
                NSGradient *wall = [[NSGradient alloc] initWithColorsAndLocations:
                    [NSColor colorWithSRGBRed:0.05 green:0.08 blue:0.15 alpha:1], 0.0,
                    [NSColor colorWithSRGBRed:0.08 green:0.14 blue:0.25 alpha:1], 0.55,
                    [NSColor colorWithSRGBRed:0.04 green:0.06 blue:0.11 alpha:1], 1.0, nil];
                [wall drawInRect:NSMakeRect(0, 0, sz.width, sz.height) angle:-55];

                // Top macOS menu bar
                [[NSColor colorWithSRGBRed:0.05 green:0.07 blue:0.11 alpha:0.78] setFill];
                NSRectFill(NSMakeRect(0, sz.height - 34, sz.width, 34));
                DDHintLine(@"Doudive   文件   编辑   视图   窗口", 24, sz.height - 17, 13, [NSColor colorWithWhite:0.94 alpha:0.88]);
                DDHintLine(@"Wi-Fi   100%   周六 21:25", sz.width - 172, sz.height - 17, 12.5, [NSColor colorWithWhite:0.90 alpha:0.82]);

                // Real Notch Dynamic Island docked at top-center
                NSImageRep *wr = imgWork.representations.firstObject;
                CGFloat ww = wr.pixelsWide / 2.0, wh = wr.pixelsHigh / 2.0;
                [imgWork drawInRect:NSMakeRect(sz.width * 0.5 - ww * 0.5, sz.height - wh + 2.0, ww, wh)];

                // Center-left realistic macOS workspace + video player window (unobstructed center focal area!)
                NSRect winR = NSMakeRect(46, 56, 770, 560);
                NSBezierPath *wp = DDRound(winR, 16);
                [[NSColor colorWithSRGBRed:0.10 green:0.11 blue:0.15 alpha:0.96] setFill];
                [wp fill];
                [[NSColor colorWithWhite:1.0 alpha:0.12] setStroke];
                wp.lineWidth = 1.0;
                [wp stroke];
                // Window titlebar + traffic lights
                CGFloat tbY = NSMaxY(winR) - 22;
                NSColor *lights[3] = {
                    [NSColor colorWithSRGBRed:1.0 green:0.37 blue:0.34 alpha:1],
                    [NSColor colorWithSRGBRed:1.0 green:0.74 blue:0.18 alpha:1],
                    [NSColor colorWithSRGBRed:0.16 green:0.79 blue:0.25 alpha:1]
                };
                for (int i = 0; i < 3; i++) {
                    [lights[i] setFill];
                    [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(NSMinX(winR) + 18 + i * 20, tbY - 5, 11, 11)] fill];
                }
                DDHintLine(@"产品演示回放 · 视频与数据工作台（示例界面）", NSMinX(winR) + 92, tbY, 13, [NSColor colorWithWhite:0.86 alpha:0.85]);

                // Inner video viewport (center focal zone - completely clear of overlays!)
                NSRect vidR = NSMakeRect(NSMinX(winR) + 24, NSMinY(winR) + 148, NSWidth(winR) - 48, 360);
                NSBezierPath *vp = DDRound(vidR, 12);
                NSGradient *vidGrad = [[NSGradient alloc] initWithStartingColor:[NSColor colorWithSRGBRed:0.13 green:0.22 blue:0.36 alpha:1]
                                                                    endingColor:[NSColor colorWithSRGBRed:0.07 green:0.10 blue:0.16 alpha:1]];
                [vidGrad drawInBezierPath:vp angle:-35];
                [[NSColor colorWithWhite:1.0 alpha:0.10] setStroke];
                vp.lineWidth = 1.0;
                [vp stroke];
                // Simulated video player center play badge & scrubber bar
                NSRect playBadge = NSMakeRect(NSMidX(vidR) - 34, NSMidY(vidR) - 18, 68, 68);
                [[NSColor colorWithWhite:0.0 alpha:0.42] setFill];
                [[NSBezierPath bezierPathWithOvalInRect:playBadge] fill];
                NSBezierPath *tri = [NSBezierPath bezierPath];
                [tri moveToPoint:NSMakePoint(NSMidX(playBadge) - 8, NSMidY(playBadge) + 14)];
                [tri lineToPoint:NSMakePoint(NSMidX(playBadge) + 16, NSMidY(playBadge))];
                [tri lineToPoint:NSMakePoint(NSMidX(playBadge) - 8, NSMidY(playBadge) - 14)];
                [tri closePath];
                [[NSColor colorWithWhite:1.0 alpha:0.94] setFill];
                [tri fill];
                DDHintLine(@"视频播放主画面 · 中央视觉焦点完全无遮挡", NSMidX(vidR) - 140, NSMidY(vidR) - 44, 14, [NSColor colorWithWhite:0.96 alpha:0.90]);
                // Timeline bar
                [[NSColor colorWithWhite:1.0 alpha:0.18] setFill];
                [DDRound(NSMakeRect(NSMinX(vidR) + 20, NSMinY(vidR) + 20, NSWidth(vidR) - 40, 5), 2.5) fill];
                [[NSColor colorWithSRGBRed:0.24 green:0.56 blue:1.0 alpha:0.96] setFill];
                [DDRound(NSMakeRect(NSMinX(vidR) + 20, NSMinY(vidR) + 20, (NSWidth(vidR) - 40) * 0.42, 5), 2.5) fill];

                // Bottom action strip inside workspace with highlighted target button
                DDHintLine(@"当前任务：自动整理表格数据并核对导出格式", NSMinX(winR) + 26, NSMinY(winR) + 96, 13.5, [NSColor colorWithWhite:0.86 alpha:0.86]);
                DDHintLine(@"Numbers / Excel TSV 原子分列 · 6 列已对齐", NSMinX(winR) + 26, NSMinY(winR) + 66, 12.5, [NSColor colorWithWhite:0.68 alpha:0.78]);
                NSRect btnR = NSMakeRect(NSMaxX(winR) - 178, NSMinY(winR) + 54, 152, 46);
                NSBezierPath *btnP = DDRound(btnR, 11);
                [[NSColor colorWithSRGBRed:0.18 green:0.48 blue:0.98 alpha:1.0] setFill];
                [btnP fill];
                DDHintLine(@"导出报告", NSMinX(btnR) + 46, NSMidY(btnR), 14.5, NSColor.whiteColor);
                // Soft glowing target halo around Export button
                NSBezierPath *haloP = DDRound(NSInsetRect(btnR, -5, -5), 14);
                [[NSColor colorWithSRGBRed:0.36 green:0.70 blue:1.0 alpha:0.92] setStroke];
                haloP.lineWidth = 2.5;
                [haloP stroke];

                // Draw REAL production Dark Obsidian Liquid Glass platter in top-right peripheral margin!
                NSImage *platterImg = [[NSImage alloc] initWithSize:NSMakeSize(platterRep.pixelsWide / 2.0, platterRep.pixelsHigh / 2.0)];
                [platterImg addRepresentation:platterRep];
                CGFloat pw = platterImg.size.width, ph = platterImg.size.height;
                NSRect platterR = NSMakeRect(sz.width - pw - 28.0, sz.height - 76.0 - ph, pw, ph);
                [platterImg drawInRect:platterR];

                // Smooth curved Skydive `arc` arrow from platter bottom-left to highlighted button!
                NSPoint p0 = NSMakePoint(NSMinX(platterR) + 54.0, NSMinY(platterR) - 6.0);
                NSPoint p2 = NSMakePoint(NSMaxX(btnR) + 12.0, NSMidY(btnR) + 2.0);
                NSPoint ctrl = NSMakePoint(NSMinX(platterR) + 18.0, NSMidY(btnR) + 32.0);
                NSBezierPath *arc = [NSBezierPath bezierPath];
                [arc moveToPoint:p0];
                [arc curveToPoint:p2 controlPoint1:NSMakePoint(p0.x - 10, p0.y - 90) controlPoint2:ctrl];
                arc.lineWidth = 3.2;
                arc.lineCapStyle = NSLineCapStyleRound;
                [[NSColor colorWithSRGBRed:0.35 green:0.68 blue:1.0 alpha:0.96] setStroke];
                [arc stroke];
                // Arrowhead aligned with tangent (ctrl -> p2)
                CGFloat ang = atan2(p2.y - ctrl.y, p2.x - ctrl.x);
                CGFloat headLen = 13.0, spread = 0.48;
                NSBezierPath *head = [NSBezierPath bezierPath];
                [head moveToPoint:NSMakePoint(p2.x - headLen * cos(ang - spread), p2.y - headLen * sin(ang - spread))];
                [head lineToPoint:p2];
                [head lineToPoint:NSMakePoint(p2.x - headLen * cos(ang + spread), p2.y - headLen * sin(ang + spread))];
                head.lineWidth = 3.2;
                head.lineCapStyle = NSLineCapStyleRound;
                head.lineJoinStyle = NSLineJoinStyleRound;
                [head stroke];

                [NSGraphicsContext restoreGraphicsState];
                savePNG(inSRGB(out), @"overlay-hero");
            }

            // --- 3. Dark Obsidian Liquid Glass Platter Close-Up over Split White/Dark Backdrop (920x420 @ 2x) ---
            {
                NSDictionary *cardSpec = @{
                    @"kind": @"platter",
                    @"x1": @100, @"y1": @80, @"x2": @480, @"y2": @260,
                    @"dark_bg": @YES,
                    @"radius": @18,
                    @"title": @"本次检查摘要 · 深色液态玻璃",
                    @"subtitle": @"白底文档与暗底视频均保持高对比清晰可读",
                    @"items": @[
                        @"[[sf:bolt.fill]] **引擎链路**：GPT-6.3 (WS) / Doubao-Seed 直连",
                        @"[[sf:tablecells.fill]] **表格原语**：Numbers / Excel TSV 原子分列",
                        @"[[sf:shield.checkered]] **防崩护栏**：Release unwind + 全局日志落盘"
                    ]
                };
                DDSkydivePlatterPanel *cardPanel = DDSkydiveBuildPlatter(cardSpec, @"readme_card_closeup", 0, @"", 0, YES);
                cardPanel.closeButton.alphaValue = 0.90;
                cardPanel.clipButton.alphaValue = 0.90;
                [cardPanel.contentView layoutSubtreeIfNeeded];
                NSBitmapImageRep *cardRep = capture(cardPanel.contentView, 2);
                [cardPanel orderOut:nil];

                NSSize sz = NSMakeSize(920, 420);
                NSBitmapImageRep *out = bitmap(NSMakeSize(sz.width * 2, sz.height * 2), 1);
                [NSGraphicsContext saveGraphicsState];
                NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:out];
                CGContextRef cg = NSGraphicsContext.currentContext.CGContext;
                CGContextScaleCTM(cg, 2, 2);
                // Left half: crisp light document surface; Right half: dark workspace/video surface
                [[NSColor colorWithSRGBRed:0.96 green:0.97 blue:0.99 alpha:1.0] setFill];
                NSRectFill(NSMakeRect(0, 0, sz.width * 0.5, sz.height));
                [[NSColor colorWithSRGBRed:0.06 green:0.08 blue:0.12 alpha:1.0] setFill];
                NSRectFill(NSMakeRect(sz.width * 0.5, 0, sz.width * 0.5, sz.height));
                // Subtle document lines on left half
                [[NSColor colorWithSRGBRed:0.84 green:0.87 blue:0.92 alpha:0.65] setFill];
                for (int r = 0; r < 9; r++) {
                    NSRectFill(NSMakeRect(36, sz.height - 54 - r * 38, (r % 3 == 0 ? 340 : 390), 8));
                }
                // Subtle caption labels
                DDHintLine(@"浅色文档 / 网页底色", 36, 26, 12.5, [NSColor colorWithSRGBRed:0.35 green:0.40 blue:0.48 alpha:0.85]);
                DDHintLine(@"深色视频 / 代码底色", sz.width - 156, 26, 12.5, [NSColor colorWithWhite:0.72 alpha:0.80]);

                NSImage *cardImg = [[NSImage alloc] initWithSize:NSMakeSize(cardRep.pixelsWide / 2.0, cardRep.pixelsHigh / 2.0)];
                [cardImg addRepresentation:cardRep];
                [cardImg drawInRect:NSMakeRect((sz.width - cardImg.size.width) * 0.5, (sz.height - cardImg.size.height) * 0.5 + 8.0, cardImg.size.width, cardImg.size.height)];
                [NSGraphicsContext restoreGraphicsState];
                savePNG(inSRGB(out), @"platter-closeup");
            }
            puts("readme-hero-renders PASS");
        }
    }
    return 0;
}
