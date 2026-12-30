// Render known labels at 2x, without a window, live screen, or input.
// The pixel bounds below are sampled before either recognizer runs.
static const int labelWidth=1240, labelHeight=800;
static CGContextRef labelContext(NSMutableData *pixels) {
    CGColorSpaceRef cs=CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef ctx=CGBitmapContextCreate(pixels.mutableBytes,labelWidth,labelHeight,8,
        labelWidth*4,cs,kCGImageAlphaPremultipliedFirst|kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(cs);
    require(ctx!=NULL,@"label context");
    return ctx;
}

static NSDictionary *labelFixture(NSString *name,NSString *text,NSString *goal,
                                  CGFloat size,int shift,BOOL dark,BOOL red) {
    NSString *file=[name stringByAppendingPathExtension:@"bgra"];
    NSMutableData *pixels=[NSMutableData dataWithLength:labelWidth*labelHeight*4];
    CGContextRef ctx=labelContext(pixels);
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithCGContext:ctx flipped:NO]];
    [(dark?NSColor.blackColor:NSColor.whiteColor) setFill];
    NSRectFill(NSMakeRect(0,0,labelWidth,labelHeight));
    [[NSColor colorWithWhite:dark?0.14:0.94 alpha:1] setFill];
    NSRectFill(NSMakeRect(0,0,296,labelHeight));
    NSArray *items=@[@"最近使用",@"桌面",text,@"下载",@"共享"];
    NSFont *face=[NSFont systemFontOfSize:size weight:NSFontWeightRegular];
    NSDictionary *style=@{NSFontAttributeName:face,NSForegroundColorAttributeName:dark?NSColor.whiteColor:NSColor.blackColor};
    int row=144+shift;
    for (NSString *label in items) {
        [label drawAtPoint:NSMakePoint(67,labelHeight-row-48) withAttributes:style];
        row+=80;
    }
    [@"离线测试" drawAtPoint:NSMakePoint(419,labelHeight-121) withAttributes:style];
    [NSGraphicsContext restoreGraphicsState];
    CGContextRelease(ctx);
    int left=labelWidth,right=0,top=labelHeight,bottom=0;
    const uint8_t *buf=pixels.bytes;
    for (int y=304+shift-8;y<304+shift+60;y++) for(int x=10;x<288;x++) {
        if (dark?buf[4*(y*labelWidth+x)]<170:buf[4*(y*labelWidth+x)]>105) continue;
        left=MIN(left,x); right=MAX(right,x+1); top=MIN(top,y); bottom=MAX(bottom,y+1);
    }
    require(left<right && top<bottom,@"target label is empty");
    require([pixels writeToFile:[folder stringByAppendingPathComponent:file] atomically:YES],file);
    return @{@"bgra":file,@"width":@(labelWidth),@"height":@(labelHeight),@"turns":@[
        @{@"id":name,@"goal":goal,@"kind":@"arrow",@"red":@(red),@"local":@YES,
          @"bounds":@[@(left),@(top),@(right),@(bottom)],
          @"raw":@{@"purpose":@"locate",@"elements":@[@{@"kind":@"arrow",@"target":text}]}}
    ]};
}

static void generateLabels(void) {
    NSString *q=@"请用红箭头标出 Finder 侧边栏“文稿”，禁止点击或修改文件";
    NSArray *cases=@[
        labelFixture(@"paper",@"文稿",q,32,0,NO,YES),
        labelFixture(@"shifted",@"文稿",q,38,93,YES,YES),
        labelFixture(@"ascii",@"Folders",@"请用箭头指出“Folders”",32,25,NO,NO)
    ];
    NSData *data=[NSJSONSerialization dataWithJSONObject:cases options:NSJSONWritingPrettyPrinted error:nil];
    require([data writeToFile:[folder stringByAppendingPathComponent:@"cases.json"] atomically:YES],@"label fixtures");
}

static void renderLabel(NSString *name) {
    NSString *infile=[folder stringByAppendingPathComponent:name];
    NSMutableData *pixels=[NSMutableData dataWithContentsOfFile:[infile stringByAppendingPathExtension:@"bgra"]];
    require(pixels.length==labelWidth*labelHeight*4,@"missing synthetic pixels");
    NSData *out=[NSData dataWithContentsOfFile:[infile stringByAppendingPathExtension:@"json"]];
    NSDictionary *result=[NSJSONSerialization JSONObjectWithData:out options:0 error:nil];
    NSDictionary *el=[result[@"elements"] firstObject];
    NSArray *bounds=el[@"target_rect"];
    require([el[@"kind"] isEqual:@"arrow"] && [el[@"color"] isEqual:@"red"] &&
            [bounds count]==4 && [el[@"standalone"] boolValue],@"expected one red standalone arrow");
    DDGuideView *v=[[DDGuideView alloc] initWithFrame:NSMakeRect(0,0,labelWidth/2,labelHeight/2)];
    CGFloat left=[bounds[0] doubleValue], top=[bounds[1] doubleValue];
    v.target=NSMakeRect(left,top,[bounds[2] doubleValue]-left,[bounds[3] doubleValue]-top);
    v.style=DDGuideArrow;
    v.redArrow=[el[@"color"] isEqual:@"red"];
    v.tip=@"";
    [v layoutMarker];
    CGContextRef ctx=labelContext(pixels);
    CGContextTranslateCTM(ctx,0,labelHeight);
    CGContextScaleCTM(ctx,2,-2);
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithCGContext:ctx flipped:YES]];
    [v drawRect:v.bounds];
    [NSGraphicsContext restoreGraphicsState];
    CGImageRef image=CGBitmapContextCreateImage(ctx);
    NSBitmapImageRep *rep=[[NSBitmapImageRep alloc] initWithCGImage:image];
    CGImageRelease(image);
    CGContextRelease(ctx);
    const uint8_t *buf=pixels.bytes;
    int count=0;
    CGFloat gap=CGFLOAT_MAX;
    for (int y=0;y<labelHeight;y++) for (int x=0;x<labelWidth;x++) {
        const uint8_t *p=buf+4*(y*labelWidth+x);
        if (p[2]<165 || p[0]>120 || p[1]>120) continue;
        count++;
        gap=MIN(gap,hypot(MAX(MAX(left-x/2.,x/2.-NSMaxX(v.target)),0),
                          MAX(MAX(top-y/2.,y/2.-NSMaxY(v.target)),0)));
    }
    require(v.rendered && count>100 && gap>0 && gap<12 && [v hitTest:v.to]==nil,@"missing, obscuring or misplaced red pointer");
    savePNG(rep,[name stringByAppendingString:@"-arrow"]);
    printf("%s red pixels=%d nearest gap=%.1fpt\n",name.UTF8String,count,gap);
}
