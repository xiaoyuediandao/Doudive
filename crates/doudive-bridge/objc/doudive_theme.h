#pragma once
#import <AppKit/AppKit.h>

// System is represented by nil on NSApplication. No system preferences change.
typedef NS_ENUM(NSInteger, DDAppearanceMode) {
    DDFollowSystem, DDLight, DDDarkMode, DDModeCount
};
typedef NS_ENUM(NSInteger, DDBarStyle) {
    DDBarStyleIsland = 0, DDBarStylePill = 1, DDBarStyleCount
};
typedef NS_ENUM(NSInteger, DDPalette) {
    DDBay, DDJade, DDDusk, DDSunset, DDPaletteCount
};
typedef NS_ENUM(NSInteger, DDColorRole) {
    DDCanvas, DDSidebar, DDSurface, DDInset, DDControl, DDBorder, DDSeparator,
    DDInk, DDSecondary, DDAccentInk, DDAccentFill, DDSelection, DDWash,
    DDBrandLight, DDBrandDeep, DDOnAccent, DDSuccess, DDWarning, DDWarningWash,
    DDDanger, DDShadow,
    // Spectral rim, microphone signal, and ink over high-luminance surfaces.
    DDGlint, DDSignal, DDOnSignal, DDColorCount
};

extern NSNotificationName const DDThemeDidChange;
DDPalette DDCurrentPalette(void);
DDAppearanceMode DDCurrentMode(void);
DDBarStyle DDCurrentBarStyle(void);
NSString *DDPaletteName(DDPalette palette);
NSString *DDPaletteID(DDPalette palette);
void DDRestoreAppearance(NSUserDefaults *defaults);
void DDApplyAppearance(DDPalette palette, DDAppearanceMode mode, NSUserDefaults *defaults);
void DDApplyBarStyle(DDBarStyle style, NSUserDefaults *defaults);
BOOL DDDark(NSAppearance *appearance);

// Dynamic AppKit colors. Use the explicit variants for palette samples and
// CALayers, which retain a resolved CGColor rather than an NSColor provider.
NSColor *DDColor(DDColorRole role);
NSColor *DDPaletteColor(DDPalette palette, DDColorRole role, BOOL dark);
static inline NSColor *DDAccent(void) { return DDColor(DDAccentInk); }
static inline NSColor *DDMuted(void) { return DDColor(DDSecondary); }

static inline BOOL DDReducedMotion(void) {
    return NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion;
}
void DDGlow(NSPoint center,CGFloat rx,CGFloat ry,NSColor *color,CGFloat strength);
