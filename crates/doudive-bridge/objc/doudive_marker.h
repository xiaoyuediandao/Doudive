#pragma once
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import "doudive_theme.h"

#ifndef DD_PRESENT_MARKER_WINDOW
#define DD_PRESENT_MARKER_WINDOW(window) [(window) orderFrontRegardless]
#endif

// All three entry points use flipped, display-local *points*. Keep the
// numeric values in sync with presentation::MarkerStyle at the FFI boundary.
typedef NS_ENUM(NSInteger, DDGuideStyle) {
    DDGuideFrame, DDGuideArrow, DDGuideCircle, DDGuideBoth, DDGuideCheck, DDGuideFrameArrow
};

// Main thread only. Retire coordinates from the old desktop, not answer cards.
void DDSkydiveRetireSpatialMarks(void);

static const int64_t DDMarkerLifetime = 12 * NSEC_PER_SEC;
typedef struct { CGPoint tail, tip; } DDMarkerLeader;

static inline NSColor *DDMarkerRed(void) {
    return [NSColor colorWithSRGBRed:0.90 green:0.24 blue:0.27 alpha:1.0];
}

static inline BOOL DDMarkerHasArrow(DDGuideStyle style) {
    return style==DDGuideArrow || style==DDGuideBoth || style==DDGuideFrameArrow;
}

// Choose a short approach outside the target, never from the screen origin.
// Only the final segment points at the label. Prefer free space over a
// particular orientation, and shorten the shaft before leaving the display.
static inline DDMarkerLeader DDMarkerPlace(CGRect screen, CGRect target, NSArray<NSValue *> *avoid) {
    static const CGPoint sides[] = {{-1,0},{1,0},{0,-1},{0,1}};
    CGFloat best = CGFLOAT_MAX;
    DDMarkerLeader result = {CGPointZero,CGPointZero};
    CGPoint middle = CGPointMake(CGRectGetMidX(target),CGRectGetMidY(target));
    CGRect safe = CGRectInset(screen, 8, 8);
    for (int side=0;side<4;side++) {
        CGPoint d=sides[side];
        CGPoint tip=CGPointMake(middle.x+d.x*(target.size.width*.5+6),
                                middle.y+d.y*(target.size.height*.5+6));
        if (!CGRectContainsPoint(safe,tip)) continue;
        for (int i=0;i<6;i++) {
            CGFloat length=i<3?78:46;
            CGFloat slope=i%3==0?-.32:(i%3==1?0:.32);
            CGPoint tail=CGPointMake(tip.x+length*(d.x+fabs(d.y)*slope),
                                     tip.y+length*(d.y+fabs(d.x)*slope));
            if (!CGRectContainsPoint(safe,tail)) continue;
            CGFloat cost=side+i*.4+(i>=3?6:0);
            for (NSValue *value in avoid) {
                CGRect r=value.rectValue;
                // Ignore containers around the target and duplicate labels.
                if (CGRectContainsPoint(r,middle) || CGRectIsEmpty(r)) continue;
                r=CGRectInset(r,-6,-6);
                for (int n=1;n<=8;n++) {
                    CGFloat p=n/8.0;
                    if (CGRectContainsPoint(r,CGPointMake(tip.x+(tail.x-tip.x)*p,tip.y+(tail.y-tip.y)*p))) cost+=12;
                }
                if (cost>=best) break;
            }
            if (cost<best) {
                best=cost;
                result=(DDMarkerLeader){tail,tip};
                if (!cost) return result;
            }
        }
    }
    if (best==CGFLOAT_MAX) {
        // Very large surfaces can reach every screen edge. Keep the pointer
        // on screen, indicating the surface from its interior.
        CGPoint tip=CGPointMake(MAX(CGRectGetMinX(safe)+8,MIN(middle.x,CGRectGetMaxX(safe)-8)),
                                MAX(CGRectGetMinY(safe)+8,MIN(middle.y,CGRectGetMaxY(safe)-8)));
        result=(DDMarkerLeader){CGPointMake(tip.x+(tip.x<CGRectGetMidX(screen)?1:-1)*MIN(58,screen.size.width*.35),tip.y),tip};
    }
    return result;
}

// The head follows the tangent at the end of a curved path. Drawing both
// wings as one join keeps a crisp tip even over a busy or dark screenshot.
static inline void DDMarkerArrowhead(CGMutablePathRef path, CGPoint tip, double backAngle, CGFloat length) {
    CGPathMoveToPoint(path,NULL,tip.x+length*cos(backAngle+.49),tip.y+length*sin(backAngle+.49));
    CGPathAddLineToPoint(path,NULL,tip.x,tip.y);
    CGPathAddLineToPoint(path,NULL,tip.x+length*cos(backAngle-.49),tip.y+length*sin(backAngle-.49));
}

// Use the actual outline for the leader's endpoint as well as the stroke.
// A circle around a compact icon must contain its corners. On a long label,
// a gently squared oval clears the first/last glyphs without touching the next line.
static inline CGRect DDMarkerOutline(CGRect target, DDGuideStyle style) {
    if (style==DDGuideArrow) return target;
    if (style==DDGuideFrame || style==DDGuideFrameArrow || style==DDGuideCheck) return CGRectInset(target,-5,-5);
    CGFloat w=target.size.width,h=target.size.height;
    if (w>h*1.55 || h>w*1.55) {
        CGFloat extra=MIN(24,MAX(10,MAX(w,h)*.14+5));
        return CGRectInset(target,w>h?-extra:-5.5,h>w?-extra:-5.5);
    }
    CGFloat r=MAX(16,hypot(w,h)*.5+5.5);
    return CGRectMake(CGRectGetMidX(target)-r,CGRectGetMidY(target)-r,2*r,2*r);
}

static inline void DDMarkerAddOval(CGMutablePathRef path,CGRect box) {
    CGFloat x=CGRectGetMidX(box),y=CGRectGetMidY(box),a=box.size.width*.5,b=box.size.height*.5;
    if (fabs(a-b)<.5) {
        CGPathAddEllipseInRect(path,NULL,box);
        return;
    }
    CGFloat k=.79;
    CGPathMoveToPoint(path,NULL,x,y-b);
    CGPathAddCurveToPoint(path,NULL,x+a*k,y-b,x+a,y-b*k,x+a,y);
    CGPathAddCurveToPoint(path,NULL,x+a,y+b*k,x+a*k,y+b,x,y+b);
    CGPathAddCurveToPoint(path,NULL,x-a*k,y+b,x-a,y+b*k,x-a,y);
    CGPathAddCurveToPoint(path,NULL,x-a,y-b*k,x-a*k,y-b,x,y-b);
    CGPathCloseSubpath(path);
}

static inline CGPathRef DDMarkerCreatePath(CGRect target, DDGuideStyle style, DDMarkerLeader leader) CF_RETURNS_RETAINED {
    CGMutablePathRef path=CGPathCreateMutable();
    if (style!=DDGuideArrow) {
        CGRect box=DDMarkerOutline(target,style);
        if (style==DDGuideCircle || style==DDGuideBoth) {
            DDMarkerAddOval(path,box);
        } else {
            CGFloat r=MIN(10,MIN(box.size.width,box.size.height)*.24);
            CGPathAddRoundedRect(path,NULL,box,r,r);
        }
    }
    if (DDMarkerHasArrow(style)) {
        CGPoint a=leader.tail,b=leader.tip;
        CGFloat dx=b.x-a.x, dy=b.y-a.y;
        CGPoint c=CGPointMake(a.x+dx*.48+dy*.11,a.y+dy*.48-dx*.11);
        CGPathMoveToPoint(path,NULL,a.x,a.y);
        CGPathAddQuadCurveToPoint(path,NULL,c.x,c.y,b.x,b.y);
        DDMarkerArrowhead(path,b,atan2(c.y-b.y,c.x-b.x),15);
    }
    return path;
}

// Consistent separation on dark art, light documents and mixed backgrounds.
// Animate opacity, never the arrow tip or the target position.
static inline NSArray<CAShapeLayer *> *DDMarkerLayers(CGRect bounds, CGPathRef path,
        NSColor *ink, CGFloat width, CFTimeInterval delay) {
    NSMutableArray *layers=[NSMutableArray arrayWithCapacity:2];
    for (int i=0;i<2;i++) {
        CAShapeLayer *s=[CAShapeLayer layer];
        s.frame=bounds;
        s.path=path;
        s.name=i?@"marker":@"marker_edge";
        s.fillColor=NSColor.clearColor.CGColor;
        s.strokeColor=(i?ink:[NSColor.whiteColor colorWithAlphaComponent:.94]).CGColor;
        s.lineWidth=width+(i?0:2.3);
        s.lineJoin=kCALineJoinRound;
        s.lineCap=kCALineCapRound;
        if (!i) {
            s.shadowColor=NSColor.blackColor.CGColor;
            s.shadowOpacity=.18;
            s.shadowRadius=2;
            s.shadowOffset=CGSizeMake(0,1);
        }
        if (!DDReducedMotion()) {
            CABasicAnimation *fade=[CABasicAnimation animationWithKeyPath:@"opacity"];
            fade.fromValue=@0;
            fade.toValue=@1;
            fade.duration=.13;
            fade.beginTime=CACurrentMediaTime()+delay;
            fade.fillMode=kCAFillModeBackwards;
            [s addAnimation:fade forKey:@"markerAppear"];
        }
        [layers addObject:s];
    }
    return layers;
}
