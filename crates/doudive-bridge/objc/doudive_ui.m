#import "doudive_bridge.h"
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#import <QuartzCore/QuartzCore.h>
#import <math.h>
#import <os/lock.h>
#import <stdatomic.h>
#import <time.h>
#import <unistd.h>
#import <errno.h>
#import <fcntl.h>
#import <sys/stat.h>
#import "doudive_style.h"
#import "doudive_glass.h"

// Atomic UI visibility & geometry caches to keep hot worker threads off the AppKit main queue.
static _Atomic(bool) gRuntimeLogging = false;
static _Atomic(bool) gUIInitialized = false;
static _Atomic(bool) gSettingsVisible = false;
static _Atomic(bool) gLogFlushScheduled = false;
static os_unfair_lock gLogLock = OS_UNFAIR_LOCK_INIT;
static NSMutableString *gPendingLog = nil;
static NSMutableArray<NSString *> *gLogEntries = nil;

static _Atomic(int32_t) gPassThroughUsers = 0;
static _Atomic(bool) gPassThroughState = false;

typedef struct {
    BOOL visible;
    BOOL focused;
    CGRect panelRect;
    CGRect indicatorRect;
    CGRect answerRect;
} DDPillGeometryCache;
static os_unfair_lock gPillBoundsLock = OS_UNFAIR_LOCK_INIT;
static DDPillGeometryCache gPillCache = {0};

static void DDUpdatePillGeometryCacheWithAnswer(NSWindow *panel, NSWindow *indicator, NSWindow *answerPanel, BOOL focused) {
    if (!panel) return;
    NSScreen *primary = NSScreen.screens.firstObject ?: NSScreen.mainScreen;
    CGFloat top = primary ? NSMaxY(primary.frame) : 0;
    NSRect pf = panel.frame;
    CGRect cgPanel = CGRectMake(NSMinX(pf), top - NSMaxY(pf), NSWidth(pf), NSHeight(pf));
    CGRect cgInd = CGRectZero;
    if (indicator && indicator.isVisible) {
        NSRect inf = indicator.frame;
        cgInd = CGRectMake(NSMinX(inf), top - NSMaxY(inf), NSWidth(inf), NSHeight(inf));
    }
    CGRect cgAns = CGRectZero;
    if (answerPanel && answerPanel.isVisible) {
        NSRect af = answerPanel.frame;
        cgAns = CGRectMake(NSMinX(af), top - NSMaxY(af), NSWidth(af), NSHeight(af));
    }
    os_unfair_lock_lock(&gPillBoundsLock);
    gPillCache.visible = panel.isVisible || (answerPanel && answerPanel.isVisible);
    gPillCache.focused = focused || panel.isKeyWindow;
    gPillCache.panelRect = cgPanel;
    gPillCache.indicatorRect = cgInd;
    gPillCache.answerRect = cgAns;
    os_unfair_lock_unlock(&gPillBoundsLock);
}

static void DDUpdatePillGeometryCache(NSWindow *panel, NSWindow *indicator, BOOL focused) {
    DDUpdatePillGeometryCacheWithAnswer(panel, indicator, nil, focused);
}

static DoudiveCallbacks gCallbacks = {0};
// The event tap and the keyboard sender must see the actual registration,
// not the user's requested key when Carbon declined a global shortcut.
static atomic_uint_fast64_t gActiveShortcuts=0;
uint64_t doudive_registered_shortcuts(void){return atomic_load(&gActiveShortcuts);}
static NSString *DDShortcutName(NSEventModifierFlags mods,BOOL voice) {
    if(!mods)return @"关闭";
    NSMutableString *key=[NSMutableString string];
    if(mods & NSEventModifierFlagControl)[key appendString:@"⌃"];
    if(mods & NSEventModifierFlagOption)[key appendString:@"⌥"];
    if(mods & NSEventModifierFlagShift)[key appendString:@"⇧"];
    if(mods & NSEventModifierFlagCommand)[key appendString:@"⌘"];
    [key appendString:voice?@"D":@" 空格"];
    return key;
}
static NSString *DDVoiceToolTip(BOOL armed) {
    NSString *label=armed?@"关闭麦克风":@"开启语音并共享屏幕";
    uint32_t flags=(uint32_t)doudive_registered_shortcuts();
    return flags?[NSString stringWithFormat:@"%@（%@）",label,DDShortcutName(flags,YES)]:label;
}

DoudiveCallbacks doudive_get_callbacks(void) {
    return gCallbacks;
}

/// Helper: wraps `contentView` inside genuine macOS 26/27 `NSGlassEffectView` (Liquid Glass)
/// via shared `doudive_glass.h`, with clean 9-slice fallback on macOS 14/15.
static NSView *makeLiquidGlassContainer(NSRect frame, CGFloat cornerRadius, BOOL interactive, NSView *contentView) {
    return DDMakeLiquidGlassContainer(frame, cornerRadius, interactive, contentView, NO);
}

// Flipped transparent host mounted inside a single-layer NSGlassEffectView card.
// Tracks hover to reveal subtle top-right micro-actions identically across all floating cards.
@interface DDGlassCardHost : DDPane
@property(nonatomic, strong) NSTrackingArea *cardHoverArea;
@property(nonatomic, copy) void (^onHoverChanged)(BOOL hovering);
@end
@implementation DDGlassCardHost
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.cardHoverArea) [self removeTrackingArea:self.cardHoverArea];
    self.cardHoverArea = [[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:(NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect)
        owner:self userInfo:nil];
    [self addTrackingArea:self.cardHoverArea];
}
- (void)mouseEntered:(NSEvent *)event {
    (void)event;
    if (self.onHoverChanged) self.onHoverChanged(YES);
}
- (void)mouseExited:(NSEvent *)event {
    (void)event;
    if (self.onHoverChanged) self.onHoverChanged(NO);
}
@end

// Native NSButtons retain keyboard navigation, focus rings, hit testing and
// accessibility. Styled as translucent Apple Liquid Glass pill rows.
@interface DDBriefChoice : DDButton
@property(nonatomic, copy) NSString *optionID;
@property(nonatomic) NSInteger ordinal;
@end
@implementation DDBriefChoice
- (void)drawRect:(NSRect)dirty {
    (void)dirty;
    BOOL dark = DDDark(self.effectiveAppearance);
    BOOL pressed = self.enabled && self.highlighted;
    BOOL hovered = self.enabled && self.hovering;
    NSRect r = NSInsetRect(self.bounds, 0.5, 0.5);
    NSBezierPath *back = [NSBezierPath bezierPathWithRoundedRect:r xRadius:12.0 yRadius:12.0];
    NSColor *fill;
    NSColor *stroke;
    if (pressed) {
        fill = [DDAccent() colorWithAlphaComponent:dark ? 0.28 : 0.18];
        stroke = [DDAccent() colorWithAlphaComponent:0.65];
    } else if (hovered) {
        fill = [DDAccent() colorWithAlphaComponent:dark ? 0.18 : 0.11];
        stroke = [DDAccent() colorWithAlphaComponent:0.45];
    } else {
        fill = dark
            ? [NSColor.whiteColor colorWithAlphaComponent:0.09]
            : [NSColor.whiteColor colorWithAlphaComponent:0.46];
        stroke = dark
            ? [NSColor.whiteColor colorWithAlphaComponent:0.15]
            : [NSColor.blackColor colorWithAlphaComponent:0.09];
    }
    [fill setFill];
    [back fill];
    [stroke setStroke];
    back.lineWidth = 0.8;
    [back stroke];

    CGFloat h = NSHeight(self.bounds), w = NSWidth(self.bounds);
    NSColor *ink = dark
        ? [NSColor colorWithSRGBRed:0.97 green:0.98 blue:1.00 alpha:0.96]
        : [NSColor colorWithSRGBRed:0.08 green:0.09 blue:0.12 alpha:0.95];
    NSColor *chevCol = dark
        ? [NSColor colorWithSRGBRed:0.80 green:0.84 blue:0.90 alpha:0.65]
        : [NSColor colorWithSRGBRed:0.32 green:0.36 blue:0.44 alpha:0.65];
    NSFont *font = self.font ?: [NSFont systemFontOfSize:14.0 weight:NSFontWeightMedium];
    NSMutableParagraphStyle *style = [NSMutableParagraphStyle new];
    style.lineBreakMode = NSLineBreakByTruncatingMiddle;
    CGFloat line = ceil(font.ascender - font.descender + font.leading);
    [self.title drawInRect:NSMakeRect(44, round((h - line) * 0.5), MAX(20.0, w - 74.0), line + 2.0)
        withAttributes:@{NSFontAttributeName: font, NSForegroundColorAttributeName: ink, NSParagraphStyleAttributeName: style}];

    NSRect badge = NSMakeRect(12, round((h - 22.0) * 0.5), 22.0, 22.0);
    [DDColor(DDAccentFill) setFill];
    [[NSBezierPath bezierPathWithOvalInRect:badge] fill];
    NSString *num = [NSString stringWithFormat:@"%ld", (long)self.ordinal];
    NSDictionary *attrs = @{
        NSFontAttributeName: [NSFont monospacedDigitSystemFontOfSize:11.5 weight:NSFontWeightSemibold],
        NSForegroundColorAttributeName: DDColor(DDOnAccent)
    };
    NSSize size = [num sizeWithAttributes:attrs];
    [num drawAtPoint:NSMakePoint(round(NSMidX(badge) - size.width * 0.5), round(NSMidY(badge) - size.height * 0.5))
      withAttributes:attrs];

    NSImage *chev = DDSymbol(@"chevron.right", 11.5, NSFontWeightSemibold);
    if (chev) {
        NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration configurationWithHierarchicalColor:chevCol];
        NSImage *tinted = [chev imageWithSymbolConfiguration:cfg] ?: chev;
        NSSize cs = tinted.size;
        [tinted drawInRect:NSMakeRect(w - 22.0, round((h - cs.height) * 0.5), cs.width, cs.height)
                  fromRect:NSZeroRect
                 operation:NSCompositingOperationSourceOver
                  fraction:1.0
            respectFlipped:YES
                     hints:nil];
    }
}
@end

@interface DoudiveFloatingPanel : NSPanel
@property(nonatomic) BOOL yieldingKeyboard;
@property(nonatomic) BOOL allowMenuBarOverlap;
@property(nonatomic,copy) void (^geometryDidChange)(void);
@end
@implementation DoudiveFloatingPanel
// Giving the target app the keyboard is a state, not a one-run-loop
// delay. Reordering a floating panel after Return must not restore
// its editor. The Dock, shortcut, VoiceOver or a new click can take it.
- (BOOL)canBecomeKeyWindow {
    if (!self.yieldingKeyboard) return YES;
    NSEvent *event=NSApp.currentEvent;
    return event.window==self && event.type==NSEventTypeLeftMouseDown;
}
- (void)makeKeyAndOrderFront:(id)sender {
    self.yieldingKeyboard=NO;
    [super makeKeyAndOrderFront:sender];
    if (self.geometryDidChange) self.geometryDidChange();
}
- (void)orderFrontRegardless {
    [super orderFrontRegardless];
    if (self.geometryDidChange) self.geometryDidChange();
}
- (void)orderFront:(id)sender {
    [super orderFront:sender];
    if (self.geometryDidChange) self.geometryDidChange();
}
- (void)orderOut:(id)sender {
    [super orderOut:sender];
    if (self.geometryDidChange) self.geometryDidChange();
}
- (void)sendEvent:(NSEvent *)event {
    // A new click always wins, even during a handoff.
    if (event.type==NSEventTypeLeftMouseDown) self.yieldingKeyboard=NO;
    [super sendEvent:event];
}
- (BOOL)canBecomeMainWindow { return NO; }
- (NSRect)constrainFrameRect:(NSRect)frameRect toScreen:(NSScreen *)screen {
    if (self.allowMenuBarOverlap || self.level >= NSMainMenuWindowLevel) return frameRect;
    return [super constrainFrameRect:frameRect toScreen:screen];
}
@end

#import "doudive_command.h"
#import "doudive_flight.h"
#import "doudive_appearance.h"
#import "doudive_permissions.h"

#ifdef DOUDIVE_SPARKLE
#import <Sparkle/Sparkle.h>
@interface DoudiveUIController : NSObject <NSApplicationDelegate, NSTextViewDelegate, NSTextFieldDelegate, SPUUpdaterDelegate>
@property(nonatomic,strong) SPUStandardUpdaterController *updates;
#else
@interface DoudiveUIController : NSObject <NSApplicationDelegate, NSTextViewDelegate, NSTextFieldDelegate>
#endif
@property (nonatomic, strong) NSStatusItem *statusItem;
@property (nonatomic, strong) NSSecureTextField *realtimeKeyField;
@property (nonatomic, strong) NSTextField *realtimeLabel;

@property (nonatomic, strong) DoudiveFloatingPanel *floatingPanel;
@property (nonatomic,strong) DDCommandBar *bar;
@property (nonatomic,strong) NSRunningApplication *lastExternalApp;
@property (nonatomic,strong) DDDockFlight *flight;
@property (nonatomic,strong) DDPermissionIntro *intro;
@property (nonatomic) BOOL initialPermissionsReceived;
@property (nonatomic,strong) NSMenuItem *modeMenu;
@property (nonatomic,strong) NSMenuItem *doubaoTurboMenuItem;
@property (nonatomic,strong) NSMenuItem *doubaoFastMenuItem;
@property (nonatomic,strong) NSMenuItem *arkFastMenuItem;
@property (nonatomic,strong) NSMenuItem *ecoModeMenuItem;
@property (nonatomic,strong) NSMenuItem *fullModeMenuItem;
@property (nonatomic,strong) NSMenuItem *fastTierMenuItem;
@property (nonatomic,strong) NSMenuItem *voiceReplyMenuItem;
@property (nonatomic,strong) NSMenuItem *modelMenu;
@property (nonatomic, strong) DoudiveFloatingPanel *answerPanel;
@property (nonatomic, strong) NSTextView *answerTextView;
@property (nonatomic, strong) NSScrollView *answerScrollView;
@property (nonatomic, strong) NSTextField *answerTitleLabel;
@property (nonatomic, strong) DDPane *briefControls;
@property (nonatomic, copy) NSArray<NSButton *> *briefButtons;
@property (nonatomic, strong) NSButton *applySelection;
@property (nonatomic, copy) NSDictionary *briefActionContext;
@property (nonatomic, strong) DDPane *answerBodyPane;
@property (nonatomic, strong) NSView *answerGlassView;
@property (nonatomic, strong) NSView *answerHeaderDivider;
@property (nonatomic, strong) NSImageView *answerHeaderBadge;
@property (nonatomic, strong) NSButton *answerCopyBtn;
@property (nonatomic, strong) NSButton *answerCloseBtn;
@property (nonatomic, copy) NSString *currentBriefId;
@property (nonatomic, copy) NSString *lastBriefJson;
@property (nonatomic, copy) NSString *briefBoundBundleId;
@property (nonatomic, copy) NSString *briefAnchor;
@property (nonatomic) uint64_t briefSessionGen;
@property (nonatomic) uint64_t briefDisplayRev;
@property (nonatomic) BOOL briefPersistent;
@property (nonatomic) BOOL briefCollapsedByUser;
@property (nonatomic) BOOL briefSnapshotCollapsed;
@property (nonatomic) BOOL briefHiddenByAppSwitch;
@property (nonatomic, strong) id briefAppSwitchObserver;
@property (nonatomic, copy) NSString *lastAnswer;
@property (nonatomic) NSUInteger answerVersion;
@property (nonatomic, strong) DoudiveFloatingPanel *confirmPanel;
@property (nonatomic, strong) NSTextField *confirmLabel;
@property (nonatomic, strong) NSTimer *confirmTimer;
@property (nonatomic, assign) int32_t confirmRemaining;
@property (nonatomic, assign) uint64_t confirmationID;
@property (nonatomic, assign) NSTimeInterval confirmationTime;
@property (nonatomic, strong) NSTextField *confirmTitle;
@property (nonatomic, strong) NSTextField *confirmTimerLabel;
@property (nonatomic, strong) NSButton *confirmAction;

// Separate clean native macOS Settings & Telemetry Window (Cmd+, or Menu/Gear)
@property (nonatomic, strong) NSWindow *settingsWindow;
@property (nonatomic, strong) NSTabView *tabs;
@property (nonatomic, strong) NSTextField *telemetryLabel;
@property (nonatomic, strong) NSSegmentedControl *logFilterSeg;
@property (nonatomic, strong) NSTextField *logMetaLabel;
@property (nonatomic, strong) NSTextView *logView;
@property (nonatomic, strong) NSTextField *emptyLogLabel;
@property (nonatomic, strong) NSView *answerProgressFill;
@property (nonatomic, strong) NSTimer *answerProgressTimer;
@property (nonatomic, assign) double answerAutoHideTotal;
@property (nonatomic, assign) double answerAutoHideRemaining;
@property (nonatomic, strong) NSSecureTextField *apiKeyField;
@property (nonatomic, strong) NSSegmentedControl *backendSeg;
@property (nonatomic, strong) NSPopUpButton *modelPopup;
@property (nonatomic, copy) NSArray<NSDictionary *> *modelPresets;
@property (nonatomic, copy) NSArray<NSDictionary *> *arkPresets;
@property (nonatomic, copy) NSArray<NSDictionary *> *openaiPresets;
@property (nonatomic, copy) NSArray<NSDictionary *> *geminiPresets;
@property (nonatomic, copy) NSString *currentModelId;
@property (nonatomic, copy) NSString *arkModelId;
@property (nonatomic, copy) NSString *openaiModelId;
@property (nonatomic, copy) NSString *geminiModelId;
@property (nonatomic, copy) NSString *defaultModelId;
@property (nonatomic, strong) NSTextField *providerKeyTitle;
@property (nonatomic, strong) NSTextField *openaiBaseUrlLabel;
@property (nonatomic, strong) NSTextField *openaiBaseUrlField;
@property (nonatomic, copy) NSString *arkStatusText;
@property (nonatomic, copy) NSString *openaiStatusText;
@property (nonatomic, copy) NSString *geminiStatusText;
@property (nonatomic, assign) BOOL haveOpenAi;
@property (nonatomic, assign) BOOL haveGemini;
@property (nonatomic) BOOL supportsRecovery;
@property (nonatomic, strong) DDToggle *recoveryCheck;
@property (nonatomic, strong) NSTextField *recoveryDetail;
@property (nonatomic, strong) NSSegmentedControl *modelSpeedSeg;
@property (nonatomic, strong) NSSegmentedControl *actionSpeedSeg;
@property (nonatomic, strong) NSSegmentedControl *cursorModeSeg;
@property (nonatomic, strong) NSSegmentedControl *captureModeSeg;
@property (nonatomic,strong) DDToggle *sysOneCheck;
@property (nonatomic,strong) DDToggle *completionCheck;
@property (nonatomic,strong) DDToggle *voiceReplyCheck;
@property (nonatomic,strong) DDToggle *docCheck;
@property (nonatomic,strong) NSArray<DDNavButton*> *navItems;
@property (nonatomic,strong) NSSegmentedControl *appearanceMode;
@property (nonatomic,strong) NSSegmentedControl *barStyleSeg;
@property (nonatomic,strong) NSMenuItem *barStyleMenuItem;
@property (nonatomic,strong) DDPreviewBackdrop *preview;
@property (nonatomic,strong) NSButton *previewButton;
@property (nonatomic,strong) NSArray<DDPaletteButton *> *paletteButtons;
@property (nonatomic,strong) NSArray<NSButton*> *permissionButtons;
@property(nonatomic,strong) NSPopUpButton *voiceKey,*panelKey;
@property(nonatomic,strong) NSTextField *voiceKeyStatus,*panelKeyStatus;
@property(nonatomic,strong) NSMenuItem *mainVoiceItem,*statusVoiceItem,*statusPanelItem;
@property (nonatomic,strong) NSPopUpButton *modePicker;
@property (nonatomic,strong) NSTextField *modeExplanation;
@property (nonatomic,strong) NSTextField *arkKeyLabel;
@property (nonatomic,strong) NSTextField *modelHelp;
@property (nonatomic,strong) NSTextField *connectionStatus;
@property (nonatomic,strong) NSTextField *readyLabel;
@property (nonatomic,strong) NSImageView *readyDot;
@property (nonatomic,strong) NSButton *testConnectionButton;
@property (nonatomic,strong) NSTextField *speechStatus;
@property (nonatomic,strong) NSTextField *modelStatus;
@property (nonatomic,assign) BOOL haveArk;
@property (nonatomic,assign) BOOL haveVoice;
@property (nonatomic,assign) BOOL canSee;
@property (nonatomic,assign) BOOL canAct;
@property (nonatomic,assign) BOOL canMonitor;
@property (nonatomic,assign) BOOL canHear;
@property (nonatomic, strong) DDToggle *axCheck;
@property (nonatomic, strong) DDToggle *realtimeCheck;
@property (nonatomic, strong) DDToggle *parallelSpeechCheck;
@property (nonatomic, strong) DDToggle *wakeCheck;
@property (nonatomic, strong) DDToggle *sharedMicCheck;
@property (nonatomic, strong) DDToggle *autoMemoryCheck;
@property (nonatomic, strong) NSTextView *customPromptView;
@property (nonatomic, strong) NSTextField *memoryAddField;
@property (nonatomic, strong) NSTextField *memoryCountLabel;
@property (nonatomic, strong) NSTextField *emptyMemoryLabel;
@property (nonatomic, strong) NSScrollView *memoryListScroll;
@property (nonatomic, strong) DDPane *memoryListContainer;
@property (nonatomic, copy) NSArray<NSDictionary *> *memoryEntries;
@property (nonatomic, assign) BOOL enableOpenAiLive;
@property (nonatomic, assign) BOOL abFastTier;
@property (nonatomic, assign) BOOL arkFastTier;
@property (nonatomic, copy) NSString *arkFastEndpoint;
@property (nonatomic, strong) NSButton *arkFastBtn;
@property (nonatomic, strong) NSTextField *arkFastEpField;
@property (nonatomic, assign) BOOL legacyEnablePriorityTier;
@property (nonatomic, assign) BOOL abVoiceReply;
@property (nonatomic, assign) BOOL legacyEnableVoiceReply;
@property (nonatomic, copy) NSString *astraCostMode;
@property (nonatomic, strong) DDPane *recoveryRow;
@property (nonatomic, strong) DDPane *openAiVoiceRow;
@property (nonatomic, strong) DDPane *openAiInput;
@property (nonatomic, strong) DDPane *seedInput;
@property (nonatomic, strong) DDPane *seedFallback;
@property (nonatomic, strong) DDPane *openAiFallback;
@property (nonatomic, strong) DDToggle *abFastTierModelCheck;
@property (nonatomic, strong) NSSegmentedControl *costModeVoiceSeg;
@property (nonatomic, strong) DDToggle *abFastTierVoiceCheck;
@property (nonatomic, strong) NSTextField *openAiVoiceHelp;
@property (nonatomic, strong) DDToggle *openAiSteerCheck;
@property (nonatomic, strong) DDToggle *openAiMicCheck;
@property (nonatomic, assign) BOOL enableOpenAiSteer;
@property (nonatomic, assign) BOOL enableOpenAiLiveVideo;
@property (nonatomic, strong) NSTextField *permScreenLabel;
@property (nonatomic, strong) NSTextField *permAxLabel;
@property (nonatomic, strong) NSTextField *permMicLabel;
@property (nonatomic, strong) NSTextField *permMonitorLabel, *stopKeyLeft, *stopKeyRight;

@property (nonatomic, assign) BOOL voiceMode;
@property (nonatomic, assign) BOOL diagnosing,diagnosticMedia;
@property (nonatomic, strong) NSButton *reportButton;
@property (nonatomic, strong) NSMenuItem *reportItem;
@property (nonatomic, strong) NSTextField *reportMeter;
@property (nonatomic, copy) NSString *lastReportPath;
- (void)toggleVoiceReport:(id)sender;


- (void)onToggleVoiceClicked:(id)sender;
- (void)onStopClicked:(id)sender;
- (void)activateEditorPanel;
- (void)returnKeyboardToTarget;
- (void)syncStopShortcut;
- (void)flushPendingLogs;
- (void)syncPillGeometryCache;
- (void)presentBriefFromJson:(NSString *)jsonStr forceReopen:(BOOL)forceReopen;
- (void)clearSessionBriefAndAnswers:(uint64_t)newSessionGen;
- (void)positionBriefPanelWithAnchor:(NSString *)anchor;
@end

static DoudiveUIController *gUI = nil;

typedef struct {
    EventHotKeyRef handle;
    uint32_t flags;
    UInt32 identifier;
} DDShortcutSlot;
static DDShortcutSlot gBindings[2]={0};
static DDShortcutSlot gStopKey={0};
static UInt32 gNextKeyID=0;
static BOOL gShortcutSupport=NO;
static NSString *DDPreference(BOOL voice) {
    return voice?@"DoudiveVoiceShortcut":@"DoudivePanelShortcut";
}
static void DDPublishShortcuts(void) {
    uint64_t stop=gStopKey.identifier?UINT64_C(1)<<63:0;
    atomic_store(&gActiveShortcuts, stop | ((uint64_t)gBindings[0].flags<<32) | gBindings[1].flags);
}
static OSStatus hotKeyHandler(EventHandlerCallRef nextHandler,EventRef event,void *userData) {
    (void)nextHandler;(void)userData;
    EventHotKeyID hk={0};
    if(GetEventParameter(event,kEventParamDirectObject,typeEventHotKeyID,NULL,sizeof(hk),NULL,&hk)!=noErr ||
        hk.signature!='DOUD' || !hk.id) return eventNotHandledErr;
    if(hk.id==gStopKey.identifier){
        if(gUI.bar.active)[gUI onStopClicked:nil];
    }
    else if(hk.id==gBindings[0].identifier){
        if (gUI.bar.islandMode) {
            if (!gUI.floatingPanel.visible) {
                [gUI.floatingPanel orderFrontRegardless];
                [gUI.bar setIslandExpanded:YES animated:YES focusEditor:YES];
            } else if (!gUI.bar.islandExpanded || !gUI.bar.ring.focused) {
                [gUI.bar setIslandExpanded:YES animated:YES focusEditor:YES];
            } else {
                [gUI returnKeyboardToTarget];
                [gUI.bar collapseIslandImmediately];
            }
            [gUI syncPillGeometryCache];
        } else if(gUI.bar.active && !gUI.bar.ring.focused && gUI.floatingPanel.visible){
            // While running the target normally holds the keyboard. A single
            // shortcut should bring it back for a correction, not hide the bar.
            [gUI.bar focusEditorImmediately];
            [gUI.bar syncActivity];
            [gUI syncPillGeometryCache];
        }else doudive_ui_toggle_pill();
    }
    else if(hk.id==gBindings[1].identifier) {
        dispatch_async(dispatch_get_main_queue(),^{
            if(gUI && hk.id==gBindings[1].identifier)[gUI onToggleVoiceClicked:nil];
        });
    }else return eventNotHandledErr;
    return noErr;
}

// An explicit save gets owner-only permissions from the first byte. A
// failed write must leave any pre-existing file at the chosen path intact.
static BOOL DDWriteReport(NSData *data, NSURL *url, NSError **error) {
    NSString *tmp=[[url.path stringByDeletingLastPathComponent] stringByAppendingPathComponent:@".doudive-XXXXXX"];
    char *name=strdup(tmp.fileSystemRepresentation);
    int fd=name?mkstemp(name):-1;
    int failure=fd<0?errno:0;
    size_t offset=0;
    while (!failure && offset<data.length) {
        ssize_t n=write(fd,(const uint8_t *)data.bytes+offset,data.length-offset);
        if (n<0 && errno==EINTR) continue;
        if (n<=0) { failure=n<0?errno:EIO; break; }
        offset+=(size_t)n;
    }
    if (fd>=0) {
        if (close(fd)!=0 && !failure) failure=errno;
        if (!failure && rename(name,url.fileSystemRepresentation)!=0) failure=errno;
        if (failure) unlink(name);
    }
    free(name);
    if (failure && error) *error=[NSError errorWithDomain:NSPOSIXErrorDomain code:failure userInfo:nil];
    return failure==0;
}

@implementation DoudiveUIController

#import "doudive_updates.inc"

- (void)syncPillGeometryCache {
    DDUpdatePillGeometryCacheWithAnswer(self.floatingPanel, self.bar.indicator, self.answerPanel, self.bar.ring.focused);
}

- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    (void)sender; (void)flag;
    if (self.floatingPanel) {
        if (self.bar.islandMode) {
            [self.floatingPanel orderFrontRegardless];
            [self.bar setIslandExpanded:YES animated:YES focusEditor:YES];
        } else {
            [self.bar focusEditorImmediately];
            [self.bar syncActivity];
        }
        [self syncPillGeometryCache];
    }
    return YES;
}

- (void)applicationDidBecomeActive:(NSNotification *)notification {
    (void)notification;
    DoudiveCallbacks cbs = doudive_get_callbacks();
    if (cbs.on_refresh_permissions) cbs.on_refresh_permissions();
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    (void)notification;
    self.abFastTier = YES;
    self.legacyEnablePriorityTier = NO;
    self.abVoiceReply = NO;
    self.legacyEnableVoiceReply = NO;
    self.astraCostMode = @"eco";
    [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
    [self rememberTarget:workspace.frontmostApplication];
    __weak typeof(self) weak = self;
    [workspace.notificationCenter addObserverForName:NSWorkspaceDidActivateApplicationNotification
        object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) {
            [weak rememberTarget:n.userInfo[NSWorkspaceApplicationKey]];
        }];
    DDRestoreAppearance(NSUserDefaults.standardUserDefaults);
    [self startUpdates];
    [self setupMainMenu];
    [self setupStatusBar];
    [self setupFloatingPanel];
    [self setupConfirmPillPanel];
    [self setupSettingsWindow];
    [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillCloseNotification
        object:self.settingsWindow queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) {
            (void)n;
            atomic_store_explicit(&gSettingsVisible, false, memory_order_release);
            // The red close button does not pass through menuCloseSettings:.
            dispatch_async(dispatch_get_main_queue(), ^{
                if (!weak.settingsWindow.visible && !weak.floatingPanel.keyWindow &&
                    !weak.bar.editor.string.length && NSApp.active &&
                    !weak.bar.editor.hasMarkedText && !NSApp.modalWindow)
                    [weak returnKeyboardToTarget];
            });
        }];
    [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidBecomeKeyNotification
        object:self.settingsWindow queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) {
            (void)n;
            atomic_store_explicit(&gSettingsVisible, true, memory_order_release);
            [weak flushPendingLogs];
        }];
    [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidMiniaturizeNotification
        object:self.settingsWindow queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) {
            (void)n;
            atomic_store_explicit(&gSettingsVisible, false, memory_order_release);
        }];
    [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidDeminiaturizeNotification
        object:self.settingsWindow queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) {
            (void)n;
            atomic_store_explicit(&gSettingsVisible, true, memory_order_release);
            [weak flushPendingLogs];
        }];
#ifndef DOUDIVE_DESKTOP_CHECK
    if([NSBundle.mainBundle.bundleURL.pathExtension isEqualToString:@"app"]) {
        self.flight=[[DDDockFlight alloc]initWithBar:self.bar];
        self.bar.activityChanged=^(BOOL show){ [weak.flight moveToTop:show]; };
    }
#endif
    [self.floatingPanel orderFrontRegardless];
    [self syncPillGeometryCache];
    [self registerGlobalHotkeys];
    doudive_overlay_init();

    // All consumers of the startup state now exist. A fixed delay could
    // fire before AppKit finished constructing the bar and its log view.
    DoudiveCallbacks cbs = doudive_get_callbacks();
    if (cbs.on_ui_ready) cbs.on_ui_ready();
    else if (cbs.on_refresh_permissions) cbs.on_refresh_permissions();
}

- (void)rememberTarget:(NSRunningApplication *)app {
    if (!app || app.processIdentifier <= 0 || app.processIdentifier == getpid() ||
        app.terminated || app.activationPolicy != NSApplicationActivationPolicyRegular ||
        [app.bundleIdentifier isEqual:NSBundle.mainBundle.bundleIdentifier]) {
        return;
    }
    self.lastExternalApp = app;
}

// Activates Doudive cleanly only while the user is actively typing in the command box,
// ensuring macOS IMKInputSession (Apple Pinyin / Sogou / WeChat / Rime) binds 100% reliably
// and keeping the expanded Island drawer below IMK candidate windows. Focus returns to the
// exact remembered external application immediately on Enter or Esc.
- (void)activateEditorPanel {
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    [self rememberTarget:front];
    self.floatingPanel.yieldingKeyboard = NO;
    if (self.bar.islandMode && self.bar.islandExpanded) {
        // Keep expanded editor drawer above normal windows yet below IMK/third-party IME popups.
        self.floatingPanel.level = NSFloatingWindowLevel + 2;
    }
    if (!NSApp.isActive) {
        [NSApp activateIgnoringOtherApps:YES];
    }
}

// Launch Services can make Doudive active before we receive the first
// workspace notification. In that case deactivate alone can leave our own
// PID frontmost indefinitely. Consult only the visible normal window layer
// for an activation request. Never use this list as an input destination.
static NSRunningApplication *DDVisibleOwner(void) {
    NSArray *windows=CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
    for (NSDictionary *info in windows) {
        pid_t pid=[info[(id)kCGWindowOwnerPID] intValue];
        if (pid<=0 || pid==getpid() || [info[(id)kCGWindowLayer] intValue]!=0 ||
            [info[(id)kCGWindowAlpha] doubleValue]<=0) continue;
        CGRect bounds;
        if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)info[(id)kCGWindowBounds], &bounds)
            || CGRectIsEmpty(bounds)) continue;
        NSRunningApplication *app=[NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        // Never search past a different visible application for a more
        // convenient owner. Do not unhide, relaunch or select a document.
        if (!app || app.terminated || app.hidden || !app.finishedLaunching ||
            app.activationPolicy!=NSApplicationActivationPolicyRegular ||
            [app.bundleIdentifier isEqual:NSBundle.mainBundle.bundleIdentifier]) return nil;
        return app;
    }
    return nil;
}

static BOOL DDAppHasVisibleWindow(pid_t pid) {
    if (pid <= 0) return NO;
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
    for (NSDictionary *info in windows) {
        if ([info[(id)kCGWindowOwnerPID] intValue] == pid &&
            [info[(id)kCGWindowLayer] intValue] == 0 &&
            [info[(id)kCGWindowAlpha] doubleValue] > 0) {
            return YES;
        }
    }
    return NO;
}

// A non-activating panel can still own the field editor. Merely hiding its
// content leaves the keyboard routed to the pill even though it looks inactive.
- (void)returnKeyboardToTarget {
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    [self rememberTarget:front];
    self.floatingPanel.yieldingKeyboard = YES;
    [self.floatingPanel makeFirstResponder:nil];
    if (self.floatingPanel.isKeyWindow) {
        [self.floatingPanel orderOut:nil];
        [self.floatingPanel orderFrontRegardless];
    }
    if (self.bar.islandMode && !self.bar.islandExpanded) {
        self.floatingPanel.level = NSStatusWindowLevel + 1;
    }
    [self syncPillGeometryCache];
    if (front.processIdentifier == getpid()) {
        if (self.settingsWindow.isVisible) {
            [self.settingsWindow orderOut:nil];
            atomic_store_explicit(&gSettingsVisible, false, memory_order_release);
        }
        // Prefer the exact remembered external app if it is still visible on this Space;
        // otherwise fall back to the top visible desktop window owner.
        NSRunningApplication *target = self.lastExternalApp;
        if (!target || target.terminated || target.hidden || !target.finishedLaunching ||
            !DDAppHasVisibleWindow(target.processIdentifier)) {
            target = DDVisibleOwner();
        }
        if (target.terminated || target.hidden) target = nil;
        if (NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier != getpid()) return;
        if (!target) return;
        [NSApp yieldActivationToApplication:target];
        [target activateFromApplication:NSRunningApplication.currentApplication options:0];
    }
}

- (void)setupMainMenu {
    NSMenu *mainMenu = [[NSMenu alloc] init];

    // App Menu: Doudive (Settings Cmd+, / Quit Cmd+Q)
    NSMenuItem *appMenuItem = [[NSMenuItem alloc] init];
    [mainMenu addItem:appMenuItem];
    NSMenu *appMenu = [[NSMenu alloc] initWithTitle:@"Doudive"];
    [self addAboutAndUpdatesToMenu:appMenu icons:NO];
    NSMenuItem *prefsItem = [[NSMenuItem alloc] initWithTitle:@"设置…" action:@selector(menuOpenSettings:) keyEquivalent:@","];
    prefsItem.target = self;
    [appMenu addItem:prefsItem];
    // Window sharing can obscure the traffic lights. Close only our
    // settings, preserving the floating command and any paused task.
    NSMenuItem *closePrefs = [[NSMenuItem alloc] initWithTitle:@"关闭设置窗口" action:@selector(menuCloseSettings:) keyEquivalent:@"w"];
    closePrefs.target = self;
    [appMenu addItem:closePrefs];
    [appMenu addItem:[NSMenuItem separatorItem]];
    NSMenuItem *quitItem = [[NSMenuItem alloc] initWithTitle:@"退出 Doudive" action:@selector(menuQuit:) keyEquivalent:@"q"];
    quitItem.target = self;
    [appMenu addItem:quitItem];
    appMenuItem.submenu = appMenu;

    // Edit Menu (enables native Cmd+C / Cmd+V / Cmd+X / Cmd+A / Cmd+Z in text fields!)
    NSMenuItem *editMenuItem = [[NSMenuItem alloc] init];
    [mainMenu addItem:editMenuItem];
    NSMenu *editMenu = [[NSMenu alloc] initWithTitle:@"编辑"];
    [editMenu addItemWithTitle:@"撤销" action:@selector(undo:) keyEquivalent:@"z"];
    [editMenu addItemWithTitle:@"剪切" action:@selector(cut:) keyEquivalent:@"x"];
    [editMenu addItemWithTitle:@"复制" action:@selector(copy:) keyEquivalent:@"c"];
    [editMenu addItemWithTitle:@"粘贴" action:@selector(paste:) keyEquivalent:@"v"];
    [editMenu addItemWithTitle:@"全选" action:@selector(selectAll:) keyEquivalent:@"a"];
    editMenuItem.submenu = editMenu;

    NSMenuItem *sessMenuItem = [[NSMenuItem alloc] init];
    [mainMenu addItem:sessMenuItem];
    NSMenu *sessMenu = [[NSMenu alloc] initWithTitle:@"会话"];
    NSMenuItem *voiceItem = [[NSMenuItem alloc] initWithTitle:@"切换语音输入" action:@selector(onToggleVoiceClicked:) keyEquivalent:@""];
    voiceItem.target = self;
    self.mainVoiceItem=voiceItem;
    [sessMenu addItem:voiceItem];
    NSMenuItem *stopItem = [[NSMenuItem alloc] initWithTitle:@"停止任务" action:@selector(onStopClicked:) keyEquivalent:@"."];
    stopItem.target = self;
    [sessMenu addItem:stopItem];
    NSMenuItem *modeItem = [[NSMenuItem alloc] initWithTitle:@"切换工作模式" action:@selector(onCycleModeClicked:) keyEquivalent:@"m"];
    modeItem.target = self;
    [sessMenu addItem:modeItem];
    [sessMenu addItem:[NSMenuItem separatorItem]];
    NSMenuItem *hudItem = [[NSMenuItem alloc] initWithTitle:@"运行记录" action:@selector(menuOpenLiveHud:) keyEquivalent:@"l"];
    hudItem.target = self;
    [sessMenu addItem:hudItem];
    NSMenuItem *clrMemItem = [[NSMenuItem alloc] initWithTitle:@"清除会话记忆" action:@selector(onClearMemoryClicked:) keyEquivalent:@""];
    clrMemItem.target = self;
    [sessMenu addItem:clrMemItem];
    NSMenuItem *clrAnnItem = [[NSMenuItem alloc] initWithTitle:@"清除屏幕标注" action:@selector(onClearAnnotationsClicked:) keyEquivalent:@""];
    clrAnnItem.target = self;
    [sessMenu addItem:clrAnnItem];
    sessMenuItem.submenu = sessMenu;

    NSApp.mainMenu = mainMenu;
}

#include "doudive_shortcuts.inc"

- (void)setupStatusBar {
    self.statusItem=[NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    NSStatusBarButton *button=self.statusItem.button;
    button.title=@"";
    button.image=DDMenuMark();
    button.imagePosition=NSImageOnly;
    button.toolTip=@"Doudive";
    [button setAccessibilityLabel:@"Doudive"];
    NSMenu *menu=[[NSMenu alloc]init];
    void (^add)(NSString *,NSString *,SEL,NSString *)=^(NSString *title,NSString *symbol,SEL action,NSString *key) {
        NSMenuItem *item=[menu addItemWithTitle:title action:action keyEquivalent:key];
        item.image=DDSymbol(symbol,14,NSFontWeightRegular);
        item.target=self;
    };
    add(@"显示或隐藏悬浮条",@"rectangle.topthird.inset.filled",@selector(menuTogglePill:),@"");
    self.statusPanelItem=menu.itemArray.lastObject;
    add(DDCurrentBarStyle()==DDBarStyleIsland ? @"形态 · 灵动岛（切换为经典悬浮药丸）" : @"形态 · 悬浮药丸（切换为灵动岛）",
        @"macwindow.on.rectangle",@selector(menuToggleBarStyle:),@"");
    self.barStyleMenuItem=menu.itemArray.lastObject;
    add(@"切换语音输入",@"waveform",@selector(onToggleVoiceClicked:),@"");
    self.statusVoiceItem=menu.itemArray.lastObject;
    add(@"停止任务",@"stop.circle",@selector(onStopClicked:),@"");
    [menu addItem:NSMenuItem.separatorItem];
    add(@"切换模式",@"cursorarrow.click",@selector(onCycleModeClicked:),@"");
    self.modeMenu=menu.itemArray.lastObject;
    [menu addItem:NSMenuItem.separatorItem];
    add(@"火山豆包 · Seed 2.2 Turbo (全能推荐 · 1.3s)",@"flame",@selector(onSelectDoubaoTurbo:),@"");
    self.doubaoTurboMenuItem=menu.itemArray.lastObject;
    add(@"火山豆包 · Seed 2.1 Ultra Vision (极速 0.8s)",@"hare",@selector(onSelectDoubaoFast:),@"");
    self.doubaoFastMenuItem=menu.itemArray.lastObject;
    add(@"火山方舟 · Fast 极速通道 (需填 EP)",@"bolt.fill",@selector(onToggleArkFastMenu:),@"");
    self.arkFastMenuItem=menu.itemArray.lastObject;
    add(@"OpenAI · 6.3 极简省钱版 (6.3 听声 + 6.2-Sol)",@"leaf",@selector(onSelectEcoMode:),@"");
    self.ecoModeMenuItem=menu.itemArray.lastObject;
    add(@"OpenAI · 6.3 满血旗舰版 (全程 6.3 Astra)",@"sparkles",@selector(onSelectFullMode:),@"");
    self.fullModeMenuItem=menu.itemArray.lastObject;
    add(@"Fast 低延迟加速 (2×费用 · 仅 OpenAI 满血版)",@"bolt",@selector(onToggleFastTierMenu:),@"");
    self.fastTierMenuItem=menu.itemArray.lastObject;
    add(@"语音播报回答 (默认关闭)",@"speaker.wave.2",@selector(onToggleVoiceReplyMenu:),@"");
    self.voiceReplyMenuItem=menu.itemArray.lastObject;
    add(@"模型与连接…",@"cpu",@selector(showModelPage:),@"");
    self.modelMenu=menu.itemArray.lastObject;
    add(@"查看上一条回答",@"text.bubble",@selector(reopenAnswer:),@"");
    add(@"清除会话记忆",@"text.badge.xmark",@selector(onClearMemoryClicked:),@"");
    add(@"运行记录",@"chart.xyaxis.line",@selector(menuOpenLiveHud:),@"l");
    add(@"语音诊断…",@"waveform.badge.magnifyingglass",@selector(toggleVoiceReport:),@"");
    self.reportItem=menu.itemArray.lastObject;
    add(@"拍卷辅导舞台…",@"camera.viewfinder",@selector(onOpenCameraStageClicked:),@"");
    add(@"打开草稿白板…",@"rectangle.and.pencil.and.ellipsis",@selector(onOpenWhiteboardClicked:),@"");
    add(@"清除屏幕画布",@"eraser",@selector(onClearAnnotationsClicked:),@"");
    add(@"设置…",@"gearshape",@selector(menuOpenSettings:),@",");
    [menu addItem:NSMenuItem.separatorItem];
    [self addAboutAndUpdatesToMenu:menu icons:YES];
    add(@"退出 Doudive",@"power",@selector(menuQuit:),@"q");
    self.statusItem.menu=menu;
}

- (void)setupFloatingPanel {
    NSScreen *screen=NSScreen.mainScreen ?: NSScreen.screens.firstObject;
    NSRect visible=screen?screen.visibleFrame:NSMakeRect(0,0,1440,900);
    NSRect frame=NSMakeRect(round(NSMidX(visible)-146),NSMaxY(visible)-62,292,60);
    DoudiveFloatingPanel *p=[[DoudiveFloatingPanel alloc]initWithContentRect:frame
        styleMask:NSWindowStyleMaskBorderless|NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    p.level=NSFloatingWindowLevel+2;
    // WindowServer outlines the moving alpha mask of transparent windows.
    // A native shadow would trace the bloom as two detached grey crescents.
    p.opaque=NO;p.backgroundColor=NSColor.clearColor;p.hasShadow=NO;
    p.hidesOnDeactivate=NO;p.becomesKeyOnlyIfNeeded=YES;
    p.animationBehavior=NSWindowAnimationBehaviorNone;
    p.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary;
    p.title=@"Doudive";
    self.floatingPanel=p;
    self.bar=[[DDCommandBar alloc]initWithFrame:NSMakeRect(0,0,292,60)];
    self.bar.menu=[self.statusItem.menu copy];
    __weak typeof(self) weakSelf=self;
    p.geometryDidChange=^{[weakSelf syncPillGeometryCache];};
    self.bar.moved=^(NSRect f){
        [weakSelf repositionConfirmPanel:f];
        [weakSelf positionAnswer:f];
        [weakSelf syncPillGeometryCache];
    };
    self.bar.activateForEdit = ^{
        [weakSelf activateEditorPanel];
    };
    self.bar.taskActivityChanged=^{[weakSelf syncStopShortcut];[weakSelf syncPillGeometryCache];};
    self.bar.editorFocus=^(BOOL editing) {
        [weakSelf syncPillGeometryCache];
        DoudiveCallbacks c=doudive_get_callbacks();
        if(c.on_editor_focus)c.on_editor_focus(editing);
    };
    self.bar.tapped=^(NSInteger button){
        __strong typeof(self) s=weakSelf;
        if(!s)return;
        switch(button){
            case 0: [s onTextEnter:nil];break;
            case 1: [s onToggleVoiceClicked:nil];break;
            case 2: [s onStopClicked:nil];break;
            case 3:
                [s onStopClicked:nil];
                [s.floatingPanel makeFirstResponder:nil];
                [s.floatingPanel orderOut:nil]; [s.bar syncActivity];
                [s syncPillGeometryCache];
                break;
            case 4:
                // One Escape exits the editor. The physical double-Escape
                // monitor still owns the global stop shortcut.
                [s returnKeyboardToTarget];
                if (s.bar.islandMode) [s.bar collapseIslandImmediately];
                break;
        }
    };
    self.bar.islandResume = ^{
        __strong typeof(self) s = weakSelf;
        if (!s) return;
        s.bar.editor.string = @"继续";
        [s onTextEnter:nil];
    };
    p.contentView=self.bar;
    NSNotificationCenter *nc = NSNotificationCenter.defaultCenter;
    void (^syncGeometry)(NSNotification *) = ^(NSNotification *n) {
        (void)n;
        if (NSThread.isMainThread) [weakSelf syncPillGeometryCache];
        else dispatch_async(dispatch_get_main_queue(), ^{ [weakSelf syncPillGeometryCache]; });
    };
    for (NSNotificationName name in @[
        NSWindowDidMoveNotification,
        NSWindowDidResizeNotification,
        NSWindowDidBecomeKeyNotification,
        NSWindowDidResignKeyNotification,
        NSWindowDidChangeScreenNotification
    ]) {
        [nc addObserverForName:name object:p queue:nil usingBlock:syncGeometry];
    }
    if (self.bar.indicator) {
        for (NSNotificationName name in @[NSWindowDidMoveNotification, NSWindowDidResizeNotification]) {
            [nc addObserverForName:name object:self.bar.indicator queue:nil usingBlock:syncGeometry];
        }
    }
    [nc addObserverForName:NSApplicationDidChangeScreenParametersNotification
                    object:nil queue:nil usingBlock:syncGeometry];
    [self.bar render:NO];[self.bar refresh];
    atomic_store_explicit(&gUIInitialized, true, memory_order_release);
    if (atomic_load_explicit(&gPassThroughUsers, memory_order_seq_cst) > 0) {
        p.ignoresMouseEvents = YES;
        atomic_store_explicit(&gPassThroughState, true, memory_order_seq_cst);
    }
    [self syncPillGeometryCache];
}

- (void)setupConfirmPillPanel {
    NSRect rect = NSMakeRect(0, 0, 420, 152);
    DoudiveFloatingPanel *panel = [[DoudiveFloatingPanel alloc] initWithContentRect:rect
        styleMask:(NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel)
        backing:NSBackingStoreBuffered defer:NO];
    panel.level = NSFloatingWindowLevel + 4;
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    // Match unified single-layer Liquid Glass cards: zero double-layer WindowServer shadow.
    panel.hasShadow = !DDHasNativeLiquidGlass();
    panel.movableByWindowBackground = YES;
    panel.hidesOnDeactivate = NO;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.appearance = [NSAppearance appearanceNamed:NSAppearanceNameVibrantDark];
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary;

    DDPane *body = [[DDPane alloc] initWithFrame:rect];
    body.tint = nil;
    body.stroke = nil;
    DDPane *glyph = DDPanel(body, NSMakeRect(24, 20, 32, 32), DDColor(DDWarningWash), 11);
    DDIcon(glyph, @"hand.raised.fill", NSMakeRect(5, 5, 22, 22), 16, DDColor(DDWarning));
    self.confirmTitle = DDText(body, @"允许这次操作吗？", NSMakeRect(66, 20, 330, 28), 16.5, NSFontWeightSemibold, nil);
    self.confirmLabel = DDWrap(body, @"", NSMakeRect(66, 48, 330, 40), 13.5);
    self.confirmLabel.maximumNumberOfLines = 2;
    self.confirmLabel.lineBreakMode = NSLineBreakByWordWrapping;

    NSView *divider = [[NSView alloc] initWithFrame:NSMakeRect(24, 96, 372, 0.5)];
    divider.wantsLayer = YES;
    divider.layer.backgroundColor = [[NSColor whiteColor] colorWithAlphaComponent:0.10].CGColor;
    [body addSubview:divider];

    DDIcon(body, @"timer", NSMakeRect(24, 111, 16, 17), 13, DDMuted());
    self.confirmTimerLabel = DDText(body, @"", NSMakeRect(45, 109, 150, 21), 12.5, NSFontWeightRegular, DDMuted());
    for (NSInteger n = 0; n < 2; n++) {
        NSRect r = n ? NSMakeRect(296, 104, 100, 32) : NSMakeRect(212, 104, 76, 32);
        DDPane *base = DDPanel(body, r, n ? DDColor(DDAccentFill) : [DDColor(DDControl) colorWithAlphaComponent:0.75], 11);
        if (!n) base.stroke = [DDColor(DDBorder) colorWithAlphaComponent:0.65];
        NSButton *btn = [[NSButton alloc] initWithFrame:base.bounds];
        btn.bordered = NO;
        btn.title = n ? @"允许一次" : @"取消";
        btn.font = [NSFont systemFontOfSize:13.5 weight:NSFontWeightMedium];
        btn.contentTintColor = n ? DDColor(DDOnAccent) : DDColor(DDInk);
        btn.target = self;
        btn.action = n ? @selector(onConfirmApprove:) : @selector(onConfirmDeny:);
        [base addSubview:btn];
        if (n) self.confirmAction = btn;
    }
    BOOL dark = YES;
    panel.contentView = DDMakeLiquidGlassContainer(rect, 20.0, YES, body, dark);
    self.confirmPanel = panel;
}

#include "doudive_settings.inc"
#include "doudive_answer.inc"

- (void)repositionConfirmPanel:(NSRect)pf {
    if (!self.confirmPanel) return;
    NSRect cf=self.confirmPanel.frame;
    NSScreen *screen=self.floatingPanel.screen ?: NSScreen.mainScreen;
    NSRect vf=NSInsetRect(screen.visibleFrame,10,10);
    cf.origin.x=MIN(MAX(NSMinX(vf),NSMidX(pf)-NSWidth(cf)/2),NSMaxX(vf)-NSWidth(cf));
    CGFloat y=NSMinY(pf)-(self.bar.islandMode?8:(self.bar.active?39:7))-NSHeight(cf);
    if(y<NSMinY(vf)) y=NSMaxY(pf)+8;
    cf.origin.y=MIN(MAX(NSMinY(vf),y),NSMaxY(vf)-NSHeight(cf));
    [self.confirmPanel setFrameOrigin:cf.origin];
}

- (void)configureConfirmation:(NSString *)title detail:(NSString *)detail remaining:(int)remaining {
    [self dismissAnswer:nil];
    doudive_skydive_canvas_clear_text_overlays();
    self.confirmTitle.stringValue=title;
    self.confirmLabel.stringValue=detail;
    self.confirmLabel.toolTip=detail;
    BOOL removal=[title containsString:@"移除"] || [title containsString:@"删除"];
    self.confirmAction.title=removal?@"确认移除":@"允许一次";
    DDPane *base=(DDPane *)self.confirmAction.superview;
    base.tint=DDColor(removal?DDDanger:DDAccentFill);
    [base setNeedsDisplay:YES];
    self.confirmRemaining=remaining;
    self.confirmTimerLabel.stringValue=[NSString stringWithFormat:@"%d 秒后取消",remaining];
}

#pragma mark - Actions

// Parse a structured log line into (scope, body, filterBucket) with zero emojis.
// Buckets: 0 = system/net/audio, 1 = voice/command, 2 = action/done, 3 = warn/error.
static void DDParseLogLine(NSString *msg, NSString **outScope, NSString **outBody, NSInteger *outBucket) {
    static NSArray<NSString *> *tags;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        tags=@[@"[NET] ",@"[AUDIO] ",@"[VOICE] ",@"[ACT] ",@"[DONE] ",@"[SYS] ",@"[WARN] ",@"[ERR] "];
    });
    for (NSString *tag in tags) {
        if ([msg hasPrefix:tag]) {
            NSString *scope=[tag substringWithRange:NSMakeRange(1, tag.length - 3)];
            *outScope=scope;
            *outBody=[msg substringFromIndex:tag.length];
            if ([scope isEqualToString:@"VOICE"]) *outBucket=1;
            else if ([scope isEqualToString:@"ACT"] || [scope isEqualToString:@"DONE"]) *outBucket=2;
            else if ([scope isEqualToString:@"WARN"] || [scope isEqualToString:@"ERR"]) *outBucket=3;
            else *outBucket=0;
            return;
        }
    }
    *outBody=msg;
    if ([msg containsString:@"失败"] || [msg containsString:@"错误"]) {
        *outScope=@"ERR"; *outBucket=3;
    } else if ([msg containsString:@"超时"] || [msg containsString:@"中断"] || [msg containsString:@"断开"] || [msg containsString:@"不可用"]) {
        *outScope=@"WARN"; *outBucket=3;
    } else if ([msg hasPrefix:@"已接收"] || [msg hasPrefix:@"[语音]"]) {
        *outScope=@"VOICE"; *outBucket=1;
    } else if ([msg hasPrefix:@"连接检测"]) {
        *outScope=@"NET"; *outBucket=0;
    } else {
        *outScope=@"SYS"; *outBucket=0;
    }
}

// Professional Apple Console / TVBoxOS-inspired monochrome log formatter:
// 3 tabular columns (HH:mm:ss | micro-dot + SCOPE | neutral luminance body).
static NSAttributedString *DDStyledLogEntries(NSArray<NSString *> *entries, NSInteger filterMode, NSUInteger *outShown) {
    NSMutableParagraphStyle *para=[NSMutableParagraphStyle new];
    para.lineSpacing=3.0;
    para.paragraphSpacing=4.5;
    para.firstLineHeadIndent=0;
    para.headIndent=116.0;
    para.tabStops=@[
        [[NSTextTab alloc] initWithTextAlignment:NSTextAlignmentLeft location:58.0 options:@{}],
        [[NSTextTab alloc] initWithTextAlignment:NSTextAlignmentLeft location:116.0 options:@{}]
    ];
    para.lineBreakMode=NSLineBreakByWordWrapping;

    NSFont *timeFont=[NSFont monospacedSystemFontOfSize:10.5 weight:NSFontWeightRegular];
    NSFont *scopeFont=[NSFont monospacedSystemFontOfSize:10.0 weight:NSFontWeightSemibold];
    NSFont *dotFont=[NSFont systemFontOfSize:10.5 weight:NSFontWeightBold];
    NSFont *bodyReg=[NSFont systemFontOfSize:11.8 weight:NSFontWeightRegular];
    NSFont *bodyMed=[NSFont systemFontOfSize:11.8 weight:NSFontWeightMedium];
    NSColor *muted=DDMuted();
    NSColor *ink=DDColor(DDInk);
    NSColor *inkSoft=[ink colorWithAlphaComponent:0.84];
    NSColor *accent=DDAccent();
    NSColor *warn=DDColor(DDWarning);
    NSColor *err=DDColor(DDDanger);

    NSMutableAttributedString *out=[[NSMutableAttributedString alloc] init];
    NSUInteger shown=0;
    for (NSString *line in entries) {
        if (!line.length) continue;
        NSString *ts=@"";
        NSString *msg=line;
        NSRange tab=[line rangeOfString:@"\t"];
        if (tab.location != NSNotFound && tab.location <= 12) {
            ts=[line substringToIndex:tab.location];
            msg=[line substringFromIndex:NSMaxRange(tab)];
        }
        NSString *scope=@"SYS";
        NSString *body=msg;
        NSInteger bucket=0;
        DDParseLogLine(msg, &scope, &body, &bucket);
        if (filterMode > 0 && bucket != filterMode) continue;
        shown++;

        [out appendAttributedString:[[NSAttributedString alloc] initWithString:[ts stringByAppendingString:@"\t"] attributes:@{
            NSFontAttributeName: timeFont,
            NSForegroundColorAttributeName: muted,
            NSParagraphStyleAttributeName: para
        }]];

        NSColor *dotColor=muted;
        NSColor *scopeColor=muted;
        NSFont *bodyFont=bodyReg;
        NSColor *bodyColor=muted;
        if ([scope isEqualToString:@"VOICE"]) {
            dotColor=accent; scopeColor=ink; bodyFont=bodyMed; bodyColor=ink;
        } else if ([scope isEqualToString:@"ERR"]) {
            dotColor=err; scopeColor=ink; bodyFont=bodyMed; bodyColor=ink;
        } else if ([scope isEqualToString:@"WARN"]) {
            dotColor=warn; scopeColor=ink; bodyFont=bodyReg; bodyColor=inkSoft;
        } else if ([scope isEqualToString:@"ACT"]) {
            dotColor=inkSoft; scopeColor=muted; bodyFont=bodyReg; bodyColor=inkSoft;
        } else if ([scope isEqualToString:@"DONE"]) {
            dotColor=accent; scopeColor=muted; bodyFont=bodyReg; bodyColor=ink;
        }

        [out appendAttributedString:[[NSAttributedString alloc] initWithString:@"• " attributes:@{
            NSFontAttributeName: dotFont,
            NSForegroundColorAttributeName: dotColor,
            NSParagraphStyleAttributeName: para
        }]];
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:[scope stringByAppendingString:@"\t"] attributes:@{
            NSFontAttributeName: scopeFont,
            NSForegroundColorAttributeName: scopeColor,
            NSParagraphStyleAttributeName: para
        }]];
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:[body stringByAppendingString:@"\n"] attributes:@{
            NSFontAttributeName: bodyFont,
            NSForegroundColorAttributeName: bodyColor,
            NSParagraphStyleAttributeName: para
        }]];
    }
    if (outShown) *outShown=shown;
    return out;
}

- (void)rebuildFilteredLogs {
    if (!self.logView) return;
    NSArray<NSString *> *snapshot=nil;
    os_unfair_lock_lock(&gLogLock);
    if (gPendingLog.length > 0) {
        if (!gLogEntries) gLogEntries=[[NSMutableArray alloc] initWithCapacity:256];
        NSArray<NSString *> *lines=[gPendingLog componentsSeparatedByString:@"\n"];
        for (NSString *l in lines) {
            if (l.length) [gLogEntries addObject:l];
        }
        if (gLogEntries.count > 600) {
            [gLogEntries removeObjectsInRange:NSMakeRange(0, gLogEntries.count - 500)];
        }
        [gPendingLog setString:@""];
    }
    snapshot=gLogEntries ? [gLogEntries copy] : @[];
    os_unfair_lock_unlock(&gLogLock);

    NSInteger filter=self.logFilterSeg ? MAX(0, self.logFilterSeg.selectedSegment) : 0;
    NSUInteger shown=0;
    NSAttributedString *as=DDStyledLogEntries(snapshot, filter, &shown);
    [self.logView.textStorage setAttributedString:as];
    self.emptyLogLabel.hidden=shown > 0;
    if (self.logMetaLabel) {
        self.logMetaLabel.stringValue=snapshot.count
            ? [NSString stringWithFormat:@"%lu / %lu 条记录", (unsigned long)shown, (unsigned long)snapshot.count]
            : @"0 条记录";
    }
    if (shown > 0) [self.logView scrollToEndOfDocument:nil];
}

- (void)onLogFilterChanged:(NSSegmentedControl *)sender {
    (void)sender;
    [self rebuildFilteredLogs];
}

- (void)flushPendingLogs {
    atomic_store_explicit(&gLogFlushScheduled, false, memory_order_release);
    if (!self.logView || !self.settingsWindow.isVisible) return;
    NSArray<NSString *> *added=nil;
    NSUInteger total=0;
    os_unfair_lock_lock(&gLogLock);
    if (gPendingLog.length > 0) {
        if (!gLogEntries) gLogEntries=[[NSMutableArray alloc] initWithCapacity:256];
        NSMutableArray<NSString *> *batch=[NSMutableArray array];
        for (NSString *l in [gPendingLog componentsSeparatedByString:@"\n"]) {
            if (l.length) {
                [gLogEntries addObject:l];
                [batch addObject:l];
            }
        }
        if (gLogEntries.count > 600) {
            [gLogEntries removeObjectsInRange:NSMakeRange(0, gLogEntries.count - 500)];
        }
        [gPendingLog setString:@""];
        added=batch;
    }
    total=gLogEntries.count;
    os_unfair_lock_unlock(&gLogLock);
    if (!added.count) return;

    NSInteger filter=self.logFilterSeg ? MAX(0, self.logFilterSeg.selectedSegment) : 0;
    NSUInteger shownAdded=0;
    NSAttributedString *as=DDStyledLogEntries(added, filter, &shownAdded);
    NSTextStorage *storage=self.logView.textStorage;
    if (as.length) {
        if (storage.length + as.length > 48000 && storage.length > 12000) {
            NSRange cut=[storage.string rangeOfString:@"\n" options:0 range:NSMakeRange(12000, storage.length - 12000)];
            if (cut.location != NSNotFound) [storage deleteCharactersInRange:NSMakeRange(0, NSMaxRange(cut))];
        }
        [storage appendAttributedString:as];
        [self.logView scrollToEndOfDocument:nil];
    }
    self.emptyLogLabel.hidden=storage.length > 0;
    if (self.logMetaLabel) {
        self.logMetaLabel.stringValue=filter == 0
            ? [NSString stringWithFormat:@"%lu / %lu 条记录", (unsigned long)total, (unsigned long)total]
            : [NSString stringWithFormat:@"共 %lu 条记录", (unsigned long)total];
    }
}

- (void)menuTogglePill:(id)sender { (void)sender; doudive_ui_toggle_pill(); }
- (void)menuToggleBarStyle:(id)sender {
    (void)sender;
    DDBarStyle next = (DDCurrentBarStyle() == DDBarStyleIsland) ? DDBarStylePill : DDBarStyleIsland;
    DDApplyBarStyle(next, NSUserDefaults.standardUserDefaults);
}
- (void)menuOpenLiveHud:(id)sender {
    (void)sender;
    [self selectPage:4];
    [self.settingsWindow makeKeyAndOrderFront:nil];
    atomic_store_explicit(&gSettingsVisible, true, memory_order_release);
    [self flushPendingLogs];
    [NSApp activateIgnoringOtherApps:YES];
}
- (void)menuOpenSettings:(id)sender {
    (void)sender;
    [self selectPage:0];
    [self.settingsWindow makeKeyAndOrderFront:nil];
    atomic_store_explicit(&gSettingsVisible, true, memory_order_release);
    [self flushPendingLogs];
    [NSApp activateIgnoringOtherApps:YES];
}
- (void)menuCloseSettings:(id)sender {
    (void)sender;
    if (self.settingsWindow.isVisible && !self.settingsWindow.attachedSheet) {
        [self.settingsWindow performClose:nil];
        [self returnKeyboardToTarget];
    }
}
- (void)menuQuit:(id)sender { (void)sender; [NSApp terminate:nil]; }

- (void)onTextEnter:(id)sender {
    if(self.bar.editor.hasMarkedText)return;
    NSString *txt=[self.bar.editor.string stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if(!txt.length)return;
    // Keep persistent in-place briefs & checklists visible across follow-up turns!
    if (!self.briefPersistent) [self dismissAnswer:nil];
    self.bar.editor.string=@"";
    [self.bar.editor.undoManager removeAllActions];
    // AppKit can restore the field editor during the Return key event when
    // the settings window has just closed. Yield before reordering the
    // panel. Do not clear a new edit or override another app's activation.
    DoudiveFloatingPanel *panel=self.floatingPanel;
    if (self.bar.blossomMetal) DDBlossomMetalTriggerSubmit(self.bar.blossomMetal);
    doudive_audio_play_cue(2);
    panel.yieldingKeyboard=YES;
    [self returnKeyboardToTarget];
    if (self.bar.islandMode) [self.bar collapseIslandImmediately];
    [self.bar updateFocus];
    [self.bar setStatusCode:2];
    [self.bar render:YES];
    [self syncPillGeometryCache];
    dispatch_async(dispatch_get_main_queue(), ^{
        if (panel.yieldingKeyboard && !self.bar.editor.string.length &&
            !self.bar.editor.hasMarkedText && !self.settingsWindow.visible) {
            if (panel.keyWindow) [self returnKeyboardToTarget];
            [panel makeFirstResponder:nil];
            [self.bar updateFocus];
            [self syncPillGeometryCache];
        }
    });
    DoudiveCallbacks c=doudive_get_callbacks();
    if(c.on_text_submit)c.on_text_submit(txt.UTF8String);
}

#include "doudive_report.inc"

- (void)onToggleVoiceClicked:(id)sender {
    BOOL voice=!self.voiceMode;
    doudive_audio_play_cue(voice ? 0 : 1);
    [self applyVoiceModeUI:voice];
    DoudiveCallbacks c=doudive_get_callbacks();
    if(c.on_toggle_voice)c.on_toggle_voice(voice);
}

- (void)applyVoiceModeUI:(BOOL)voice {
    if(voice && !self.voiceMode){
        self.bar.openingMic=YES;
        [self returnKeyboardToTarget];
        [self.floatingPanel orderFrontRegardless];
    }
    if (self.voiceMode!=voice && !self.briefPersistent) [self displayAnswer:nil];
    self.voiceMode=voice;
    self.bar.voice=voice;
    if(!voice){
        if(self.bar.code==1)self.bar.code=0;
        self.bar.voicePrompt=nil;
        self.bar.voiceNotice=nil;
        self.bar.diagnosticLevel=nil;
    }
    [self.bar updateMic];[self.bar refresh];
    [self syncPillGeometryCache];
}

- (void)onCycleModeClicked:(id)sender { (void)sender; DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_cycle_mode) c.on_cycle_mode(); }
- (void)onStopClicked:(id)sender {
    (void)sender;
    [self displayAnswer:nil];
    self.bar.held=NO;self.bar.code=0;
    [self applyVoiceModeUI:NO];
    DoudiveCallbacks c = doudive_get_callbacks();
    if (c.on_stop_clicked) c.on_stop_clicked();
}
- (void)onClearMemoryClicked:(id)sender { (void)sender; DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_clear_memory) c.on_clear_memory(); }
- (void)onOpenCameraStageClicked:(id)sender {
    (void)sender;
    doudive_camera_stage_apply_json("{\"action\":\"open\"}", NULL, 0);
}
- (void)onOpenWhiteboardClicked:(id)sender {
    (void)sender;
    doudive_canvas_window_apply_json("{\"action\":\"open\",\"title\":\"草稿白板\",\"theme\":\"cream_grid\"}", NULL, 0);
}
- (void)onClearAnnotationsClicked:(id)sender {
    (void)sender;
    doudive_ink_clear();
    doudive_agent_cursor_hide();
    DoudiveCallbacks c = doudive_get_callbacks();
    if (c.on_clear_annotations) c.on_clear_annotations();
}
- (void)sendSettingsPatch:(NSDictionary *)patch {
    NSData *json = [NSJSONSerialization dataWithJSONObject:patch options:0 error:nil];
    if (json) {
        NSString *str = [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding];
        DoudiveCallbacks cbs = doudive_get_callbacks();
        if (cbs.on_settings_json) cbs.on_settings_json(str.UTF8String);
    }
    [self updateSettingsLabels];
}
- (void)onSelectDoubaoTurbo:(id)sender {
    (void)sender;
    self.backendSeg.selectedSegment = 0;
    self.arkModelId = @"doubao-seed-2-2-turbo-261215";
    self.arkFastTier = NO;
    self.currentModelId = self.arkModelId;
    [self rebuildModelPopupForBackend:0];
    [self sendSettingsPatch:@{ @"live_backend": @"volcengine", @"active_model": @"doubao-seed-2-2-turbo-261215", @"ark_fast_tier": @NO }];
}
- (void)onSelectDoubaoFast:(id)sender {
    (void)sender;
    self.backendSeg.selectedSegment = 0;
    self.arkModelId = @"doubao-seed-2-1-lite-ultra-vision-260920";
    self.arkFastTier = NO;
    self.currentModelId = self.arkModelId;
    [self rebuildModelPopupForBackend:0];
    [self sendSettingsPatch:@{ @"live_backend": @"volcengine", @"active_model": @"doubao-seed-2-1-lite-ultra-vision-260920", @"ark_fast_tier": @NO }];
}
- (void)promptArkFastEndpointWithSheet:(BOOL)useSheet {
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"开启火山方舟 Fast 极速通道";
    alert.informativeText = @"火山方舟 Fast 模式需要填入你已开通 Fast 档位的推理接入点（EP ID）。开启后首包可降至 <1 秒，费用约为标准档 2×。";
    NSTextField *entry = [NSTextField textFieldWithString:self.arkFastEndpoint ?: @""];
    entry.frame = NSMakeRect(0, 0, 340, 26);
    entry.placeholderString = @"例如 ep-20261226093058-jwlqk";
    [entry setAccessibilityLabel:@"火山方舟 Fast 接入点 EP"];
    alert.accessoryView = entry;
    [alert addButtonWithTitle:@"启用 Fast"];
    [alert addButtonWithTitle:@"取消"];
    [alert.window setInitialFirstResponder:entry];
    void (^applyChoice)(NSModalResponse) = ^(NSModalResponse choice) {
        NSString *val = [entry.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (choice == NSAlertFirstButtonReturn && val.length > 0) {
            self.backendSeg.selectedSegment = 0;
            self.arkFastEndpoint = val;
            self.arkFastTier = YES;
            if (self.arkFastEpField) {
                self.arkFastEpField.stringValue = val;
                [(DDEntryPanel *)self.arkFastEpField.superview layoutField];
            }
            [self sendSettingsPatch:@{
                @"live_backend": @"volcengine",
                @"ark_fast_tier": @YES,
                @"ark_fast_endpoint": val
            }];
        } else {
            [self updateSettingsLabels];
        }
    };
    if (useSheet && self.settingsWindow.visible) {
        [alert beginSheetModalForWindow:self.settingsWindow completionHandler:applyChoice];
    } else {
        [NSApp activateIgnoringOtherApps:YES];
        applyChoice([alert runModal]);
    }
}
- (void)onToggleArkFastButton:(id)sender {
    (void)sender;
    if (self.arkFastTier) {
        self.arkFastTier = NO;
        [self sendSettingsPatch:@{ @"ark_fast_tier": @NO }];
        return;
    }
    NSString *ep = [self.arkFastEpField ? self.arkFastEpField.stringValue : (self.arkFastEndpoint ?: @"")
        stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (ep.length > 0) {
        self.arkFastEndpoint = ep;
        self.arkFastTier = YES;
        [self sendSettingsPatch:@{ @"ark_fast_tier": @YES, @"ark_fast_endpoint": ep }];
    } else {
        [self promptArkFastEndpointWithSheet:YES];
    }
}
- (void)onToggleArkFastMenu:(id)sender {
    (void)sender;
    if (self.backendSeg.selectedSegment == 0 && self.arkFastTier) {
        self.arkFastTier = NO;
        [self sendSettingsPatch:@{ @"ark_fast_tier": @NO }];
        return;
    }
    NSString *ep = [(self.arkFastEndpoint ?: @"") stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (ep.length > 0) {
        self.backendSeg.selectedSegment = 0;
        self.arkFastTier = YES;
        [self rebuildModelPopupForBackend:0];
        [self sendSettingsPatch:@{ @"live_backend": @"volcengine", @"ark_fast_tier": @YES, @"ark_fast_endpoint": ep }];
    } else {
        [self promptArkFastEndpointWithSheet:NO];
    }
}
- (void)onSelectEcoMode:(id)sender {
    (void)sender;
    self.backendSeg.selectedSegment = 1;
    self.openaiModelId = @"gpt-6.3-astra";
    self.currentModelId = self.openaiModelId;
    self.astraCostMode = @"eco";
    [self rebuildModelPopupForBackend:1];
    [self sendSettingsPatch:@{ @"live_backend": @"openai", @"openai_model": @"gpt-6.3-astra", @"astra_cost_mode": @"eco" }];
}
- (void)onSelectFullMode:(id)sender {
    (void)sender;
    self.backendSeg.selectedSegment = 1;
    self.openaiModelId = @"gpt-6.3-astra";
    self.currentModelId = self.openaiModelId;
    self.astraCostMode = @"full";
    [self rebuildModelPopupForBackend:1];
    [self sendSettingsPatch:@{ @"live_backend": @"openai", @"openai_model": @"gpt-6.3-astra", @"astra_cost_mode": @"full" }];
}
- (void)onToggleFastTierMenu:(id)sender {
    (void)sender;
    if (self.backendSeg.selectedSegment != 1 || ![self.astraCostMode isEqualToString:@"full"]) return;
    self.abFastTier = !self.abFastTier;
    if (!self.abFastTier) {
        self.legacyEnablePriorityTier = NO;
    }
    NSDictionary *patch = self.abFastTier
        ? @{ @"ab_fast_tier": @YES }
        : @{ @"ab_fast_tier": @NO, @"enable_openai_priority_tier": @NO };
    [self sendSettingsPatch:patch];
}
- (void)onToggleVoiceReplyMenu:(id)sender {
    (void)sender;
    self.abVoiceReply = !self.abVoiceReply;
    if (!self.abVoiceReply) {
        self.legacyEnableVoiceReply = NO;
    }
    self.voiceReplyCheck.state = self.abVoiceReply ? NSControlStateValueOn : NSControlStateValueOff;
    NSDictionary *patch = self.abVoiceReply
        ? @{ @"ab_voice_reply": @YES }
        : @{ @"ab_voice_reply": @NO, @"enable_voice_reply": @NO };
    [self sendSettingsPatch:patch];
}
- (void)onTestConnClicked:(id)sender {
    (void)sender;
    [self checkModelConnections];
}
- (void)checkModelConnections {
    self.testConnectionButton.enabled=NO;
    self.testConnectionButton.title=@"检测中";
    self.connectionStatus.stringValue=@"正在检测语音与模型连接…";
    DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_test_connection) c.on_test_connection(); }

- (void)onSaveKeyClicked:(id)sender {
    (void)sender;
    NSString *k = [self.apiKeyField.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (k.length == 0) return;
    self.apiKeyField.stringValue = @"";
    DoudiveCallbacks c = doudive_get_callbacks();
    NSInteger backend = MAX(0, MIN(2, self.backendSeg.selectedSegment));
    if (backend == 1) {
        if (c.on_save_openai_key) c.on_save_openai_key(k.UTF8String);
    } else if (backend == 2) {
        if (c.on_save_gemini_key) c.on_save_gemini_key(k.UTF8String);
    } else {
        if (c.on_save_api_key) c.on_save_api_key(k.UTF8String);
    }
}

- (void)onSaveRealtime:(id)sender {
    (void)sender;
    NSString *k = [self.realtimeKeyField.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!k.length) return;
    self.realtimeKeyField.stringValue = @"";
    DoudiveCallbacks c = doudive_get_callbacks();
    if (c.on_save_realtime_key) c.on_save_realtime_key(k.UTF8String);
}

- (void)onSettingsChanged:(id)sender {
    NSInteger backend = MAX(0, MIN(2, self.backendSeg.selectedSegment));
    if (sender == self.backendSeg) {
        [self rebuildModelPopupForBackend:backend];
    }
    NSString *presetId=self.modelPopup.selectedItem.representedObject;
    if (sender==self.modelPopup && !presetId.length) {
        [self editModelID];
        return;
    }
    if (sender==self.modelPopup) {
        self.currentModelId=presetId;
        if (backend == 1) self.openaiModelId=presetId;
        else if (backend == 2) self.geminiModelId=presetId;
        else self.arkModelId=presetId;
    }
    if (sender == self.voiceReplyCheck) {
        self.abVoiceReply = self.voiceReplyCheck.state == NSControlStateValueOn;
        if (!self.abVoiceReply) {
            self.legacyEnableVoiceReply = NO;
        }
    }
    if (backend == 1) {
        if (sender == self.costModeVoiceSeg) {
            self.astraCostMode = self.costModeVoiceSeg.selectedSegment == 1 ? @"full" : @"eco";
        } else if (sender == self.abFastTierModelCheck) {
            self.abFastTier = self.abFastTierModelCheck.state == NSControlStateValueOn;
            if (!self.abFastTier) self.legacyEnablePriorityTier = NO;
        } else if (sender == self.abFastTierVoiceCheck) {
            self.abFastTier = self.abFastTierVoiceCheck.state == NSControlStateValueOn;
            if (!self.abFastTier) self.legacyEnablePriorityTier = NO;
        } else if (sender == self.openAiSteerCheck) {
            self.enableOpenAiSteer = self.openAiSteerCheck.state == NSControlStateValueOn;
        } else if (sender == self.openAiMicCheck) {
            self.captureModeSeg.selectedSegment = self.openAiMicCheck.state == NSControlStateValueOn ? 1 : 2;
        }
        self.enableOpenAiLive = NO;
        self.enableOpenAiLiveVideo = NO;
        if ([self.openaiModelId.lowercaseString isEqual:@"gpt-live-1.2"]) {
            self.openaiModelId = @"gpt-6.3-astra";
            self.currentModelId = self.openaiModelId;
            [self rebuildModelPopupForBackend:1];
        }
    }
    NSString *modelId=self.currentModelId ?: presetId;
    if (!modelId.length) return;
    if (!self.arkModelId.length) self.arkModelId = self.defaultModelId ?: @"doubao-seed-2-2-turbo-261215";
    if (!self.openaiModelId.length) self.openaiModelId = @"gpt-6.3-astra";
    if (!self.geminiModelId.length) self.geminiModelId = @"gemini-4-live";
    NSString *oaiUrl = [self.openaiBaseUrlField.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!oaiUrl.length || backend != 1) {
        oaiUrl = self.openaiBaseUrlField.stringValue.length ? self.openaiBaseUrlField.stringValue : @"https://api.openai.com/v1";
    }

    NSArray *backends = @[@"volcengine", @"openai", @"gemini_live"];
    NSArray *mSpeeds = @[@"fastest", @"default", @"deep"];
    NSArray *aSpeeds = @[@"deliberate", @"balanced", @"fast"];
    NSArray *cModes = @[@"system", @"secondary"];
    NSArray *capModes = @[@"auto_video_audio", @"image_and_audio", @"image_only"];

    NSString *arkEp = [self.arkFastEpField ? self.arkFastEpField.stringValue : (self.arkFastEndpoint ?: @"")
        stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    self.arkFastEndpoint = arkEp;
    if (self.arkFastTier && !arkEp.length) {
        self.arkFastTier = NO;
    }

    NSDictionary *dict = @{
        @"live_backend": backends[backend],
        @"active_model": self.arkModelId,
        @"ark_fast_tier": @(self.arkFastTier),
        @"ark_fast_endpoint": arkEp ?: @"",
        @"openai_model": self.openaiModelId,
        @"enable_openai_live": @NO,
        @"enable_openai_live_video": @NO,
        @"enable_openai_steer": @(self.enableOpenAiSteer),
        @"ab_fast_tier": @(self.abFastTier),
        @"enable_openai_priority_tier": self.abFastTier ? @(self.legacyEnablePriorityTier) : @NO,
        @"ab_voice_reply": @(self.abVoiceReply),
        @"astra_cost_mode": self.astraCostMode ?: @"eco",
        @"openai_base_url": oaiUrl,
        @"gemini_live_model": self.geminiModelId,
        @"adaptive_recovery": self.recoveryCheck.settingValue,
        @"operating_mode": @[@"live",@"guide",@"background",@"dry_run"][MAX(0,self.modePicker.indexOfSelectedItem)],
        @"model_speed": mSpeeds[MAX(0, MIN(2, self.modelSpeedSeg.selectedSegment))],
        @"action_speed": aSpeeds[MAX(0, MIN(2, self.actionSpeedSeg.selectedSegment))],
        @"cursor_mode": cModes[MAX(0, MIN(1, self.cursorModeSeg.selectedSegment))],
        @"capture_strategy": capModes[MAX(0, MIN(2, self.captureModeSeg.selectedSegment))],
        @"enable_system_one_probe": self.sysOneCheck.settingValue,
        @"completion_tip": self.completionCheck.settingValue,
        @"enable_voice_reply": backend == 1
            ? (self.abVoiceReply ? @(self.legacyEnableVoiceReply) : @NO)
            : self.voiceReplyCheck.settingValue,
        @"enable_document_edits": self.docCheck.settingValue,
        @"enable_ax_tree": self.axCheck.settingValue,
        @"require_wake_word": self.wakeCheck.settingValue,
        @"pause_on_other_mic": self.sharedMicCheck.settingValue,
        @"prefer_realtime": self.realtimeCheck.settingValue,
        @"parallel_speech": self.parallelSpeechCheck.settingValue,
        @"enable_auto_memory": self.autoMemoryCheck ? self.autoMemoryCheck.settingValue : @YES,
        @"custom_instructions": self.customPromptView.string ?: @"",
    };
    NSData *json = [NSJSONSerialization dataWithJSONObject:dict options:0 error:nil];
    if (json) {
        NSString *str = [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding];
        DoudiveCallbacks cbs = doudive_get_callbacks();
        if (cbs.on_settings_json) cbs.on_settings_json(str.UTF8String);
    }
    doudive_ui_set_model_label(modelId.UTF8String);
    [self updateSettingsLabels];
}

- (NSUInteger)permissionMask {
    return (self.canSee?1u:0u)|(self.canAct?2u:0u)|(self.canHear?4u:0u);
}
- (void)showPermissionIntro:(id)sender {
    if(!self.intro) {
        self.intro=[DDPermissionIntro new];
        self.intro.preferences=NSUserDefaults.standardUserDefaults;
        __weak typeof(self) weak=self;
        self.intro.request=^(DDPermissionStep step){
            switch(step){
                case DDScreenStep: [weak onOpenScreenPerm:nil];break;
                case DDControlStep: [weak onOpenAxPerm:nil];break;
                case DDMicStep: [weak onOpenMicPerm:nil];break;
                default: break;
            }
        };
        self.intro.refresh=^{[weak onRefreshPermsClicked:nil];};
    }
    [self.intro present:self.permissionMask];
    if(sender)[self onRefreshPermsClicked:nil];
}
- (void)receivePermissions {
    [self.intro update:self.permissionMask];
    if(self.initialPermissionsReceived)return;
    self.initialPermissionsReceived=YES;
#ifndef DOUDIVE_DESKTOP_CHECK
    if(self.flight && (!self.canSee || !self.canAct) &&
       ![NSUserDefaults.standardUserDefaults boolForKey:DDIntroFinished] && !self.intro.panel.visible)
        [self showPermissionIntro:nil];
#endif
}
- (void)onOpenScreenPerm:(id)sender { (void)sender; DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_open_permission) c.on_open_permission(0); }
- (void)onOpenAxPerm:(id)sender { (void)sender; DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_open_permission) c.on_open_permission(1); }
- (void)onOpenInputPerm:(id)sender { (void)sender; DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_open_permission) c.on_open_permission(3); }
- (void)onOpenMicPerm:(id)sender {
    (void)sender;
    if (doudive_mic_permission_status() == 0) doudive_mic_request_permission();
    else { DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_open_permission) c.on_open_permission(2); }
}
- (void)onRefreshPermsClicked:(id)sender { (void)sender; DoudiveCallbacks c = doudive_get_callbacks(); if (c.on_refresh_permissions) c.on_refresh_permissions(); }

- (void)onConfirmApprove:(id)sender {
    (void)sender;
    if (!self.confirmationID || !self.confirmPanel.visible) return;
    NSEvent *event=NSApp.currentEvent;
    if (event && (event.timestamp < self.confirmationTime || DDIsAgentInput(event.CGEvent))) return;
    uint64_t identifier=self.confirmationID;
    self.confirmationID=0;
    [self.confirmTimer invalidate]; self.confirmTimer = nil;
    [self.confirmPanel orderOut:nil];
    DoudiveCallbacks c = doudive_get_callbacks();
    if (c.on_confirm_decision) c.on_confirm_decision(identifier,true);
}
- (void)onConfirmDeny:(id)sender {
    (void)sender;
    uint64_t identifier=self.confirmationID;
    self.confirmationID=0;
    [self.confirmTimer invalidate]; self.confirmTimer = nil;
    [self.confirmPanel orderOut:nil];
    DoudiveCallbacks c = doudive_get_callbacks();
    if (c.on_confirm_decision) c.on_confirm_decision(identifier,false);
}

@end

#pragma mark - C Bridge Entry Points

void doudive_bridge_init(DoudiveCallbacks callbacks) { gCallbacks = callbacks; }

void doudive_app_run(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        // Only the installed GUI owns the incident log. In standalone tools
        // resolving NSBundle from a media thread can take several seconds.
        atomic_store_explicit(&gRuntimeLogging,
            [NSBundle.mainBundle.bundleURL.pathExtension isEqualToString:@"app"] &&
            [NSBundle.mainBundle.bundleIdentifier isEqualToString:@"com.doudive.macos"],
            memory_order_release);
        gUI = [[DoudiveUIController alloc] init];
        [NSApp setDelegate:gUI];
        [NSApp run];
    }
}

void doudive_request_stop(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ [gUI onStopClicked:nil]; });
}

void doudive_app_quit(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        // Let the CLI propagate the real result after Cocoa's run loop exits.
        [NSApp stop:nil];
        [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint
            modifierFlags:0 timestamp:0 windowNumber:0 context:nil subtype:0 data1:0 data2:0] atStart:NO];
    });
}

// Restore visibility for one identified running browser. No URL dispatch, tab switch or input.
// The execution owner must still check the current document and address.
bool doudive_resume_browser(const char *bundle) {
    @autoreleasepool {
        NSString *identity = (bundle && *bundle) ? [NSString stringWithUTF8String:bundle] : nil;
        if (!identity) {
            NSURL *handler = [NSWorkspace.sharedWorkspace URLForApplicationToOpenURL:
                [NSURL URLWithString:@"https://example.org/"]];
            if (!handler) return false;
            identity = [NSBundle bundleWithURL:handler].bundleIdentifier;
        }
        if (!identity.length) return false;
        NSArray<NSRunningApplication *> *apps =
            [NSRunningApplication runningApplicationsWithBundleIdentifier:identity];
        if (apps.count != 1) return false;
        NSRunningApplication *app = apps.firstObject;
        if (app.terminated || app.activationPolicy != NSApplicationActivationPolicyRegular ||
            app.processIdentifier == NSProcessInfo.processInfo.processIdentifier) return false;
        if (app.active) return true;
        // NSRunningApplication can decline activation when the command
        // panel is non-activating. Hand off on the main queue. Request
        // reactivation only for this same, still-running application URL.
        NSURL *path = app.bundleURL;
        if (!path.isFileURL) return false;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (app.terminated || app.active) return;
            if (app.hidden) [app unhide];
            if (NSApp.active) [NSApp yieldActivationToApplication:app];
            if ([app activateWithOptions:0]) return;
            if (app.terminated || ![app.bundleURL isEqual:path]) return;
            NSWorkspaceOpenConfiguration *options = NSWorkspaceOpenConfiguration.configuration;
            options.activates = YES;
            options.createsNewApplicationInstance = NO;
            options.allowsRunningApplicationSubstitution = NO;
            options.addsToRecentItems = NO;
            options.promptsUserIfNeeded = NO;
            [NSWorkspace.sharedWorkspace openApplicationAtURL:path configuration:options completionHandler:nil];
        });
        return true;
    }
}

// Only resolve an exact system-provided name. Do not expose installed
// applications, paths or a model-supplied bundle id to the planner.
static NSDictionary<NSString *, NSString *> *DDSystemAppNames(void) {
        static NSDictionary<NSString *, NSString *> *aliases;
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            NSMutableDictionary *index = [NSMutableDictionary dictionary];
            NSFileManager *fm = NSFileManager.defaultManager;
            for (NSString *folder in @[@"/System/Applications", @"/System/Applications/Utilities"]) {
                for (NSString *file in [fm contentsOfDirectoryAtPath:folder error:nil]) {
                    if (![file.pathExtension isEqualToString:@"app"]) continue;
                    NSString *path = [folder stringByAppendingPathComponent:file];
                    NSString *base = file.stringByDeletingPathExtension;
                    NSString *label = [fm displayNameAtPath:path];
                    if ([label.pathExtension isEqualToString:@"app"]) label = label.stringByDeletingPathExtension;
                    for (NSString *key in @[base.lowercaseString, label.lowercaseString ?: @""]) {
                        if (!key.length) continue;
                        NSString *old = index[key];
                        index[key] = old && ![old isEqualToString:base] ? @"" : base;
                    }
                }
            }
            aliases = [index copy];
        });
        return aliases;
}

bool doudive_system_app_name(const char *name, char *buf, size_t buf_len) {
    if (!name || !*name || !buf || !buf_len) return false;
    @autoreleasepool {
        NSString *query = [NSString stringWithUTF8String:name].lowercaseString;
        if (!query.length || query.length > 100) return false;
        if ([query isEqual:@"浏览器"] || [query isEqual:@"默认浏览器"]) {
            // Resolve the installed HTTPS handler locally. This lookup
            // opens no page and does not change the user's default.
            NSURL *handler = [NSWorkspace.sharedWorkspace URLForApplicationToOpenURL:
                [NSURL URLWithString:@"https://example.org/"]];
            if (!handler.isFileURL || ![handler.pathExtension.lowercaseString isEqual:@"app"])return false;
            NSString *app = handler.lastPathComponent.stringByDeletingPathExtension;
            return app.length && [app getCString:buf maxLength:buf_len encoding:NSUTF8StringEncoding];
        }
        NSString *resolved = DDSystemAppNames()[query];
        return resolved.length && [resolved getCString:buf maxLength:buf_len encoding:NSUTF8StringEncoding];
    }
}

// Only compare a literal bundle file name. Never match a document title
// or allow the caller to supply a path. Resolver and hinting use the same
// boundary, and a collision between running instances is ambiguous.
static NSString *DDRunningName(NSRunningApplication *app) {
    if (app.terminated || !app.finishedLaunching ||
        app.activationPolicy != NSApplicationActivationPolicyRegular ||
        !app.bundleIdentifier.length || !app.bundleURL.fileURL ||
        [app.bundleIdentifier isEqual:NSBundle.mainBundle.bundleIdentifier] ||
        ![app.bundleURL.pathExtension.lowercaseString isEqual:@"app"]) return nil;
    return app.bundleURL.lastPathComponent.stringByDeletingPathExtension;
}

int32_t doudive_running_native_pid(const char *name) {
    if (!name || !*name) return 0;
    @autoreleasepool {
        NSString *query = [NSString stringWithUTF8String:name];
        if (!query.length || query.length > 100) return 0;
        int32_t pid = 0;
        for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
            NSString *base = DDRunningName(app);
            if (!base.length || [base caseInsensitiveCompare:query] != NSOrderedSame) continue;
            if (pid) return 0;
            pid = app.processIdentifier;
        }
        return pid > 0 && doudive_native_container(pid, "about:blank") ? pid : 0;
    }
}

// A resume must never start a process, issue an open-file event, switch
// documents, or retry against a different owner. Caller retains the AX
// window before activation and compares it again afterwards.
bool doudive_return_to_native(int32_t pid, int32_t from) {
    @autoreleasepool {
        if (pid <= 0 || from <= 0 || pid == from) return false;
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (!DDRunningName(app).length || app.hidden ||
            !doudive_native_container(pid, "about:blank")) return false;
        if (NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier != from ||
            app.terminated) return false;
        return [app activateWithOptions:0];
    }
}

// Only return fragments actually present in this request. Canonical
// identities stay on this host and are used only to merge aliases.
bool doudive_app_mentions(const char *goal, char *buf, size_t buf_len) {
    if (!goal || !*goal || !buf || !buf_len) return false;
    @autoreleasepool {
        NSString *text = [NSString stringWithUTF8String:goal];
        if (!text.length || text.length > 2200) return false;
        NSDictionary *names = DDSystemAppNames();
        NSMutableArray *matches = [NSMutableArray array];
        for (NSString *key in names) {
            if (key.length < 2 || ![names[key] length]) continue;
            NSRange found = [text rangeOfString:key options:NSCaseInsensitiveSearch];
            if (found.location != NSNotFound)
                [matches addObject:[text substringWithRange:found]];
        }
        for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
            NSString *base = DDRunningName(app);
            if (base.length < 2 || names[base.lowercaseString]) continue;
            NSRange found = [text rangeOfString:base options:NSCaseInsensitiveSearch];
            if (found.location != NSNotFound)
                [matches addObject:[text substringWithRange:found]];
        }
        NSData *json = [NSJSONSerialization dataWithJSONObject:matches options:0 error:nil];
        if (!json.length || json.length >= buf_len) return false;
        memcpy(buf, json.bytes, json.length);
        buf[json.length] = 0;
        return true;
    }
}

// System resources can be installed by the OS download service. Ownership
// of a single file cannot prove its enclosing directories are protected.
// Use the resolved local path and reject writable or untrusted ancestors.
static bool DDReadOnlySystemResource(NSString *path) {
    if (![path hasPrefix:@"/System/Library/"] || path.length > 4096) return false;
    NSFileManager *fm = NSFileManager.defaultManager;
    for (NSUInteger depth = 0; depth < 48; ++depth) {
        NSDictionary *attrs = [fm attributesOfItemAtPath:path error:nil];
        if (!attrs[NSFilePosixPermissions] || [fm isWritableFileAtPath:path] ||
            ([attrs[NSFilePosixPermissions] unsignedIntegerValue] & 0022) != 0) return false;
        NSString *type = attrs[NSFileType];
        if (![type isEqual:NSFileTypeDirectory] &&
            (depth != 0 || ![type isEqual:NSFileTypeRegular])) return false;
        bool system = [attrs[NSFileOwnerAccountID] isEqual:@0];
        if ([path isEqualToString:@"/System/Library"]) return system;
        if (!system && ![attrs[NSFileOwnerAccountName] isEqualToString:@"_nsurlsessiond"]) return false;
        path = path.stringByDeletingLastPathComponent;
    }
    return false;
}

// Native apps may render their own results in an anonymous HTML view.
// Keep all registered web handlers under the browser controls policy.
bool doudive_native_container(int32_t pid, const char *location) {
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (!app.bundleIdentifier.length || !app.bundleURL ||
            app.activationPolicy != NSApplicationActivationPolicyRegular) return false;
        NSBundle *bundle = [NSBundle bundleWithURL:app.bundleURL];
        if (![bundle.bundleIdentifier isEqualToString:app.bundleIdentifier]) return false;
        // Renderers can load an embedded resource or an OS-managed asset
        // outside the app bundle. Never accept an arbitrary user file.
        NSString *address = location ? [NSString stringWithUTF8String:location] : nil;
        if (![address isEqualToString:@"about:blank"]) {
            NSURL *url = address ? [NSURL URLWithString:address] : nil;
            if (!url.fileURL || url.host.length || url.query || url.fragment ||
                !bundle.resourceURL || !url.path.isAbsolutePath) return false;
            NSString *path = url.URLByResolvingSymlinksInPath.URLByStandardizingPath.path;
            if ([url.path hasPrefix:@"/System/Library/"]) {
                if (!DDReadOnlySystemResource(path)) return false;
            } else {
                NSString *base = bundle.resourceURL.URLByResolvingSymlinksInPath.URLByStandardizingPath.path;
                if (!base.length || (![url.path isEqualToString:base] &&
                                     ![url.path hasPrefix:[base stringByAppendingString:@"/"]])) return false;
                if (![path isEqualToString:base] && ![path hasPrefix:[base stringByAppendingString:@"/"]])
                    return false;
            }
        }
        for (NSDictionary *entry in [bundle objectForInfoDictionaryKey:@"CFBundleURLTypes"]) {
            for (NSString *scheme in entry[@"CFBundleURLSchemes"]) {
                if ([scheme.lowercaseString isEqual:@"https"] || [scheme.lowercaseString isEqual:@"http"])
                    return false;
            }
        }
        static NSSet *browsers;
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            NSMutableSet *handlers = [NSMutableSet set];
            for (NSString *scheme in @[@"https", @"http"]) {
                NSURL *url = [NSURL URLWithString:[scheme stringByAppendingString:@"://example.invalid/"]];
                for (NSURL *path in [NSWorkspace.sharedWorkspace URLsForApplicationsToOpenURL:url]) {
                    NSString *identifier = [NSBundle bundleWithURL:path].bundleIdentifier;
                    if (identifier) [handlers addObject:identifier];
                }
            }
            browsers = [handlers copy];
        });
        return browsers.count && ![browsers containsObject:app.bundleIdentifier];
    }
}

bool doudive_frontmost_bundle_id(char *buf, size_t buf_len) {
    if (!buf || buf_len == 0) return false;
    @autoreleasepool {
        NSRunningApplication *app = [[NSWorkspace sharedWorkspace] frontmostApplication];
        NSString *bid = app.bundleIdentifier;
        if (!bid || !bid.UTF8String) { buf[0] = '\0'; return false; }
        strncpy(buf, bid.UTF8String, buf_len - 1);
        buf[buf_len - 1] = '\0';
        return true;
    }
}

bool doudive_frontmost_app_info(int32_t *out_pid, char *name_buf, size_t name_len) {
    @autoreleasepool {
        NSRunningApplication *app = [[NSWorkspace sharedWorkspace] frontmostApplication];
        if (!app) return false;
        if (out_pid) *out_pid = (int32_t)app.processIdentifier;
        if (name_buf && name_len > 0) {
            NSString *nm = app.localizedName ?: app.bundleIdentifier ?: @"Unknown";
            if (nm.UTF8String) {
                strncpy(name_buf, nm.UTF8String, name_len - 1);
                name_buf[name_len - 1] = '\0';
            } else {
                name_buf[0] = '\0';
            }
        }
        return true;
    }
}

static NSString *DDBundleTailTag(NSString *bundleId, NSString *displayName) {
    if (!bundleId.length) return nil;
    NSArray<NSString *> *parts = [bundleId componentsSeparatedByString:@"."];
    NSString *tail = parts.lastObject;
    if (!tail.length || tail.length < 3 || tail.length > 24) return nil;
    NSString *lower = tail.lowercaseString;
    if ([lower isEqualToString:@"app"] || [lower isEqualToString:@"desktop"] ||
        [lower isEqualToString:@"macos"] || [lower isEqualToString:@"client"] ||
        [lower isEqualToString:@"helper"] || [lower isEqualToString:@"launcher"]) return nil;
    if (displayName.length && [displayName.lowercaseString containsString:lower]) return nil;
    NSCharacterSet *allowed = [NSCharacterSet characterSetWithCharactersInString:
        @"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_"];
    if ([tail rangeOfCharacterFromSet:allowed.invertedSet].location != NSNotFound) return nil;
    return tail;
}

static NSString *DDStripAppSuffix(NSString *s) {
    if (!s.length) return @"";
    return [s.pathExtension.lowercaseString isEqualToString:@"app"]
        ? s.stringByDeletingPathExtension : s;
}

static NSString *DDToPinyinCompact(NSString *text) {
    if (!text.length) return @"";
    NSMutableString *m = [text mutableCopy];
    CFStringTransform((__bridge CFMutableStringRef)m, NULL, kCFStringTransformToLatin, false);
    CFStringTransform((__bridge CFMutableStringRef)m, NULL, kCFStringTransformStripDiacritics, false);
    NSString *lower = m.lowercaseString;
    NSMutableString *out = [NSMutableString stringWithCapacity:lower.length];
    for (NSUInteger i = 0; i < lower.length; i++) {
        unichar c = [lower characterAtIndex:i];
        if ((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9')) {
            [out appendFormat:@"%C", c];
        }
    }
    return out;
}

// Minimum Levenshtein distance between `a` and any prefix of `b` whose length is within
// `[len(a)-1, len(a)+1]` (bounded to 32 chars). Handles Mandarin ASR homophones cleanly
// (e.g. "jianyin" vs "jianyingzhuanyeban" -> distance 1).
static int DDPrefixEditDistance(NSString *a, NSString *b) {
    NSUInteger m = MIN(a.length, (NSUInteger)32);
    NSUInteger n = MIN(b.length, (NSUInteger)32);
    if (m == 0 || n == 0) return 99;
    NSUInteger maxN = MIN(n, m + 2);
    int prev[35], curr[35];
    for (NSUInteger j = 0; j <= maxN; j++) prev[j] = (int)j;
    for (NSUInteger i = 1; i <= m; i++) {
        unichar ca = [a characterAtIndex:i - 1];
        curr[0] = (int)i;
        for (NSUInteger j = 1; j <= maxN; j++) {
            unichar cb = [b characterAtIndex:j - 1];
            int cost = (ca == cb) ? 0 : 1;
            int del = prev[j] + 1;
            int ins = curr[j - 1] + 1;
            int sub = prev[j - 1] + cost;
            curr[j] = MIN(MIN(del, ins), sub);
        }
        memcpy(prev, curr, sizeof(int) * (maxN + 1));
    }
    int best = 99;
    NSUInteger lo = (m > 1) ? (m - 1) : 1;
    NSUInteger hi = MIN(maxN, m + 1);
    for (NSUInteger j = lo; j <= hi; j++) {
        if (prev[j] < best) best = prev[j];
    }
    return best;
}

// Phonetic score (0..=2) used ONLY when literal matching fails. Requires >= 4 Pinyin letters so
// unrelated short names never collide.
static int DDPinyinMatchScore(NSString *queryPy, NSString *candidate) {
    if (queryPy.length < 4 || !candidate.length) return 0;
    NSString *candPy = DDToPinyinCompact(DDStripAppSuffix(candidate));
    if (candPy.length < 4) return 0;
    if ([candPy isEqualToString:queryPy]) return 2;
    if ([candPy hasPrefix:queryPy] || [queryPy hasPrefix:candPy]) return 2;
    if (queryPy.length >= 5) {
        int dist = DDPrefixEditDistance(queryPy, candPy);
        if (dist <= 1) return 1;
    }
    return 0;
}

static int DDAppMatchScore(NSString *queryLower, NSString *queryCompact, NSString *candidate) {
    if (!queryLower.length || !candidate.length) return 0;
    NSString *cand = DDStripAppSuffix(candidate).lowercaseString;
    if (!cand.length) return 0;
    if ([cand isEqualToString:queryLower]) return 3;
    NSString *candCompact = [[cand componentsSeparatedByCharactersInSet:
        NSCharacterSet.whitespaceAndNewlineCharacterSet] componentsJoinedByString:@""];
    if (queryCompact.length >= 2 && [candCompact isEqualToString:queryCompact]) return 3;
    if (queryLower.length >= 2 && ([cand hasPrefix:queryLower] || [queryLower hasPrefix:cand])) return 2;
    if (queryLower.length >= 2 && [cand containsString:queryLower]) return 1;
    return 0;
}

static void DDCollectBundleCandidates(NSURL *bundleURL, NSString *localizedName, NSString *bundleId,
                                      NSMutableArray<NSString *> *out) {
    if (localizedName.length) [out addObject:localizedName];
    if (bundleURL.isFileURL) {
        NSString *stem = DDStripAppSuffix(bundleURL.lastPathComponent);
        if (stem.length) [out addObject:stem];
        NSString *disp = DDStripAppSuffix([NSFileManager.defaultManager displayNameAtPath:bundleURL.path]);
        if (disp.length) [out addObject:disp];
        NSBundle *b = [NSBundle bundleWithURL:bundleURL];
        if (b) {
            for (NSDictionary *dict in @[b.localizedInfoDictionary ?: @{}, b.infoDictionary ?: @{}]) {
                NSString *dn = dict[@"CFBundleDisplayName"];
                NSString *bn = dict[@"CFBundleName"];
                if ([dn isKindOfClass:NSString.class] && dn.length) [out addObject:dn];
                if ([bn isKindOfClass:NSString.class] && bn.length) [out addObject:bn];
            }
            if (!bundleId.length && b.bundleIdentifier.length) bundleId = b.bundleIdentifier;
        }
    }
    if (bundleId.length) {
        [out addObject:bundleId];
        NSString *tail = [bundleId componentsSeparatedByString:@"."].lastObject;
        if (tail.length >= 2) [out addObject:tail];
    }
}

static void DDUnminimizeAppWindows(pid_t pid) {
    if (pid <= 0) return;
    AXUIElementRef appEl = AXUIElementCreateApplication(pid);
    if (!appEl) return;
    AXUIElementSetMessagingTimeout(appEl, 0.15f);
    CFTypeRef winsRef = NULL;
    if (AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute, &winsRef) == kAXErrorSuccess && winsRef) {
        if (CFGetTypeID(winsRef) == CFArrayGetTypeID()) {
            CFArrayRef arr = (CFArrayRef)winsRef;
            CFIndex count = MIN(CFArrayGetCount(arr), (CFIndex)12);
            for (CFIndex i = 0; i < count; i++) {
                AXUIElementRef win = (AXUIElementRef)CFArrayGetValueAtIndex(arr, i);
                if (!win) continue;
                CFTypeRef minVal = NULL;
                if (AXUIElementCopyAttributeValue(win, kAXMinimizedAttribute, &minVal) == kAXErrorSuccess && minVal) {
                    if (CFGetTypeID(minVal) == CFBooleanGetTypeID() && CFBooleanGetValue((CFBooleanRef)minVal)) {
                        AXUIElementSetAttributeValue(win, kAXMinimizedAttribute, kCFBooleanFalse);
                    }
                    CFRelease(minVal);
                }
            }
        }
        CFRelease(winsRef);
    }
    CFRelease(appEl);
}

bool doudive_running_apps_summary(char *buf, size_t buf_len) {
    if (!buf || buf_len == 0) return false;
    @autoreleasepool {
        pid_t selfPid = [[NSProcessInfo processInfo] processIdentifier];
        pid_t frontPid = [[NSWorkspace sharedWorkspace] frontmostApplication].processIdentifier;
        NSMutableSet<NSNumber *> *onScreenPids = [NSMutableSet set];
        CFArrayRef wins = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID);
        if (wins) {
            CFIndex count = CFArrayGetCount(wins);
            for (CFIndex i = 0; i < count; i++) {
                NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(wins, i);
                NSNumber *layer = info[(__bridge NSString *)kCGWindowLayer];
                NSNumber *ownerPid = info[(__bridge NSString *)kCGWindowOwnerPID];
                if (layer && layer.intValue == 0 && ownerPid) {
                    [onScreenPids addObject:ownerPid];
                }
            }
            CFRelease(wins);
        }

        NSMutableArray<NSString *> *frontList = [NSMutableArray array];
        NSMutableArray<NSString *> *visibleList = [NSMutableArray array];
        NSMutableArray<NSString *> *bgList = [NSMutableArray array];
        for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
            if (app.terminated || app.activationPolicy != NSApplicationActivationPolicyRegular) continue;
            pid_t pid = app.processIdentifier;
            if (pid <= 0 || pid == selfPid) continue;
            NSString *name = app.localizedName;
            if (!name.length && app.bundleURL.isFileURL) {
                name = DDStripAppSuffix(app.bundleURL.lastPathComponent);
            }
            if (!name.length) continue;
            NSString *tag = DDBundleTailTag(app.bundleIdentifier, name);
            NSString *label = tag.length ? [NSString stringWithFormat:@"%@[%@]", name, tag] : name;
            if (pid == frontPid) {
                [frontList addObject:[NSString stringWithFormat:@"%@(前台)", label]];
            } else if ([onScreenPids containsObject:@(pid)]) {
                [visibleList addObject:[NSString stringWithFormat:@"%@(当前屏)", label]];
            } else if (app.hidden) {
                [bgList addObject:[NSString stringWithFormat:@"%@(已隐藏)", label]];
            } else {
                [bgList addObject:[NSString stringWithFormat:@"%@(后台/其他空间)", label]];
            }
        }

        NSMutableArray<NSString *> *all = [NSMutableArray array];
        [all addObjectsFromArray:frontList];
        [all addObjectsFromArray:visibleList];
        [all addObjectsFromArray:bgList];
        if (all.count == 0) {
            buf[0] = '\0';
            return false;
        }
        if (all.count > 24) {
            [all removeObjectsInRange:NSMakeRange(24, all.count - 24)];
        }
        NSString *summary = [NSString stringWithFormat:@"[运行中应用] %@", [all componentsJoinedByString:@", "]];
        const char *utf8 = summary.UTF8String;
        if (!utf8 || !*utf8) {
            buf[0] = '\0';
            return false;
        }
        strncpy(buf, utf8, buf_len - 1);
        buf[buf_len - 1] = '\0';
        return true;
    }
}

bool doudive_open_or_activate_app(const char *query_c, int32_t *out_pid, char *out_name, size_t out_name_len) {
    if (!query_c || !*query_c) return false;
    @autoreleasepool {
        NSString *raw = [[NSString stringWithUTF8String:query_c]
            stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (!raw.length || raw.length > 120 || [raw hasPrefix:@"-"] || [raw containsString:@"/"]) {
            return false;
        }
        NSString *queryLower = raw.lowercaseString;
        NSString *queryCompact = [[queryLower componentsSeparatedByCharactersInSet:
            NSCharacterSet.whitespaceAndNewlineCharacterSet] componentsJoinedByString:@""];
        NSString *queryPy = DDToPinyinCompact(raw);
        pid_t selfPid = [[NSProcessInfo processInfo] processIdentifier];

        // Resolve default browser alias directly.
        NSURL *targetURL = nil;
        NSRunningApplication *matchedRunning = nil;
        if ([queryLower isEqualToString:@"浏览器"] || [queryLower isEqualToString:@"默认浏览器"] ||
            [queryLower isEqualToString:@"browser"]) {
            NSURL *handler = [NSWorkspace.sharedWorkspace URLForApplicationToOpenURL:
                [NSURL URLWithString:@"https://example.org/"]];
            if (handler.isFileURL && [handler.pathExtension.lowercaseString isEqualToString:@"app"]) {
                targetURL = handler;
            }
        }

        // Map localized system alias if present (e.g. 系统设置 -> System Settings).
        NSString *sysAlias = DDSystemAppNames()[queryLower];
        NSString *aliasLower = sysAlias.length ? sysAlias.lowercaseString : nil;
        NSString *aliasCompact = aliasLower.length
            ? [[aliasLower componentsSeparatedByCharactersInSet:
                NSCharacterSet.whitespaceAndNewlineCharacterSet] componentsJoinedByString:@""]
            : nil;

        // Pass 1: Match already-running regular applications (supports localized names, bundle names,
        // and bundle ID tails such as "Codex" -> ChatGPT.app / com.openai.codex, "微信" -> WeChat.app).
        if (!targetURL) {
            int bestScore = 0;
            for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
                if (app.terminated || app.activationPolicy != NSApplicationActivationPolicyRegular) continue;
                if (app.processIdentifier <= 0 || app.processIdentifier == selfPid) continue;
                NSMutableArray<NSString *> *cands = [NSMutableArray array];
                DDCollectBundleCandidates(app.bundleURL, app.localizedName, app.bundleIdentifier, cands);
                int score = 0;
                for (NSString *c in cands) {
                    int s1 = DDAppMatchScore(queryLower, queryCompact, c);
                    int s2 = aliasLower.length ? DDAppMatchScore(aliasLower, aliasCompact, c) : 0;
                    score = MAX(score, MAX(s1, s2));
                }
                if (score > bestScore) {
                    bestScore = score;
                    matchedRunning = app;
                }
            }
            if (bestScore >= 2 && matchedRunning) {
                targetURL = matchedRunning.bundleURL;
            } else if (bestScore == 1 && matchedRunning) {
                targetURL = matchedRunning.bundleURL;
            } else {
                matchedRunning = nil;
            }
        }

        // Pass 2: Scan top-level .app bundles in standard macOS app directories (never Helpers sub-apps).
        if (!targetURL) {
            NSFileManager *fm = NSFileManager.defaultManager;
            NSString *userApps = [NSHomeDirectory() stringByAppendingPathComponent:@"Applications"];
            NSArray<NSString *> *dirs = @[
                @"/Applications",
                userApps,
                @"/System/Applications",
                @"/System/Applications/Utilities",
                @"/System/Volumes/Preboot/Cryptexes/App/System/Applications",
            ];
            int bestScore = 0;
            NSURL *bestURL = nil;
            for (NSString *dir in dirs) {
                NSArray<NSString *> *entries = [fm contentsOfDirectoryAtPath:dir error:nil];
                for (NSString *entry in entries) {
                    if (![entry.pathExtension.lowercaseString isEqualToString:@"app"]) continue;
                    NSURL *url = [NSURL fileURLWithPath:[dir stringByAppendingPathComponent:entry]];
                    NSMutableArray<NSString *> *cands = [NSMutableArray array];
                    DDCollectBundleCandidates(url, nil, nil, cands);
                    int score = 0;
                    for (NSString *c in cands) {
                        int s1 = DDAppMatchScore(queryLower, queryCompact, c);
                        int s2 = aliasLower.length ? DDAppMatchScore(aliasLower, aliasCompact, c) : 0;
                        score = MAX(score, MAX(s1, s2));
                    }
                    if (score > bestScore) {
                        bestScore = score;
                        bestURL = url;
                    }
                }
            }
            if (bestScore >= 1 && bestURL) {
                targetURL = bestURL;
            }
        }

        // Pass 3 (Phonetic Pinyin fallback when literal match fails): resolves Mandarin ASR
        // homophones universally (e.g. "简印"/"剪影" -> "剪映专业版", "微兴" -> "微信").
        if (!targetURL && queryPy.length >= 4) {
            int bestPy = 0;
            NSURL *bestURL = nil;
            for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
                if (app.terminated || app.activationPolicy != NSApplicationActivationPolicyRegular) continue;
                if (app.processIdentifier <= 0 || app.processIdentifier == selfPid) continue;
                NSMutableArray<NSString *> *cands = [NSMutableArray array];
                DDCollectBundleCandidates(app.bundleURL, app.localizedName, app.bundleIdentifier, cands);
                int score = 0;
                for (NSString *c in cands) {
                    score = MAX(score, DDPinyinMatchScore(queryPy, c));
                }
                if (score > bestPy) {
                    bestPy = score;
                    matchedRunning = app;
                    bestURL = app.bundleURL;
                }
            }
            if (bestPy < 2) {
                NSFileManager *fm = NSFileManager.defaultManager;
                NSString *userApps = [NSHomeDirectory() stringByAppendingPathComponent:@"Applications"];
                NSArray<NSString *> *dirs = @[
                    @"/Applications",
                    userApps,
                    @"/System/Applications",
                    @"/System/Applications/Utilities",
                ];
                for (NSString *dir in dirs) {
                    NSArray<NSString *> *entries = [fm contentsOfDirectoryAtPath:dir error:nil];
                    for (NSString *entry in entries) {
                        if (![entry.pathExtension.lowercaseString isEqualToString:@"app"]) continue;
                        NSURL *url = [NSURL fileURLWithPath:[dir stringByAppendingPathComponent:entry]];
                        NSMutableArray<NSString *> *cands = [NSMutableArray array];
                        DDCollectBundleCandidates(url, nil, nil, cands);
                        int score = 0;
                        for (NSString *c in cands) {
                            score = MAX(score, DDPinyinMatchScore(queryPy, c));
                        }
                        if (score > bestPy) {
                            bestPy = score;
                            matchedRunning = nil;
                            bestURL = url;
                        }
                    }
                }
            }
            if (bestPy >= 1 && bestURL) {
                targetURL = bestURL;
            }
        }

        if (!targetURL) return false;

        if (matchedRunning) {
            if (matchedRunning.hidden) [matchedRunning unhide];
            DDUnminimizeAppWindows(matchedRunning.processIdentifier);
        }

        NSWorkspaceOpenConfiguration *cfg = [NSWorkspaceOpenConfiguration configuration];
        cfg.activates = YES;
        cfg.createsNewApplicationInstance = NO;
        cfg.promptsUserIfNeeded = NO;
        cfg.addsToRecentItems = NO;

        __block int32_t launchedPid = matchedRunning ? (int32_t)matchedRunning.processIdentifier : 0;
        __block NSString *launchedName = matchedRunning.localizedName
            ?: DDStripAppSuffix(targetURL.lastPathComponent);
        __block BOOL openOk = NO;

        if (NSThread.isMainThread) {
            if (matchedRunning) {
                if (NSApp.active) [NSApp yieldActivationToApplication:matchedRunning];
                [matchedRunning activateWithOptions:0];
            }
            [NSWorkspace.sharedWorkspace openApplicationAtURL:targetURL
                                                configuration:cfg
                                            completionHandler:nil];
            openOk = YES;
        } else {
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [NSWorkspace.sharedWorkspace openApplicationAtURL:targetURL
                                                configuration:cfg
                                            completionHandler:^(NSRunningApplication *app, NSError *err) {
                if (app && !err) {
                    launchedPid = (int32_t)app.processIdentifier;
                    if (app.localizedName.length) launchedName = app.localizedName;
                    openOk = YES;
                }
                dispatch_semaphore_signal(sem);
            }];
            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.2 * NSEC_PER_SEC)));
            if (launchedPid > 0) {
                NSRunningApplication *liveApp =
                    [NSRunningApplication runningApplicationWithProcessIdentifier:launchedPid];
                if (liveApp) {
                    if (liveApp.hidden) [liveApp unhide];
                    DDUnminimizeAppWindows(launchedPid);
                    [liveApp activateWithOptions:0];
                }
                openOk = YES;
            }
        }

        if (!openOk) return false;
        if (out_pid) *out_pid = launchedPid;
        if (out_name && out_name_len > 0) {
            const char *utf8 = launchedName.UTF8String;
            if (utf8) {
                strncpy(out_name, utf8, out_name_len - 1);
                out_name[out_name_len - 1] = '\0';
            } else {
                out_name[0] = '\0';
            }
        }
        return true;
    }
}

// Suggests up to 5 closest installed macOS application names (by Pinyin or ASCII edit distance)
// when `open_app` fails, enabling the model to self-correct ASR typos in one step.
bool doudive_suggest_similar_apps(const char *query_c, char *buf, size_t buf_len) {
    if (!query_c || !*query_c || !buf || buf_len == 0) return false;
    buf[0] = '\0';
    @autoreleasepool {
        NSString *raw = [[NSString stringWithUTF8String:query_c]
            stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        NSString *queryPy = DDToPinyinCompact(raw);
        if (queryPy.length < 3) return false;

        NSFileManager *fm = NSFileManager.defaultManager;
        NSString *userApps = [NSHomeDirectory() stringByAppendingPathComponent:@"Applications"];
        NSArray<NSString *> *dirs = @[ @"/Applications", userApps, @"/System/Applications" ];
        NSMutableArray<NSDictionary *> *scored = [NSMutableArray array];
        NSMutableSet<NSString *> *seen = [NSMutableSet set];

        for (NSString *dir in dirs) {
            NSArray<NSString *> *entries = [fm contentsOfDirectoryAtPath:dir error:nil];
            for (NSString *entry in entries) {
                if (![entry.pathExtension.lowercaseString isEqualToString:@"app"]) continue;
                NSString *fullPath = [dir stringByAppendingPathComponent:entry];
                NSString *disp = DDStripAppSuffix([fm displayNameAtPath:fullPath]);
                if (!disp.length || [seen containsObject:disp]) continue;
                [seen addObject:disp];
                NSURL *url = [NSURL fileURLWithPath:fullPath];
                NSMutableArray<NSString *> *cands = [NSMutableArray array];
                DDCollectBundleCandidates(url, disp, nil, cands);
                int bestDist = 99;
                for (NSString *c in cands) {
                    NSString *cpy = DDToPinyinCompact(DDStripAppSuffix(c));
                    if (cpy.length < 3) continue;
                    int d = DDPrefixEditDistance(queryPy, cpy);
                    if (d < bestDist) bestDist = d;
                }
                int maxDist = (queryPy.length >= 6) ? 3 : 2;
                if (bestDist <= maxDist) {
                    [scored addObject:@{@"name": disp, @"dist": @(bestDist)}];
                }
            }
        }
        if (scored.count == 0) return false;
        [scored sortUsingComparator:^NSComparisonResult(NSDictionary *a, NSDictionary *b) {
            return [a[@"dist"] compare:b[@"dist"]];
        }];
        NSMutableArray<NSString *> *top = [NSMutableArray array];
        for (NSUInteger i = 0; i < MIN(scored.count, (NSUInteger)5); i++) {
            [top addObject:scored[i][@"name"]];
        }
        NSString *joined = [top componentsJoinedByString:@"、"];
        const char *utf8 = joined.UTF8String;
        if (!utf8 || !*utf8) return false;
        strncpy(buf, utf8, buf_len - 1);
        buf[buf_len - 1] = '\0';
        return true;
    }
}

// Finds the topmost normal window under global logical point (lx, ly), activates its owner
// application when not already frontmost (so ScreenContinuity / games do not swallow Click #1
// just to gain window focus), and reports its bundle identifier.
// Never pierces floating panels or system chrome (layer > 0 such as Spotlight, Tahoe Apps panel,
// dropdown menus, popovers, Menubar, or Dock) to activate a layer-0 window behind them.
bool doudive_activate_window_at(double lx, double ly, bool *out_switched, char *bundle_buf, size_t bundle_len) {
    if (out_switched) *out_switched = false;
    if (bundle_buf && bundle_len > 0) bundle_buf[0] = '\0';
    @autoreleasepool {
        pid_t selfPid = [[NSProcessInfo processInfo] processIdentifier];
        pid_t frontPid = [[NSWorkspace sharedWorkspace] frontmostApplication].processIdentifier;
        CGPoint pt = CGPointMake(lx, ly);

        // 1. Identify the containing display's CG frame and visible desktop area (excluding Menubar
        //    and non-autohidden Dock). Clicking in the Menubar/Dock strip must never activate a
        //    layer-0 window underneath.
        CGRect displayCg = CGRectZero;
        NSArray<NSScreen *> *screens = NSScreen.screens;
        NSScreen *primary = screens.firstObject ?: NSScreen.mainScreen;
        if (primary) {
            CGFloat primaryTop = NSMaxY(primary.frame);
            for (NSScreen *scr in screens) {
                NSRect f = scr.frame;
                CGRect cgF = CGRectMake(NSMinX(f), primaryTop - NSMaxY(f), NSWidth(f), NSHeight(f));
                if (CGRectContainsPoint(cgF, pt)) {
                    displayCg = cgF;
                    NSRect v = scr.visibleFrame;
                    CGRect cgV = CGRectMake(NSMinX(v), primaryTop - NSMaxY(v), NSWidth(v), NSHeight(v));
                    if (!CGRectContainsPoint(cgV, pt)) {
                        return false;
                    }
                    break;
                }
            }
        }

        // 2. Fast AX hit-test (80ms timeout) catches auto-hidden Dock, Spotlight / Tahoe Apps
        //    panel, Control Center, Notification Center, and open menus/popovers.
        pid_t axHitPid = 0;
        AXUIElementRef sysWide = AXUIElementCreateSystemWide();
        if (sysWide) {
            AXUIElementSetMessagingTimeout(sysWide, 0.08f);
            AXUIElementRef hitEl = NULL;
            if (AXUIElementCopyElementAtPosition(sysWide, (float)lx, (float)ly, &hitEl) == kAXErrorSuccess && hitEl) {
                pid_t p = 0;
                if (AXUIElementGetPid(hitEl, &p) == kAXErrorSuccess && p > 0 && p != selfPid) {
                    axHitPid = p;
                    CFTypeRef roleRef = NULL;
                    if (AXUIElementCopyAttributeValue(hitEl, kAXRoleAttribute, &roleRef) == kAXErrorSuccess && roleRef) {
                        if (CFGetTypeID(roleRef) == CFStringGetTypeID()) {
                            NSString *role = (__bridge NSString *)roleRef;
                            if ([role isEqualToString:@"AXMenuItem"]
                                || [role isEqualToString:@"AXMenu"]
                                || [role isEqualToString:@"AXMenuBar"]
                                || [role isEqualToString:@"AXMenuBarItem"]
                                || [role isEqualToString:@"AXDockItem"]) {
                                CFRelease(roleRef);
                                CFRelease(hitEl);
                                CFRelease(sysWide);
                                return false;
                            }
                        }
                        CFRelease(roleRef);
                    }
                }
                CFRelease(hitEl);
            }
            CFRelease(sysWide);
        }

        // 3. Scan on-screen windows front-to-back. Stop immediately on any bounded non-self
        //    layer > 0 panel (Spotlight, Tahoe Apps, popover, menu, floating window) so we never
        //    activate a layer-0 background app behind it. Skip macOS's full-screen transparent
        //    Dock/WindowServer backing layers when inside visibleFrame.
        pid_t hitPid = 0;
        CFArrayRef wins = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID);
        if (wins) {
            CFIndex count = CFArrayGetCount(wins);
            for (CFIndex i = 0; i < count; i++) {
                NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(wins, i);
                NSNumber *layer = info[(__bridge NSString *)kCGWindowLayer];
                NSNumber *ownerPid = info[(__bridge NSString *)kCGWindowOwnerPID];
                NSDictionary *boundsDict = info[(__bridge NSString *)kCGWindowBounds];
                if (!layer || !ownerPid || !boundsDict) continue;
                int layerVal = layer.intValue;
                if (layerVal < 0) continue;
                pid_t pid = ownerPid.intValue;
                if (pid <= 0 || pid == selfPid) continue;
                NSNumber *alpha = info[(__bridge NSString *)kCGWindowAlpha];
                if (alpha && alpha.doubleValue <= 0.01) continue;
                CGRect rect = CGRectZero;
                if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)boundsDict, &rect)) continue;
                if (rect.size.width < 1.0 || rect.size.height < 1.0) continue;
                if (!CGRectContainsPoint(rect, pt)) continue;

                if (layerVal > 0) {
                    BOOL coversDisplay = !CGRectIsEmpty(displayCg)
                        && rect.size.width >= displayCg.size.width * 0.90
                        && rect.size.height >= displayCg.size.height * 0.90;
                    if (coversDisplay) {
                        NSRunningApplication *ownerApp =
                            [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
                        NSString *ownerBundle = ownerApp.bundleIdentifier;
                        if ((!ownerBundle || [ownerBundle isEqualToString:@"com.apple.dock"])
                            && axHitPid != pid) {
                            continue;
                        }
                    }
                    CFRelease(wins);
                    return false;
                }

                hitPid = pid;
                break;
            }
            CFRelease(wins);
        }
        if (hitPid <= 0) return false;
        if (axHitPid > 0 && axHitPid != hitPid) {
            NSRunningApplication *axApp =
                [NSRunningApplication runningApplicationWithProcessIdentifier:axHitPid];
            NSString *axBundle = axApp.bundleIdentifier;
            BOOL isSystemOverlay = axBundle && ([axBundle isEqualToString:@"com.apple.dock"]
                || [axBundle isEqualToString:@"com.apple.Spotlight"]
                || [axBundle isEqualToString:@"com.apple.controlcenter"]
                || [axBundle isEqualToString:@"com.apple.notificationcenterui"]
                || [axBundle isEqualToString:@"com.apple.systemuiserver"]);
            if (isSystemOverlay || axApp.activationPolicy == NSApplicationActivationPolicyRegular) {
                return false;
            }
        }
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:hitPid];
        if (!app || app.terminated) return false;
        if (bundle_buf && bundle_len > 0 && app.bundleIdentifier.UTF8String) {
            strncpy(bundle_buf, app.bundleIdentifier.UTF8String, bundle_len - 1);
            bundle_buf[bundle_len - 1] = '\0';
        }
        if (hitPid != frontPid) {
            if (app.hidden) [app unhide];
            [app activateWithOptions:0];
            if (out_switched) *out_switched = true;
        }
        return true;
    }
}

// Returns the topmost normal (layer 0) visible window bounds in macOS global logical points
// for the current frontmost non-self application. Used to auto-attach a high-res Retina crop
// when a small zero-AX window (e.g. iPhone Mirroring, emulator, mini-game) occupies only a
// fraction of the display.
bool doudive_frontmost_window_rect(double *out_x, double *out_y, double *out_w, double *out_h) {
    if (!out_x || !out_y || !out_w || !out_h) return false;
    @autoreleasepool {
        pid_t selfPid = [[NSProcessInfo processInfo] processIdentifier];
        pid_t frontPid = [[NSWorkspace sharedWorkspace] frontmostApplication].processIdentifier;
        if (frontPid <= 0 || frontPid == selfPid) return false;
        CFArrayRef wins = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID);
        if (!wins) return false;
        bool found = false;
        CFIndex count = CFArrayGetCount(wins);
        for (CFIndex i = 0; i < count; i++) {
            NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(wins, i);
            NSNumber *layer = info[(__bridge NSString *)kCGWindowLayer];
            NSNumber *ownerPid = info[(__bridge NSString *)kCGWindowOwnerPID];
            NSDictionary *boundsDict = info[(__bridge NSString *)kCGWindowBounds];
            if (!layer || layer.intValue != 0 || !ownerPid || !boundsDict) continue;
            if (ownerPid.intValue != frontPid) continue;
            CGRect rect = CGRectZero;
            if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)boundsDict, &rect)) continue;
            if (rect.size.width < 80.0 || rect.size.height < 80.0) continue;
            *out_x = rect.origin.x;
            *out_y = rect.origin.y;
            *out_w = rect.size.width;
            *out_h = rect.size.height;
            found = true;
            break;
        }
        CFRelease(wins);
        return found;
    }
}

uint32_t doudive_frontmost_window_id(void) {
    @autoreleasepool {
        pid_t selfPid = [[NSProcessInfo processInfo] processIdentifier];
        pid_t frontPid = [[NSWorkspace sharedWorkspace] frontmostApplication].processIdentifier;
        if (frontPid <= 0 || frontPid == selfPid) return 0;
        CFArrayRef wins = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID);
        if (!wins) return 0;
        uint32_t winId = 0;
        CFIndex count = CFArrayGetCount(wins);
        for (CFIndex i = 0; i < count; i++) {
            NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(wins, i);
            NSNumber *layer = info[(__bridge NSString *)kCGWindowLayer];
            NSNumber *ownerPid = info[(__bridge NSString *)kCGWindowOwnerPID];
            NSNumber *num = info[(__bridge NSString *)kCGWindowNumber];
            NSDictionary *boundsDict = info[(__bridge NSString *)kCGWindowBounds];
            if (!layer || layer.intValue != 0 || !ownerPid || !num || !boundsDict) continue;
            if (ownerPid.intValue != frontPid) continue;
            CGRect rect = CGRectZero;
            if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)boundsDict, &rect)) continue;
            if (rect.size.width < 80.0 || rect.size.height < 80.0) continue;
            winId = num.unsignedIntValue;
            break;
        }
        CFRelease(wins);
        return winId;
    }
}

bool doudive_screen_has_sensitive_window(void) {
    @autoreleasepool {
        CFArrayRef wins = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID);
        if (!wins) return false;
        bool sensitive = false;
        CFIndex count = CFArrayGetCount(wins);
        for (CFIndex i = 0; i < count; i++) {
            NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(wins, i);
            NSNumber *layer = info[(__bridge NSString *)kCGWindowLayer];
            NSNumber *ownerPid = info[(__bridge NSString *)kCGWindowOwnerPID];
            NSDictionary *boundsDict = info[(__bridge NSString *)kCGWindowBounds];
            if (!layer || layer.intValue != 0 || !ownerPid || !boundsDict) continue;
            CGRect rect = CGRectZero;
            if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)boundsDict, &rect)) continue;
            if (rect.size.width < 60.0 || rect.size.height < 40.0) continue;
            NSString *ownerName = [(info[(__bridge NSString *)kCGWindowOwnerName] ?: @"") lowercaseString];
            NSString *winName = [(info[(__bridge NSString *)kCGWindowName] ?: @"") lowercaseString];
            NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:ownerPid.intValue];
            NSString *bundle = [(app.bundleIdentifier ?: @"") lowercaseString];
            if ([bundle containsString:@"keychainaccess"] ||
                [bundle containsString:@"com.apple.passwords"] ||
                [bundle containsString:@"1password"] ||
                [bundle containsString:@"onepassword"] ||
                [bundle containsString:@"bitwarden"] ||
                [bundle containsString:@"keepass"] ||
                [ownerName isEqualToString:@"钥匙串访问"] ||
                [ownerName isEqualToString:@"keychain access"] ||
                [ownerName isEqualToString:@"密码"] ||
                [ownerName isEqualToString:@"passwords"] ||
                [ownerName containsString:@"1password"] ||
                [ownerName containsString:@"bitwarden"] ||
                [ownerName containsString:@"keepassxc"] ||
                [winName containsString:@"钥匙串访问"] ||
                [winName containsString:@"1password"]) {
                sensitive = true;
                break;
            }
        }
        CFRelease(wins);
        return sensitive;
    }
}

bool doudive_mouse_location(double *out_lx, double *out_ly) {
    if (!out_lx || !out_ly) return false;
    CGEventRef ev = CGEventCreate(NULL);
    if (!ev) return false;
    CGPoint pt = CGEventGetLocation(ev);
    CFRelease(ev);
    *out_lx = pt.x;
    *out_ly = pt.y;
    return true;
}

// Temporarily places UTF-8 text on the general pasteboard for a Cmd+V paste, restoring the
// user's previous pasteboard items automatically after `restore_delay_secs` unless another copy intervened.
bool doudive_clipboard_stage_paste_ttl(const char *text_c, double restore_delay_secs) {
    if (!text_c || !*text_c) return false;
    NSString *text = [NSString stringWithUTF8String:text_c];
    if (!text.length) return false;
    double delay = restore_delay_secs > 0.1 ? restore_delay_secs : 0.8;

    __block BOOL ok = NO;
    void (^stage)(void) = ^{
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        NSMutableArray<NSDictionary<NSPasteboardType, NSData *> *> *saved = [NSMutableArray array];
        for (NSPasteboardItem *item in pb.pasteboardItems) {
            NSMutableDictionary<NSPasteboardType, NSData *> *snapshot = [NSMutableDictionary dictionary];
            for (NSPasteboardType t in item.types) {
                NSData *d = [item dataForType:t];
                if (d) snapshot[t] = d;
            }
            if (snapshot.count > 0) [saved addObject:snapshot];
        }
        [pb clearContents];
        ok = [pb setString:text forType:NSPasteboardTypeString];
        if (!ok) return;
        NSInteger stagedChangeCount = pb.changeCount;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(delay * NSEC_PER_SEC)),
                       dispatch_get_main_queue(), ^{
            NSPasteboard *cur = [NSPasteboard generalPasteboard];
            if (cur.changeCount != stagedChangeCount) return;
            [cur clearContents];
            if (saved.count > 0) {
                NSMutableArray<NSPasteboardItem *> *restored = [NSMutableArray arrayWithCapacity:saved.count];
                for (NSDictionary<NSPasteboardType, NSData *> *snap in saved) {
                    NSPasteboardItem *item = [[NSPasteboardItem alloc] init];
                    for (NSPasteboardType t in snap) {
                        [item setData:snap[t] forType:t];
                    }
                    [restored addObject:item];
                }
                [cur writeObjects:restored];
            }
        });
    };
    if (NSThread.isMainThread) {
        stage();
    } else {
        dispatch_sync(dispatch_get_main_queue(), stage);
    }
    return ok;
}

bool doudive_clipboard_stage_paste(const char *text_c) {
    // Continuity / Universal Clipboard takes 800-1500ms to sync to iPhone; wait 6.0s before
    // restoring the user's original pasteboard unless another copy intervened.
    return doudive_clipboard_stage_paste_ttl(text_c, 6.0);
}

// Privacy-safe pasteboard metadata snapshot: returns changeCount + coarse type code
// (0 = empty, 1 = text, 2 = image_only, 3 = file_or_other) without reading clipboard contents.
int64_t doudive_clipboard_state(int32_t *out_kind) {
    __block int64_t changeCount = 0;
    __block int32_t kind = 0;
    void (^inspect)(void) = ^{
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        changeCount = (int64_t)pb.changeCount;
        NSArray<NSPasteboardType> *types = pb.types;
        if (!types.count) {
            kind = 0;
        } else if ([pb availableTypeFromArray:@[NSPasteboardTypeString]] != nil) {
            kind = 1;
        } else if ([pb availableTypeFromArray:@[NSPasteboardTypePNG, NSPasteboardTypeTIFF]] != nil) {
            kind = 2;
        } else {
            kind = 3;
        }
    };
    if (NSThread.isMainThread) {
        inspect();
    } else {
        dispatch_sync(dispatch_get_main_queue(), inspect);
    }
    if (out_kind) *out_kind = kind;
    return changeCount;
}

// Temporarily selects a pure ASCII keyboard layout (kTISTypeKeyboardLayout) when the user's active
// input source is an IME (e.g. Pinyin / Sogou / Japanese) so synthetic typing is never intercepted
// by a candidate window. Must run on main thread (Carbon HIToolbox TIS requirement).
void *doudive_ime_select_ascii(void) {
    __block void *saved = NULL;
    void (^select)(void) = ^{
        TISInputSourceRef cur = TISCopyCurrentKeyboardInputSource();
        if (!cur) return;
        CFTypeRef typeRef = TISGetInputSourceProperty(cur, kTISPropertyInputSourceType);
        if (typeRef && CFGetTypeID(typeRef) == CFStringGetTypeID()
            && CFEqual(typeRef, kTISTypeKeyboardLayout)) {
            CFRelease(cur);
            return;
        }
        TISInputSourceRef ascii = TISCopyCurrentASCIICapableKeyboardLayoutInputSource();
        if (!ascii) {
            ascii = TISCopyCurrentASCIICapableKeyboardInputSource();
        }
        if (!ascii) {
            CFRelease(cur);
            return;
        }
        if (CFEqual(cur, ascii)) {
            CFRelease(ascii);
            CFRelease(cur);
            return;
        }
        if (TISSelectInputSource(ascii) == noErr) {
            saved = (void *)cur; // caller restores & CFReleases via doudive_ime_restore
        } else {
            CFRelease(cur);
        }
        CFRelease(ascii);
    };
    if (NSThread.isMainThread) {
        select();
    } else {
        dispatch_sync(dispatch_get_main_queue(), select);
    }
    return saved;
}

void doudive_ime_restore(void *prev_source) {
    if (!prev_source) return;
    void (^restore)(void) = ^{
        TISInputSourceRef prev = (TISInputSourceRef)prev_source;
        // NEVER call `TISEnableInputSource(prev)` here: `prev` was already active & enabled
        // milliseconds ago, and on macOS 14/15/26 calling `TISEnableInputSource` on any
        // third-party IME (Doubao / Sogou / WeChat / Rime) pops the mandatory per-call
        // "Allow Doudive to enable <IME>?" consent sheet every single time.
        // Only `TISSelectInputSource(prev)` is needed to switch back silently.
        for (int attempt = 0; attempt < 3; attempt++) {
            TISSelectInputSource(prev);
            TISInputSourceRef now = TISCopyCurrentKeyboardInputSource();
            BOOL matched = (now && CFEqual(now, prev));
            if (now) CFRelease(now);
            if (matched) break;
            if (attempt < 2) {
                [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode
                                       beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.015]];
            }
        }
        CFRelease(prev);
    };
    if (NSThread.isMainThread) {
        restore();
    } else {
        dispatch_sync(dispatch_get_main_queue(), restore);
    }
}

// Skydive-aligned PeriodSubstitutionGuard: temporarily suppresses macOS global
// double-space-to-period substitution while synthetic multi-space text is posted.
bool doudive_period_sub_guard_begin(void) {
    CFBooleanRef cur = (CFBooleanRef)CFPreferencesCopyAppValue(
        CFSTR("NSAutomaticPeriodSubstitutionEnabled"), kCFPreferencesAnyApplication);
    BOOL wasEnabled = YES;
    if (cur) {
        if (CFGetTypeID(cur) == CFBooleanGetTypeID()) {
            wasEnabled = CFBooleanGetValue(cur);
        }
        CFRelease(cur);
    }
    if (wasEnabled) {
        CFPreferencesSetAppValue(CFSTR("NSAutomaticPeriodSubstitutionEnabled"),
                                 kCFBooleanFalse, kCFPreferencesAnyApplication);
        CFPreferencesAppSynchronize(kCFPreferencesAnyApplication);
    }
    return wasEnabled;
}

void doudive_period_sub_guard_end(bool prev_enabled) {
    if (!prev_enabled) return;
    CFPreferencesSetAppValue(CFSTR("NSAutomaticPeriodSubstitutionEnabled"),
                             kCFBooleanTrue, kCFPreferencesAnyApplication);
    CFPreferencesAppSynchronize(kCFPreferencesAnyApplication);
}

void doudive_ui_return_keyboard_to_target(void) {
    void (^work)(void) = ^{
        if (gUI) [gUI returnKeyboardToTarget];
    };
    if (NSThread.isMainThread) {
        work();
    } else {
        dispatch_sync(dispatch_get_main_queue(), work);
    }
}

// Detects Chromium / Electron apps whose custom web editors ignore or silently corrupt AXValue
// writes, so typing routes directly through real keyboard events instead.
bool doudive_app_prefers_keystrokes(int32_t pid) {
    if (pid <= 0) return false;
    static os_unfair_lock cacheLock = OS_UNFAIR_LOCK_INIT;
    static NSMutableDictionary<NSNumber *, NSNumber *> *cache = nil;
    NSNumber *key = @(pid);
    os_unfair_lock_lock(&cacheLock);
    NSNumber *hit = cache[key];
    os_unfair_lock_unlock(&cacheLock);
    if (hit != nil) return hit.boolValue;

    BOOL prefers = NO;
    NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
    if (app) {
        NSString *bid = app.bundleIdentifier ?: @"";
        NSString *low = bid.lowercaseString;
        if ([low containsString:@"chrome"] || [low containsString:@"chromium"]
            || [low containsString:@"edgemac"] || [low containsString:@"brave.browser"]
            || [low containsString:@"thebrowser.browser"] || [low containsString:@"vivaldi"]
            || [low containsString:@"openai.atlas"] || [low containsString:@"electron"]
            || [low containsString:@"vscode"] || [low containsString:@"antigravity"]
            || [low containsString:@"cursor"] || [low containsString:@"windsurf"]
            || [low containsString:@"lark"] || [low containsString:@"feishu"]
            || [low containsString:@"slack"] || [low containsString:@"discord"]
            || [low containsString:@"notion"] || [low containsString:@"obsidian"]
            || [low containsString:@"linear"] || [low containsString:@"figma"]) {
            prefers = YES;
        } else if (app.bundleURL) {
            NSURL *fwDir = [app.bundleURL URLByAppendingPathComponent:@"Contents/Frameworks"];
            NSArray<NSString *> *names = [[NSFileManager defaultManager] contentsOfDirectoryAtPath:fwDir.path error:nil];
            for (NSString *n in names) {
                if ([n hasPrefix:@"Electron Framework"]
                    || ([n hasSuffix:@"Framework.framework"]
                        && ([n containsString:@"Chrome"] || [n containsString:@"Chromium"] || [n containsString:@"Brave"]))) {
                    prefers = YES;
                    break;
                }
            }
        }
    }
    os_unfair_lock_lock(&cacheLock);
    if (!cache) cache = [NSMutableDictionary dictionary];
    if (cache.count > 64) [cache removeAllObjects];
    cache[key] = @(prefers);
    os_unfair_lock_unlock(&cacheLock);
    return prefers;
}

// Invokes an enabled top-level menu bar command (e.g. 'V' for Edit -> Paste, 'A' for Edit ->
// Select All) directly via AXPress on `pid`. Avoids synthetic keystroke delivery entirely so
// remote/mirrored apps (iPhone Mirroring / ScreenContinuity) never leak bare 'v'/'a' letters.
static bool DDTriggerCmdInMenu(AXUIElementRef menu, NSString *wantChar, int depth) {
    if (!menu || depth > 3) return false;
    CFTypeRef kidsRef = NULL;
    if (AXUIElementCopyAttributeValue(menu, kAXChildrenAttribute, &kidsRef) != kAXErrorSuccess || !kidsRef) {
        return false;
    }
    bool fired = false;
    if (CFGetTypeID(kidsRef) == CFArrayGetTypeID()) {
        CFArrayRef arr = (CFArrayRef)kidsRef;
        CFIndex count = MIN(CFArrayGetCount(arr), (CFIndex)64);
        for (CFIndex i = 0; i < count && !fired; i++) {
            AXUIElementRef item = (AXUIElementRef)CFArrayGetValueAtIndex(arr, i);
            if (!item) continue;
            CFTypeRef cmdRef = NULL;
            if (AXUIElementCopyAttributeValue(item, kAXMenuItemCmdCharAttribute, &cmdRef) == kAXErrorSuccess && cmdRef) {
                BOOL charMatch = (CFGetTypeID(cmdRef) == CFStringGetTypeID()) &&
                    [[(__bridge NSString *)cmdRef uppercaseString] isEqualToString:wantChar];
                CFRelease(cmdRef);
                if (charMatch) {
                    // Ensure pure Command modifier (modifiers == 0 means plain Cmd+<char>, no Shift/Opt/Ctrl).
                    int mods = 0;
                    CFTypeRef modRef = NULL;
                    if (AXUIElementCopyAttributeValue(item, kAXMenuItemCmdModifiersAttribute, &modRef) == kAXErrorSuccess && modRef) {
                        if (CFGetTypeID(modRef) == CFNumberGetTypeID()) {
                            CFNumberGetValue((CFNumberRef)modRef, kCFNumberIntType, &mods);
                        }
                        CFRelease(modRef);
                    }
                    BOOL enabled = YES;
                    CFTypeRef enRef = NULL;
                    if (AXUIElementCopyAttributeValue(item, kAXEnabledAttribute, &enRef) == kAXErrorSuccess && enRef) {
                        if (CFGetTypeID(enRef) == CFBooleanGetTypeID()) {
                            enabled = CFBooleanGetValue((CFBooleanRef)enRef);
                        }
                        CFRelease(enRef);
                    }
                    if (mods == 0 && enabled) {
                        if (AXUIElementPerformAction(item, kAXPressAction) == kAXErrorSuccess) {
                            fired = true;
                            break;
                        }
                    }
                }
            }
            // Descend into submenus (menu bar item -> AXMenu).
            fired = DDTriggerCmdInMenu(item, wantChar, depth + 1);
        }
    }
    CFRelease(kidsRef);
    return fired;
}

bool doudive_trigger_menu_cmd(int32_t pid, char cmd_char) {
    if (pid <= 0 || !cmd_char) return false;
    @autoreleasepool {
        char up = (cmd_char >= 'a' && cmd_char <= 'z') ? (char)(cmd_char - 32) : cmd_char;
        char upper[2] = { up, 0 };
        NSString *want = [NSString stringWithUTF8String:upper];
        if (!want.length) return false;
        AXUIElementRef appEl = AXUIElementCreateApplication((pid_t)pid);
        if (!appEl) return false;
        AXUIElementSetMessagingTimeout(appEl, 0.25f);
        CFTypeRef barRef = NULL;
        bool ok = false;
        if (AXUIElementCopyAttributeValue(appEl, kAXMenuBarAttribute, &barRef) == kAXErrorSuccess && barRef) {
            ok = DDTriggerCmdInMenu((AXUIElementRef)barRef, want, 0);
            CFRelease(barRef);
        }
        CFRelease(appEl);
        return ok;
    }
}

// Called only when AX still hits Doudive despite temporary click-through.
// Fast-path checks cached screen geometry off the main thread so non-overlapping
// calls incur ZERO dispatch_sync(main_queue).
bool doudive_pill_avoid(double x, double y) {
    if (!atomic_load_explicit(&gUIInitialized, memory_order_acquire)) return false;
    os_unfair_lock_lock(&gPillBoundsLock);
    BOOL mayOverlap = gPillCache.visible &&
        ((!gPillCache.focused &&
          (CGRectContainsPoint(CGRectInset(gPillCache.panelRect, -2, -2), CGPointMake(x, y)) ||
           (!CGRectIsEmpty(gPillCache.indicatorRect) &&
            CGRectContainsPoint(CGRectInset(gPillCache.indicatorRect, -2, -2), CGPointMake(x, y))))) ||
         (!CGRectIsEmpty(gPillCache.answerRect) &&
          CGRectContainsPoint(CGRectInset(gPillCache.answerRect, -4, -4), CGPointMake(x, y))));
    os_unfair_lock_unlock(&gPillBoundsLock);
    if (!mayOverlap) return false;
    __block BOOL moved=NO;
    void (^apply)(void)=^{
        NSPoint point=NSMakePoint(x,NSMaxY(NSScreen.screens.firstObject.frame)-y);
        // Move interactive brief panel away from target click point so physical clicks never hit our own controls.
        if (gUI.answerPanel && gUI.answerPanel.isVisible && NSPointInRect(point, NSInsetRect(gUI.answerPanel.frame, -4, -4))) {
            NSScreen *ascreen = gUI.answerPanel.screen ?: NSScreen.mainScreen;
            NSString *alt = point.x < NSMidX(ascreen.visibleFrame) ? @"right" : @"left";
            [gUI positionBriefPanelWithAnchor:alt];
            moved = !NSPointInRect(point, gUI.answerPanel.frame);
        }
        NSWindow *panel=gUI.floatingPanel;
        if (gUI.bar.islandMode) {
            if (panel.isVisible && gUI.bar.islandExpanded && !gUI.bar.ring.focused &&
                NSPointInRect(point, panel.frame)) {
                [gUI.bar collapseIslandImmediately];
                moved = YES;
            }
        } else if (panel.isVisible && !panel.isKeyWindow && !gUI.bar.ring.focused &&
            (NSPointInRect(point,panel.frame) || NSPointInRect(point,gUI.bar.indicator.frame))) {
            NSScreen *screen=panel.screen ?: NSScreen.mainScreen;
            NSInteger previous=gUI.bar.alignment;
            gUI.bar.alignment=point.x < NSMidX(screen.visibleFrame) ? 1 : -1;
            [gUI.bar position];
            BOOL pillMoved=!NSPointInRect(point,panel.frame) && !NSPointInRect(point,gUI.bar.indicator.frame);
            if (!pillMoved) {gUI.bar.alignment=previous;[gUI.bar position];}
            moved = moved || pillMoved;
        }
        [gUI syncPillGeometryCache];
    };
    if(NSThread.isMainThread) apply(); else dispatch_sync(dispatch_get_main_queue(),apply);
    return moved;
}

void doudive_pill_pass_through(bool enabled) {
    // Lock-free refcount + seq_cst Dekker handshake with main thread:
    // - Zero dispatch_sync on no-op, nested acquire/drop, or headless calls.
    // - Release restores hit-testing asynchronously without blocking the worker.
    int32_t prev;
    if (enabled) {
        prev = atomic_fetch_add_explicit(&gPassThroughUsers, 1, memory_order_seq_cst);
    } else {
        prev = atomic_load_explicit(&gPassThroughUsers, memory_order_seq_cst);
        while (prev > 0 && !atomic_compare_exchange_weak_explicit(
                &gPassThroughUsers, &prev, prev - 1, memory_order_seq_cst, memory_order_seq_cst)) {}
    }
    bool want = enabled ? true : (prev > 1);
    if (!atomic_load_explicit(&gUIInitialized, memory_order_acquire)) return;
    if (atomic_load_explicit(&gPassThroughState, memory_order_seq_cst) == want) return;

    void (^apply)(void) = ^{
        if (!gUI || !gUI.floatingPanel) return;
        if (atomic_load_explicit(&gPassThroughUsers, memory_order_seq_cst) > 0) {
            if (!gUI.floatingPanel.ignoresMouseEvents) gUI.floatingPanel.ignoresMouseEvents = YES;
            if (gUI.answerPanel && !gUI.answerPanel.ignoresMouseEvents) gUI.answerPanel.ignoresMouseEvents = YES;
            doudive_skydive_canvas_set_passthrough(true);
            atomic_store_explicit(&gPassThroughState, true, memory_order_seq_cst);
        } else {
            // Dekker barrier: publish false before re-reading users so a concurrent
            // acquire either sees false (and synchronizes) or we see users > 0 here.
            atomic_store_explicit(&gPassThroughState, false, memory_order_seq_cst);
            if (atomic_load_explicit(&gPassThroughUsers, memory_order_seq_cst) > 0) {
                atomic_store_explicit(&gPassThroughState, true, memory_order_seq_cst);
                return;
            }
            if (gUI.floatingPanel.ignoresMouseEvents) gUI.floatingPanel.ignoresMouseEvents = NO;
            if (gUI.answerPanel && gUI.answerPanel.ignoresMouseEvents) gUI.answerPanel.ignoresMouseEvents = NO;
            doudive_skydive_canvas_set_passthrough(false);
        }
    };
    if (NSThread.isMainThread) {
        apply();
    } else if (want) {
        dispatch_sync(dispatch_get_main_queue(), apply);
    } else {
        dispatch_async(dispatch_get_main_queue(), apply);
    }
}

void doudive_ui_toggle_pill(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI || !gUI.floatingPanel) return;
        if (gUI.floatingPanel.isVisible) {
            [gUI.floatingPanel makeFirstResponder:nil];
            if (!gUI.briefPersistent) [gUI dismissAnswer:nil];
            if (gUI.bar.islandMode) [gUI.bar collapseIslandImmediately];
            [gUI.floatingPanel orderOut:nil];
        } else {
            if (gUI.bar.islandMode) {
                [gUI.floatingPanel orderFrontRegardless];
                [gUI.bar setIslandExpanded:YES animated:YES focusEditor:YES];
            } else {
                [gUI.bar focusEditorImmediately];
            }
        }
        [gUI.bar syncActivity];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_answer(const char *text) {
    NSString *reply=text && *text?[NSString stringWithUTF8String:text]:nil;
    dispatch_async(dispatch_get_main_queue(), ^{ [gUI displayAnswer:reply]; });
}

static _Atomic uint64_t gMountedBriefSession;
static _Atomic uint64_t gMountedBriefRevision;
bool doudive_brief_mounted(uint64_t session, uint64_t rev) {
    return rev && atomic_load(&gMountedBriefRevision) == rev
        && atomic_load(&gMountedBriefSession) == session;
}

void doudive_ui_dismiss_stale_answer_for_canvas(void) {
    void (^dismiss)(void) = ^{
        if (gUI && gUI.answerPanel) {
            [gUI dismissAnswer:nil];
        }
    };
    if (NSThread.isMainThread) {
        dismiss();
    } else {
        dispatch_async(dispatch_get_main_queue(), dismiss);
    }
}

void doudive_ui_present_brief(const char *snapshot_json) {
    NSString *json = snapshot_json && *snapshot_json ? [NSString stringWithUTF8String:snapshot_json] : nil;
    if (!json.length) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        [gUI presentBriefFromJson:json forceReopen:NO];
        if (gUI.answerPanel.visible && gUI.answerTextView.window == gUI.answerPanel
            && [gUI.lastBriefJson isEqualToString:json]) {
            [gUI.answerPanel displayIfNeeded];
            atomic_store(&gMountedBriefRevision, 0);
            atomic_store(&gMountedBriefSession, gUI.briefSessionGen);
            atomic_store(&gMountedBriefRevision, gUI.briefDisplayRev);
        }
    });
}

void doudive_ui_clear_session(uint64_t new_session_gen) {
    atomic_store(&gMountedBriefRevision, 0);
    dispatch_async(dispatch_get_main_queue(), ^{ [gUI clearSessionBriefAndAnswers:new_session_gen]; });
}

void doudive_ui_set_task_caption(const char *caption) {
    NSString *value=caption?[NSString stringWithUTF8String:caption]:@"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if(value.length && !gUI.briefPersistent) [gUI dismissAnswer:nil];
        gUI.bar.taskCaption=value;
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_set_voice_route(const char *route, bool sharing) {
    NSString *label = route ? [NSString stringWithUTF8String:route] : nil;
    dispatch_async(dispatch_get_main_queue(), ^{
        DDCommandBar *bar = gUI.bar;
        if (!bar.voice) return;
        if ([bar.voicePrompt isEqualToString:bar.voiceRoute]) bar.voicePrompt=nil;
        bar.voiceRoute=label;
        bar.sharingScreen=sharing;
        [bar updateMic];
        [bar refresh];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_set_status(int32_t state_code, const char *status_text) {
    // Only closed, Rust-sanitized stage labels reach this boundary (never transcripts,
    // contact names, filenames, or coordinates).
    NSString *stage = (status_text && *status_text) ? [NSString stringWithUTF8String:status_text] : nil;
    dispatch_async(dispatch_get_main_queue(), ^{
        [gUI.bar setStatusCode:state_code stage:stage];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_set_voice_progress(uint32_t characters, bool ended) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [gUI.bar setVoiceProgress:characters ended:ended];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_voice_stage(uint32_t stage) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [gUI.bar setVoiceStage:stage];
        [gUI syncPillGeometryCache];
    });
}

// This endpoint cannot dismiss a task, an approval or a pause. The audio
// worker sends only changed phases, and never passes a transcript.
void doudive_ui_voice_input(uint32_t phase, uint32_t characters) {
    dispatch_async(dispatch_get_main_queue(), ^{
        DDCommandBar *bar=gUI.bar;
        if (!bar.voice || bar.held || bar.taskCaption.length || bar.waiting.length || bar.code>1) return;
        NSString *prompt;
        switch (phase) {
            case 0: prompt=nil; break;
            case 1: prompt=@"正在连接语音"; break;
            case 2: prompt=@"语音重连中"; break;
            case 3: prompt=@"正在收音"; break;
            case 4: prompt=[NSString stringWithFormat:@"已识别 %u 字",characters]; break;
            case 5: prompt=@"未收到声音"; break;
            case 6: prompt=@"有声音，未听清"; break;
            case 7: prompt=@"等你说完"; break;
            default: return;
        }
        if (bar.voicePrompt==prompt || [bar.voicePrompt isEqual:prompt]) return;
        bar.voicePrompt=prompt;
        [bar refresh];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_voice_report(bool active, bool media) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [gUI setDiagnosticActive:active media:media];
    });
}
void doudive_ui_voice_meter(int32_t db, uint32_t samples, uint32_t seconds_left) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI.diagnosing) return;
        NSString *level=!samples?@"未收到音频":db<=-90?@"近乎无声":[NSString stringWithFormat:@"%d dBFS",db];
        gUI.bar.diagnosticLevel=db<=-90 || !samples ? level : [NSString stringWithFormat:@"输入 %d dB",db];
        if (gUI.bar.voice && !gUI.bar.voicePrompt) [gUI.bar refresh];
        gUI.reportMeter.stringValue=[NSString stringWithFormat:@"%@ · %u 秒",level,seconds_left];
        gUI.statusItem.button.toolTip=[NSString stringWithFormat:@"语音诊断中 · %@ · 剩余 %u 秒",level,seconds_left];
        gUI.statusItem.button.title=[NSString stringWithFormat:@" %@ %u",gUI.diagnosticMedia?@"录制":@"诊断",seconds_left];
    });
}
void doudive_ui_export_voice_report(const uint8_t *bytes, size_t length, const char *log_path, bool media) {
    @autoreleasepool {
        NSData *payload=length?[NSData dataWithBytes:bytes length:length]:nil;
        NSString *path=log_path?[NSString stringWithUTF8String:log_path]:@"";
        dispatch_async(dispatch_get_main_queue(), ^{
            [gUI showReport:payload log:path media:media];
        });
    }
}

void doudive_ui_set_waiting(const char *message) {
    NSString *hint = message && *message ? [NSString stringWithUTF8String:message] : nil;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gUI.bar.waiting == hint || [gUI.bar.waiting isEqualToString:hint]) return;
        gUI.bar.waiting = hint;
        [gUI.bar refresh];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_set_held(bool paused) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if(gUI.bar.held==paused)return;
        gUI.bar.held=paused;[gUI.bar refresh];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_mic_ready(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        DDCommandBar *bar=gUI.bar;
        if (!bar.voice || !bar.openingMic) return;
        [bar micInputReady];
        [gUI syncPillGeometryCache];
    });
}

void doudive_ui_set_voice_mode(bool voice_mode) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gUI) [gUI applyVoiceModeUI:voice_mode];
    });
}

void doudive_ui_set_mode_label(const char *mode_short_label) {
    NSString *s = mode_short_label ? [NSString stringWithUTF8String:mode_short_label] : @"Live";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI || !gUI.modePicker) return;
        NSInteger idx=[@[@"Live",@"Guide",@"Bg",@"Dry"] indexOfObject:s];
        if (idx==NSNotFound) return;
        [gUI.modePicker selectItemAtIndex:idx];
        [gUI updateSettingsLabels];
    });
}

void doudive_ui_set_model_label(const char *model_id) {
    NSString *m = model_id ? [NSString stringWithUTF8String:model_id] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI || m.length == 0) return;
        gUI.currentModelId=m;
        for(NSMenuItem *item in gUI.modelPopup.itemArray) {
            if([m isEqual:item.representedObject]){
                [gUI.modelPopup selectItem:item];
                [gUI updateSettingsLabels];
                return;
            }
        }
        [gUI.modelPopup selectItem:gUI.modelPopup.lastItem];
        [gUI updateSettingsLabels];
    });
}

void doudive_ui_set_waveform(const float *bars16) {
    if (!bars16) return;
    float acc = 0.0f;
    float copy16[16];
    for (int i = 0; i < 16; i++) {
        copy16[i] = bars16[i];
        acc += bars16[i];
    }
    float energy = (float)DDUnit((acc / 16.0f - 0.06f) * 1.9f);
    // Coalesce latest energy and throttle main-queue UI updates to <= 30Hz (33ms) for Blossom FFT.
    static _Atomic(float) gPendingWaveformEnergy = 0.0f;
    static _Atomic(uint64_t) gLastWaveformNs = 0;
    static _Atomic(bool) gWaveformScheduled = false;
    static float gPendingBars[16] = {0};
    static os_unfair_lock gBarsLock = OS_UNFAIR_LOCK_INIT;
    os_unfair_lock_lock(&gBarsLock);
    memcpy(gPendingBars, copy16, sizeof(copy16));
    os_unfair_lock_unlock(&gBarsLock);
    atomic_store_explicit(&gPendingWaveformEnergy, energy, memory_order_relaxed);
    uint64_t now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    uint64_t prev = atomic_load_explicit(&gLastWaveformNs, memory_order_relaxed);
    if (now - prev < 33000000ULL) return;
    if (!atomic_compare_exchange_strong_explicit(
            &gLastWaveformNs, &prev, now, memory_order_acq_rel, memory_order_relaxed)) return;
    if (atomic_exchange_explicit(&gWaveformScheduled, true, memory_order_acq_rel)) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        atomic_store_explicit(&gWaveformScheduled, false, memory_order_release);
        if (gUI && gUI.bar.voice) {
            gUI.bar.energy = atomic_load_explicit(&gPendingWaveformEnergy, memory_order_relaxed);
            if (gUI.bar.blossomMetal) {
                float snap[16];
                os_unfair_lock_lock(&gBarsLock);
                memcpy(snap, gPendingBars, sizeof(snap));
                os_unfair_lock_unlock(&gBarsLock);
                DDBlossomMetalUpdateBands(gUI.bar.blossomMetal, snap);
            }
        }
    });
}

void doudive_ui_set_telemetry(const char *telemetry_line) {
    NSString *s = telemetry_line ? [NSString stringWithUTF8String:telemetry_line] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gUI) {
            gUI.telemetryLabel.stringValue=s;
            gUI.telemetryLabel.toolTip=s;
        }
    });
}

// The persisted runtime log is for diagnosing timing and failures, not for keeping what the user
// said, what the model extracted/noted, or what it drew/answered. Strip free-text payloads from
// all content-bearing scopes before writing to disk (the in-app activity panel keeps full text).
static NSString *DDRedactForDisk(NSString *line) {
    static NSArray<NSString *> *privateScopes;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        privateScopes = @[
            @"[VOICE] ",
            @"[INTENT] ",
            @"[MEMORY] ",
            @"[ECO] ",
            @"[DRAW] ",
            @"[INK] ",
            @"[DONE] 回答 · ",
            @"[DONE] OpenAI 实时 · ",
        ];
    });
    NSRange tab = [line rangeOfString:@"\t"];
    NSUInteger bodyStart = (tab.location != NSNotFound && tab.location <= 12) ? NSMaxRange(tab) : 0;
    for (NSString *scope in privateScopes) {
        NSRange hit = [line rangeOfString:scope options:NSAnchoredSearch
                                    range:NSMakeRange(bodyStart, line.length - bodyStart)];
        if (hit.location == NSNotFound) continue;
        NSString *body = [[line substringFromIndex:NSMaxRange(hit)]
            stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        return [NSString stringWithFormat:@"%@%@<已隐藏 %lu 字>\n",
                [line substringToIndex:bodyStart], scope, (unsigned long)body.length];
    }
    NSRange abPerf = [line rangeOfString:@"[AB-PERF] " options:NSAnchoredSearch
                                   range:NSMakeRange(bodyStart, line.length - bodyStart)];
    if (abPerf.location != NSNotFound) {
        NSRange textField = [line rangeOfString:@" text=" options:0
                                          range:NSMakeRange(NSMaxRange(abPerf), line.length - NSMaxRange(abPerf))];
        if (textField.location != NSNotFound) {
            NSString *val = [[line substringFromIndex:NSMaxRange(textField)]
                stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
            return [NSString stringWithFormat:@"%@ text=<已隐藏 %lu 字>\n",
                    [line substringToIndex:textField.location], (unsigned long)val.length];
        }
    }
    return [line copy];
}

static void DDAppendRuntimeLogFile(NSString *entry) {
    // A cargo test or standalone helper has no app bundle. Keep test commands
    // and synthetic utterances out of the installed application's incident log.
    if (!atomic_load_explicit(&gRuntimeLogging, memory_order_acquire) || !entry.length) return;
    static dispatch_queue_t logIOQueue = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        logIOQueue = dispatch_queue_create("com.doudive.runtime.logio", DISPATCH_QUEUE_SERIAL);
    });
    NSString *copy = DDRedactForDisk(entry);
    dispatch_async(logIOQueue, ^{
        @autoreleasepool {
            static NSString *logFilePath, *rotatedFilePath;
            if (!logFilePath) {
                NSString *dir = [NSHomeDirectory() stringByAppendingPathComponent:@"Library/Logs/Doudive"];
                if (![[NSFileManager defaultManager] createDirectoryAtPath:dir withIntermediateDirectories:YES
                        attributes:@{NSFilePosixPermissions: @0700} error:nil]) return;
                logFilePath = [dir stringByAppendingPathComponent:@"runtime.log"];
                rotatedFilePath = [dir stringByAppendingPathComponent:@"runtime.log.1"];
            }
            const char *path = logFilePath.fileSystemRepresentation;
            struct stat st;
            if (stat(path, &st) == 0 && st.st_size > 512 * 1024) {
                // Keep one previous generation instead of wiping the incident context.
                (void)rename(path, rotatedFilePath.fileSystemRepresentation);
            }
            int fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0600);
            if (fd < 0) return;
            const char *utf8 = copy.UTF8String;
            if (utf8) {
                size_t len = strlen(utf8);
                (void)write(fd, utf8, len);
            }
            close(fd);
        }
    });
}

void doudive_ui_append_log(const char *line) {
    NSString *s = line ? [NSString stringWithUTF8String:line] : @"";
    // Connection test / API key save notices still update Settings status even if hidden.
    if ([s hasPrefix:@"连接检测"] || [s containsString:@"密钥已保存"] || [s containsString:@"保存失败"]) {
        dispatch_async(dispatch_get_main_queue(), ^{
            [gUI consumeSettingsNotice:s];
        });
    }
    time_t now = time(NULL);
    struct tm tm_buf;
    char ts[16] = "";
    if (localtime_r(&now, &tm_buf)) {
        snprintf(ts, sizeof(ts), "%02d:%02d:%02d\t", tm_buf.tm_hour, tm_buf.tm_min, tm_buf.tm_sec);
    }
    NSString *tsStr = ts[0] ? [NSString stringWithUTF8String:ts] : @"";
    NSString *fullLine = [NSString stringWithFormat:@"%@%@\n", tsStr, s];
    os_unfair_lock_lock(&gLogLock);
    if (!gPendingLog) gPendingLog = [[NSMutableString alloc] initWithCapacity:4096];
    [gPendingLog appendString:fullLine];
    if (gPendingLog.length > 48000) {
        NSRange cut = [gPendingLog rangeOfString:@"\n" options:0 range:NSMakeRange(12000, gPendingLog.length - 12000)];
        if (cut.location != NSNotFound) {
            [gPendingLog deleteCharactersInRange:NSMakeRange(0, NSMaxRange(cut))];
        }
    }
    os_unfair_lock_unlock(&gLogLock);
    DDAppendRuntimeLogFile(fullLine);

    // When Settings window is hidden, keep logs in the backing NSMutableString ONLY
    // (zero main-queue dispatch, zero NSTextView layout/scroll storm). Flush on open!
    if (!atomic_load_explicit(&gSettingsVisible, memory_order_acquire)) return;
    if (atomic_exchange_explicit(&gLogFlushScheduled, true, memory_order_acq_rel)) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        [gUI flushPendingLogs];
    });
}

void doudive_ui_sync_settings_json(const char *settings_json) {
    if (!settings_json) return;
    NSData *data = [NSData dataWithBytes:settings_json length:strlen(settings_json)];
    NSDictionary *d = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![d isKindOfClass:[NSDictionary class]]) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI) return;
        // Source of truth for display and audio routing is the Rust registry.
        NSArray *presets=d[@"model_presets"];
        if ([presets isKindOfClass:NSArray.class] && presets.count) gUI.arkPresets=presets;
        NSArray *oaiPresets=d[@"openai_presets"];
        if ([oaiPresets isKindOfClass:NSArray.class] && oaiPresets.count) gUI.openaiPresets=oaiPresets;
        NSArray *gemPresets=d[@"gemini_presets"];
        if ([gemPresets isKindOfClass:NSArray.class] && gemPresets.count) gUI.geminiPresets=gemPresets;
        gUI.defaultModelId=d[@"default_action_model"];
        gUI.supportsRecovery=[d[@"recovery_endpoint"] boolValue];
        gUI.recoveryCheck.state=[d[@"adaptive_recovery"] boolValue]?NSControlStateValueOn:NSControlStateValueOff;
        if ([d[@"active_model"] isKindOfClass:NSString.class]) gUI.arkModelId=d[@"active_model"];
        if ([d[@"openai_model"] isKindOfClass:NSString.class]) gUI.openaiModelId=d[@"openai_model"];
        if ([d[@"gemini_live_model"] isKindOfClass:NSString.class]) gUI.geminiModelId=d[@"gemini_live_model"];
        NSString *oaiUrl = d[@"openai_base_url"];
        if ([oaiUrl isKindOfClass:NSString.class] && oaiUrl.length) {
            gUI.openaiBaseUrlField.stringValue = oaiUrl;
            [(DDEntryPanel *)gUI.openaiBaseUrlField.superview layoutField];
        }
        NSString *lb = d[@"live_backend"];
        NSInteger backend = [lb isEqualToString:@"openai"] ? 1 : ([lb isEqualToString:@"gemini_live"] ? 2 : 0);
        gUI.backendSeg.selectedSegment = backend;
        [gUI rebuildModelPopupForBackend:backend];
        NSString *effectiveModel = backend == 1 ? gUI.openaiModelId : (backend == 2 ? gUI.geminiModelId : gUI.arkModelId);
        if (effectiveModel.length) doudive_ui_set_model_label(effectiveModel.UTF8String);
        NSString *cp = d[@"custom_instructions"];
        if ([cp isKindOfClass:NSString.class] && gUI.customPromptView) {
            if (![gUI.customPromptView.string isEqualToString:cp]) {
                gUI.customPromptView.string = cp;
            }
        }
        if (d[@"enable_auto_memory"] && gUI.autoMemoryCheck) {
            gUI.autoMemoryCheck.state = [d[@"enable_auto_memory"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        }
        gUI.enableOpenAiSteer = d[@"enable_openai_steer"] ? [d[@"enable_openai_steer"] boolValue] : NO;
        gUI.enableOpenAiLiveVideo = NO;
        gUI.enableOpenAiLive = NO;
        gUI.legacyEnablePriorityTier = d[@"enable_openai_priority_tier"] ? [d[@"enable_openai_priority_tier"] boolValue] : NO;
        gUI.arkFastTier = d[@"ark_fast_tier"] ? [d[@"ark_fast_tier"] boolValue] : NO;
        gUI.arkFastEndpoint = [d[@"ark_fast_endpoint"] isKindOfClass:NSString.class] ? d[@"ark_fast_endpoint"] : @"";
        if (gUI.arkFastEpField) {
            gUI.arkFastEpField.stringValue = gUI.arkFastEndpoint ?: @"";
            [(DDEntryPanel *)gUI.arkFastEpField.superview layoutField];
        }
        BOOL abFast = d[@"ab_fast_tier"] ? [d[@"ab_fast_tier"] boolValue] : YES;
        gUI.abFastTier = abFast || gUI.legacyEnablePriorityTier;
        NSString *costMode = [d[@"astra_cost_mode"] isKindOfClass:NSString.class] ? d[@"astra_cost_mode"] : @"eco";
        gUI.astraCostMode = [costMode isEqualToString:@"full"] ? @"full" : @"eco";
        gUI.legacyEnableVoiceReply = d[@"enable_voice_reply"] ? [d[@"enable_voice_reply"] boolValue] : NO;
        BOOL abVoice = d[@"ab_voice_reply"] ? [d[@"ab_voice_reply"] boolValue] : NO;
        gUI.abVoiceReply = abVoice || gUI.legacyEnableVoiceReply;
        if ([d[@"memories"] isKindOfClass:NSArray.class]) {
            gUI.memoryEntries = d[@"memories"];
            [gUI reloadMemoryListUI];
        }
        NSString *ms = d[@"model_speed"];
        if ([ms isEqualToString:@"default"]) gUI.modelSpeedSeg.selectedSegment = 1;
        else if ([ms isEqualToString:@"deep"]) gUI.modelSpeedSeg.selectedSegment = 2;
        else if ([ms isEqualToString:@"fastest"]) gUI.modelSpeedSeg.selectedSegment = 0;
        NSString *as = d[@"action_speed"];
        if ([as isEqualToString:@"deliberate"]) gUI.actionSpeedSeg.selectedSegment = 0;
        else if ([as isEqualToString:@"fast"]) gUI.actionSpeedSeg.selectedSegment = 2;
        else if ([as isEqualToString:@"balanced"]) gUI.actionSpeedSeg.selectedSegment = 1;
        NSString *cm = d[@"cursor_mode"];
        if ([cm isEqualToString:@"secondary"]) gUI.cursorModeSeg.selectedSegment = 1;
        else if ([cm isEqualToString:@"system"]) gUI.cursorModeSeg.selectedSegment = 0;
        NSString *cap = d[@"capture_strategy"];
        if ([cap isEqualToString:@"auto_video_audio"]) gUI.captureModeSeg.selectedSegment = 0;
        else if ([cap isEqualToString:@"image_only"]) gUI.captureModeSeg.selectedSegment = 2;
        else if ([cap isEqualToString:@"image_and_audio"]) gUI.captureModeSeg.selectedSegment = 1;
        gUI.completionCheck.state = [d[@"completion_tip"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        gUI.voiceReplyCheck.state = gUI.abVoiceReply ? NSControlStateValueOn : NSControlStateValueOff;
        gUI.sysOneCheck.state = [d[@"enable_system_one_probe"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        gUI.docCheck.state = [d[@"enable_document_edits"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        gUI.axCheck.state = [d[@"enable_ax_tree"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        if(d[@"realtime_status"])gUI.realtimeLabel.stringValue=d[@"realtime_status"];
        if(d[@"ark_status"])gUI.arkStatusText=d[@"ark_status"];
        if(d[@"openai_status"])gUI.openaiStatusText=d[@"openai_status"];
        if(d[@"gemini_status"])gUI.geminiStatusText=d[@"gemini_status"];
        gUI.haveArk=[d[@"has_ark"] boolValue];
        gUI.haveOpenAi=[d[@"has_openai"] boolValue];
        gUI.haveGemini=[d[@"has_gemini"] boolValue];
        gUI.haveVoice=[d[@"has_voice"] boolValue];
        NSString *mode=d[@"operating_mode"];
        NSInteger i=[@[@"live",@"guide",@"background",@"dry_run"] indexOfObject:mode?:@""];
        if(i!=NSNotFound) [gUI.modePicker selectItemAtIndex:i];
        gUI.sharedMicCheck.state = [d[@"pause_on_other_mic"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        gUI.wakeCheck.state = [d[@"require_wake_word"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        gUI.realtimeCheck.state = [d[@"prefer_realtime"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        gUI.parallelSpeechCheck.state = [d[@"parallel_speech"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        [gUI updateSettingsLabels];
    });
}

void doudive_ui_set_permissions(bool screen_ok, bool ax_ok, bool mic_ok, bool monitor) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI) return;
        gUI.canSee=screen_ok;gUI.canAct=ax_ok;gUI.canHear=mic_ok;
        gUI.canMonitor=monitor;
        [gUI syncStopShortcut];
        gUI.flight.canLocate=ax_ok;
        [gUI updateSettingsLabels];
        [gUI receivePermissions];
    });
}

void doudive_ui_show_confirm(const char *title, const char *detail, double risk_pct, int32_t countdown_secs, uint64_t request_id) {
    (void)risk_pct;
    NSString *heading = title ? [NSString stringWithUTF8String:title] : @"允许这次操作吗？";
    NSString *det = detail ? [NSString stringWithUTF8String:detail] : @"请核对当前操作。";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI || !gUI.confirmPanel) return;
        [gUI.confirmTimer invalidate];
        gUI.confirmationID=request_id;
        gUI.confirmationTime=NSProcessInfo.processInfo.systemUptime;
        if (gUI.bar.islandMode) [gUI.bar collapseIslandImmediately];
        [gUI configureConfirmation:heading detail:det remaining:countdown_secs>0?countdown_secs:3];
        [gUI repositionConfirmPanel:gUI.floatingPanel.frame];
        [gUI.confirmPanel orderFrontRegardless];

        gUI.confirmTimer = [NSTimer scheduledTimerWithTimeInterval:1.0 repeats:YES block:^(NSTimer *timer) {
            if (gUI.confirmationID!=request_id) { [timer invalidate]; return; }
            gUI.confirmRemaining -= 1;
            if (gUI.confirmRemaining <= 0) {
                [timer invalidate]; gUI.confirmTimer = nil;
                gUI.confirmationID=0;
                [gUI.confirmPanel orderOut:nil];
                DoudiveCallbacks c = doudive_get_callbacks();
                if (c.on_confirm_decision) c.on_confirm_decision(request_id,false);
            } else {
                gUI.confirmTimerLabel.stringValue=[NSString stringWithFormat:@"%d 秒后取消",gUI.confirmRemaining];
            }
        }];
    });
}

void doudive_ui_hide_confirm(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI) return;
        [gUI.confirmTimer invalidate]; gUI.confirmTimer = nil;
        gUI.confirmationID=0;
        [gUI.confirmPanel orderOut:nil];
    });
}

#ifdef DOUDIVE_DESKTOP_CHECK
bool doudive_fixture_confirmation_visible(void) {
    __block BOOL showing=NO;
    void (^read)(void)=^{ showing=gUI && gUI.confirmPanel.isVisible; };
    if (NSThread.isMainThread) read();
    else dispatch_sync(dispatch_get_main_queue(),read);
    return showing;
}

// Snapshot this app's controls only. Never call a system screen capture API.
bool doudive_fixture_preview(const char *dir, int page, bool dark) {
    NSString *path=[NSString stringWithUTF8String:dir];
    __block BOOL ok=NO;
    dispatch_sync(dispatch_get_main_queue(),^{
        if(!gUI || gUI.statusItem.button.title.length || !gUI.statusItem.button.image.isTemplate) return;
        NSAppearance *appearance=[NSAppearance appearanceNamed:dark?NSAppearanceNameDarkAqua:NSAppearanceNameAqua];
        gUI.settingsWindow.appearance=appearance;
        gUI.floatingPanel.appearance=appearance;
        NSView *view;
        if(page<5){
            DDNavButton *b=gUI.navItems[page];
            [b sendAction:b.action to:b.target];
            if(!b.selected || [gUI.tabs indexOfTabViewItem:gUI.tabs.selectedTabViewItem]!=page)return;
            [gUI.settingsWindow makeKeyAndOrderFront:nil];
            atomic_store_explicit(&gSettingsVisible, true, memory_order_release);
            [gUI flushPendingLogs];
            view=gUI.settingsWindow.contentView;
        }else if((page>=5 && page<8) || page>=10){
            DDApplyBarStyle(DDBarStylePill, nil);
            DDCommandBar *bar=gUI.bar;
            [gUI.settingsWindow orderOut:nil];
            atomic_store_explicit(&gSettingsVisible, false, memory_order_release);
            bar.immediate=YES;
            BOOL focus=page==6 || page==10 || page==11 || page==15;
            if(focus) {
                [gUI.floatingPanel makeKeyAndOrderFront:nil];
                [gUI.floatingPanel makeFirstResponder:bar.editor];
            }else{
                [gUI.floatingPanel makeFirstResponder:nil];
                [gUI.floatingPanel orderFrontRegardless];
            }
            bar.voice=page==12;bar.held=page==14;
            bar.taskCaption=(page==7||page==11||page==13)?@"筛选并核对预览":
                (page==14?@"修订文稿副本":@"");
            bar.code=page==7||page==11||page==13?3:(page==12?1:0);
            bar.editor.string=page==6?@"帮我打开项目周报":
                (page==10?@"用 Safari 打开火山引擎官网，找到最近发布的模型。\n把发布说明留在屏幕上。":
                 (page==11?@"只看今年的发布记录":
                 (page==15?[@"核对这份文件，保留数字和日期。\n" stringByPaddingToLength:256 withString:@"保留段落。\n" startingAtIndex:0]:@"")));
            [bar.editor setSelectedRange:NSMakeRange(bar.editor.string.length,0)];
            bar.hovering=NO;
            [bar updateFocus];[bar updateMic];[bar refresh];[bar render:NO];
            if (!bar.editor.window || bar.editor.window!=gUI.floatingPanel ||
                bar.stop.hidden==bar.active || bar.indicator.visible!=(bar.active || focus) ||
                !bar.indicator.ignoresMouseEvents || bar.placeholder.hidden!=(bar.editor.string.length>0) ||
                bar.ring.focused!=focus || !bar.dismiss.hidden || NSWidth(bar.glass.frame)>430 ||
                (page==10 && (!bar.wrapped || NSHeight(bar.glass.frame)<70)) ||
                (page==15 && (!bar.wrapped || NSHeight(bar.glass.frame)>180 || NSHeight(bar.editor.frame)<=NSHeight(bar.scroll.frame))) ||
                (page==5 && (NSWidth(bar.glass.frame)!=DDCommandMinWidth || NSHeight(bar.glass.frame)!=36)))return;
            if(bar.active && fabs(NSMidX(bar.indicator.frame)-NSMidX(bar.window.frame))>1)return;
            // Verify actual mounted on-screen status text, typing draft chip, and VoiceOver labels
            // instead of unmounted legacy caption/badge subviews.
            if(page==11 && (!bar.typingStatusPanel.visible || ![bar.editor.string isEqualToString:@"只看今年的发布记录"] ||
                !bar.typingStatusLabel.stringValue.length))return;
            if(page==13 && (!bar.placeholder.stringValue.length ||
                ![bar.mark.accessibilityLabel containsString:@"筛选并核对预览"] ||
                NSWidth(bar.indicator.frame)!=32))return;
            if(page==12 && (![bar.placeholder.stringValue containsString:@"Listening"] || NSWidth(bar.indicator.frame)!=32))return;
            view=page==13?bar.indicator.contentView:bar;
                }else if(page==8){
            view=gUI.statusItem.button;
        }else{
            gUI.confirmPanel.appearance=appearance;
            [gUI configureConfirmation:@"要移除这一行吗？" detail:@"请核对资料中要移除的行\n「基础远程巡检维护包」" remaining:8];
            view=gUI.confirmPanel.contentView;
        }
        [view setNeedsDisplay:YES];[view layoutSubtreeIfNeeded];[view.window displayIfNeeded];[CATransaction flush];
        [appearance performAsCurrentDrawingAppearance:^{
            NSBitmapImageRep *rep=[view bitmapImageRepForCachingDisplayInRect:view.bounds];
            [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
            NSData *png=[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
            NSString *out=[path stringByAppendingPathComponent:[NSString stringWithFormat:@"ui-%d-%d.png",page,dark]];
            ok=[png writeToFile:out atomically:YES];
        }];
    });
    return ok;
}

// Exercise AppKit's real text system on the main thread without global
// key events, clipboard access, a microphone or a network connection.
bool doudive_fixture_edit(int32_t phase){
    __block BOOL ok=NO;
    dispatch_sync(dispatch_get_main_queue(), ^{
        DDCommandBar *bar=gUI.bar;
        DDCommandEditor *editor=bar.editor;
        NSPanel *panel=gUI.floatingPanel;
        if(!bar || !editor || !panel)return;
        static CGFloat center,top;
        if(phase==0){
            // Withdraw each registered hotkey, simulate a conflicting new
            // binding and restore it. Never persist changes or post keys.
            for(unsigned n=0;n<2;n++){
                BOOL voice=n==1;
                NSPopUpButton *picker=voice?gUI.voiceKey:gUI.panelKey;
                NSTextField *warning=voice?gUI.voiceKeyStatus:gUI.panelKeyStatus;
                NSMenuItem *item=voice?gUI.statusVoiceItem:gUI.statusPanelItem;
                if(picker.numberOfItems!=4 || !warning || !item || !gUI.mainVoiceItem)return;
                NSInteger original=picker.indexOfSelectedItem;
                uint64_t before=doudive_registered_shortcuts();
                uint32_t mask=voice?(uint32_t)before:(uint32_t)(before>>32);
                uint64_t unbound=voice?(before&0xffffffff00000000ULL):(before&0xffffffffULL);
                BOOL registered=gShortcutSupport;
                if(item.keyEquivalent.length!=(mask?1:0) ||
                   (mask && (item.keyEquivalentModifierMask!=mask ||
                    mask!=[picker.selectedItem.representedObject unsignedIntValue])))return;
                @try {
                    [picker selectItemAtIndex:3];
                    [gUI applyShortcut:voice];
                    if(doudive_registered_shortcuts()!=unbound || warning.stringValue.length ||
                       item.keyEquivalent.length || (voice && gUI.mainVoiceItem.keyEquivalent.length))return;
                    gShortcutSupport=NO;
                    [picker selectItemAtIndex:1];
                    [gUI applyShortcut:voice];
                    if(doudive_registered_shortcuts()!=unbound || !warning.stringValue.length ||
                       item.keyEquivalent.length || (voice && gUI.mainVoiceItem.keyEquivalent.length))return;
                } @finally {
                    gShortcutSupport=registered;
                    [picker selectItemAtIndex:original];
                    [gUI applyShortcut:voice];
                }
                if(doudive_registered_shortcuts()!=before)return;
            }
            DDApplyBarStyle(DDBarStylePill, nil);
            bar.immediate=YES;bar.voice=NO;bar.held=NO;bar.code=0;
            [bar updateMic];[bar refresh];editor.string=@"";[bar render:NO];
            [panel makeKeyAndOrderFront:nil];[panel makeFirstResponder:editor];
            if(!bar.ring.focused || panel.firstResponder!=editor)return;
            center=NSMidX(panel.frame);top=NSMaxY(panel.frame);
            // No status change, manual render or simulated task to mask
            // missing NSTextView delegate notifications. Exercise edits
            // while the command bar is idle and attached to its window.
            bar.hovering=YES;[bar updateFocus];if(bar.dismiss.hidden)return;
            bar.hovering=NO;[bar updateFocus];if(!bar.dismiss.hidden)return;
            [editor insertText:@"一段需要完整显示的中文指令，粘贴以后仍能看到最后一个字。" replacementRange:NSMakeRange(0,0)];
            if(!bar.placeholder.hidden || NSWidth(bar.glass.frame)<=DDCommandMinWidth ||
               !NSContainsRect(bar.scroll.documentVisibleRect,editor.bounds))return;
            [editor insertText:@"" replacementRange:NSMakeRange(0,editor.string.length)];
            if(bar.placeholder.hidden || NSWidth(bar.glass.frame)!=DDCommandMinWidth)return;
            bar.voice=YES;
            bar.openingMic=YES;
            [bar setVoiceProgress:0 ended:NO];
            if(![bar.placeholder.stringValue isEqual:@"正在开麦…"])return;
            [bar micInputReady];
            if(![bar.placeholder.stringValue isEqual:@"Listening · 聆听中"])return;
            [bar setVoiceProgress:0 ended:YES];
            if(![bar.placeholder.stringValue isEqual:@"正在识别…"])return;
            [bar setVoiceProgress:27 ended:YES];
            if(![bar.placeholder.stringValue isEqual:@"已识别 27 字"] || editor.string.length)return;
            [bar setStatusCode:1];
            if(![bar.placeholder.stringValue isEqual:@"Listening · 聆听中"])return;
            bar.voice=NO;
            [bar setStatusCode:0];
            [bar setVoiceProgress:5 ended:YES];
            if(![bar.placeholder.stringValue isEqual:@"待命"] || bar.active)return;
            bar.immediate=NO;
            __block NSInteger sent=0;
            void (^original)(void)=editor.submit;
            editor.submit=^{sent++;};
            [editor setMarkedText:@"kai" selectedRange:NSMakeRange(3,0) replacementRange:NSMakeRange(NSNotFound,0)];
            BOOL marked=editor.hasMarkedText;
            [editor insertNewline:nil];
            BOOL protected=sent==0;
            [editor insertText:@"打开笔记" replacementRange:NSMakeRange(NSNotFound,0)];
            NSEvent *(^key)(NSUInteger)=^NSEvent *(NSUInteger flags){
                return [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint modifierFlags:flags timestamp:1.
                    windowNumber:panel.windowNumber context:nil characters:@"\r" charactersIgnoringModifiers:@"\r"
                    isARepeat:NO keyCode:36];
            };
            [editor keyDown:key(NSEventModifierFlagShift)];
            [editor insertText:@"保留编号和段落" replacementRange:NSMakeRange(NSNotFound,0)];
            [editor keyDown:key(0)];
            editor.submit=original;
            if(!marked || !protected || sent!=1 || ![editor.string isEqual:@"打开笔记\n保留编号和段落"])return;
            if(!bar.wrapped || bar.desired.height<70)return;
            [bar setStatusCode:3];
            bar.taskCaption=@"查找页面内容";
            NSRect running=bar.indicator.frame;
            [bar setStatusCode:2];[bar setStatusCode:3];
            if(!NSEqualRects(running,bar.indicator.frame) ||
               !NSEqualSizes(running.size,NSMakeSize(32,32)) ||
               !bar.typingStatusPanel.visible || !bar.typingStatusLabel.stringValue.length ||
               ![bar.mark.accessibilityLabel containsString:@"查找页面内容"])return;
            bar.taskCaption=@"";
            if(!NSEqualRects(running,bar.indicator.frame) ||
               [bar.mark.accessibilityLabel containsString:@"查找页面内容"])return;
            ok=YES;
        }else if(phase==1){
            if(bar.transition || !bar.active || bar.stop.hidden || !bar.indicator.visible ||
               !bar.indicator.ignoresMouseEvents || panel.firstResponder!=editor || !bar.ring.focused ||
               ![editor.string isEqual:@"打开笔记\n保留编号和段落"] || !bar.wrapped ||
               NSWidth(bar.glass.frame)!=430 || NSHeight(bar.glass.frame)<70 ||
               fabs(NSMidX(panel.frame)-center)>.51 || NSMaxY(panel.frame)!=top)return;
            [editor selectAll:nil];[editor insertText:@"改成标题" replacementRange:editor.selectedRange];
            [bar setStatusCode:0];ok=YES;
        }else if(phase==2){
            if(bar.transition || bar.active || !bar.indicator.visible || !bar.stop.hidden ||
                panel.firstResponder!=editor || !bar.ring.focused ||
                ![editor.string isEqual:@"改成标题"] || NSWidth(bar.glass.frame)!=DDCommandMinWidth ||
                NSHeight(bar.glass.frame)!=36 || fabs(NSMidX(panel.frame)-center)>.51 ||
                NSMaxY(panel.frame)!=top)return;
            editor.string=@"";
            [gUI returnKeyboardToTarget];
            ok=!panel.keyWindow && !bar.ring.focused;
        }else if(phase==3){
            [panel makeKeyAndOrderFront:nil];[panel makeFirstResponder:editor];
            [editor insertText:@"继续" replacementRange:NSMakeRange(0,editor.string.length)];
            ok=panel.firstResponder==editor && [editor.string isEqual:@"继续"] && bar.ring.focused;
        }else if(phase==4){
            if(!bar.held || !bar.active || bar.stop.hidden || !bar.ring.focused || ![editor.string isEqual:@"继续"])return;
            [editor doCommandBySelector:@selector(insertNewline:)];
            if(panel.keyWindow || bar.ring.focused || editor.string.length)return;
            // Verify Notch Dynamic Island mode Chinese IME composition, non-collapse, and explicit Send commit.
            DDApplyBarStyle(DDBarStyleIsland, nil);
            bar.immediate=YES;
            [bar setIslandExpanded:YES animated:NO focusEditor:YES];
            if(!bar.islandExpanded || panel.firstResponder!=editor)return;
            __block NSInteger islandSent=0;
            void (^origSub)(void)=editor.submit;
            editor.submit=^{ islandSent++; };
            [editor setMarkedText:@"zhongwen" selectedRange:NSMakeRange(8,0) replacementRange:NSMakeRange(NSNotFound,0)];
            BOOL hadMark=editor.hasMarkedText;
            [editor insertNewline:nil];
            BOOL enterProtected=(islandSent==0 && bar.islandExpanded);
            // Clicking Send button explicitly commits marked text and submits.
            [bar onIslandSend:nil];
            editor.submit=origSub;
            [bar collapseIslandImmediately];
            DDApplyBarStyle(DDBarStylePill, nil);
            ok=hadMark && enterProtected && islandSent==1 && !editor.hasMarkedText;
        }
    });
    return ok;
}

// Compiled only for the separate desktop_check example. Exercise the actual
// control, editor, submit target and focus handoff, including the main queue.
static _Atomic double fixtureReturn;
double doudive_fixture_ms_since_return(void) {
    return (CACurrentMediaTime()-atomic_load(&fixtureReturn))*1000.;
}
void doudive_fixture_command(const char *text) {
    NSString *command = text ? [NSString stringWithUTF8String:text] : nil;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gUI) return;
        if (!command) {
            [gUI onToggleVoiceClicked:gUI.bar.mic];
            return;
        }
        [gUI.floatingPanel makeKeyAndOrderFront:nil];
        [gUI.floatingPanel makeFirstResponder:gUI.bar.editor];
        gUI.bar.editor.string=command;
        [gUI.bar render:NO];
        atomic_store(&fixtureReturn,CACurrentMediaTime());
        [gUI.bar.editor insertNewline:nil];
    });
}
#endif
