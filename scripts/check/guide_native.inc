@interface TestSwatch: NSView
@property(nonatomic,strong) NSColor *ink;
@end
@implementation TestSwatch
- (void)drawRect:(NSRect)rect { [self.ink setFill]; NSRectFill(self.bounds); }
- (BOOL)isAccessibilityElement {return NO;}
@end

// Independent of the web example. Rebuild and reposition genuine AppKit
// controls between requests. Only the verifier can see the answer file.
static void guideNativeLayout(NSWindow *win, id observer, uint32_t seed, int round) {
    NSView *root = win.contentView;
    for (NSView *v in root.subviews.copy) [v removeFromSuperview];
    NSArray *words = @[@"編成", @"Öffnen", @"归档", @"点击它", @"이름", @"Échelle", @"Окно", @"清除标注"];
    NSMutableArray *answers = [NSMutableArray array];
    uint32_t rng = seed ^ ((uint32_t)round * 2654435761u);
    // Keep geometry reproducible with DOUDIVE_CHECK_SEED.
    int slots[] = {0,1,2,3,4,5,6,7,8};
    for (int i = 8; i > 0; i--) {
        rng = 1664525u * rng + 1013904223u;
        int j = (rng >> 8) % (i+1);
        int a = slots[i]; slots[i] = slots[j]; slots[j] = a;
    }
    for (int i = 0; i < 8; i++) {
        rng = 1664525u * rng + 1013904223u;
        NSString *name = [NSString stringWithFormat:@"%@ · %03X", words[i], rng >> 20];
        BOOL speech = [NSFileManager.defaultManager fileExistsAtPath:[base stringByAppendingPathComponent:@"voice-response"]];
        if (speech) name = @[@"设置", @"说明", @"主题", @"帮助", @"文件", @"显示", @"目录", @"个人收藏"][i];
        int slot = slots[i];
        int kind = speech ? 0 : (i + round) % 3;
        CGFloat width = 150 + (rng >> 12) % 94;
        NSRect rect = NSMakeRect(14 + (slot%3)*316 + (rng%53), 35 + (slot/3)*190 + ((rng>>6)%94), width, 30);
        NSControl *control;
        if(speech && (i==4 || i==1)) {
            // Painted pixels only, with no AX identifier or accessibility title.
            name=i==1?@"红色方块":@"蓝色方块";
            rect.size=NSMakeSize(86,86);
            TestSwatch *v=[[TestSwatch alloc]initWithFrame:rect];
            v.ink=i==1?[NSColor colorWithSRGBRed:.85 green:.12 blue:.12 alpha:1]:[NSColor colorWithSRGBRed:.08 green:.28 blue:.93 alpha:1];
            [root addSubview:v];
            NSRect absolute=[win convertRectToScreen:[v convertRect:v.bounds toView:nil]];
            CGFloat top=NSMaxY(NSScreen.screens.firstObject.frame);
            [answers addObject:@[name, @[@(NSMinX(absolute)), @(top-NSMaxY(absolute)), @(NSMaxX(absolute)), @(top-NSMinY(absolute))]]];
            continue;
        }
        if (kind == 0) {
            control = [NSButton buttonWithTitle:name target:observer action:@selector(click:)];
        } else if (kind == 1) {
            NSButton *check = [NSButton checkboxWithTitle:name target:observer action:@selector(click:)];
            check.state = (rng & 1) ? NSControlStateValueOn : NSControlStateValueOff;
            control = check;
        } else {
            NSTextField *field = [NSTextField new];
            field.placeholderString = name;
            field.delegate = observer;
            control = field;
        }
        control.frame = rect;
        [control setAccessibilityLabel:name];
        [root addSubview:control];
        NSRect absolute = [win convertRectToScreen:[control convertRect:control.bounds toView:nil]];
        CGFloat top = NSMaxY(NSScreen.screens.firstObject.frame);
        [answers addObject:@[name, @[@(NSMinX(absolute)), @(top-NSMaxY(absolute)), @(NSMaxX(absolute)), @(top-NSMinY(absolute))]]];
    }
    [win makeFirstResponder:nil];
    [win displayIfNeeded];
    NSString *result = [base stringByAppendingPathComponent:[NSString stringWithFormat:@"native-%d.json",round]];
    [[NSJSONSerialization dataWithJSONObject:answers options:0 error:NULL] writeToFile:result atomically:YES];
}
