// Small, appearance-aware AppKit controls shared by the menu and preferences.
#pragma once
#import "doudive_theme.h"

// Place the intrinsic line box on the row's centre. Extra height in an
// NSTextField normally accumulates below the baseline, even in a flipped view.
static NSRect DDCenteredLine(NSTextField *label, NSRect box) {
    CGFloat height = MIN(NSHeight(box), label.intrinsicContentSize.height);
    return NSMakeRect(NSMinX(box), NSMidY(box) - height / 2, NSWidth(box), height);
}

static void DDRedraw(NSView *view) {
    [view setNeedsDisplay:YES];
    for (NSView *child in view.subviews) DDRedraw(child);
}

static NSImage *DDSymbol(NSString *name, CGFloat size, NSFontWeight weight){
    NSImage *img=[NSImage imageWithSystemSymbolName:name accessibilityDescription:nil];
    return [img imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPointSize:size weight:weight]];
}

// The menu mask, settings logo and task marker use the same silhouette.
// Coordinates are in a centred, 18-point square with y pointing upwards.
static NSBezierPath *DDPetals(void) {
    // One continuous silhouette keeps both the bevel and menu mask seamless.
    static NSBezierPath *shape;
    static dispatch_once_t once;
    dispatch_once(&once,^{
        shape=[NSBezierPath bezierPath];
        for(int i=0;i<12;i++){
            CGFloat a=i*M_PI/6, b=(i+1)*M_PI/6;
            CGFloat r0=(i&1)?8.72:7.51,r1=16.23-r0;
            CGFloat start=(i&1)?.238:.094,end=.332-start;
            NSPoint p=NSMakePoint(r0*cos(a),r0*sin(a)),q=NSMakePoint(r1*cos(b),r1*sin(b));
            if(!i)[shape moveToPoint:p];
            [shape curveToPoint:q
                  controlPoint1:NSMakePoint(p.x-start*p.y,p.y+start*p.x)
                  controlPoint2:NSMakePoint(q.x+end*q.y,q.y-end*q.x)];
        }
        [shape closePath];
    });
    return [shape copy];
}
static NSBezierPath *DDPointer(void) {
    NSBezierPath *p=[NSBezierPath bezierPath];
    [p moveToPoint:NSMakePoint(-1.5,3)];
    [p appendBezierPathWithArcFromPoint:NSMakePoint(5,1) toPoint:NSMakePoint(-1.7,-5.15) radius:1.05];
    [p appendBezierPathWithArcFromPoint:NSMakePoint(-1.7,-5.15) toPoint:NSMakePoint(-4.4,4) radius:1.05];
    [p appendBezierPathWithArcFromPoint:NSMakePoint(-4.4,4) toPoint:NSMakePoint(5,1) radius:1.05];
    [p closePath];
    return p;
}
static void DDMarkTransform(NSRect rect, BOOL flipped) {
    CGContextRef ctx=NSGraphicsContext.currentContext.CGContext;
    CGContextTranslateCTM(ctx,NSMidX(rect),NSMidY(rect));
    CGFloat scale=MIN(NSWidth(rect),NSHeight(rect))/18.;
    CGContextScaleCTM(ctx,scale,flipped?-scale:scale);
}
static NSImage *DDMenuMark(void) {
    NSImage *mark=[NSImage imageWithSize:NSMakeSize(19,19) flipped:NO drawingHandler:^BOOL(NSRect rect){
        [NSGraphicsContext saveGraphicsState];
        DDMarkTransform(NSInsetRect(rect,.5,.5),NO);
        [NSColor.blackColor setFill]; [DDPetals() fill];
        CGContextSetBlendMode(NSGraphicsContext.currentContext.CGContext,kCGBlendModeClear);
        [DDPointer() fill];
        [NSGraphicsContext restoreGraphicsState];
        return YES;
    }];
    mark.template=YES;
    return mark;
}

#import "doudive_light.h"

@interface DDLogoView : NSView
@end
@implementation DDLogoView
- (void)drawRect:(NSRect)rect {
    DDOrb(self.bounds,DDCurrentPalette(),DDDark(self.effectiveAppearance),self.isFlipped,1,0);
}
@end

@interface DDPane : NSView
@property(nonatomic,strong) NSColor *tint;
@property(nonatomic,strong) NSColor *stroke;
@property(nonatomic) CGFloat radius;
@end
@implementation DDPane
- (BOOL)isFlipped { return YES; }
- (void)viewDidChangeEffectiveAppearance { [super viewDidChangeEffectiveAppearance]; [self setNeedsDisplay:YES]; }
- (void)drawRect:(NSRect)dirty {
    if(!self.tint && !self.stroke) return;
    NSRect rect=self.stroke?NSInsetRect(self.bounds,.5,.5):self.bounds;
    NSBezierPath *path=[NSBezierPath bezierPathWithRoundedRect:rect xRadius:self.radius yRadius:self.radius];
    if(self.tint){[self.tint setFill];[path fill];}
    if(self.stroke){[self.stroke setStroke];path.lineWidth=1;[path stroke];}
}
@end

// Give the padded area the same focus behaviour as the centred editor.
@interface DDEntryPanel : DDPane
@property(nonatomic,weak) NSTextField *field;
- (void)layoutField;
@end
@implementation DDEntryPanel
- (void)mouseDown:(NSEvent *)event { [self.window makeFirstResponder:self.field]; }
- (void)layoutField {
    NSTextField *field=self.field;
    NSRect inset=NSInsetRect(self.bounds,9,5);
    NSSize size=[field.cell cellSizeForBounds:NSMakeRect(0,0,NSWidth(inset),CGFLOAT_MAX)];
    CGFloat h=MIN(NSHeight(inset),MAX(ceil(size.height),ceil(field.font.ascender-field.font.descender)));
    field.frame=NSMakeRect(NSMinX(inset),NSMidY(inset)-h/2,NSWidth(inset),h);
}
@end

static DDPane *DDPanel(NSView *parent, NSRect frame, NSColor *fill, CGFloat radius){
    DDPane *p=[[DDPane alloc] initWithFrame:frame];
    p.tint=fill; p.radius=radius;
    [parent addSubview:p]; return p;
}
static DDPane *DDCard(NSView *parent, CGFloat y,CGFloat h){
    DDPane *panel=DDPanel(parent,NSMakeRect(32,y,572,h),DDColor(DDSurface),14);
    panel.stroke=DDColor(DDBorder);
    return panel;
}
static void DDDivider(NSView *panel, CGFloat y) {
    DDPanel(panel,NSMakeRect(20,y,panel.bounds.size.width-40,1),DDColor(DDSeparator),0);
}
static NSTextField *DDText(NSView *p, NSString *text, NSRect r, CGFloat size, NSFontWeight weight, NSColor *color) {
    NSTextField *l=[NSTextField labelWithString:text?:@""];
    l.font=[NSFont systemFontOfSize:size weight:weight]; l.textColor=color?:DDColor(DDInk);
    l.lineBreakMode=NSLineBreakByTruncatingTail;
    l.maximumNumberOfLines=1; l.usesSingleLineMode=YES;
    l.frame=DDCenteredLine(l,r);
    [p addSubview:l];return l;
}
@interface DDWrapLabel : NSTextField
@property(nonatomic) NSRect slot;
@end
@implementation DDWrapLabel
- (void)setStringValue:(NSString *)value {
    [super setStringValue:value];
    if (NSIsEmptyRect(self.slot)) return;
    NSSize size=[self.cell cellSizeForBounds:NSMakeRect(0,0,NSWidth(self.slot),CGFLOAT_MAX)];
    CGFloat h=MIN(NSHeight(self.slot),ceil(size.height));
    self.frame=NSMakeRect(NSMinX(self.slot),NSMidY(self.slot)-h/2,NSWidth(self.slot),h);
}
@end
static NSTextField *DDWrap(NSView *p, NSString *text, NSRect r, CGFloat size) {
    DDWrapLabel *l=[DDWrapLabel wrappingLabelWithString:@""];
    l.font=[NSFont systemFontOfSize:size];l.textColor=DDMuted();
    l.slot=r; l.stringValue=text;
    [p addSubview:l];return l;
}
static NSImageView *DDIcon(NSView *p,NSString *name, NSRect frame, CGFloat size, NSColor *color){
    NSImageView *v=[[NSImageView alloc] initWithFrame:frame];
    v.image=DDSymbol(name,size,NSFontWeightMedium); v.imageAlignment=NSImageAlignCenter; v.contentTintColor=color; v.imageScaling=NSImageScaleProportionallyDown;
    [p addSubview:v]; return v;
}
static void DDRow(NSView *p,CGFloat y,NSString *title,NSString *detail){
    DDText(p,title,NSMakeRect(20,y+(detail?11:21),274,21),13,NSFontWeightMedium,nil);
    if(detail) DDText(p,detail,NSMakeRect(20,y+32,276,18),11.5,NSFontWeightRegular,DDMuted());
}

@interface DDNavButton : NSButton
@property(strong) NSTextField *caption;
@property(strong) NSImageView *glyph;
@property(nonatomic) BOOL selected;
@property BOOL hovering;
@property(strong) NSTrackingArea *tracking;
@end
@implementation DDNavButton
- (BOOL)isFlipped {return YES;}
- (NSView *)hitTest:(NSPoint)point {return [super hitTest:point]?self:nil;}
- (void)setSelected:(BOOL)selected{
    _selected=selected;
    self.caption.textColor=selected?DDAccent():DDColor(DDInk);
    self.caption.font=[NSFont systemFontOfSize:13 weight:selected?NSFontWeightSemibold:NSFontWeightMedium];
    self.glyph.contentTintColor=selected?DDAccent():DDMuted();
    [self setAccessibilitySelected:selected];
    [self setAccessibilityValue:@(selected)];
    [self setNeedsDisplay:YES];
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];if(self.tracking)[self removeTrackingArea:self.tracking];
    self.tracking=[[NSTrackingArea alloc]initWithRect:NSZeroRect options:NSTrackingActiveInKeyWindow|NSTrackingMouseEnteredAndExited|NSTrackingInVisibleRect owner:self userInfo:nil];
    [self addTrackingArea:self.tracking];
}
- (void)mouseEntered:(NSEvent *)ev{self.hovering=YES;[self setNeedsDisplay:YES];}
- (void)mouseExited:(NSEvent *)ev{self.hovering=NO;[self setNeedsDisplay:YES];}
- (void)drawRect:(NSRect)dirty{
    if(!self.selected && !self.hovering && !self.highlighted)return;
    NSColor *fill=self.selected?DDColor(DDSelection):[DDColor(DDInk) colorWithAlphaComponent:.052];
    [(self.highlighted?[DDAccent() colorWithAlphaComponent:.18]:fill) setFill];
    NSBezierPath *pill=[NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds,.5,.5) xRadius:10 yRadius:10];
    [pill fill];
    if(self.selected && !self.highlighted){
        [[DDAccent() colorWithAlphaComponent:.24] setStroke];
        pill.lineWidth=1; [pill stroke];
    }
}
@end

// AppKit's NSSwitch always inherits the system accent. Use a two-state
// button so action dispatch, keyboard access and VoiceOver stay native.
@interface DDToggle : NSButton
@property(nonatomic,readonly) NSNumber *settingValue;
@end
@implementation DDToggle
- (NSNumber *)settingValue {
    // In Objective-C, boxing a comparison directly produces JSON 0/1.
    // The settings schema requires a JSON boolean on every architecture.
    return self.state==NSControlStateValueOn ? @YES : @NO;
}
- (instancetype)initWithFrame:(NSRect)rect {
    if ((self=[super initWithFrame:rect])) {
        [self setButtonType:NSButtonTypeSwitch];
        self.title=@""; self.bordered=NO;
        [self setAccessibilityRole:NSAccessibilityCheckBoxRole];
        [self setAccessibilitySubrole:NSAccessibilitySwitchSubrole];
    }
    return self;
}
- (void)drawRect:(NSRect)rect {
    BOOL on=self.state==NSControlStateValueOn;
    NSRect track=NSMakeRect(NSMidX(self.bounds)-20,NSMidY(self.bounds)-11,40,22);
    NSBezierPath *path=[NSBezierPath bezierPathWithRoundedRect:track xRadius:11 yRadius:11];
    NSColor *fill=on?DDColor(DDAccentFill):[DDMuted() colorWithAlphaComponent:.30];
    [fill setFill]; [path fill];
    if (NSWorkspace.sharedWorkspace.accessibilityDisplayShouldIncreaseContrast) {
        [DDMuted() setStroke]; [path stroke];
    }
    CGFloat d=self.highlighted?16:18;
    CGFloat x=NSMidX(track)+(on?9:-9);
    NSBezierPath *knob=[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(x-d/2,NSMidY(track)-d/2,d,d)];
    [[DDColor(DDShadow) colorWithAlphaComponent:.12] setStroke]; [knob stroke];
    [DDColor(DDOnAccent) setFill]; [knob fill];
    if (!self.enabled) {
        [[DDColor(DDSurface) colorWithAlphaComponent:.52] setFill]; [path fill];
    }
}
- (void)drawFocusRingMask {
    [[NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds,2,2) xRadius:11 yRadius:11] fill];
}
@end

// The control still owns hit-testing, tracking, keyboard navigation and
// accessibility. Its native inactive rendering would hide the chosen hue.
@interface DDSegments : NSSegmentedControl
@end
@implementation DDSegments
- (void)drawRect:(NSRect)dirty {
    NSInteger count=self.segmentCount;
    if (!count) return;
    NSRect track=NSInsetRect(self.bounds,.5,.5);
    NSBezierPath *base=[NSBezierPath bezierPathWithRoundedRect:track xRadius:8 yRadius:8];
    [DDColor(DDControl) setFill]; [base fill];
    [DDColor(DDBorder) setStroke]; base.lineWidth=1; [base stroke];
    CGFloat innerX=NSMinX(track)+2, innerY=NSMinY(track)+2;
    CGFloat innerW=NSWidth(track)-4, innerH=NSHeight(track)-4;
    CGFloat width=innerW/count;
    for (NSInteger i=0; i<count; i++) {
        NSRect item=NSMakeRect(innerX+width*i,innerY,width,innerH);
        BOOL on=[self isSelectedForSegment:i];
        if (on) {
            [DDColor(DDAccentFill) setFill];
            [[NSBezierPath bezierPathWithRoundedRect:item xRadius:6 yRadius:6] fill];
        }
        NSString *text=[self labelForSegment:i];
        NSDictionary *attrs=@{NSFontAttributeName:[NSFont systemFontOfSize:self.font.pointSize
              weight:on?NSFontWeightSemibold:NSFontWeightMedium],
            NSForegroundColorAttributeName:DDColor(on?DDOnAccent:DDInk)};
        NSSize size=[text sizeWithAttributes:attrs];
        [text drawAtPoint:NSMakePoint(NSMidX(item)-size.width/2,NSMidY(item)-size.height/2) withAttributes:attrs];
    }
    if (!self.enabled) {
        [[DDColor(DDSurface) colorWithAlphaComponent:.52] setFill]; [base fill];
    }
}
@end

// Theme-aware push button that fills its exact frame height (30pt) with the
// same 8pt radius and 1px hairline border as DDEntryPanel and DDSegments.
@interface DDButton : NSButton
@property BOOL hovering;
@property(strong) NSTrackingArea *tracking;
@end
@implementation DDButton
- (instancetype)initWithFrame:(NSRect)frame {
    if ((self=[super initWithFrame:frame])) {
        self.bordered=NO;
        self.focusRingType=NSFocusRingTypeExterior;
    }
    return self;
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.tracking) [self removeTrackingArea:self.tracking];
    self.tracking=[[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingActiveInKeyWindow|NSTrackingMouseEnteredAndExited|NSTrackingInVisibleRect
        owner:self userInfo:nil];
    [self addTrackingArea:self.tracking];
}
- (void)mouseEntered:(NSEvent *)ev { (void)ev; self.hovering=YES; [self setNeedsDisplay:YES]; }
- (void)mouseExited:(NSEvent *)ev { (void)ev; self.hovering=NO; [self setNeedsDisplay:YES]; }
- (void)viewDidChangeEffectiveAppearance { [super viewDidChangeEffectiveAppearance]; [self setNeedsDisplay:YES]; }
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    NSRect rect=NSInsetRect(self.bounds,.5,.5);
    NSBezierPath *path=[NSBezierPath bezierPathWithRoundedRect:rect xRadius:8 yRadius:8];
    NSColor *fill=DDColor(DDControl);
    if (self.highlighted && self.enabled) fill=DDColor(DDSelection);
    else if (self.hovering && self.enabled) fill=[DDColor(DDControl) blendedColorWithFraction:.08 ofColor:DDColor(DDInk)] ?: fill;
    [fill setFill]; [path fill];
    NSColor *stroke=(self.highlighted && self.enabled) ? DDAccent() : DDColor(DDBorder);
    [stroke setStroke]; path.lineWidth=1; [path stroke];

    CGFloat alpha=self.enabled ? 1.0 : 0.48;
    NSFont *font=self.font ?: [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    NSColor *ink=[DDColor(DDInk) colorWithAlphaComponent:alpha];
    NSDictionary *attrs=@{NSFontAttributeName:font, NSForegroundColorAttributeName:ink};
    NSString *title=self.title ?: @"";
    NSSize textSize=title.length ? [title sizeWithAttributes:attrs] : NSZeroSize;
    NSImage *img=self.image;
    CGFloat gap=(img && title.length) ? 5.0 : 0.0;
    NSSize imgSize=img ? img.size : NSZeroSize;
    CGFloat totalW=imgSize.width + gap + textSize.width;
    CGFloat x=round(NSMidX(self.bounds) - totalW/2.0);
    if (img) {
        NSImageSymbolConfiguration *cfg=[NSImageSymbolConfiguration configurationWithHierarchicalColor:ink];
        NSImage *tinted=[img imageWithSymbolConfiguration:cfg] ?: img;
        NSRect ir=NSMakeRect(x, round(NSMidY(self.bounds) - imgSize.height/2.0), imgSize.width, imgSize.height);
        [tinted drawInRect:ir fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1.0 respectFlipped:YES hints:nil];
        x+=imgSize.width + gap;
    }
    if (title.length) {
        [title drawAtPoint:NSMakePoint(x, NSMidY(self.bounds) - textSize.height/2.0) withAttributes:attrs];
    }
}
- (void)drawFocusRingMask {
    [[NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds,.5,.5) xRadius:8 yRadius:8] fill];
}
@end

// Theme-aware popup button matching exact frame height, radius and 1px hairline border
// of DDSegments, DDEntryPanel and DDButton while retaining native menu/a11y behavior.
@interface DDPopUpButton : NSPopUpButton
@property BOOL hovering;
@property(strong) NSTrackingArea *tracking;
@end
@implementation DDPopUpButton
- (instancetype)initWithFrame:(NSRect)frame pullsDown:(BOOL)flag {
    if ((self=[super initWithFrame:frame pullsDown:flag])) {
        self.bordered=NO;
    }
    return self;
}
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.tracking) [self removeTrackingArea:self.tracking];
    self.tracking=[[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingActiveInKeyWindow|NSTrackingMouseEnteredAndExited|NSTrackingInVisibleRect
        owner:self userInfo:nil];
    [self addTrackingArea:self.tracking];
}
- (void)mouseEntered:(NSEvent *)ev { (void)ev; self.hovering=YES; [self setNeedsDisplay:YES]; }
- (void)mouseExited:(NSEvent *)ev { (void)ev; self.hovering=NO; [self setNeedsDisplay:YES]; }
- (void)viewDidChangeEffectiveAppearance { [super viewDidChangeEffectiveAppearance]; [self setNeedsDisplay:YES]; }
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    NSRect rect=NSInsetRect(self.bounds,.5,.5);
    NSBezierPath *path=[NSBezierPath bezierPathWithRoundedRect:rect xRadius:8 yRadius:8];
    NSColor *fill=DDColor(DDControl);
    if (self.highlighted && self.enabled) fill=DDColor(DDSelection);
    else if (self.hovering && self.enabled) fill=[DDColor(DDControl) blendedColorWithFraction:.08 ofColor:DDColor(DDInk)] ?: fill;
    [fill setFill]; [path fill];
    [DDColor(DDBorder) setStroke]; path.lineWidth=1; [path stroke];

    CGFloat alpha=self.enabled ? 1.0 : 0.48;
    NSFont *font=self.font ?: [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    NSMutableParagraphStyle *para=[NSMutableParagraphStyle new];
    para.lineBreakMode=NSLineBreakByTruncatingTail;
    NSDictionary *attrs=@{
        NSFontAttributeName: font,
        NSForegroundColorAttributeName: [DDColor(DDInk) colorWithAlphaComponent:alpha],
        NSParagraphStyleAttributeName: para
    };
    NSString *title=self.titleOfSelectedItem ?: @"";
    if (title.length) {
        CGFloat h=ceil([title sizeWithAttributes:attrs].height);
        NSRect tr=NSMakeRect(11, NSMidY(self.bounds) - h/2.0, MAX(1, NSWidth(self.bounds) - 34), h);
        [title drawInRect:tr withAttributes:attrs];
    }
    NSImage *chev=DDSymbol(@"chevron.up.chevron.down", 10.5, NSFontWeightSemibold);
    if (chev) {
        NSColor *chevColor=[DDMuted() colorWithAlphaComponent:alpha];
        NSImageSymbolConfiguration *cfg=[NSImageSymbolConfiguration configurationWithHierarchicalColor:chevColor];
        NSImage *tinted=[chev imageWithSymbolConfiguration:cfg] ?: chev;
        NSSize cs=tinted.size;
        NSRect cr=NSMakeRect(NSMaxX(self.bounds) - 10 - cs.width, round(NSMidY(self.bounds) - cs.height/2.0), cs.width, cs.height);
        [tinted drawInRect:cr fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1.0 respectFlipped:YES hints:nil];
    }
}
- (void)drawFocusRingMask {
    [[NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds,.5,.5) xRadius:8 yRadius:8] fill];
}
@end
