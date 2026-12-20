#pragma once
#import <AppKit/AppKit.h>

// The nearest clear rectangle of a fixed size is either at the desired
// origin or flush with an obstacle. Sweep those x positions. At each x,
// the y-sorted obstacles leave a set of free vertical intervals.
// Called only if the preferred positions are obstructed, never per frame.
static NSRect DDNearestFreeRect(NSRect usable, NSRect preferred, NSArray<NSValue *> *avoid) {
    CGFloat w = NSWidth(preferred), h = NSHeight(preferred);
    if (NSWidth(usable) < w || NSHeight(usable) < h) return NSZeroRect;
    NSMutableData *storage = [NSMutableData dataWithLength:avoid.count * sizeof(NSRect)];
    NSRect *rects = storage.mutableBytes;
    NSUInteger n = 0;
    for (NSValue *value in avoid) {
        NSRect rect = NSIntersectionRect(usable, value.rectValue);
        if (!NSIsEmptyRect(rect)) rects[n++] = rect;
    }
    if (n > 1) qsort_b(rects, n, sizeof(NSRect), ^int(const void *a, const void *b) {
        CGFloat y = NSMinY(*(const NSRect *)a), other = NSMinY(*(const NSRect *)b);
        return (y > other) - (y < other);
    });
    CGFloat px = NSMinX(preferred), py = NSMinY(preferred);
    CGFloat best = CGFLOAT_MAX;
    NSRect found = NSZeroRect;
    for (NSUInteger i = 0; i <= 2*n; i++) {
        CGFloat x = i == 0 ? MAX(NSMinX(usable), MIN(px, NSMaxX(usable)-w)) :
                    i%2 ? NSMinX(rects[i/2])-w : NSMaxX(rects[i/2-1]);
        CGFloat dx = x-px;
        if (x < NSMinX(usable) || x+w > NSMaxX(usable) || dx*dx >= best) continue;
        CGFloat low = NSMinY(usable);
        for (NSUInteger j = 0; j <= n; j++) {
            if (j < n && (NSMaxX(rects[j]) <= x || NSMinX(rects[j]) >= x+w)) continue;
            CGFloat high = (j == n ? NSMaxY(usable) : NSMinY(rects[j])) - h;
            if (low <= high) {
                CGFloat y = MAX(low, MIN(py, high)), dy = y-py;
                if (dx*dx+dy*dy < best) {
                    found = NSMakeRect(x,y,w,h);
                    best = dx*dx+dy*dy;
                }
                if (high >= py) break;
            }
            if (j < n) low = MAX(low, NSMaxY(rects[j]));
            if (low+h > NSMaxY(usable)) break;
        }
    }
    return found;
}
