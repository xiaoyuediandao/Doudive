// Standalone, disposable WKWebView for paired UI comparisons. No app link,
// accessibility permissions, capture API, native input posting or network.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

@interface Workbench : NSObject <NSApplicationDelegate, WKScriptMessageHandler, WKNavigationDelegate>
@property(nonatomic,strong) NSURL *base;
@property(nonatomic,strong) NSURL *file;
@property(nonatomic,strong) NSFileHandle *sink;
@property(nonatomic,strong) NSMutableArray<NSWindow *> *backdrop;
@property(nonatomic,strong) NSWindow *panel;
@property(nonatomic,strong) WKWebView *web;
@property(nonatomic,assign) BOOL pending;
@end

@implementation Workbench
- (NSURL *)url:(NSString *)leaf { return [self.base URLByAppendingPathComponent:leaf]; }
- (void)event:(NSDictionary *)value {
    if (![NSJSONSerialization isValidJSONObject:value]) return;
    NSMutableDictionary *entry=[value mutableCopy];
    entry[@"received"]=@(llround(NSDate.date.timeIntervalSince1970*1000));
    NSData *line=[NSJSONSerialization dataWithJSONObject:entry options:NSJSONWritingSortedKeys error:nil];
    if (!line || line.length>24000) return;
    [self.sink writeData:line];
    [self.sink writeData:[@"\n" dataUsingEncoding:NSUTF8StringEncoding]];
}
- (void)userContentController:(WKUserContentController *)u didReceiveScriptMessage:(WKScriptMessage *)m {
    if (m.webView==self.web && m.frameInfo.isMainFrame && [m.body isKindOfClass:NSDictionary.class]) {
        [self event:m.body];
    }
}
- (void)webView:(WKWebView *)web decidePolicyForNavigationAction:(WKNavigationAction *)nav
        decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    BOOL local=nav.targetFrame.isMainFrame && [nav.request.URL isEqual:self.file];
    decide(local ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}
- (void)webView:(WKWebView *)web didFinishNavigation:(WKNavigation *)nav {
    [self event:@{@"event":@"ready",@"width":@(web.bounds.size.width),@"height":@(web.bounds.size.height),
                  @"pid":@(getpid()),@"window":@(self.panel.windowNumber)}];
}
- (void)tick:(NSTimer *)timer {
    NSFileManager *fm=NSFileManager.defaultManager;
    if ([fm fileExistsAtPath:[self url:@"finish"].path]) {
        [NSApp terminate:nil];
        return;
    }
    if (!self.pending && [fm fileExistsAtPath:[self url:@"sample"].path]) {
        self.pending=YES;
        [fm removeItemAtURL:[self url:@"sample"] error:nil];
        // Own view only. No desktop screenshots, audio or clipboard data.
        WKSnapshotConfiguration *config=[WKSnapshotConfiguration new];
        config.snapshotWidth=@(self.web.bounds.size.width);
        [self.web takeSnapshotWithConfiguration:config completionHandler:^(NSImage *image,NSError *error){
            if(image){
                NSBitmapImageRep *rep=[NSBitmapImageRep imageRepWithData:image.TIFFRepresentation];
                [[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}]
                 writeToURL:[self url:@"view.png"] atomically:YES];
            }
            self.pending=NO;
        }];
    }
}
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    NSFileManager *fm=NSFileManager.defaultManager;
    NSURL *events=[self url:@"events.jsonl"];
    if ([fm fileExistsAtPath:events.path] || ![fm createFileAtPath:events.path contents:nil attributes:nil]) {
        [NSApp terminate:nil]; return;
    }
    self.sink=[NSFileHandle fileHandleForWritingToURL:events error:nil];
    NSMenu *menu=[NSMenu new];
    [[menu addItemWithTitle:@"Workbench" action:NULL keyEquivalent:@""] setSubmenu:[NSMenu new]];
    NSMenu *edit=[[NSMenu alloc] initWithTitle:@"Edit"];
    for(NSArray *row in @[@[@"Copy",@"copy:",@"c"],@[@"Paste",@"paste:",@"v"],
                            @[@"Select All",@"selectAll:",@"a"],@[@"Undo",@"undo:",@"z"]]) {
        [edit addItemWithTitle:row[0] action:NSSelectorFromString(row[1]) keyEquivalent:row[2]];
    }
    [[menu addItemWithTitle:@"Edit" action:NULL keyEquivalent:@""] setSubmenu:edit];
    NSApp.mainMenu=menu;
    NSScreen *primary=NSScreen.screens.firstObject;
    self.backdrop=[NSMutableArray array];
    for (NSScreen *screen in NSScreen.screens) {
        NSWindow *shield=[[NSWindow alloc] initWithContentRect:screen.frame styleMask:NSWindowStyleMaskBorderless
                                                      backing:NSBackingStoreBuffered defer:NO];
        shield.level=NSFloatingWindowLevel;
        shield.backgroundColor=[NSColor colorWithSRGBRed:.165 green:.217 blue:.289 alpha:1.];
        shield.animationBehavior=NSWindowAnimationBehaviorNone;
        [shield orderFront:nil];
        [self.backdrop addObject:shield];
    }
    NSRect v=primary.visibleFrame;
    NSRect r=NSMakeRect(0,0,MIN(1280,NSWidth(v)-36),MIN(560,NSHeight(v)-110));
    self.panel=[[NSWindow alloc] initWithContentRect:r styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable
                                               backing:NSBackingStoreBuffered defer:NO];
    self.panel.title=@"本地工作台";
    self.panel.releasedWhenClosed=NO;
    [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillCloseNotification
        object:self.panel queue:nil usingBlock:^(NSNotification *n){[NSApp terminate:nil];}];
    self.panel.level=NSFloatingWindowLevel+1;
    self.panel.animationBehavior=NSWindowAnimationBehaviorNone;
    self.panel.appearance=[NSAppearance appearanceNamed:NSAppearanceNameAqua];
    [self.panel setFrameOrigin:NSMakePoint(round(NSMidX(v)-NSWidth(self.panel.frame)*.5),NSMinY(v)+18)];
    WKWebViewConfiguration *cfg=[WKWebViewConfiguration new];
    cfg.websiteDataStore=WKWebsiteDataStore.nonPersistentDataStore;
    [cfg.userContentController addScriptMessageHandler:self name:@"trace"];
    // No values, actual keys, or clipboard contents are logged. The
    // separate case judge supplies only its own state/score summaries.
    NSString *trace=@"(()=>{const emit=body=>window.webkit.messageHandlers.trace.postMessage(body);"
      "for (const key of ['pointerdown','input','change','click','drop','wheel','keydown'])"
      "document.addEventListener(key,e=>{if(!e.isTrusted||e.repeat)return;"
      "const t=e.target.closest?.('[data-probe]');"
      "emit({event:key,node:t?.dataset.probe||e.target.tagName||'',time:Date.now()})},"
      "{passive:true,capture:true});"
      "addEventListener('error',e=>emit({event:'error',line:e.lineno}));})();";
    [cfg.userContentController addUserScript:[[WKUserScript alloc] initWithSource:trace
                           injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES]];
    self.web=[[WKWebView alloc] initWithFrame:r configuration:cfg];
    self.panel.contentView=self.web;
    self.web.navigationDelegate=self;
    self.file=[self url:@"index.html"];
    [self.web loadFileURL:self.file allowingReadAccessToURL:self.file];
    [self.panel makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [NSTimer scheduledTimerWithTimeInterval:.125 target:self selector:@selector(tick:) userInfo:nil repeats:YES];
}
- (void)applicationWillTerminate:(NSNotification *)note {
    [self.sink closeFile];
}
@end

int main(int argc,const char **argv) {
    @autoreleasepool {
        if (argc<2) return 1;
        [NSApplication sharedApplication];
        Workbench *w=[Workbench new];
        w.base=[NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[1]] isDirectory:YES];
        NSData *body=[NSData dataWithContentsOfURL:[w url:@"index.html"]];
        NSString *html=[[NSString alloc] initWithData:body encoding:NSUTF8StringEncoding];
        if(!body.length || ![html containsString:@"default-src 'none'"]) return 2;
        NSApp.delegate=w;
        [NSApp run];
    }
    return 0;
}
