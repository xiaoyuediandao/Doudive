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
#import "doudive_ui.m"
#import "doudive_guide.m"
#import "doudive_overlay.m"
int32_t doudive_mic_permission_status(void) { return 0; }
void doudive_mic_request_permission(void) { abort(); }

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
            check(@"illustration name",244,247,78,25,NO);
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
        check(@"model and description",185,240,235,44,NO);
        check(@"selected model",185,530,182,19,NO);
        check(@"model arrow",185,746,20,20,NO);
        check(@"key state",352,635,137,20,NO);
        check(@"key input",423,247,198,26,NO);
        check(@"save key",423,696,66,19,NO);
        NSColor *cardBg=DDPaletteColor(DDCurrentPalette(),DDSurface,dark);
        CGFloat segH=paintedHeight(rep,NSMakeRect(520,112,256,38),cardBg);
        CGFloat popH=paintedHeight(rep,NSMakeRect(520,166,256,38),cardBg);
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
        check(@"hand",30,20,22,22,NO);
        check(@"heading",30,56,245,28,NO);
        check(@"detail",65,57,305,38,NO);
        check(@"clock",104.5,19,16,17,NO);
        check(@"time left",104.5,40,150,21,NO);
        check(@"cancel",104.5,212,60,21,NO);
        check(@"action",104.5,296,80,21,YES);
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


int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc!=2 && argc!=3) return 2;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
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
        [gUI.modelPopup removeAllItems];
        [gUI.modelPopup addItemWithTitle:@"Seed 2.1 Lite Ultra Vision"];
        gUI.modelPopup.lastItem.representedObject=@"doubao-seed-2-1-lite-ultra-vision-260920";
        gUI.modelPopup.enabled=YES;
        gUI.currentModelId=gUI.defaultModelId=@"doubao-seed-2-1-lite-ultra-vision-260920";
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
            gCallbacks.on_settings_json = captureSettingsEvent;
            gUI.openaiPresets=@[@{@"id":@"gpt-realtime-2.1",@"label":@"GPT-Realtime 2.1"},
                @{@"id":@"gpt-6.1-terra",@"label":@"GPT-6.1 Terra (高精度视觉)"}];
            gUI.openaiModelId=@"gpt-6.1-terra";
            gUI.openaiBaseUrlField.stringValue=@"https://api.openai.com/v1";
            gUI.openaiStatusText=@"已配置 · macOS 钥匙串";
            gUI.haveOpenAi=YES;
            gUI.haveVoice=NO;
            gUI.backendSeg.selectedSegment=1;
            [gUI onSettingsChanged:gUI.backendSeg];
            flushAnnotations();
            [gUI selectPage:1];
            require(!gUI.openAiVoiceRow.hidden && gUI.recoveryRow.hidden && gUI.openAiVoicePicker.enabled,
                    @"OpenAI voice selector missing");
            [gUI.openAiVoicePicker selectItemAtIndex:1];
            [gUI onSettingsChanged:gUI.openAiVoicePicker];
            flushAnnotations();
            require([lastSettingsEvent[@"enable_openai_live"] boolValue] && ![lastSettingsEvent[@"enable_openai_live_video"] boolValue]
                && [lastSettingsEvent[@"openai_model"] isEqual:@"gpt-6.1-terra"], @"audio-only Live should not enable video");
            [gUI selectPage:2];
            gUI.openAiVideoCheck.state=NSControlStateValueOn;
            [gUI onSettingsChanged:gUI.openAiVideoCheck];
            gUI.openAiSteerCheck.state=NSControlStateValueOn;
            [gUI onSettingsChanged:gUI.openAiSteerCheck];
            flushAnnotations();
            require([lastSettingsEvent[@"enable_openai_live_video"] boolValue] && [lastSettingsEvent[@"enable_openai_steer"] boolValue]
                && !gUI.openAiInput.hidden && gUI.seedInput.hidden && [gUI.speechStatus.stringValue containsString:@"屏幕"], @"Live + steer switches");
            folder=[NSString stringWithUTF8String:argv[1]];
            savePNG(inSRGB(capture(gUI.settingsWindow.contentView,2)),@"live-voice");
            [gUI selectPage:1];
            require(gUI.openAiVoicePicker.indexOfSelectedItem==2 && [gUI.modelStatus.stringValue containsString:@"屏幕"], @"Live selection not reflected");
            savePNG(inSRGB(capture(gUI.settingsWindow.contentView,2)),@"live-model");
            [gUI.openAiVoicePicker selectItemAtIndex:0];
            [gUI onSettingsChanged:gUI.openAiVoicePicker];
            flushAnnotations();
            require(![lastSettingsEvent[@"enable_openai_live_video"] boolValue] && ![lastSettingsEvent[@"enable_openai_live"] boolValue]
                && [lastSettingsEvent[@"enable_openai_steer"] boolValue], @"turning off Live cannot disable steer");
            gCallbacks.on_settings_json = NULL;
            puts("native-live-route-and-consent PASS");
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
            [gUI.answerBodyPane layoutSubtreeIfNeeded];
            savePNG(inSRGB(capture(gUI.answerBodyPane,2)),@"question");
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
            savePNG(inSRGB(capture(gUI.answerBodyPane,2)),@"checklist");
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
            require([bar.islandShortStatus.stringValue isEqualToString:@"工作中"],
                    @"collapsed left wing shows concise working status");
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
        }
    }
    return 0;
}
