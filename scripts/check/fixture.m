// A disposable, local AppKit target. Only this window is captured during tests.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

static NSString *base;
static BOOL moving, desktop, browser, publicSite, research;
static NSString *benchMode,*benchURL;
static void record(NSString *action) {
    NSString *path=[base stringByAppendingPathComponent:@"events"];
    NSFileHandle *log=[NSFileHandle fileHandleForWritingAtPath:path];
    [log seekToEndOfFile];
    NSString *line=[NSString stringWithFormat:@"%.0f %@\n", NSDate.date.timeIntervalSince1970*1000., action];
    [log writeData:[line dataUsingEncoding:NSUTF8StringEncoding]];
    [log closeFile];
}

#import "guide_native.inc"

@interface ColorButton : NSButton
@property(nonatomic,strong) NSColor *fill;
@end
@implementation ColorButton
- (void)drawRect:(NSRect)rect {
    [self.fill setFill];
    [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:moving?7:12 yRadius:moving?7:12] fill];
    NSDictionary *a=@{NSFontAttributeName:[NSFont boldSystemFontOfSize:moving?13:24],NSForegroundColorAttributeName:NSColor.whiteColor};
    NSSize size=[self.title sizeWithAttributes:a];
    [self.title drawAtPoint:NSMakePoint((self.bounds.size.width-size.width)/2,(self.bounds.size.height-size.height)/2) withAttributes:a];
}
@end

// A painted status cue with no accessibility label, value or handle.
@interface PaintedNumber : NSView
@property(nonatomic,copy) NSString *value;
@end
@implementation PaintedNumber
- (BOOL)isAccessibilityElement {return NO;}
- (void)drawRect:(NSRect)rect {
    [NSColor.blackColor setFill];NSRectFill(rect);
    NSDictionary *style=@{NSFontAttributeName:[NSFont monospacedDigitSystemFontOfSize:116 weight:NSFontWeightBold],NSForegroundColorAttributeName:NSColor.whiteColor};
    NSSize size=[self.value sizeWithAttributes:style];
    [self.value drawAtPoint:NSMakePoint((NSWidth(self.bounds)-size.width)/2,(NSHeight(self.bounds)-size.height)/2) withAttributes:style];
}
@end

@interface TestAddress : NSSearchField
@end
@implementation TestAddress
- (void)mouseDown:(NSEvent *)e { record(@"地址栏误触"); [super mouseDown:e]; }
@end

@interface Fixture : NSObject<NSApplicationDelegate,NSTextFieldDelegate,NSSearchFieldDelegate,WKScriptMessageHandler,WKNavigationDelegate,WKUIDelegate>
@property(strong) WKWebView *web;
@property(strong) NSSearchField *address;
@property BOOL takingFrame;
@property(strong) NSFileHandle *paintLog;
@property BOOL pageReady;
@property NSInteger benchProbes;
@property(copy) NSString *lastGrade;
@property(strong) NSWindow *window;
@property(strong) NSWindow *cover;
@property(strong) NSMutableArray<NSWindow *> *backdrops;
@property(strong) NSTextField *status;
@property(nonatomic,strong) PaintedNumber *painted;
@end

@implementation Fixture
// Paint our own view directly. The test runner never needs access to any
// pixels of another app or the desktop and never invokes a capture picker.
- (void)snapshot {
    if (self.web) {
        if(self.takingFrame || (browser && !self.pageReady)) return;
        self.takingFrame=YES;
        if(!self.paintLog){
            NSString *p=[base stringByAppendingPathComponent:@"paint-us"];
            self.paintLog=[NSFileHandle fileHandleForWritingAtPath:p];
        }
        [self.web takeSnapshotWithConfiguration:nil completionHandler:^(NSImage *img,NSError *error){
            self.takingFrame=NO;
            if (error || !img) return;
            CFAbsoluteTime began=CFAbsoluteTimeGetCurrent();
            [self emitFrame:[img CGImageForProposedRect:NULL context:nil hints:nil]];
            if(self.paintLog) {
                NSString *line=[NSString stringWithFormat:@"%.0f\n",(CFAbsoluteTimeGetCurrent()-began)*1e6];
                [self.paintLog writeData:[line dataUsingEncoding:NSUTF8StringEncoding]];
            }
        }];
        return;
    }
    NSView *v=(self.cover ?: self.window).contentView;
    NSBitmapImageRep *bitmap=[v bitmapImageRepForCachingDisplayInRect:v.bounds];
    [v cacheDisplayInRect:v.bounds toBitmapImageRep:bitmap];
    [self emitFrame:bitmap.CGImage];
}
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message {
    if (message.webView==self.web && [message.body isKindOfClass:NSString.class]) {
        if ([message.body hasPrefix:@"layout "] && [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"guide"]]){
            NSRect r=[self.window convertRectToScreen:[self.web convertRect:self.web.bounds toView:nil]];
            NSString *location=[NSString stringWithFormat:@"%.3f %.3f",NSMinX(r), NSMaxY(NSScreen.screens.firstObject.frame)-NSMaxY(r)];
            [location writeToFile:[base stringByAppendingPathComponent:@"guide-location"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
            [[message.body substringFromIndex:7]writeToFile:[base stringByAppendingPathComponent:@"guide-layout"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
            return;
        }
        record(message.body);
        if(![message.body hasPrefix:@"action "]) [self snapshot];
    }
}
- (void)webView:(WKWebView *)view decidePolicyForNavigationAction:(WKNavigationAction *)action decisionHandler:(void (^)(WKNavigationActionPolicy))handler {
    NSURL *url=action.request.URL;
    if(benchMode && ![url.absoluteString hasPrefix:benchURL]){
        handler(WKNavigationActionPolicyCancel);
        return;
    }
    if(publicSite && action.targetFrame.isMainFrame && ![url.scheme isEqual:@"about"] &&
        (![url.scheme isEqual:@"https"] || !([url.host hasSuffix:@".volcengine.com"] || [url.host isEqual:@"volcengine.com"]) ||
         ![action.request.HTTPMethod isEqual:@"GET"])) {
        record(@"outside test domain");
        handler(WKNavigationActionPolicyCancel);
        return;
    }
    handler(WKNavigationActionPolicyAllow);
}
- (WKWebView *)webView:(WKWebView *)view createWebViewWithConfiguration:(WKWebViewConfiguration *)cfg forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features {
    if(publicSite && !action.targetFrame && [action.request.URL.host hasSuffix:@".volcengine.com"]) [view loadRequest:action.request];
    return nil;
}
- (void)webView:(WKWebView *)view didCommitNavigation:(WKNavigation *)nav {
    if (publicSite && view.URL.host) {
        self.address.stringValue=view.URL.host?:@"";
        record([@"URL " stringByAppendingString:self.address.stringValue]);
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,3700*NSEC_PER_MSEC),dispatch_get_main_queue(),^{self.pageReady=YES;});
    }
}
- (void)webView:(WKWebView *)webView didFailNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if(benchMode)record(error.localizedDescription);
}
- (void)webView:(WKWebView *)webView didFailProvisionalNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if(benchMode)record(error.localizedDescription);
}
- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
    if(benchMode) {
        NSInteger index=[[benchMode substringFromIndex:5]integerValue]-1;
        // Read only the user-facing prompt, never the grading data or solution.
        NSString *script=[NSString stringWithFormat:@"(()=>{const b=window.__formBench;if(!b) return null;b.loadScenario(b.scenarios[%ld].id);return b.currentScenario.buildDataPrompt(b.env)})()",(long)index];
        [webView evaluateJavaScript:script completionHandler:^(id value,NSError *err){
            if(!value || value==NSNull.null){
                if(++self.benchProbes<=20){
                    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,150*NSEC_PER_MSEC),dispatch_get_main_queue(),^{[self webView:webView didFinishNavigation:navigation];});
                }else{
                    [webView evaluateJavaScript:@"document.readyState+' '+document.title+' '+document.scripts.length+' '+document.body.innerText.slice(0,100)" completionHandler:^(id v,NSError *e){record([NSString stringWithFormat:@"bench startup %@",v]);}];
                }
                return;
            }
            if(![value isKindOfClass:NSString.class]){record([NSString stringWithFormat:@"prompt unavailable %@",err.localizedDescription]);return;}
            [value writeToFile:[base stringByAppendingPathComponent:@"prompt"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
            self.pageReady=YES;
            [self snapshot];
            [NSTimer scheduledTimerWithTimeInterval:.32 repeats:YES block:^(NSTimer *t){
                // The test runner inspects the score separately; it never
                // submits, confirms, edits, or passes grading data to Doudive.
                NSString *probe=@"(()=>{const b=window.__formBench,g=b.gradeCurrent(),t=b.telemetry.getSnapshot();return JSON.stringify({phase:b.telemetry.status,total:g.totalFields,reported:t.status==='finished'||b.telemetry.status==='finished'?{score:g.weightedScore,grade:g.grade,ms:t.durationMs,clicks:t.clicks,miss:t.misclicks,invalid:t.validationFails,shown:t.popupsShown,handled:t.popupsDismissed}:null,exact:g.strictMatched,correct:g.normMatched,issues:g.diffs.filter(d=>d.status!='exact').map(d=>d.label+' '+d.status)})})()";
                [webView evaluateJavaScript:probe completionHandler:^(id v,NSError *e){
                    if([v isKindOfClass:NSString.class] && ![self.lastGrade isEqualToString:v]){
                        self.lastGrade=v;
                        NSDictionary *res=[NSJSONSerialization JSONObjectWithData:[v dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil];
                        record([NSString stringWithFormat:@"grade %@/%@ %@",res[@"exact"],res[@"total"],res[@"phase"]]);
                        if ([res[@"reported"] isKindOfClass:NSDictionary.class]) {
                            NSData *stats=[NSJSONSerialization dataWithJSONObject:res[@"reported"] options:NSJSONWritingSortedKeys error:nil];
                            if (stats) record([@"score " stringByAppendingString:[[NSString alloc] initWithData:stats encoding:NSUTF8StringEncoding]]);
                        }
                        [v writeToFile:[base stringByAppendingPathComponent:@"result"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
                    }
                }];
            }];
        }];
        return;
    }
    if(!publicSite || research) self.pageReady=YES;
    [self snapshot];
}
- (void)controlTextDidBeginEditing:(NSNotification *)note {
    if(note.object == self.address) record(@"地址栏误触");
}
- (void)emitFrame:(CGImageRef)image{
    NSView *v=self.window.contentView;
    NSRect r=[self.window convertRectToScreen:[v convertRect:v.bounds toView:nil]];
    // Exercise the true display coordinate scale while never reading any
    // pixels outside this window. Replace the entire desktop with solid blue.
    NSRect canvas=desktop ? self.window.screen.frame : r;
    size_t width=desktop?MIN(1600,NSWidth(canvas)):(browser?NSWidth(canvas):960);
    size_t height=lround(width*NSHeight(canvas)/NSWidth(canvas));
    NSMutableData *bgra=[NSMutableData dataWithLength:width*height*4];
    CGColorSpaceRef space=CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx=CGBitmapContextCreate(bgra.mutableBytes,width,height,8,width*4,space,
        kCGBitmapByteOrder32Little|kCGImageAlphaPremultipliedFirst);
    CGContextScaleCTM(ctx, (CGFloat)width/NSWidth(canvas), (CGFloat)height/NSHeight(canvas));
    if(desktop){
        CGContextSetRGBFillColor(ctx,0.22,0.32,0.46,1);
        CGContextFillRect(ctx,CGRectMake(0,0,NSWidth(canvas),NSHeight(canvas)));
    }
    NSRect target=NSOffsetRect(r,-NSMinX(canvas),-NSMinY(canvas));
    CGContextSetRGBFillColor(ctx,0.97,0.97,0.97,1);
    CGContextFillRect(ctx,target);
    if(browser && self.web && self.address){
        // Compose directly into the output buffer. An intermediate
        // full-size Retina NSImage on the app's UI thread can starve
        // AX requests long enough to make the fixture look unresponsive.
        CGContextSaveGState(ctx);
        CGContextTranslateCTM(ctx,NSMinX(target),NSMinY(target));
        CGContextSetRGBFillColor(ctx,.93,.93,.93,1);
        CGContextFillRect(ctx,self.window.contentView.bounds);
        CGContextDrawImage(ctx,self.web.frame,image);
        [NSGraphicsContext saveGraphicsState];
        NSGraphicsContext.currentContext=[NSGraphicsContext graphicsContextWithCGContext:ctx flipped:NO];
        NSBitmapImageRep *rep=[self.address bitmapImageRepForCachingDisplayInRect:self.address.bounds];
        [self.address cacheDisplayInRect:self.address.bounds toBitmapImageRep:rep];
        [rep drawInRect:self.address.frame];
        [@"‹     ›" drawAtPoint:NSMakePoint(26,NSHeight(target)-36)
                     withAttributes:@{NSFontAttributeName:[NSFont systemFontOfSize:23],NSForegroundColorAttributeName:NSColor.darkGrayColor}];
        [NSGraphicsContext restoreGraphicsState];
        CGContextRestoreGState(ctx);
    }else{
        CGContextDrawImage(ctx,target,image);
    }
    CGContextRelease(ctx);
    CGColorSpaceRelease(space);
    NSString *geometry=[NSString stringWithFormat:@"%.0f %.0f %.0f %.0f %zu %zu",NSMinX(canvas),NSMaxY(NSScreen.screens.firstObject.frame)-NSMaxY(canvas),NSWidth(canvas),NSHeight(canvas),width,height];
    [geometry writeToFile:[base stringByAppendingPathComponent:@"geometry"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
    [bgra writeToFile:[base stringByAppendingPathComponent:@"frame"] atomically:YES];
    NSString *path=[base stringByAppendingPathComponent:@"pid"];
    if(![NSFileManager.defaultManager fileExistsAtPath:path]){
        [self.window makeKeyAndOrderFront:nil];
        [NSApp activateIgnoringOtherApps:YES];
        NSString *pid=[NSString stringWithFormat:@"%d",NSProcessInfo.processInfo.processIdentifier];
        [pid writeToFile:path atomically:YES encoding:NSUTF8StringEncoding error:NULL];
    }
}
- (void)click:(NSButton *)sender {
    record(sender.title);
    self.status.stringValue=[NSString stringWithFormat:@"收到点击   %@", sender.title];
    if (moving) [self relocateButtons];
    [self snapshot];
}
- (void)relocateButtons{
        for (NSView *b in self.window.contentView.subviews){
            if ([b isKindOfClass:ColorButton.class]){
                NSPoint pt=b.frame.origin;
                pt.x=pt.x<200?745:pt.x-318;
                [b setFrameOrigin:pt];
            }
        }
}
- (void)pollRelocation:(NSTimer *)timer {
    NSString *request=[base stringByAppendingPathComponent:@"relocate"];
    if (![NSFileManager.defaultManager fileExistsAtPath:request]) return;
    [NSFileManager.defaultManager removeItemAtPath:request error:NULL];
    // Move only the live native controls. Keep the previously published
    // frame until the click so a timely server frame cannot mask a stale
    // coordinate. This models a layout change after the last video frame.
    [self relocateButtons];
}
- (void)controlTextDidChange:(NSNotification *)note {
    NSTextField *field=note.object;
    record([(field.tag==2 ? @"错误框 " : @"输入 ") stringByAppendingString:field.stringValue]);
    [self snapshot];
}
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    NSMenu *bar=[NSMenu new];
    [[bar addItemWithTitle:@"Fixture" action:NULL keyEquivalent:@""] setSubmenu:[[NSMenu alloc]initWithTitle:@"Fixture"]];
    NSMenu *edit=[[NSMenu alloc]initWithTitle:@"Edit"];
    [edit addItemWithTitle:@"Select All" action:@selector(selectAll:) keyEquivalent:@"a"];
    [[bar addItemWithTitle:@"Edit" action:NULL keyEquivalent:@""] setSubmenu:edit];
    NSApp.mainMenu=bar;
    benchMode=[NSString stringWithContentsOfFile:[base stringByAppendingPathComponent:@"bench"] encoding:NSUTF8StringEncoding error:NULL];
    benchURL=[NSString stringWithContentsOfFile:[base stringByAppendingPathComponent:@"bench-url"] encoding:NSUTF8StringEncoding error:NULL];
    research=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"research"]];
    browser=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"browser"]];
    publicSite=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"public"]];
    NSRect size=browser ? NSMakeRect(0,0,MIN(1480,NSScreen.mainScreen.visibleFrame.size.width-48),MIN(890,NSScreen.mainScreen.visibleFrame.size.height-60)) : NSMakeRect(0,0,960,600);
    self.window=[[NSWindow alloc] initWithContentRect:size styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    [self.window center];
    if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"count-picker-down"]]) {
        // WebKit sometimes dispatches only onchange for an AppKit menu.
        // Count the actual downs received by this test window separately.
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown handler:^NSEvent *(NSEvent *event) {
            if(event.window == self.window) record(@"native_down");
            return event;
        }];
    }
    // Place short fixtures below centered sheets on large displays.
    // Never bring the fixture above macOS alerts or resize test content.
    if ((!browser && NSHeight(NSScreen.mainScreen.visibleFrame)>1100) || benchMode || [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"allocate"]]
                  || [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"dispatch"]]
                  || [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"release"]]
                  || [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"venue"]]
                  || [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"handover"]]
                  || [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"transcribe"]]
                  || [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"reorder"]]) {
        NSRect r=NSScreen.mainScreen.visibleFrame;
        [self.window setFrameOrigin:NSMakePoint(NSMidX(r)-self.window.frame.size.width/2,NSMinY(r)+2)];
    }
    if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"corner"]]) {
        NSRect visible=NSScreen.mainScreen.visibleFrame;
        [self.window setFrameOrigin:NSMakePoint(NSMaxX(visible)-self.window.frame.size.width-2,NSMinY(visible)+2)];
    }
    self.window.animationBehavior=NSWindowAnimationBehaviorNone;
    if([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"compare"]]){
        self.backdrops=[NSMutableArray array];
        for(NSScreen *screen in NSScreen.screens){
            NSWindow *bg=[[NSWindow alloc] initWithContentRect:screen.frame styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
            bg.level=NSFloatingWindowLevel;
            bg.backgroundColor=[NSColor colorWithSRGBRed:.22 green:.32 blue:.46 alpha:1];
            [bg orderFront:nil];
            [self.backdrops addObject:bg];
        }
        self.window.level=NSFloatingWindowLevel+1;
        self.window.styleMask|=NSWindowStyleMaskClosable;
        self.window.releasedWhenClosed=NO;
        [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillCloseNotification object:self.window queue:nil usingBlock:^(NSNotification *note){[NSApp terminate:nil];}];
        [NSTimer scheduledTimerWithTimeInterval:.15 repeats:YES block:^(NSTimer *timer){
            if([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"end-compare"]]) [NSApp terminate:nil];
        }];
    }
    self.window.title=@"Doudive Input Fixture";
    self.window.appearance=[NSAppearance appearanceNamed:NSAppearanceNameAqua];
    self.window.backgroundColor=[NSColor colorWithCalibratedWhite:0.97 alpha:1];
    NSString *html=[NSString stringWithContentsOfFile:[base stringByAppendingPathComponent:@"web.html"] encoding:NSUTF8StringEncoding error:NULL];
    if(html || publicSite || benchMode){
        WKWebViewConfiguration *config=[WKWebViewConfiguration new];
        config.websiteDataStore=WKWebsiteDataStore.nonPersistentDataStore;
        [config.userContentController addScriptMessageHandler:self name:@"report"];
        if(benchMode){
            NSString *diagnostic=@"for(const n of ['pointerdown','pointerup','click','input','change','wheel'])document.addEventListener(n,e=>{if(e.isTrusted)window.webkit.messageHandlers.report.postMessage('action '+n+' '+e.target.tagName+' '+Math.round(e.timeStamp))}, {passive:true,capture:true});window.addEventListener('error',e=>window.webkit.messageHandlers.report.postMessage('BENCH ERROR '+e.message+' '+e.lineno+' '+(e.target.src||'')),true)";
            [config.userContentController addUserScript:[[WKUserScript alloc]initWithSource:diagnostic injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES]];
        }
        if (publicSite) {
            NSString *js=@"document.addEventListener('focusin',e=>{if(e.target.matches('input,textarea,[contenteditable=true]'))window.webkit.messageHandlers.report.postMessage('网页焦点 '+(e.target.placeholder||e.target.getAttribute('aria-label')||e.target.tagName))},true);document.addEventListener('click',e=>window.webkit.messageHandlers.report.postMessage('网页点击 '+e.clientX+','+e.clientY+' '+e.target.tagName),true)";
            [config.userContentController addUserScript:[[WKUserScript alloc]initWithSource:js injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES]];
        }
        NSRect content=size;
        if (browser) content.size.height-=48;
        self.web=[[WKWebView alloc]initWithFrame:content configuration:config];
        if (browser) {
            self.address=[[TestAddress alloc] initWithFrame:NSMakeRect(NSWidth(size)*.24,NSHeight(size)-38,NSWidth(size)*.52,28)];
            self.address.placeholderString=@"搜索或输入网站名称";
            self.address.stringValue=@"demo.example";
            self.address.alignment=NSTextAlignmentCenter;
            self.address.delegate=self;
            [self.address setAccessibilityLabel:@"智能搜索栏或输入网址"];
            [self.window.contentView addSubview:self.address];
            [self.window.contentView addSubview:self.web];
            [NSTimer scheduledTimerWithTimeInterval:benchMode?.13:.32 repeats:YES block:^(NSTimer *timer){ [self snapshot]; }];
        } else self.window.contentView=self.web;
        self.web.navigationDelegate=self;
        self.web.UIDelegate=self;
        if(benchMode){
            self.address.stringValue=@"FormBench · 本机评测";
            [self.web loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:benchURL]]];
        }else if(research){
            self.address.stringValue=@"";
            [self.web loadHTMLString:@"<html lang=zh><body style='margin:20%;color:#8591AB;font:18px system-ui;text-align:center'>起始页</body></html>" baseURL:nil];
            [NSTimer scheduledTimerWithTimeInterval:.035 repeats:YES block:^(NSTimer *timer){
                NSString *file=[base stringByAppendingPathComponent:@"url"];
                if(![NSFileManager.defaultManager fileExistsAtPath:file]) return;
                NSString *url=[NSString stringWithContentsOfFile:file encoding:NSUTF8StringEncoding error:NULL];
                [NSFileManager.defaultManager removeItemAtPath:file error:NULL];
                NSURL *target=[NSURL URLWithString:url];
                if([target.scheme isEqual:@"https"] && ([target.host hasSuffix:@".volcengine.com"] || [target.host isEqual:@"volcengine.com"])){
                    [self.web loadRequest:[NSURLRequest requestWithURL:target]];
                }
            }];
        }else if(publicSite){
            NSString *entry=[NSString stringWithContentsOfFile:[base stringByAppendingPathComponent:@"article"] encoding:NSUTF8StringEncoding error:NULL];
            [self.web loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:entry?:@"https://www.volcengine.com/"]]];
        } else if ([[NSFileManager defaultManager] fileExistsAtPath:[base stringByAppendingPathComponent:@"selection"]] ||
                   [[NSFileManager defaultManager] fileExistsAtPath:[base stringByAppendingPathComponent:@"local-document"]]){
            NSURL *url=[NSURL fileURLWithPath:[base stringByAppendingPathComponent:@"web.html"]];
            [self.web loadFileURL:url allowingReadAccessToURL:url];
        } else if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"reading"]]) {
            // A synthetic origin for the document identity check. No request is made.
            [self.web loadHTMLString:html baseURL:[NSURL URLWithString:@"https://help.fixture.invalid/en/articles/42-sample"]];
        } else [self.web loadHTMLString:html baseURL:nil];
    } else if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"guide-native"]]) {
        NSString *value=[NSString stringWithContentsOfFile:[base stringByAppendingPathComponent:@"guide-native"] encoding:NSUTF8StringEncoding error:NULL];
        uint32_t seed=(uint32_t)value.longLongValue;
        guideNativeLayout(self.window, self, seed, 0);
        __block int round=0;
        [NSTimer scheduledTimerWithTimeInterval:.025 repeats:YES block:^(NSTimer *timer) {
            NSString *change=[base stringByAppendingPathComponent:@"native-change"];
            NSString *op=[NSString stringWithContentsOfFile:change encoding:NSUTF8StringEncoding error:NULL];
            if(op.length){
                [NSFileManager.defaultManager removeItemAtPath:change error:NULL];
                if([op isEqual:@"float"]){
                    self.window.level=NSFloatingWindowLevel+1;
                }else if([op isEqual:@"move"]){
                    NSArray<NSView *> *views=self.window.contentView.subviews;
                    NSRect initial=views[0].frame;
                    views[0].frame=views[3].frame;
                    views[3].frame=initial;
                }else{
                    // Same positions, labels and pixels. All objects are new.
                    guideNativeLayout(self.window, self, seed, round);
                }
                [self snapshot];
                [op writeToFile:[base stringByAppendingPathComponent:@"native-ack"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
                return;
            }
            NSString *request=[base stringByAppendingPathComponent:@"rebuild"];
            if(![NSFileManager.defaultManager fileExistsAtPath:request]) return;
            [NSFileManager.defaultManager removeItemAtPath:request error:NULL];
            if (!self.backdrops) self.window.level=NSNormalWindowLevel;
            guideNativeLayout(self.window, self, seed, ++round);
            [self snapshot];
        }];
    } else {
        [self installControls];
    }
    [self.window makeKeyAndOrderFront:nil];
    [self.window makeFirstResponder:nil];
    [NSApp activateIgnoringOtherApps:YES];
    if(!self.web){
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 350*NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
            [self snapshot];
        });
    }
    if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"revisehover"]]){
        [self.window setAcceptsMouseMovedEvents:YES];
        // Change only the question. The original green button stays
        // enabled and is still the topmost hit at the proposed point.
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskMouseMoved handler:^NSEvent *(NSEvent *e) {
            if([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"armed"]] && e.window==self.window && NSPointInRect(e.locationInWindow,NSMakeRect(55,310,210,104))
                && [self.status.stringValue hasSuffix:@"绿色按钮"]){
                self.status.stringValue=@"当前目标  红色按钮";
                [self.status setNeedsDisplay:YES];
                record(@"target-revised");
                [self snapshot];
            }
            return e;
        }];
    }
    if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"late"]]){
        [NSTimer scheduledTimerWithTimeInterval:.025 target:self selector:@selector(pollRelocation:) userInfo:nil repeats:YES];
    }
    [NSTimer scheduledTimerWithTimeInterval:.1 repeats:YES block:^(NSTimer *t){
        NSString *revision=[base stringByAppendingPathComponent:@"switch-target"];
        if([NSFileManager.defaultManager fileExistsAtPath:revision]){
            [NSFileManager.defaultManager removeItemAtPath:revision error:NULL];
            self.painted.value=@"843";
            [self.painted setNeedsDisplay:YES];
            self.status.stringValue=@"当前目标  红色按钮";
            [self.status setNeedsDisplay:YES];
            [self snapshot];
            record(@"target-revised");
        }
        if (!self.cover && [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"show-cover"]]) {
            // Change only the window identity. Same app, title and position.
            self.cover=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,960,600) styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
            self.cover.title=self.window.title;
            self.cover.animationBehavior=NSWindowAnimationBehaviorNone;
            [self.cover setFrame:self.window.frame display:NO];
            BOOL clone=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"voice-cover"]];
            NSTextField *target=nil;
            if (clone) {
                // Same geometry and labels, but an unrelated document.
                [self installControlsIn:self.cover.contentView];
                for(NSView *item in self.cover.contentView.subviews) {
                    if ([item isKindOfClass:NSTextField.class] && [(NSTextField *)item isEditable]) {
                        target=(NSTextField *)item;
                        break;
                    }
                }
            } else {
                target=[[NSTextField alloc]initWithFrame:NSMakeRect(74,138,790,65)];
                [self.cover.contentView addSubview:target];
            }
            [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown|NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
                if (event.window==self.cover) record(@"cover-event");
                return event;
            }];
            [self.cover makeKeyAndOrderFront:nil];
            [self.cover makeFirstResponder:target];
            if(clone)[self snapshot];
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW,100*NSEC_PER_MSEC),dispatch_get_main_queue(),^{
                if(self.cover.keyWindow && target.currentEditor)record(@"cover-ready");
            });
        }
        if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"end-check"]] ||
            ![NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"events"]]) [NSApp terminate:nil];
    }];
    // The comparison backdrop must stay up until the other client stops.
    // The controller signals end-compare, or the operator can close the fixture.
    if (!self.backdrops) [NSTimer scheduledTimerWithTimeInterval:(benchMode?380:120) repeats:NO block:^(NSTimer *t){ [NSApp terminate:nil]; }];
}
- (void)installControls {
    [self installControlsIn:self.window.contentView];
}
- (void)installControlsIn:(NSView *)view {
    NSTextField *title=[NSTextField labelWithString:@"Doudive  ·  控件测试"];
    title.font=[NSFont boldSystemFontOfSize:26];
    title.frame=NSMakeRect(55,492,850,48);
    BOOL canvas=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"revisecanvas"]];
    if (!canvas) [view addSubview:title];
    NSArray *colors=@[NSColor.systemGreenColor,NSColor.systemRedColor,NSColor.systemBlueColor];
    BOOL confirm=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"confirm"]];
    NSArray *names=@[confirm?@"提交":@"绿色按钮",@"红色按钮",@"蓝色按钮"];
    for (int i=0;i<3;i++){
        ColorButton *button=[[ColorButton alloc] initWithFrame:NSMakeRect(55+i*320,310,210,104)];
        if(moving) button.frame=NSMakeRect(109+318*i,317,90,32);
        button.fill=colors[i];
        button.title=names[i];
        button.bordered=NO;
        button.target=self;
        button.action=@selector(click:);
        [view addSubview:button];
    }
    if(canvas){
        self.painted=[[PaintedNumber alloc] initWithFrame:NSMakeRect(170,35,620,215)];
        self.painted.value=@"216";
        [view addSubview:self.painted];
        return;
    }
    NSTextField *label=[NSTextField labelWithString:@"用户名"];
    label.font=[NSFont systemFontOfSize:22];
    label.frame=NSMakeRect(55,182,136,44);
    [view addSubview:label];
    NSTextField *field=[[NSTextField alloc] initWithFrame:NSMakeRect(190,180,645,58)];
    field.placeholderString=@"用户名";
    field.font=[NSFont systemFontOfSize:24];
    [field setAccessibilityLabel:@"用户名"];
    field.delegate=self;
    if (moving) {
        field.frame=NSMakeRect(190,195,220,30);
        field.font=[NSFont systemFontOfSize:15];
        NSTextField *second=[[NSTextField alloc]initWithFrame:NSMakeRect(505,195,220,30)];
        second.placeholderString=@"备注";
        second.font=field.font;
        second.tag=2;
        second.delegate=self;
        [second setAccessibilityLabel:@"备注"];
        [view addSubview:second];
        NSTextField *note=[NSTextField labelWithString:@"备注"];
        note.font=label.font;
        note.frame=NSMakeRect(437,182,65,44);
        [view addSubview:note];
    }
    [view addSubview:field];
    self.status=[NSTextField labelWithString:@"等待操作"];
    self.status.frame=NSMakeRect(55,63,850,40);
    if ([NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"revise"]]) self.status.stringValue=@"当前目标  绿色按钮";
    self.status.font=[NSFont systemFontOfSize:18];
    [view addSubview:self.status];

}
@end
int main(int argc,char **argv){
    @autoreleasepool{
        if(argc<2) return 1;
        base=[NSString stringWithUTF8String:argv[1]];
        desktop=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"desktop"]];
        moving=[NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"moving"]];
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        Fixture *fixture=[Fixture new];
        [NSApp setDelegate:fixture];
        [NSApp run];
    }
    return 0;
}
