// Exercise the production view, layer builder, receipt and event callbacks.
// DD_PRESENT_MARKER_WINDOW keeps the checks off the user's desktop.
static uint64_t submitMarks(NSDictionary *batch) {
    NSData *bytes=[NSJSONSerialization dataWithJSONObject:batch options:0 error:nil];
    NSString *json=[[NSString alloc] initWithData:bytes encoding:NSUTF8StringEncoding];
    uint64_t ticket=doudive_skydive_canvas_apply_json(json.UTF8String);
    flushAnnotations();
    BOOL isRemoval = [batch[@"elements"] count]==0 && [batch[@"remove_ids"] count]!=0;
    require(ticket && doudive_skydive_canvas_mounted(ticket)==(isRemoval || testOrderMarkerWindow),
            isRemoval ? @"removal was not acknowledged" : @"invisible draw was reported mounted");
    return ticket;
}

static void markerChecks(void) {
    DDGuideView *view=[[DDGuideView alloc] initWithFrame:NSMakeRect(0,0,1024,700)];
    view.tip=@"";
    view.style=DDGuideArrow;
    for (int i=0;i<9;i++) {
        view.target=NSMakeRect(2+449*(i%3),3+330*(i/3),120,28);
        [view layoutMarker];
        require(NSIsEmptyRect(view.badge) && NSIsEmptyRect(view.textRect),@"phantom arrow caption");
        require(NSPointInRect(view.from,view.bounds)&&NSPointInRect(view.to,view.bounds),@"cropped leader");
        require(!NSPointInRect(view.to,NSInsetRect(view.target,-5,-5)),@"arrow covers target");
        CGFloat length=hypot(view.from.x-view.to.x,view.from.y-view.to.y);
        require(length>36 && length<94,@"pointer length");
    }
    view.target=NSMakeRect(450,360,120,26);
    view.nearby=@[[NSValue valueWithRect:NSMakeRect(318,305,126,104)]];
    [view layoutMarker];
    require(view.from.x>450,@"pointer crosses a neighbouring control");
    for (DDGuideStyle style=DDGuideFrame;style<=DDGuideBoth;style++) {
        view.style=style;
        [view layoutMarker];
        [view cacheDisplayInRect:view.bounds toBitmapImageRep:[view bitmapImageRepForCachingDisplayInRect:view.bounds]];
        require(view.rendered&&NSIsEmptyRect(view.badge),@"missing bare guide");
    }
    view.tip=@"点击这里";
    [view layoutMarker];
    require(!NSIsEmptyRect(view.badge)&&!NSIntersectsRect(view.badge,view.target),@"explicit tip lost");
    NSDictionary *arrow=@{@"id":@"pointer",@"kind":@"arrow",@"standalone":@YES,
        @"target_rect":@[@460,@240,@588,@270],@"avoid":@[]};
    submitMarks(@{@"group_id":@"first",@"clear":@YES,@"transient":@YES,@"elements":@[arrow]});
    DDSkydiveElementRecord *pointer=gSkyElements[@"pointer"];
    require(gSkyWin.ignoresMouseEvents && gSkyElements.count==1 && !pointer.platterPanel && !pointer.labelView,@"expected one click-through arrow");
    require(pointer.layers.count==2,@"missing contrast edge");
    CGRect ink=CGPathGetPathBoundingBox(((CAShapeLayer *)pointer.layers.lastObject).path);
    require(CGRectGetMaxX(ink)<=455 && CGRectGetMaxX(ink)>=452 && ink.size.width>60,@"arrow landed on the wrong edge");
    require(!DDSkydiveHoveredMark(CGPointMake(425,247)),@"transient arrow should not have a close button");
    DDSkydiveUserMovedOn(NO);
    require(gSkyElements.count==0,@"clicked arrow stayed visible");

    NSDictionary *circle=@{@"kind":@"circle",@"id":@"circle",@"x":@100,@"y":@155,@"rx":@57,@"ry":@19};
    NSDictionary *rect=@{@"kind":@"rect",@"id":@"frame",@"x1":@360,@"x2":@482,@"y1":@125,@"y2":@180};
    submitMarks(@{@"group_id":@"second",@"clear":@YES,@"elements":@[circle,rect]});
    require(gSkyElements.count==2,@"missing one of two marks");
    require(DDSkydiveHoveredMark(CGPointMake(245,150))==nil,@"empty space between marks is interactive");
    require(!DDSkydiveHoveredMark(CGPointMake(421,152)),@"empty interior should not open a close button");
    gSkyElements[@"frame"].windowOffset=CGPointMake(80,40);
    DDSkydiveElementRecord *hovered=DDSkydiveHoveredMark(CGPointMake(555,210));
    require([hovered.elementId isEqual:@"frame"],@"hover lost moved window");
    gSkyHoveredId=hovered.elementId;
    [DDSkydiveCloseTarget removeHovered:nil];
    require(gSkyElements.count==1 && gSkyElements[@"circle"],@"removing one mark erased its sibling");
    submitMarks(@{@"group_id":@"second",@"elements":@[rect]});
    require(gSkyElements.count==1,@"late fragment resurrected a removed mark");
    submitMarks(@{@"group_id":@"third",@"elements":@[rect]});
    require(gSkyElements.count==2,@"a new turn may reuse an identifier");
    gSkyElements[@"frame"].attachedWindowId=999;
    DDSkydiveUserMovedOn(YES);
    require(gSkyElements.count==1 && gSkyElements[@"circle"],@"scroll did not retire just the bound mark");
    submitMarks(@{@"remove_ids":@[@"circle"]});
    require(!gSkyElements.count && !gSkyTrackTimer,@"partial removal leaked tracker");
    submitMarks(@{@"group_id":@"old",@"elements":@[circle]});
    submitMarks(@{@"group_id":@"new",@"elements":@[rect]});
    doudive_skydive_canvas_retract("old");
    flushAnnotations();
    submitMarks(@{@"group_id":@"old",@"clear":@YES,@"elements":@[circle]});
    require(gSkyElements.count==1 && gSkyElements[@"frame"],@"cancelled group erased newer marks");
    doudive_skydive_canvas_clear();
    flushAnnotations();

    // Positive WindowServer mount, immediate replacement, and cancellation
    // before AppKit sees the request. Never move the system cursor.
    testOrderMarkerWindow=YES;
    uint64_t mounted=submitMarks(@{@"group_id":@"probe",@"clear":@YES,@"transient":@YES,@"elements":@[arrow]});
    require(!gSkyWin.keyWindow && gSkyWin.ignoresMouseEvents,@"canvas steals focus");
    uint64_t next=submitMarks(@{@"group_id":@"replace",@"elements":@[arrow]});
    require(!doudive_skydive_canvas_mounted(mounted),@"replaced mark left a stale receipt");
    submitMarks(@{@"remove_ids":@[@"pointer"]});
    require(!doudive_skydive_canvas_mounted(next),@"removed mark left a stale receipt");
    NSDictionary *line=@{@"id":@"h",@"kind":@"line",@"from_x":@30,@"from_y":@90,@"to_x":@140,@"to_y":@90};
    mounted=submitMarks(@{@"group_id":@"axis",@"elements":@[line]});
    require([DDSkydiveHoveredMark(CGPointMake(95,90)).elementId isEqual:@"h"],@"horizontal stroke lost its hover target");
    doudive_skydive_canvas_clear();
    flushAnnotations();
    require(!doudive_skydive_canvas_mounted(mounted),@"cleared receipt still active");
    [gSkyWin orderOut:nil];
    doudive_overlay_point(100,304,216,423,244,DDGuideCircle,"",NULL,0,false);
    doudive_overlay_point(101,304,216,423,244,DDGuideArrow,"",NULL,0,true);
    flushAnnotations();
    DDGuideView *cue=(DDGuideView *)markerWindow.contentView;
    require(doudive_visible_marker()==101 && cue.rendered && cue.redArrow && cue.style==DDGuideArrow,
            [NSString stringWithFormat:@"native replacement not committed (epoch=%llu rendered=%d style=%ld)",(unsigned long long)doudive_visible_marker(),cue.rendered,(long)cue.style]);
    require(markerWindow.ignoresMouseEvents && !markerWindow.keyWindow && NSPointInRect(cue.from,cue.bounds)
            && NSPointInRect(cue.to,cue.bounds),@"cropped or interactive arrow");
    doudive_overlay_point(102,144,212,255,236,DDGuideFrame,"",NULL,0,false);
    doudive_guide_clear();
    flushAnnotations();
    require(!doudive_visible_marker() && !markerWindow,@"pending marker survived cancellation");
    testOrderMarkerWindow=NO;

    // Run the second native route, where locator calls have a receipt but
    // no floating step pill. Keep the layer tree hidden, including on CI.
    NSRect bounds=NSMakeRect(0,0,1024,704);
    gOverlayWin=[[NSWindow alloc] initWithContentRect:bounds styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
    gOverlayWin.releasedWhenClosed=NO;
    gOverlayView=[[DoudiveOverlayView alloc] initWithFrame:bounds];
    gOverlayWin.contentView=gOverlayView;
    for (int style=DDGuideFrame;style<=DDGuideFrameArrow;style++) {
        if (style==DDGuideCheck) continue;
        doudive_overlay_clear();
        uint64_t hidden=doudive_overlay_add_callout(400,212,520,252,style,0,false,"");
        flushAnnotations();
        require(!doudive_annotation_mounted(hidden),@"hidden layer acknowledged as displayed");
        NSArray<CALayer *> *items=gOverlayView.annotationsRoot.sublayers;
        require(items.count==2&&[items.lastObject.name isEqual:@"marker"],@"extra callout text on a bare mark");
    }
    doudive_overlay_clear();
    testOrderMarkerWindow=YES;
    gOverlayWin.ignoresMouseEvents=YES;
    DD_PRESENT_MARKER_WINDOW(gOverlayWin);
    uint64_t labelTicket=doudive_overlay_add_callout(400,212,520,252,DDGuideCircle,1,false,"点击这里");
    flushAnnotations();
    require(doudive_annotation_mounted(labelTicket),@"captioned cue failed to mount");
    doudive_overlay_clear();
    flushAnnotations();
    require(!doudive_annotation_mounted(labelTicket),@"clearing cues kept an old receipt");
    [gOverlayWin orderOut:nil];
    testOrderMarkerWindow=NO;
    gOverlayView=nil;
    gOverlayWin=nil;
    // Exercise the production entry point with private notification centers.
    // Never broadcast synthetic display notifications to AppKit or NSWorkspace.
    NSNotificationCenter *spaces=[NSNotificationCenter new], *screens=[NSNotificationCenter new];
    testOrderMarkerWindow=YES;
    DDInitOverlay(spaces,screens);
    flushAnnotations();
    BOOL clean=YES;
    for (NSUInteger i=0;i<2;i++) {
        NSString *name=i ? NSApplicationDidChangeScreenParametersNotification : NSWorkspaceActiveSpaceDidChangeNotification;
        NSNotificationCenter *center=i ? screens : spaces;
        NSDictionary *card=@{@"id":@"result",@"kind":@"platter",@"x1":@145,@"y1":@90,@"x2":@460,@"y2":@300,
            @"title":@"合成清单",@"items":@[@"结果 A",@"结果 B"]};
        uint64_t result=submitMarks(@{@"group_id":@"kept",@"clear":@YES,@"elements":@[card]});
        uint64_t visible=submitMarks(@{@"group_id":name,@"transient":@YES,@"elements":@[arrow]});
        doudive_overlay_point(130+i*2,304,216,423,244,DDGuideArrow,"",NULL,0,true);
        uint64_t caption=doudive_overlay_add_callout(400,212,520,252,DDGuideArrow,1,false,"合成");
        flushAnnotations();
        require(doudive_visible_marker()==130+i*2 && doudive_annotation_mounted(caption),@"missing initial space fixture");
        [center postNotificationName:name object:nil];
        flushAnnotations();
        BOOL guideGone=!doudive_visible_marker() && !markerWindow;
        BOOL arrowGone=!doudive_skydive_canvas_mounted(visible) && !gSkyElements[@"pointer"];
        BOOL labelGone=!doudive_annotation_mounted(caption) && !gOverlayView.annotationsRoot.sublayers.count;
        // A submitted marker must not pop back up if the change precedes its draw.
        doudive_overlay_point(131+i*2,304,216,423,244,DDGuideArrow,"",NULL,0,true);
        uint64_t queued=doudive_skydive_canvas_apply_json("{\"group_id\":\"late\",\"clear\":true,\"elements\":[{\"kind\":\"circle\",\"id\":\"late\",\"x\":90,\"y\":121,\"rx\":33,\"ry\":23}]}");
        uint64_t circleTicket=doudive_overlay_add_circle(350,260,55,"");
        [center postNotificationName:name object:nil];
        flushAnnotations();
        BOOL retired=queued && circleTicket && !doudive_visible_marker() && !doudive_annotation_mounted(circleTicket)
            && !doudive_skydive_canvas_mounted(queued) && !gSkyElements[@"late"] && !markerWindow
            && !gOverlayView.annotationsRoot.sublayers.count;
        BOOL kept=doudive_skydive_canvas_mounted(result) && gSkyElements[@"result"].platterPanel.isVisible;
        fprintf(stderr,"event=%s guideGone=%d arrowGone=%d labelGone=%d queuedGone=%d cardKept=%d\n",
                name.UTF8String,guideGone,arrowGone,labelGone,retired,kept);
        clean &= guideGone && arrowGone && labelGone && retired && kept;
        doudive_overlay_clear();
        flushAnnotations();
    }
    require(clean,@"display change must retire spatial marks and preserve the result card");
    // Invoke the same dismissal callback as the lifetime timer without
    // waiting 12 s. Let its real fade finish, including a mid-fade redraw.
    BOOL expires=YES;
    for (NSUInteger replace=0;replace<2;replace++) {
        uint64_t old=doudive_overlay_add_circle(351,260,42,"");
        flushAnnotations();
        require(doudive_annotation_mounted(old),@"expiration needs a mounted mark");
        CALayer *oldLayer=gOverlayView.annotationsRoot.sublayers.firstObject;
        DDFadeOutAnnotations(gAnnotationEpoch);
        uint64_t fresh=replace?doudive_overlay_add_circle(131,180,34,""):0;
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.42]];
        flushAnnotations();
        BOOL inkGone=oldLayer.superlayer==nil;
        BOOL retired=!doudive_annotation_mounted(old);
        BOOL successor=replace ? doudive_annotation_mounted(fresh) && gOverlayView.annotationsRoot.sublayers.count==1
                               : !gOverlayView.annotationsRoot.sublayers.count;
        fprintf(stderr,"fadeReplace=%lu oldLayerGone=%d receiptGone=%d expectedContent=%d\n",
                (unsigned long)replace,inkGone,retired,successor);
        expires &= inkGone && retired && successor;
        doudive_overlay_clear();
        flushAnnotations();
    }
    require(expires,@"expired marks or receipts leaked across dismissal");
    [gOverlayWin orderOut:nil]; [gSkyWin orderOut:nil];
    testOrderMarkerWindow=NO;
    puts("PASS bare arrow, explicit circles/frames, caption opt-in, corner and obstruction placement, independent removal, cancellation, hidden and ordered mounts");
}
