#pragma once
#import <AppKit/AppKit.h>

// System is represented by nil on NSApplication. No system preferences change.
typedef NS_ENUM(NSInteger, DDAppearanceMode) {
    DDFollowSystem, DDLight, DDDarkMode, DDModeCount
};
typedef NS_ENUM(NSInteger, DDPalette) {
    DDBay, DDJade, DDDusk, DDPaletteCount
};
typedef NS_ENUM(NSInteger, DDColorRole) {
    DDCanvas, DDSidebar, DDSurface, DDInset, DDControl, DDBorder, DDSeparator,
    DDInk, DDSecondary, DDAccentInk, DDAccentFill, DDSelection, DDWash,
    DDBrandLight, DDBrandDeep, DDOnAccent, DDSuccess, DDWarning, DDWarningWash,
    DDDanger, DDShadow, DDColorCount
};

extern NSNotificationName const DDThemeDidChange;
DDPalette DDCurrentPalette(void);
DDAppearanceMode DDCurrentMode(void);
NSString *DDPaletteName(DDPalette palette);
void DDRestoreAppearance(NSUserDefaults *defaults);
void DDApplyAppearance(DDPalette palette, DDAppearanceMode mode, NSUserDefaults *defaults);
BOOL DDDark(NSAppearance *appearance);

// Dynamic AppKit colors. Use the explicit variants for palette samples and
// CALayers, which retain a resolved CGColor rather than an NSColor provider.
NSColor *DDColor(DDColorRole role);
NSColor *DDPaletteColor(DDPalette palette, DDColorRole role, BOOL dark);
static inline NSColor *DDAccent(void) { return DDColor(DDAccentInk); }
static inline NSColor *DDMuted(void) { return DDColor(DDSecondary); }
