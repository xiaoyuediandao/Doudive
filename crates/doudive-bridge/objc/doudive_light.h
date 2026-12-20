// Native drawing shared by the command window, live preview and Dock.
// All distances are points. Light lives in the rim, away from the text.
#pragma once
#import <QuartzCore/QuartzCore.h>

static CGFloat DDUnit(CGFloat t) { return MIN(1.,MAX(0.,t)); }
static inline CGFloat DDSmooth(CGFloat t) { t=DDUnit(t); return t*t*(3-2*t); }
static inline NSPoint DDMixPoint(NSPoint a,NSPoint b,CGFloat t) {
    return NSMakePoint(a.x+(b.x-a.x)*t,a.y+(b.y-a.y)*t);
}
static NSColor *DDMix(NSColor *a,NSColor *b,CGFloat t) {
    return [a blendedColorWithFraction:DDUnit(t) ofColor:b] ?: a;
}
static NSBezierPath *DDRound(NSRect r,CGFloat radius) {
    return [NSBezierPath bezierPathWithRoundedRect:r xRadius:radius yRadius:radius];
}
static void DDShade(NSBezierPath *path,NSColor *a, NSColor *b, CGFloat angle) {
    [[[NSGradient alloc] initWithStartingColor:a endingColor:b] drawInBezierPath:path angle:angle];
}

// The arrow is separate from the glass petals so it can leave its socket.
static void DDOrb(NSRect rect,DDPalette palette,BOOL dark,BOOL flipped,CGFloat pointer,CGFloat pulse) {
    NSColor *a=DDPaletteColor(palette,DDBrandDeep,dark);
    NSColor *b=DDPaletteColor(palette,DDBrandLight,dark);
    NSColor *c=DDPaletteColor(palette,DDGlint,dark);
    [NSGraphicsContext saveGraphicsState];
    DDMarkTransform(rect,flipped);
    NSBezierPath *shell=DDPetals();
    DDShade(shell,DDMix(a,DDPaletteColor(palette,DDAccentFill,dark),.28),b,54);
    [NSGraphicsContext saveGraphicsState];
    [shell addClip];
    DDGlow(NSMakePoint(-4.8,5.8),10,9,c,1);
    DDGlow(NSMakePoint(3,-7),9,6,b,.94);
    DDGlow(NSMakePoint(-6,-5),5,5,a,.86);
    DDGlow(NSMakePoint(.2,.2),8,8,NSColor.whiteColor,(dark?.55:.46)+pulse*.32);
    NSBezierPath *lip=[DDPetals() copy];
    [NSGraphicsContext saveGraphicsState];
    CGContextScaleCTM(NSGraphicsContext.currentContext.CGContext,.934,.934);
    [[NSColor.whiteColor colorWithAlphaComponent:.15]setStroke];lip.lineWidth=.55;[lip stroke];
    [NSGraphicsContext restoreGraphicsState];
    DDGlow(NSMakePoint(-1,8.35),5,2.4,NSColor.whiteColor,.84);
    DDGlow(NSMakePoint(7.3,3.7),3.4,4,NSColor.whiteColor,.53);
    DDGlow(NSMakePoint(-4.5,-6.88),4,1.8,c,.84);
    [NSGraphicsContext restoreGraphicsState];
    [[NSColor.whiteColor colorWithAlphaComponent:dark?.44:.34] setStroke];
    shell.lineWidth=.28;
    [shell stroke];
    if(pointer>0) {
        [[DDPaletteColor(palette,DDOnSignal,dark) colorWithAlphaComponent:DDUnit(pointer)] setFill];
        [DDPointer() fill];
    }
    [NSGraphicsContext restoreGraphicsState];
}

// True arc-length traversal. The highlight never accelerates around a corner.
static NSPoint DDRimPoint(NSRect rect,CGFloat radius,CGFloat phase) {
    CGFloat r=MIN(radius,MIN(NSWidth(rect),NSHeight(rect))*.5);
    CGFloat w=NSWidth(rect)-2*r,h=NSHeight(rect)-2*r,turn=M_PI_2*r;
    CGFloat s=(phase-floor(phase))*(2*(w+h)+4*turn);
    CGFloat x=NSMinX(rect),y=NSMinY(rect);
    for (int i=0;i<4;i++) {
        CGFloat d=(i&1)?h:w;
        NSPoint p=NSMakePoint(i<2?x+w+r:x+r,(i==0||i==3)?y+r:y+h+r);
        CGFloat theta=(i-1)*M_PI_2;
        if (s<d) return NSMakePoint(p.x+r*cos(theta)+(d-s)*sin(theta),
                                     p.y+r*sin(theta)-(d-s)*cos(theta));
        s-=d;
        if (s<turn) return NSMakePoint(p.x+r*cos(theta+s/r),p.y+r*sin(theta+s/r));
        s-=turn;
    }
    return NSMakePoint(x+r,y);
}

// Keep the long axis tangent to the edge. Tighten the glow on a turn
// so that its short falloff also fits inside the transparent window margin.
static void DDEdgeLight(NSRect rect,CGFloat radius,CGFloat phase,NSColor *tint,CGFloat power,BOOL main) {
    NSPoint p=DDRimPoint(rect,radius,phase);
    CGFloat x=p.x-MIN(NSMaxX(rect)-radius,MAX(NSMinX(rect)+radius,p.x));
    CGFloat y=p.y-MIN(NSMaxY(rect)-radius,MAX(NSMinY(rect)+radius,p.y));
    CGFloat turn=MIN(1,(fabs(x)+fabs(y)-radius)*2.5/radius);
    CGFloat extent=MIN(38,radius+.28*MIN(NSWidth(rect),NSHeight(rect)))*(1-.48*MAX(0,turn));
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextSaveGState(cg);CGContextTranslateCTM(cg,p.x,p.y);
    CGContextRotateCTM(cg,atan2(-x,y));
    DDGlow(NSZeroPoint,extent,10.8,tint,power);
    if(main)DDGlow(NSZeroPoint,10,4,tint,power*.71);
    CGContextRestoreGState(cg);
}

static void DDGlassFill(NSRect rect,CGFloat radius,BOOL dark) {
    NSBezierPath *shape=DDRound(rect,radius);
    NSColor *paper=DDColor(DDSurface),*base=DDColor(DDCanvas);
    NSColor *top=DDMix(paper,DDColor(DDBrandDeep),dark?.045:.026);
    NSColor *bottom=DDMix(paper,base,dark?.71:.28);
    CGFloat alpha=NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency?1:.94;
    DDShade(shape,[bottom colorWithAlphaComponent:alpha],[top colorWithAlphaComponent:alpha],74);
}

// Two distinct bands: a broad, soft bloom and a hairline with a moving glint.
// The animation only advances during interaction, never on an idle desktop.
static void DDDrawRim(NSRect rect,CGFloat radius,CGFloat phase,CGFloat intensity,BOOL dark,BOOL paused,CGFloat impact,CGFloat hitX) {
    if (NSWidth(rect)<2 || NSHeight(rect)<2)return;
    BOOL contrast=NSWorkspace.sharedWorkspace.accessibilityDisplayShouldIncreaseContrast;
    CGFloat power=DDUnit(intensity);
    NSColor *deep=DDColor(paused?DDWarning:DDBrandDeep);
    NSColor *bright=DDColor(paused?DDWarning:DDBrandLight);
    NSColor *glint=DDColor(paused?DDWarning:DDGlint);
    NSPoint p=DDRimPoint(rect,radius,phase),q=DDRimPoint(rect,radius,phase+.48);
    CGFloat alpha=(dark?.20:.28)+power*(dark?.68:.59);
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextSaveGState(cg);
    NSBezierPath *rim=DDRound(rect,radius);
    rim.lineWidth=contrast?1.65:(dark?.86:.83);
    // Compositing a moving radial gradient directly into a clear window
    // gives its alpha mask two lobes. Instead, the full perimeter gets one
    // fixed falloff. Source-atop changes the colour, never the silhouette.
    CGContextBeginTransparencyLayerWithRect(cg,NSInsetRect(rect,-11,-11),NULL);
    static const CGFloat bands[]={.082,.072,.062,.052,.042,.032,.022,.014,.008,.004};
    NSColor *base=DDMix(DDColor(DDCanvas),deep,dark?.54:.31);
    for(NSInteger i=10;i>=1;i--) {
        [[base colorWithAlphaComponent:bands[i-1]*power*(dark?1.:.67)] setStroke];
        CGContextSetLineWidth(cg,i*2);
        CGContextAddPath(cg,rim.CGPath); CGContextStrokePath(cg);
    }
    CGContextSetBlendMode(cg,kCGBlendModeSourceAtop);
    DDEdgeLight(rect,radius,phase,bright,1.,YES);
    DDEdgeLight(rect,radius,phase+.48,dark?glint:deep,.9,NO);
    if(impact>0)DDGlow(NSMakePoint(hitX,NSMinY(rect)),65,12,bright,impact);
    CGContextEndTransparencyLayer(cg);
    // The concentrated shine is entirely *inside* the glass.
    CGContextSaveGState(cg);
    [rim addClip];
    DDEdgeLight(rect,radius,phase,bright,power*(dark?.64:.30),YES);
    DDEdgeLight(rect,radius,phase+.48,glint,power*(dark?.35:.19),NO);
    if(impact>0){
        NSPoint hit=NSMakePoint(hitX,NSMinY(rect));
        DDGlow(hit,24+impact*47,9,bright,impact*.65);
        DDGlow(hit,19,3,NSColor.whiteColor,impact);
    }
    CGContextRestoreGState(cg);
    CGContextAddPath(cg,rim.CGPath);
    CGContextSetLineWidth(cg,rim.lineWidth);
    CGContextReplacePathWithStrokedPath(cg); CGContextClip(cg);
    NSGradient *edge=[[NSGradient alloc] initWithColors:@[
        [glint colorWithAlphaComponent:alpha],[deep colorWithAlphaComponent:alpha],
        [bright colorWithAlphaComponent:alpha]]];
    [edge drawInRect:NSInsetRect(rect,-2,-2) angle:14];
    DDGlow(q,64,44,glint,.78*power);
    DDGlow(p,85,62,bright,.88*power);
    DDGlow(p,17,17,dark?NSColor.whiteColor:deep,1.1*power);
    CGContextRestoreGState(cg);
}
