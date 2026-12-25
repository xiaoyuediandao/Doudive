// Run against the same views and queue as the app. The window stays hidden.
static void flushAnnotations(void) {
    __block BOOL done = NO;
    // Drain nested submissions too. A spotlight used to post its box
    // separately, allowing it to appear after the next clear.
    dispatch_async(dispatch_get_main_queue(), ^{
        dispatch_async(dispatch_get_main_queue(), ^{ done = YES; });
    });
    double deadline = CACurrentMediaTime() + 1;
    while (!done && CACurrentMediaTime() < deadline)
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, .005, true);
    require(done, @"annotation queue stalled");
}

static void guidePositions(void) {
    NSSize displays[] = {{1440, 900}, {1024, 640}, {640, 480}, {420, 300}};
    NSArray *tips = @[@"点这里", @"请在这里填写项目的详细信息，之后选择一个标签并核对名称和编号"];
    for (size_t i = 0; i < sizeof(displays)/sizeof(*displays); i++) {
        NSSize size = displays[i];
        DDGuideView *view = [[DDGuideView alloc] initWithFrame:(NSRect){NSZeroPoint, size}];
        for (int wide = 0; wide < 2; wide++) {
            CGFloat width = wide ? size.width - 60 : 24;
            for (int n = 0; n < 9; n++) {
                CGFloat x = 6 + (size.width - width - 12) * (n % 3) / 2;
                CGFloat y = 36 + (size.height - 90) * (n / 3) / 2;
                view.target = NSMakeRect(x, y, width, 32);
                for (int kind = DDGuideFrame; kind <= DDGuideCheck; kind++) {
                    for (NSString *tip in tips) @autoreleasepool {
                        view.style = kind;
                        view.tip = tip;
                        [view layoutMarker];
                        require(NSContainsRect(view.bounds, view.badge), @"offscreen guide");
                        require(!NSIntersectsRect(view.target, view.badge), @"covered target");
                        require(NSContainsRect(view.badge, view.textRect), @"overflowing guide text");
                    }
                }
            }
        }
    }
}

// Inspect the complete layer tree. A correct single bubble can be upside
// down when composed. The foot of an uppercase L must be in its lower half.
static void uprightText(CALayer *card) {
    CALayer *root = gOverlayView.layer;
    CGRect f = card.frame;
    NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL
        pixelsWide:NSWidth(root.bounds) pixelsHigh:NSHeight(root.bounds) bitsPerSample:8
        samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSCalibratedRGBColorSpace
        bytesPerRow:0 bitsPerPixel:0];
    [card removeAllAnimations];
    [card displayIfNeeded];
    CGContextRef ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep].CGContext;
    CGContextTranslateCTM(ctx, 0, NSHeight(root.bounds));
    CGContextScaleCTM(ctx, 1, -1);
    [root renderInContext:ctx];
    int upper = 0, lower = 0;
    for (NSInteger y = NSMinY(f)+6; y < NSMaxY(f)-6; y++) {
        for (NSInteger x = NSMinX(f)+12; x < NSMaxX(f)-12; x++) {
            NSUInteger pixel[4];
            [rep getPixel:pixel atX:x y:y];
            if (pixel[3] > 128 && pixel[0] < 145) {
                if (y + .5 < NSMidY(f)) upper++;
                else lower++;
            }
        }
    }
    require(upper > 10 && lower > upper, @"mirrored or missing annotation text");
}

// Every scene has at least one free strip, but it may be several rows
// away. Names, control sizes, order and space around the target vary.
static void denseGuidePositions(void) {
    uint32_t seed=0x86b247;
    int failures=0;
    CFTimeInterval began=CACurrentMediaTime();
    for (int pass=0;pass<400;pass++) @autoreleasepool {
        seed=1664525u*seed+1013904223u;
        CGFloat width=720+(seed % 1024), height=550+(seed>>16)%600;
        DDGuideView *v=[[DDGuideView alloc]initWithFrame:NSMakeRect(0,0,width,height)];
        CGFloat w=57+((seed>>17)%83), h=20+((seed>>14)%31);
        NSUInteger cols=MAX(3,floor((width-116)/(w+12)));
        NSUInteger rows=MAX(3,floor((height-234)/(h+13)));
        NSUInteger target=(seed>>13)%(cols*rows);
        NSMutableArray *obstacles=[NSMutableArray array];
        for(NSUInteger i=0;i<cols*rows;i++){
            NSRect area=NSMakeRect(52+(i%cols)*(w+12),132+(i/cols)*(h+13),w,h);
            if(i==target) v.target=area;
            else [obstacles addObject:[NSValue valueWithRect:area]];
        }
        v.nearby=obstacles;
        v.style=pass%5;
        v.tip=pass%2?@"确认该项后再继续":@"Next";
        [v layoutMarker];
        BOOL covered=NSIntersectsRect(v.target, v.badge) || !NSContainsRect(v.bounds,v.badge) ||
            !NSContainsRect(v.badge,v.textRect);
        for(NSValue *item in obstacles) covered |= NSIntersectsRect(item.rectValue,v.badge);
        failures+=covered;
    }
    printf("DENSE layouts=400 collisions=%d duration_ms=%.2f\n", failures, (CACurrentMediaTime()-began)*1000.);
    require(!failures, @"a clear position exists in crowded layouts");
}

static void annotationChecks(void) {
    guidePositions();
    denseGuidePositions();
    NSRect bounds = NSMakeRect(0, 0, 1024, 704);
    gOverlayWin = [[NSWindow alloc] initWithContentRect:bounds styleMask:NSWindowStyleMaskBorderless
                                               backing:NSBackingStoreBuffered defer:NO];
    gOverlayView = [[DoudiveOverlayView alloc] initWithFrame:bounds];
    gOverlayWin.contentView = gOverlayView;
    CALayer *root = gOverlayView.annotationsRoot;
    require(root.actions[@"sublayers"] == (id)NSNull.null, @"implicit stack transition");
    CGPoint screen = [root convertPoint:CGPointMake(10, 40) toLayer:nil];
    require(screen.x == 10 && screen.y == NSHeight(bounds)-40, @"annotation origin is not top-left");
    CGFloat xs[] = {32, 512, 992}, ys[] = {50, 352, 673};
    for (int i = 0; i < 45; i++) @autoreleasepool {
        CGFloat x = xs[i%3], y = ys[(i/3)%3];
        int style = i/9;
        NSRect target = NSMakeRect(x-16, y-16, 32, 32);
        doudive_overlay_clear();
        switch (style) {
            case 0: doudive_overlay_add_circle(x, y, 24, "点这里"); break;
            case 1: doudive_overlay_add_box(x-16, y-16, x+16, y+16, "点这里", false); break;
            case 2: doudive_overlay_add_arrow(x+(x>900 ? -48 : 48), y+12, x, y, "点这里"); break;
            case 3: doudive_overlay_add_spotlight(x-16, y-16, x+16, y+16, "点这里"); break;
            case 4: doudive_overlay_add_box(x-6, y-6, x+6, y+6,
                "点击这里，核对选项后如果还有其他信息也需要补充，再打开高级设置", true); break;
        }
        flushAnnotations();
        require(root.sublayers.count == (style == 3 ? 3 : 2), @"missing shape or label");
        CALayer *card = root.sublayers.lastObject;
        require([card isKindOfClass:DDBubbleLayer.class] && NSContainsRect(bounds, card.frame),
                @"offscreen label");
        require(!NSIntersectsRect(target, card.frame), @"label covers its control");
        if (style == 4) {
            NSRect box = root.sublayers.firstObject.frame;
            require(NSMidX(box) == x && NSMidY(box) == y, @"off-centre small control");
        }
    }
    doudive_overlay_clear();
    doudive_overlay_set_theme("ffffff", "101010", "204080");
    doudive_overlay_add_arrow(418, 129, 510, 54, "点这里");
    doudive_overlay_tip("旧提示");
    doudive_overlay_tip("LLLLLLL");
    flushAnnotations();
    require(root.sublayers.count == 3, @"tip did not replace its predecessor");
    CALayer *tip = root.sublayers.lastObject;
    require(!NSIntersectsRect(root.sublayers[1].frame, tip.frame), @"status hides arrow label");
    uprightText(tip);
    doudive_overlay_add_spotlight(50, 50, 112, 112, "点这里");
    doudive_overlay_clear();
    flushAnnotations();
    require(!root.sublayers.count, @"annotation reappeared after clear");
    // Verify Skydive multi-callout placement: numbered Tips bubbles + leader arrows never cover targets or each other.
    uint64_t hidden = doudive_overlay_add_circle(50, 50, 16, "隐藏");
    flushAnnotations();
    require(!doudive_annotation_mounted(hidden), @"hidden marker incorrectly acknowledged");
    doudive_overlay_clear();
    gOverlayWin.backgroundColor = NSColor.clearColor;
    gOverlayWin.opaque = NO;
    gOverlayWin.ignoresMouseEvents = YES;
    [gOverlayWin orderFrontRegardless];
    uint64_t marker = doudive_overlay_add_callout(140, 200, 220, 232, 3, 1, false, "第 1 步：点这里搜索");
    doudive_overlay_add_callout(140, 246, 220, 278, 3, 2, true, "第 2 步：勾选这个开关");
    flushAnnotations();
    require(doudive_annotation_mounted(marker) && !doudive_annotation_mounted(hidden), @"marker receipt must match actual mount");
    [gOverlayWin orderOut:nil];
    NSMutableArray<CALayer *> *calloutCards = [NSMutableArray array];
    for (CALayer *l in root.sublayers) {
        if ([l isKindOfClass:DDBubbleLayer.class]) [calloutCards addObject:l];
    }
    require(calloutCards.count == 2, @"missing callout cards");
    require(NSContainsRect(bounds, calloutCards[0].frame) && NSContainsRect(bounds, calloutCards[1].frame),
            @"offscreen callout card");
    require(!NSIntersectsRect(NSMakeRect(140, 200, 80, 32), calloutCards[0].frame), @"callout 1 covers target");
    require(!NSIntersectsRect(NSMakeRect(140, 246, 80, 32), calloutCards[1].frame), @"callout 2 covers target");
    require(!NSIntersectsRect(calloutCards[0].frame, calloutCards[1].frame), @"callout cards overlap");
    doudive_overlay_clear();
    flushAnnotations();
    require(!root.sublayers.count, @"callout reappeared after clear");
    gOverlayWin = nil;
    gOverlayView = nil;
    puts("PASS 720 guide layouts, 45 overlay positions, multi-callout placement, screen orientation, tip replacement and clear");
}
