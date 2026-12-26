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
    BOOL reduce=NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency;
    BOOL nativeGlass=(!reduce && NSClassFromString(@"NSGlassEffectView")!=nil);
    if(nativeGlass){
        // Let macOS 26/27 NSGlassEffectView carry the optical refraction; keep only a whisper tint
        // so the floating capsule stays genuinely translucent instead of milky-opaque.
        NSColor *tint=dark?[NSColor colorWithWhite:0.08 alpha:0.16]:[NSColor colorWithWhite:1.0 alpha:0.18];
        [tint setFill];
        [shape fill];
        return;
    }
    NSColor *paper=DDColor(DDSurface),*base=DDColor(DDCanvas);
    NSColor *top=DDMix(paper,DDColor(DDBrandDeep),dark?.045:.026);
    NSColor *bottom=DDMix(paper,base,dark?.71:.28);
    CGFloat alpha=reduce?1:.94;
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

// Concave-ear notch silhouette in flipped AppKit coordinates (y=0 flush with top bezel).
static CGPathRef DDCreateIslandPath(CGFloat xL, CGFloat xR, CGFloat bodyH, CGFloat earR, CGFloat botR, BOOL closed) {
    static const CGFloat k = 0.55228475;
    CGFloat e = MAX(0.0, MIN(earR, bodyH * 0.45));
    CGFloat b = MAX(0.0, MIN(botR, MIN((xR - xL) * 0.5, bodyH - e)));
    CGMutablePathRef path = CGPathCreateMutable();
    if (closed) {
        CGPathMoveToPoint(path, NULL, xL - e, 0);
        CGPathAddLineToPoint(path, NULL, xR + e, 0);
    } else {
        CGPathMoveToPoint(path, NULL, xR + e, 0);
    }
    // Right concave ear joining top bezel into right vertical side
    CGPathAddCurveToPoint(path, NULL, xR + e * (1.0 - k), 0, xR, e * (1.0 - k), xR, e);
    CGPathAddLineToPoint(path, NULL, xR, bodyH - b);
    // Bottom-right convex corner
    CGPathAddCurveToPoint(path, NULL, xR, bodyH - b * (1.0 - k), xR - b * (1.0 - k), bodyH, xR - b, bodyH);
    CGPathAddLineToPoint(path, NULL, xL + b, bodyH);
    // Bottom-left convex corner
    CGPathAddCurveToPoint(path, NULL, xL + b * (1.0 - k), bodyH, xL, bodyH - b * (1.0 - k), xL, bodyH - b);
    CGPathAddLineToPoint(path, NULL, xL, e);
    // Left concave ear flaring outward to top bezel
    CGPathAddCurveToPoint(path, NULL, xL, e * (1.0 - k), xL - e * (1.0 - k), 0, xL - e, 0);
    if (closed) CGPathCloseSubpath(path);
    return path;
}

// True arc-length point along the bottom U-contour (left side -> bottom-left arc
// -> bottom straight -> bottom-right arc -> right side) for constant-speed rim flow.
static NSPoint DDIslandRimPoint(CGFloat xL, CGFloat xR, CGFloat bodyH, CGFloat earR, CGFloat botR, CGFloat phase, NSPoint *outTangent) {
    CGFloat e = MAX(0.0, MIN(earR, bodyH * 0.45));
    CGFloat b = MAX(0.0, MIN(botR, MIN((xR - xL) * 0.5, bodyH - e)));
    CGFloat vLen = MAX(0.0, bodyH - e - b);
    CGFloat hLen = MAX(0.0, (xR - xL) - 2.0 * b);
    CGFloat arcLen = M_PI_2 * b;
    CGFloat total = 2.0 * vLen + 2.0 * arcLen + hLen;
    if (total < 1.0) {
        if (outTangent) *outTangent = NSMakePoint(1, 0);
        return NSMakePoint((xL + xR) * 0.5, bodyH);
    }
    // Ping-pong or continuous loop along the U-contour. Continuous wrap around a
    // full closed-loop parameter feels silky with zero abrupt jump at top ears.
    CGFloat u = phase - floor(phase);
    CGFloat s = u * total;
    if (s < vLen) {
        if (outTangent) *outTangent = NSMakePoint(0, 1);
        return NSMakePoint(xL, e + s);
    }
    s -= vLen;
    if (s < arcLen && b > 0.5) {
        CGFloat a = M_PI - s / b; // pi -> pi/2
        if (outTangent) *outTangent = NSMakePoint(sin(a), cos(a));
        return NSMakePoint(xL + b + b * cos(a), bodyH - b + b * sin(a));
    }
    s -= arcLen;
    if (s < hLen) {
        if (outTangent) *outTangent = NSMakePoint(1, 0);
        return NSMakePoint(xL + b + s, bodyH);
    }
    s -= hLen;
    if (s < arcLen && b > 0.5) {
        CGFloat a = M_PI_2 - s / b; // pi/2 -> 0
        if (outTangent) *outTangent = NSMakePoint(sin(a), -cos(a));
        return NSMakePoint(xR - b + b * cos(a), bodyH - b + b * sin(a));
    }
    s -= arcLen;
    if (outTangent) *outTangent = NSMakePoint(0, -1);
    return NSMakePoint(xR, MAX(e, bodyH - b - s));
}

// Always-Obsidian notch-merged Dynamic Island shell with Doudive's signature
// spectral flowing rim light (流光溢动) along the U-contour when active/focused.
// Designed for flipped coordinate space (y=0 at top edge of display).
static void DDDrawIslandShell(NSRect bounds, CGFloat xL, CGFloat xR, CGFloat bodyH, CGFloat earR, CGFloat botR,
                              CGFloat expand, CGFloat phase, CGFloat glowPower, BOOL paused, BOOL done,
                              CGFloat impact, CGFloat hitX) {
    if (xR - xL < 4 || bodyH < 4) return;
    CGContextRef cg = NSGraphicsContext.currentContext.CGContext;
    CGPathRef silhouette = DDCreateIslandPath(xL, xR, bodyH, earR, botR, YES);
    CGPathRef uStroke = DDCreateIslandPath(xL, xR, bodyH, earR, botR, NO);

    DDPalette pal = DDCurrentPalette();
    NSColor *deep = done ? DDPaletteColor(pal, DDSuccess, YES)
                         : (paused ? DDPaletteColor(pal, DDWarning, YES)
                                   : DDPaletteColor(pal, DDBrandDeep, YES));
    NSColor *bright = done ? DDPaletteColor(pal, DDSuccess, YES)
                           : (paused ? DDPaletteColor(pal, DDWarning, YES)
                                     : DDPaletteColor(pal, DDBrandLight, YES));
    NSColor *glint = done ? DDPaletteColor(pal, DDSuccess, YES)
                          : (paused ? DDPaletteColor(pal, DDWarning, YES)
                                    : DDPaletteColor(pal, DDGlint, YES));
    CGFloat power = DDUnit(glowPower);
    CGFloat rimStrength = MAX(power, impact);

    // 1. Stationary outside shadow (expanded) + soft outer spectral halo (active).
    if (expand > 0.02 || rimStrength > 0.05) {
        CGContextSaveGState(cg);
        CGMutablePathRef outside = CGPathCreateMutable();
        CGPathAddRect(outside, NULL, bounds);
        CGPathAddPath(outside, NULL, silhouette);
        CGContextAddPath(cg, outside);
        CGContextEOClip(cg);
        CGPathRelease(outside);

        if (expand > 0.02) {
            CGColorRef shadowCol = [NSColor.blackColor colorWithAlphaComponent:0.16 + 0.34 * expand].CGColor;
            CGContextSetShadowWithColor(cg, CGSizeMake(0, -(2.0 + 7.0 * expand)), 6.0 + 14.0 * expand, shadowCol);
            CGContextSetFillColorWithColor(cg, NSColor.blackColor.CGColor);
            CGContextAddPath(cg, silhouette);
            CGContextFillPath(cg);
            CGContextSetShadowWithColor(cg, CGSizeZero, 0, NULL);
        }
        if (rimStrength > 0.05) {
            NSColor *halo = DDMix(deep, bright, 0.48);
            CGFloat outerW = 3.8 + 2.4 * expand;
            CGFloat innerW = 1.8 + 0.8 * expand;
            CGContextSetStrokeColorWithColor(cg, [halo colorWithAlphaComponent:(0.14 + 0.06 * expand) * rimStrength].CGColor);
            CGContextSetLineWidth(cg, outerW);
            CGContextAddPath(cg, uStroke);
            CGContextStrokePath(cg);
            CGContextSetStrokeColorWithColor(cg, [halo colorWithAlphaComponent:(0.26 + 0.08 * expand) * rimStrength].CGColor);
            CGContextSetLineWidth(cg, innerW);
            CGContextAddPath(cg, uStroke);
            CGContextStrokePath(cg);
        }
        CGContextRestoreGState(cg);
    }

    // 2. Pure #000000 notch bezel transitioning seamlessly into deep obsidian drawer surface.
    CGContextSaveGState(cg);
    CGContextAddPath(cg, silhouette);
    CGContextClip(cg);
    static CGColorSpaceRef srgb = NULL;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB); });
    CGFloat bottomLum = 0.030 * expand;
    CGFloat comps[12] = {
        0.0, 0.0, 0.0, 1.0,
        0.0, 0.0, 0.0, 1.0,
        bottomLum, bottomLum * 1.12, bottomLum * 1.48, 1.0
    };
    CGFloat locs[3] = {0.0, expand > 0.05 ? 0.22 : 0.90, 1.0};
    CGGradientRef bg = CGGradientCreateWithColorComponents(srgb, comps, locs, 3);
    if (bg) {
        CGContextDrawLinearGradient(cg, bg, CGPointMake(0, 0), CGPointMake(0, bodyH), 0);
        CGGradientRelease(bg);
    } else {
        CGContextSetFillColorWithColor(cg, NSColor.blackColor.CGColor);
        CGContextFillRect(cg, bounds);
    }

    // 3. Concentrated inside-obsidian flowing edge sheen (matches classic Doudive DDEdgeLight).
    NSPoint tan1 = NSMakePoint(1, 0), tan2 = NSMakePoint(1, 0);
    NSPoint p1 = DDIslandRimPoint(xL, xR, bodyH, earR, botR, phase, &tan1);
    NSPoint p2 = DDIslandRimPoint(xL, xR, bodyH, earR, botR, phase + 0.5, &tan2);
    if (power > 0.08) {
        CGContextSaveGState(cg);
        CGContextTranslateCTM(cg, p1.x, p1.y);
        CGContextRotateCTM(cg, atan2(tan1.y, tan1.x));
        DDGlow(NSZeroPoint, 54.0, 13.0, bright, 0.48 * power);
        DDGlow(NSZeroPoint, 20.0, 6.0, glint, 0.34 * power);
        CGContextRestoreGState(cg);

        CGContextSaveGState(cg);
        CGContextTranslateCTM(cg, p2.x, p2.y);
        CGContextRotateCTM(cg, atan2(tan2.y, tan2.x));
        DDGlow(NSZeroPoint, 42.0, 11.0, deep, 0.38 * power);
        CGContextRestoreGState(cg);
    }
    if (impact > 0.01) {
        DDGlow(NSMakePoint(hitX > 0 ? hitX : (xL + xR) * 0.5, bodyH), 30.0 + impact * 68.0, 14.0, bright, impact * 0.76);
    }
    CGContextRestoreGState(cg);

    // 4. Crisp inner specular hairline along U-contour (never over the top screen bezel).
    CGContextSaveGState(cg);
    CGContextAddPath(cg, silhouette);
    CGContextClip(cg);
    CGFloat hairlineAlpha = 0.075 + 0.045 * expand;
    CGContextSetStrokeColorWithColor(cg, [NSColor.whiteColor colorWithAlphaComponent:hairlineAlpha].CGColor);
    CGContextSetLineWidth(cg, 1.4);
    CGContextAddPath(cg, uStroke);
    CGContextStrokePath(cg);

    // 5. Crisp luminous U-contour base stroke + dual orbiting spectral flowing comets!
    if (rimStrength > 0.05) {
        CGFloat rimAlpha = MIN(1.0, 0.36 + 0.58 * rimStrength);
        NSColor *rimCol = DDMix(deep, bright, 0.55);
        CGContextAddPath(cg, uStroke);
        CGContextSetLineWidth(cg, 2.0);
        CGContextSetStrokeColorWithColor(cg, [rimCol colorWithAlphaComponent:rimAlpha].CGColor);
        CGContextStrokePath(cg);

        CGContextSaveGState(cg);
        CGContextAddPath(cg, uStroke);
        CGContextSetLineWidth(cg, 2.2);
        CGContextReplacePathWithStrokedPath(cg);
        CGContextClip(cg);
        // Primary bright flowing comet (glint + pure white core)
        DDGlow(p1, 86.0, 52.0, bright, 0.92 * rimStrength);
        DDGlow(p1, 24.0, 20.0, NSColor.whiteColor, 0.98 * rimStrength);
        // Counter-phase softer accent wave for rich continuous shimmer
        DDGlow(p2, 68.0, 40.0, glint, 0.62 * rimStrength);
        CGContextRestoreGState(cg);
    }
    CGContextRestoreGState(cg);

    CGPathRelease(silhouette);
    CGPathRelease(uStroke);
}
