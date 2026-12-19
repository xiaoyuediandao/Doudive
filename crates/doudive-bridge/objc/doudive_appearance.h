// The swatches and the preview use the same color pairs as the controls.
#pragma once
@interface DDPaletteButton : NSButton
@property(nonatomic,strong) NSImageView *checkmark;
@end
@implementation DDPaletteButton
- (BOOL)isFlipped { return YES; }
- (NSView *)hitTest:(NSPoint)p { return [super hitTest:p] ? self : nil; }
- (void)drawRect:(NSRect)rect {
    DDPalette palette=self.tag;
    BOOL dark=DDDark(self.effectiveAppearance);
    BOOL selected=self.state==NSControlStateValueOn;
    NSBezierPath *card=[NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds,1,1) xRadius:13 yRadius:13];
    [DDColor(DDSurface) setFill]; [card fill];
    [NSGraphicsContext saveGraphicsState];
    [card addClip];
    NSRect sky=NSMakeRect(0,0,NSWidth(self.bounds),72);
    NSColor *wash=DDPaletteColor(palette, DDWash, dark);
    NSColor *light=DDPaletteColor(palette, DDBrandLight, dark);
    NSColor *deep=DDPaletteColor(palette, DDBrandDeep, dark);
    [[[NSGradient alloc] initWithStartingColor:wash endingColor:[light blendedColorWithFraction:.68 ofColor:wash]]
        drawInRect:sky angle:14];
    // The two arcs carry the light and deep ends of the selected hue.
    for (NSInteger i=0; i<2; i++) {
        NSBezierPath *wave=[NSBezierPath bezierPath];
        [wave moveToPoint:NSMakePoint(0,72)];
        [wave lineToPoint:NSMakePoint(0,i?66:40)];
        [wave curveToPoint:NSMakePoint(NSWidth(sky),i?26:56)
             controlPoint1:NSMakePoint(60,i?74:6)
             controlPoint2:NSMakePoint(127,i?12:84)];
        [wave lineToPoint:NSMakePoint(NSWidth(sky),72)]; [wave closePath];
        NSGradient *gradient=[[NSGradient alloc] initWithStartingColor:i?deep:light
            endingColor:i?light:[deep blendedColorWithFraction:.56 ofColor:wash]];
        [gradient drawInBezierPath:wave angle:i?-16:20];
    }
    [NSGraphicsContext restoreGraphicsState];
    if (self.highlighted) { [[DDColor(DDInk) colorWithAlphaComponent:.07] setFill]; [card fill]; }
    [DDColor(selected?DDAccentInk:DDBorder) setStroke];
    card.lineWidth=selected?2:1; [card stroke];
}
- (void)drawFocusRingMask {
    [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:13 yRadius:13] fill];
}
@end

// This background is a preview only. The label, microphone, stop and task
// marker are native views. No editor, window, microphone or timers are started.
@interface DDPreviewBackdrop : DDPane
@end
@implementation DDPreviewBackdrop
- (void)drawRect:(NSRect)dirty {
    [NSGraphicsContext saveGraphicsState];
    NSBezierPath *clip=[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:14 yRadius:14];
    [clip addClip];
    NSColor *base=DDColor(DDWash);
    NSColor *light=DDColor(DDBrandLight);
    NSColor *deep=DDColor(DDBrandDeep);
    [[[NSGradient alloc] initWithStartingColor:[light blendedColorWithFraction:.75 ofColor:base]
                                 endingColor:[deep blendedColorWithFraction:.78 ofColor:base]]
        drawInRect:self.bounds angle:15];
    CGFloat w=NSWidth(self.bounds), h=NSHeight(self.bounds);
    for (int i=0;i<2;i++) {
        NSBezierPath *ribbon=[NSBezierPath bezierPath];
        [ribbon moveToPoint:NSMakePoint(0,h*(i?.57:.84))];
        [ribbon curveToPoint:NSMakePoint(w,h*(i?.28:.64))
               controlPoint1:NSMakePoint(w*.4,h*(i?1.4:-.18))
               controlPoint2:NSMakePoint(w*.7,h*(i?0:1.18))];
        [ribbon lineToPoint:NSMakePoint(w,h)]; [ribbon lineToPoint:NSMakePoint(0,h)]; [ribbon closePath];
        [[(i?deep:light) colorWithAlphaComponent:.14] setFill]; [ribbon fill];
    }
    [NSGraphicsContext restoreGraphicsState];
}
@end
