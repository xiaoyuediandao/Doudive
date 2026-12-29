#pragma once
#import <AppKit/AppKit.h>

@interface DDInkView : NSView
@property (nonatomic, assign) BOOL darkBackdrop;
@property (nonatomic, assign) BOOL userDrawingEnabled;
@property (nonatomic, copy) NSString *userTool;
@property (nonatomic, copy) NSString *userColorHex;
@property (nonatomic, copy) void (^onFeedback)(NSString *message);
@property (nonatomic, copy) void (^onUserStrokeFinished)(void);

// Applies a parsed `screen_ink` command dictionary (coordinates in local top-left view space,
// or normalized [0..1000] when `normalizedCoords` is YES).
- (NSUInteger)applyInkPayload:(NSDictionary *)payload normalizedCoords:(BOOL)normalizedCoords;
- (void)clearAllInk:(BOOL)notify;
- (void)eraseClusterContainingPoint:(NSPoint)localPt;
- (NSUInteger)strokeCount;
- (NSImage *)renderCompositeImageWithBackdrop:(NSImage *)backdrop;
@end

// Lookup a named whiteboard/camera DDInkView by canvas_id (returns nil for desktop overlay).
DDInkView *DDCanvasWindowFindInkView(NSString *canvasId);
DDInkView *DDCameraStageFindInkView(NSString *canvasId);
void DDInkEmitFeedback(NSString *message);
