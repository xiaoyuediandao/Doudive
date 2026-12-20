// Standalone local AppKit exercise. Nothing here imports Doudive, reads
// the test instruction, or tells a controller which option is intended.
// All data and the action log live only in this window.
#import <Cocoa/Cocoa.h>

@interface SampleBench : NSObject <NSApplicationDelegate>
@property(strong) NSWindow *window;
@property(copy) NSArray<NSString *> *ids;
@property(copy) NSArray<NSNumber *> *sizes;
@property(copy) NSString *previous;
@property(copy) NSString *current;
@property int stage;
@end

@implementation SampleBench
- (void)label:(NSString *)text at:(CGFloat)y size:(CGFloat)size color:(NSColor *)color {
    NSTextField *label = [NSTextField labelWithString:text];
    label.font = [NSFont systemFontOfSize:size weight:size >= 22 ? NSFontWeightSemibold : NSFontWeightRegular];
    label.textColor = color;
    label.frame = NSMakeRect(32, y, 630, size + 14);
    [self.window.contentView addSubview:label];
}
- (void)button:(NSString *)text at:(CGFloat)y tag:(NSInteger)tag action:(SEL)action {
    NSButton *button = [NSButton buttonWithTitle:text target:self action:action];
    button.frame = NSMakeRect(466, y, 188, 38);
    button.tag = tag;
    button.bezelStyle = NSBezelStyleRounded;
    button.controlSize = NSControlSizeLarge;
    [self.window.contentView addSubview:button];
}
- (void)generate {
    NSMutableArray *names = [NSMutableArray array];
    NSMutableArray *sizes = [NSMutableArray array];
    while (names.count < 4) {
        NSString *code = [NSString stringWithFormat:@"%c%u", 'A' + (int)arc4random_uniform(26), 10 + arc4random_uniform(90)];
        if (![names containsObject:code]) [names addObject:code];
    }
    // Visible extrema include unavailable stock on both ends.
    for (unsigned int i = 0; i < 4; ++i) [sizes addObject:@(30 + 100 * i + arc4random_uniform(70))];
    for (int i=3; i>0; --i) {
        int j=(int)arc4random_uniform((unsigned int)i+1);
        [sizes exchangeObjectAtIndex:i withObjectAtIndex:j];
    }
    self.sizes = sizes;
    self.ids = names;
}
- (NSString *)row:(NSInteger)i {
    NSInteger ml = self.sizes[i].integerValue;
    // The largest middle value (299) can grow by nine on refresh.
    // Both available alternatives must remain available after the swap.
    return [NSString stringWithFormat:@"%@       %@       %ld mL", self.ids[i], ml > 100 && ml < 310 ? @"可用" : @"占用", (long)ml];
}
- (void)paint {
    for (NSView *v in [self.window.contentView.subviews copy]) [v removeFromSuperview];
    [self label:@"样品盒复核台" at:363 size:25 color:NSColor.labelColor];
    if (self.stage == 1) {
        [self label:@"刚才的库存已过期，选择没有生效" at:272 size:22 color:NSColor.systemOrangeColor];
        [self label:@"需要刷新库存，再根据最新容量选择。" at:225 size:18 color:NSColor.labelColor];
        [self button:@"刷新库存" at:146 tag:0 action:@selector(refresh:)];
        return;
    }
    if (self.stage == 4) {
        [self label:@"复核完成" at:286 size:24 color:NSColor.systemGreenColor];
        [self label:self.current at:236 size:20 color:NSColor.labelColor];
        [self label:self.previous at:136 size:15 color:NSColor.secondaryLabelColor];
        [self label:@"重新读取过一次库存" at:101 size:15 color:NSColor.secondaryLabelColor];
        [self button:@"下一批" at:30 tag:0 action:@selector(restart:)];
        return;
    }
    if (self.stage == 3) {
        [self label:@"核对选中的样品盒" at:274 size:21 color:NSColor.labelColor];
        [self label:self.current at:221 size:20 color:NSColor.labelColor];
        [self button:@"完成复核" at:121 tag:0 action:@selector(finish:)];
        [self button:@"返回列表" at:66 tag:0 action:@selector(back:)];
        return;
    }
    [self label:self.stage==0 ? @"库存快照" : @"库存已刷新" at:316 size:16 color:NSColor.secondaryLabelColor];
    for (NSInteger i=0; i<4; ++i) {
        [self label:[self row:i] at:254-i*58 size:19 color:NSColor.labelColor];
        [self button:[@"选择 " stringByAppendingString:self.ids[i]] at:251-i*58 tag:i action:@selector(pick:)];
    }
    if (self.stage==2) [self label:self.previous at:21 size:14 color:NSColor.secondaryLabelColor];
}
- (void)pick:(NSButton *)sender {
    if (self.stage!=0 && self.stage!=2) return;
    NSInteger i=sender.tag;
    if (!self.stage) {
        self.previous=[@"过期记录    " stringByAppendingString:[self row:i]];
        self.stage=1;
    } else {
        self.current=[@"本次选择    " stringByAppendingString:[self row:i]];
        self.stage=3;
    }
    [self paint];
}
- (void)refresh:(id)sender {
    if (self.stage!=1) return;
    // Exchange both meaning and physical location of the two available
    // choices. Stale coordinates and stale names lead to different errors.
    NSMutableArray *v=[self.sizes mutableCopy];
    NSMutableArray *names=[self.ids mutableCopy];
    NSInteger low=0,high=0,empty=0,full=0;
    for (NSInteger i=0;i<4;i++) {
        int ml=[v[i] intValue];
        if (ml<100) empty=i; else if (ml<200) low=i; else if(ml<300) high=i; else full=i;
    }
    [names exchangeObjectAtIndex:high withObjectAtIndex:low];
    [names exchangeObjectAtIndex:high withObjectAtIndex:full];
    [names exchangeObjectAtIndex:low withObjectAtIndex:empty];
    [v exchangeObjectAtIndex:high withObjectAtIndex:full];
    [v exchangeObjectAtIndex:low withObjectAtIndex:empty];
    for (NSInteger i=0;i<4;i++) v[i]=@([v[i] intValue]+1+arc4random_uniform(9));
    self.ids=names; self.sizes=v; self.stage=2; [self paint];
}
- (void)restart:(id)sender { [self generate];self.stage=0;[self paint]; }
- (void)finish:(id)sender { if(self.stage==3) { self.stage=4; [self paint]; } }
- (void)back:(id)sender { if(self.stage==3) { self.stage=2; [self paint]; } }
- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    self.window=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,688,430)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable
        backing:NSBackingStoreBuffered defer:NO];
    self.window.releasedWhenClosed=NO;
    self.window.title=@"样品盒复核台";
    [self restart:nil];
    [self.window center];
    [self.window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender { return YES; }
@end

int main(void) {
    @autoreleasepool {
        NSApplication *app=NSApplication.sharedApplication;
        SampleBench *delegate=[SampleBench new];
        app.delegate=delegate;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        [app run];
    }
    return 0;
}
