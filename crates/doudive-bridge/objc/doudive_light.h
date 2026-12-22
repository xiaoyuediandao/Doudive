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
    NSColor *sa=[a colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    NSColor *sb=[b colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    if(!sa || !sb)return;
    CGFloat ra=0,ga=0,ba=0,aa=1,rb=0,gb=0,bb=0,ab=1;
    [sa getRed:&ra green:&ga blue:&ba alpha:&aa];
    [sb getRed:&rb green:&gb blue:&bb alpha:&ab];
    static CGColorSpaceRef srgb=NULL;
    static dispatch_once_t once;
    dispatch_once(&once,^{ srgb=CGColorSpaceCreateWithName(kCGColorSpaceSRGB); });
    CGFloat comps[8]={ra,ga,ba,aa,rb,gb,bb,ab};
    CGFloat locs[2]={0.,1.};
    CGGradientRef grad=CGGradientCreateWithColorComponents(srgb,comps,locs,2);
    if(!grad)return;
    NSRect bounds=path.bounds;
    CGFloat rad=angle*M_PI/180., c=cos(rad), s=sin(rad);
    CGFloat half=.5*(fabs(NSWidth(bounds)*c)+fabs(NSHeight(bounds)*s));
    CGPoint mid=CGPointMake(NSMidX(bounds),NSMidY(bounds));
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGContextSaveGState(cg);
    [path addClip];
    CGContextDrawLinearGradient(cg,grad,
        CGPointMake(mid.x-half*c,mid.y-half*s),
        CGPointMake(mid.x+half*c,mid.y+half*s),
        kCGGradientDrawsBeforeStartLocation|kCGGradientDrawsAfterEndLocation);
    CGContextRestoreGState(cg);
    CGGradientRelease(grad);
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
    // 3 lightweight cached radial glows preserve the luminous Liquid Glass depth
    // without allocating 7 per-frame NSGradients on a 22-32pt icon.
    DDGlow(NSMakePoint(-4.2,6.2),9.5,8.5,c,.95);
    DDGlow(NSMakePoint(3.2,-6.5),8.5,6.0,b,.85);
    DDGlow(NSMakePoint(0.,1.0),7.5,7.5,NSColor.whiteColor,(dark?.52:.44)+pulse*.32);
    [NSGraphicsContext restoreGraphicsState];
    [[NSColor.whiteColor colorWithAlphaComponent:dark?.44:.34] setStroke];
    shell.lineWidth=.32;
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

// Lightweight Liquid Glass rim: uniform outer halo strokes + inside-glass sheen
// + crisp specular hairline glint. Zero offscreen transparency layers and zero
// per-frame NSGradient allocations.
static void DDDrawRim(NSRect rect,CGFloat radius,CGFloat phase,CGFloat intensity,BOOL dark,BOOL paused,CGFloat impact,CGFloat hitX) {
    if (NSWidth(rect)<2 || NSHeight(rect)<2)return;
    BOOL contrast=NSWorkspace.sharedWorkspace.accessibilityDisplayShouldIncreaseContrast;
    CGFloat power=DDUnit(intensity);
    NSColor *deep=DDColor(paused?DDWarning:DDBrandDeep);
    NSColor *bright=DDColor(paused?DDWarning:DDBrandLight);
    NSColor *glint=DDColor(paused?DDWarning:DDGlint);
    CGFloat r=MIN(radius,MIN(NSWidth(rect),NSHeight(rect))*.5);
    NSPoint p=DDRimPoint(rect,r,phase);
    CGFloat alpha=(dark?.24:.30)+power*(dark?.62:.54);
    CGContextRef cg=NSGraphicsContext.currentContext.CGContext;
    CGPathRef rimPath=CGPathCreateWithRoundedRect(rect,r,r,NULL);
    CGFloat rimWidth=contrast?1.65:(dark?.92:.85);

    CGContextSaveGState(cg);
    // 1. Uniform soft ambient halo (2 lightweight strokes replace the 10-band offscreen transparency layer).
    if (power > 0.02) {
        NSColor *halo=DDMix(deep,bright,dark?.48:.34);
        CGContextSetStrokeColorWithColor(cg,[halo colorWithAlphaComponent:(dark?.12:.08)*power].CGColor);
        CGContextSetLineWidth(cg,6.0);
        CGContextAddPath(cg,rimPath); CGContextStrokePath(cg);
        CGContextSetStrokeColorWithColor(cg,[halo colorWithAlphaComponent:(dark?.22:.14)*power].CGColor);
        CGContextSetLineWidth(cg,2.4);
        CGContextAddPath(cg,rimPath); CGContextStrokePath(cg);
    }

    // 2. Concentrated luminous sheen clipped strictly inside the glass capsule.
    if (power > 0.15 || impact > 0.01) {
        CGContextSaveGState(cg);
        CGContextAddPath(cg,rimPath);
        CGContextClip(cg);
        if (power > 0.15) {
            DDEdgeLight(rect,r,phase,bright,power*(dark?.56:.26),NO);
        }
        if (impact > 0.01) {
            NSPoint hit=NSMakePoint(hitX,NSMinY(rect));
            DDGlow(hit,24+impact*44,9,bright,impact*.65);
        }
        CGContextRestoreGState(cg);
    }

    // 3. Crisp Liquid Glass hairline stroke + orbiting cached specular glint.
    NSColor *edgeBase=DDMix(deep,bright,dark?.42:.28);
    CGContextSetStrokeColorWithColor(cg,[edgeBase colorWithAlphaComponent:alpha].CGColor);
    CGContextSetLineWidth(cg,rimWidth);
    CGContextAddPath(cg,rimPath);
    CGContextStrokePath(cg);

    if (power > 0.18) {
        CGContextAddPath(cg,rimPath);
        CGContextSetLineWidth(cg,rimWidth);
        CGContextReplacePathWithStrokedPath(cg);
        CGContextClip(cg);
        DDGlow(p,72,50,bright,.85*power);
        DDGlow(p,16,16,dark?NSColor.whiteColor:glint,.95*power);
    }
    CGContextRestoreGState(cg);
    CGPathRelease(rimPath);
}
