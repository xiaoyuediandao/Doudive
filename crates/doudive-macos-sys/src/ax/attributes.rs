//! Keep values scoped to one observation. Only immutable keys are cached.
//! Group metadata for external providers only. No field values, AX objects
//! or decisions about protected data pass through the group reader.
use super::{RetainedAx, MISSED_READ};
use crate::ffi::*;

const INVALID_ELEMENT: AXError = -25202;
const UNSUPPORTED: AXError = -25205;
const NO_VALUE: AXError = -25212;

pub(super) struct OwnedValue(pub(super) CFTypeRef);

impl Drop for OwnedValue {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

impl OwnedValue {
    fn take(self) -> CFTypeRef {
        let value = self.0;
        std::mem::forget(self);
        value
    }
}

fn with_key<T>(name: &str, read: impl FnOnce(CFStringRef) -> T) -> T {
    // One allocation per common name per reader, never cache an arbitrary
    // request or a value returned by another process.
    macro_rules! keys {
        ($($name:literal),+) => {
            match name {
                $($name => {
                    thread_local! {
                        static KEY: OwnedValue = OwnedValue(unsafe { cfstring_new($name) });
                    }
                    KEY.with(|k| read(k.0))
                },)+
                _ => {
                    let key = OwnedValue(unsafe { cfstring_new(name) });
                    read(key.0)
                }
            }
        }
    }
    keys!(
        "AXRole",
        "AXSubrole",
        "AXChildren",
        "AXParent",
        "AXTitle",
        "AXDescription",
        "AXPosition",
        "AXSize",
        "AXValue",
        "AXEnabled",
        "AXFocused",
        "AXProtectedContent",
        "AXPlaceholderValue",
        "AXHelp",
        "AXTitleUIElement",
        "AXFocusedWindow",
        "AXFocusedUIElement",
        "AXMainWindow",
        "AXModal",
        "AXHidden",
        "AXSelected"
    )
}

unsafe fn read(el: AXUIElementRef, name: &str) -> Result<OwnedValue, AXError> {
    // A hit on the command bar can outlive keyboard handoff. Never
    // re-enter this process's AppKit provider from a worker. A system-wide
    // proxy has no application PID and is used only to resolve focus.
    let mut pid = 0;
    if el.is_null()
        || (AXUIElementGetPid(el, &mut pid) == kAXErrorSuccess && pid == std::process::id() as i32)
    {
        MISSED_READ.set(true);
        return Err(INVALID_ELEMENT);
    }
    let mut value = std::ptr::null();
    let status = with_key(name, |key| {
        if key.is_null() {
            return kAXErrorCannotComplete;
        }
        AXUIElementCopyAttributeValue(el, key, &mut value)
    });
    if status == kAXErrorSuccess && !value.is_null() {
        return Ok(OwnedValue(value));
    }
    if status == kAXErrorCannotComplete || status == INVALID_ELEMENT || status == kAXErrorSuccess {
        MISSED_READ.set(true);
    }
    Err(status)
}

pub(super) unsafe fn copy_raw_attr(el: AXUIElementRef, name: &str) -> Option<CFTypeRef> {
    Some(read(el, name).ok()?.take())
}

pub(super) unsafe fn copy_string_attr(el: AXUIElementRef, name: &str) -> Option<String> {
    cfstring_to_rust(read(el, name).ok()?.0)
}

// A failed IPC is different from an empty subtree. A scan must not publish
// a prefix of a list after a renderer timeout.
pub(super) unsafe fn list_children(el: AXUIElementRef) -> Result<Option<OwnedValue>, AXError> {
    match read(el, "AXChildren") {
        Ok(a) if CFGetTypeID(a.0) == CFArrayGetTypeID() => Ok(Some(a)),
        Err(UNSUPPORTED | NO_VALUE) => Ok(None),
        _ => Err(INVALID_ELEMENT),
    }
}

// Only used after static_layout verified a non-editable, readable label.
// No selected text, field value, URL or editable element is queried here.
pub(super) unsafe fn list_label(el: AXUIElementRef) -> Option<String> {
    thread_local! {
        static KEYS: OwnedValue = unsafe { names(["AXTitle","AXDescription","AXHelp"]) };
    }
    KEYS.with(|keys| {
        metadata::<3, _>(el, keys, |attrs| {
            let mut strings = attrs
                .into_iter()
                .filter_map(|a| cfstring_to_rust(a))
                .filter(|t| !t.trim().is_empty());
            let label = strings.next().unwrap_or_default();
            if label.ends_with(['…', '⋯']) || label.ends_with("...") {
                let prefix = label.trim_end_matches(['…', '⋯', '.', ' ']);
                if prefix.chars().count() >= 3 {
                    if let Some(full) =
                        strings.find(|v| v.starts_with(prefix) && v.len() > label.len())
                    {
                        return full;
                    }
                }
            }
            label
        })
    })
}

unsafe fn boolean(value: &OwnedValue) -> Option<bool> {
    (CFGetTypeID(value.0) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(value.0))
}

pub(super) unsafe fn copy_bool_attr(el: AXUIElementRef, name: &str) -> Option<bool> {
    boolean(&read(el, name).ok()?)
}

// Many applications do not implement this optional attribute. Distinguish
// that case from an unresponsive control or an unexpected result type.
fn protected_result(value: Result<OwnedValue, AXError>) -> bool {
    match value {
        Err(UNSUPPORTED | NO_VALUE) => false,
        Ok(v) => unsafe { boolean(&v) != Some(false) },
        Err(_) => true,
    }
}

pub(super) unsafe fn hidden_or_unreadable(el: AXUIElementRef) -> bool {
    // AXHidden is optional. Treat malformed replies and IPC errors as hidden.
    protected_result(read(el, "AXHidden"))
}

pub(super) unsafe fn protected_content(el: AXUIElementRef) -> bool {
    protected_result(read(el, "AXProtectedContent"))
}

unsafe fn element(value: CFTypeRef) -> Option<AXUIElementRef> {
    if value.is_null() || CFGetTypeID(value) != AXUIElementGetTypeID() {
        MISSED_READ.set(true);
        return None;
    }
    Some(value.cast_mut())
}

// Returns a +1 reference only for an actual AX object. Other CF types,
// including a selection range, belong to the value readers.
pub(super) unsafe fn copy_ax_attr(el: AXUIElementRef, name: &str) -> Option<AXUIElementRef> {
    let value = read(el, name).ok()?;
    let object = element(value.0)?;
    value.take();
    Some(object)
}

// The caller keeps the owning array alive while using the borrowed child.
pub(super) unsafe fn child_at(array: CFArrayRef, i: CFIndex) -> Option<AXUIElementRef> {
    if array.is_null()
        || CFGetTypeID(array) != CFArrayGetTypeID()
        || i < 0
        || i >= CFArrayGetCount(array)
    {
        MISSED_READ.set(true);
        return None;
    }
    element(CFArrayGetValueAtIndex(array, i))
}

pub(super) unsafe fn retained_child(array: CFArrayRef, i: CFIndex) -> Option<RetainedAx> {
    let item = child_at(array, i)?;
    CFRetain(item);
    Some(RetainedAx(item))
}

pub(super) unsafe fn copy_frame_attrs(el: AXUIElementRef) -> Option<(f64, f64, f64, f64)> {
    let position = read(el, "AXPosition").ok()?;
    let size = read(el, "AXSize").ok()?;
    rect(position.0, size.0)
}

unsafe fn rect(position: CFTypeRef, size: CFTypeRef) -> Option<(f64, f64, f64, f64)> {
    let mut pt = CGPoint::default();
    let mut sz = CGSize::default();
    (!position.is_null()
        && !size.is_null()
        && CFGetTypeID(position) == AXValueGetTypeID()
        && CFGetTypeID(size) == AXValueGetTypeID()
        && AXValueGetValue(
            position,
            kAXValueCGPointType,
            (&mut pt as *mut CGPoint).cast(),
        )
        && AXValueGetValue(size, kAXValueCGSizeType, (&mut sz as *mut CGSize).cast())
        && [pt.x, pt.y, sz.width, sz.height]
            .iter()
            .all(|v| v.is_finite()))
    .then_some((pt.x, pt.y, sz.width, sz.height))
}

unsafe fn names<const N: usize>(keys: [&str; N]) -> OwnedValue {
    let keys = keys.map(|name| OwnedValue(cfstring_new(name)));
    let items = keys.each_ref().map(|key| key.0);
    if items.iter().any(|item| item.is_null()) {
        return OwnedValue(std::ptr::null());
    }
    OwnedValue(CFArrayCreate(
        std::ptr::null(),
        items.as_ptr(),
        N as CFIndex,
        std::ptr::addr_of!(kCFTypeArrayCallBacks),
    ))
}

// Do not send even a metadata request to an unresolved provider or this
// process. Never retain a borrowed element of the result past this call.
unsafe fn metadata<const N: usize, T>(
    el: AXUIElementRef,
    keys: &OwnedValue,
    decode: impl FnOnce([CFTypeRef; N]) -> T,
) -> Option<T> {
    let mut pid = 0;
    if el.is_null()
        || AXUIElementGetPid(el, &mut pid) != kAXErrorSuccess
        || pid <= 0
        || pid == std::process::id() as i32
        || keys.0.is_null()
        || CFArrayGetCount(keys.0) != N as CFIndex
    {
        return None;
    }
    let mut raw = std::ptr::null();
    let status = AXUIElementCopyMultipleAttributeValues(el, keys.0, 0, &mut raw);
    let values = OwnedValue(raw);
    if status == kAXErrorCannotComplete || status == INVALID_ELEMENT {
        MISSED_READ.set(true);
    }
    if status != kAXErrorSuccess
        || values.0.is_null()
        || CFGetTypeID(values.0) != CFArrayGetTypeID()
        || CFArrayGetCount(values.0) != N as CFIndex
    {
        return None;
    }
    let items = std::array::from_fn(|i| CFArrayGetValueAtIndex(values.0, i as CFIndex));
    items.iter().all(|v| !v.is_null()).then(|| decode(items))
}

pub(super) struct Layout {
    pub role: String,
    pub subrole: Option<String>,
    pub frame: Option<(f64, f64, f64, f64)>,
}

/// Layout for a bounded static-content walk. No value, child, or input
/// field is requested in this batch. Only the caller may read static text
/// after checking its role, subrole and all three privacy flags.
pub(super) unsafe fn static_layout(el: AXUIElementRef) -> Option<(Layout, bool)> {
    thread_local! {
        static KEYS: OwnedValue = unsafe { names(["AXRole","AXPosition","AXSize","AXSubrole",
            "AXProtectedContent","AXHidden","AXEditable"]) };
    }
    KEYS.with(|keys| {
        metadata::<7, _>(
            el,
            keys,
            |[role, position, size, sub, protected, hidden, editable]| {
                let layout = Layout {
                    role: cfstring_to_rust(role)?,
                    frame: rect(position, size),
                    subrole: cfstring_to_rust(sub).or_else(|| absent(sub).then(String::new)),
                };
                let readable = flag(protected, false) == Some(false)
                    && flag(hidden, false) == Some(false)
                    && flag(editable, false) == Some(false)
                    && layout
                        .subrole
                        .as_deref()
                        .is_some_and(|s| s != "AXSecureTextField");
                Some((layout, readable))
            },
        )
        .flatten()
    })
}

// CopyMultipleAttributeValues reports individual failures as AXValue
// objects. Only an explicitly unsupported/absent property is a known
// default. Timeouts, invalid objects and unexpected types need a real read.
const ERROR_VALUE: u32 = 5; // kAXValueTypeAXError
unsafe fn absent(v: CFTypeRef) -> bool {
    let mut status: AXError = 0;
    !v.is_null()
        && CFGetTypeID(v) == AXValueGetTypeID()
        && AXValueGetValue(v, ERROR_VALUE, (&mut status as *mut AXError).cast())
        && matches!(status, UNSUPPORTED | NO_VALUE)
}

unsafe fn flag(v: CFTypeRef, default: bool) -> Option<bool> {
    if !v.is_null() && CFGetTypeID(v) == CFBooleanGetTypeID() {
        Some(CFBooleanGetValue(v))
    } else {
        absent(v).then_some(default)
    }
}

pub(super) unsafe fn layout(el: AXUIElementRef) -> Option<Layout> {
    thread_local! {
        static KEYS: OwnedValue = unsafe { names(["AXRole","AXPosition","AXSize","AXSubrole"]) };
    }
    KEYS.with(|keys| {
        metadata::<4, _>(el, keys, |[role, position, size, subrole]| {
            Some(Layout {
                role: cfstring_to_rust(role)?,
                frame: rect(position, size),
                subrole: cfstring_to_rust(subrole).or_else(|| absent(subrole).then(String::new)),
            })
        })
        .flatten()
    })
}

/// A hit may be a descendant of an embedded document. Resolve its role
/// and the next hop in a single IPC. Never retain the relation across
/// observations, use it as a control handle, or include any field values.
pub(super) unsafe fn probe_ancestor(el: AXUIElementRef) -> Option<(String, Option<RetainedAx>)> {
    thread_local! {
        static KEYS: OwnedValue = unsafe { names(["AXRole", "AXParent"]) };
    }
    KEYS.with(|keys| {
        metadata::<2, _>(el, keys, |[role, parent]| decode_ancestor(role, parent)).flatten()
    })
}

unsafe fn decode_ancestor(
    role: CFTypeRef,
    parent: CFTypeRef,
) -> Option<(String, Option<RetainedAx>)> {
    let role = cfstring_to_rust(role)?;
    if matches!(role.as_str(), "AXWebArea" | "AXWindow" | "AXApplication") {
        return Some((role, None));
    }
    // An explicitly unsupported/missing AXParent is an authoritative dead end;
    // transient errors or wrong CF types still fall back to individual reads.
    if absent(parent) {
        return Some((role, None));
    }
    if parent.is_null() || CFGetTypeID(parent) != AXUIElementGetTypeID() {
        return None;
    }
    CFRetain(parent);
    Some((role, Some(RetainedAx(parent.cast_mut()))))
}

/// Minimal 2-attribute batch for `ControlIdentity::press_at`: verifies role
/// and enabled state in a single Mach IPC without requesting titles or values.
pub(super) unsafe fn press_meta(el: AXUIElementRef) -> Option<(String, Option<bool>)> {
    thread_local! {
        static KEYS: OwnedValue = unsafe { names(["AXRole", "AXEnabled"]) };
    }
    KEYS.with(|keys| {
        metadata::<2, _>(el, keys, |[role, enabled]| {
            Some((cfstring_to_rust(role)?, flag(enabled, true)))
        })
        .flatten()
    })
}

// A hint from modal discovery only selects the shape of this request.
// Always decode the newly read role. Never include a value, relationship
// or editor content in this group, even for a known control.
pub(super) unsafe fn button_layout(el: AXUIElementRef) -> Option<(Layout, Details)> {
    thread_local! {
        static KEYS: OwnedValue = unsafe { names(["AXRole","AXPosition","AXSize","AXSubrole",
            "AXTitle","AXDescription","AXPlaceholderValue","AXHelp","AXFocused","AXEnabled","AXProtectedContent"]) };
    }
    KEYS.with(|keys| {
        metadata::<11, _>(el, keys, |items| {
            let role = cfstring_to_rust(items[0])?;
            if role != "AXButton" {
                return None;
            }
            let layout = Layout {
                role,
                frame: rect(items[1], items[2]),
                subrole: cfstring_to_rust(items[3]).or_else(|| absent(items[3]).then(String::new)),
            };
            Some((layout, details(&items[4..])))
        })
        .flatten()
    })
}

#[derive(Default)]
pub(super) struct Details {
    pub title: Option<String>,
    pub title_complete: bool,
    pub focused: Option<bool>,
    pub enabled: Option<bool>,
    pub protected: Option<bool>,
}

unsafe fn details(items: &[CFTypeRef]) -> Details {
    let title = items[..4]
        .iter()
        .find_map(|v| cfstring_to_rust(*v).filter(|s| !s.trim().is_empty()));
    let title_complete = title.is_some()
        || items[..4]
            .iter()
            .all(|v| (!v.is_null() && CFGetTypeID(*v) == CFStringGetTypeID()) || absent(*v));
    Details {
        title,
        title_complete,
        focused: flag(items[4], false),
        enabled: flag(items[5], true),
        protected: flag(items[6], false),
    }
}

pub(super) unsafe fn control_details(el: AXUIElementRef) -> Option<Details> {
    thread_local! {
        static KEYS: OwnedValue = unsafe { names(["AXTitle","AXDescription","AXPlaceholderValue","AXHelp","AXFocused","AXEnabled","AXProtectedContent"]) };
    }
    KEYS.with(|keys| metadata::<7, _>(el, keys, |items| details(&items)))
}

/// Batched metadata for a focused responder — never includes `AXValue` or
/// `AXSelectedTextRange`, which may only be read after `!secure` is confirmed.
pub(super) struct FocusedMeta {
    pub role: String,
    pub subrole: Option<String>,
    pub protected: Option<bool>,
    pub editable: Option<bool>,
    pub frame: Option<(f64, f64, f64, f64)>,
}

pub(super) unsafe fn focused_meta(el: AXUIElementRef) -> Option<FocusedMeta> {
    thread_local! {
        static KEYS: OwnedValue = unsafe {
            names(["AXRole", "AXSubrole", "AXProtectedContent", "AXEditable", "AXPosition", "AXSize"])
        };
    }
    KEYS.with(|keys| {
        metadata::<6, _>(
            el,
            keys,
            |[role, subrole, protected, editable, pos, size]| {
                Some(FocusedMeta {
                    role: cfstring_to_rust(role)?,
                    subrole: cfstring_to_rust(subrole)
                        .or_else(|| absent(subrole).then(String::new)),
                    protected: flag(protected, false),
                    editable: flag(editable, false),
                    frame: rect(pos, size),
                })
            },
        )
        .flatten()
    })
}

/// Batched metadata for hit/control verification — collapses up to 9 Mach IPCs
/// into 1 while keeping `AXValue` strictly outside the batch.
pub(super) struct TargetMeta {
    pub role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub title_complete: bool,
    pub enabled: Option<bool>,
    pub protected: Option<bool>,
    pub hidden: Option<bool>,
}

pub(super) unsafe fn target_meta(el: AXUIElementRef) -> Option<TargetMeta> {
    thread_local! {
        static KEYS: OwnedValue = unsafe {
            names([
                "AXRole",
                "AXSubrole",
                "AXTitle",
                "AXDescription",
                "AXPlaceholderValue",
                "AXHelp",
                "AXEnabled",
                "AXProtectedContent",
                "AXHidden",
            ])
        };
    }
    KEYS.with(|keys| {
        metadata::<9, _>(el, keys, |items| {
            let role = cfstring_to_rust(items[0])?;
            let subrole = cfstring_to_rust(items[1]).or_else(|| absent(items[1]).then(String::new));
            let title = items[2..6]
                .iter()
                .find_map(|v| cfstring_to_rust(*v).filter(|s| !s.trim().is_empty()));
            let title_complete = title.is_some()
                || items[2..6].iter().all(|v| {
                    (!v.is_null() && CFGetTypeID(*v) == CFStringGetTypeID()) || absent(*v)
                });
            Some(TargetMeta {
                role,
                subrole,
                title,
                title_complete,
                enabled: flag(items[6], true),
                protected: flag(items[7], false),
                hidden: flag(items[8], false),
            })
        })
        .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_attribute_errors_are_not_success_or_clearance() {
        unsafe {
            let wrap = |error: AXError| {
                OwnedValue(AXValueCreate(
                    ERROR_VALUE,
                    (&error as *const AXError).cast(),
                ))
            };
            for error in [INVALID_ELEMENT, kAXErrorCannotComplete, -1, kAXErrorSuccess] {
                let v = wrap(error);
                assert!(!absent(v.0));
                assert_eq!(flag(v.0, true), None);
                assert_eq!(flag(v.0, false), None);
            }
            for error in [UNSUPPORTED, NO_VALUE] {
                let v = wrap(error);
                assert!(absent(v.0));
                assert_eq!(flag(v.0, true), Some(true));
                assert_eq!(flag(v.0, false), Some(false));
            }
            assert_eq!(flag(kCFBooleanTrue, false), Some(true));
            assert_eq!(flag(OwnedValue(cfstring_new("false")).0, false), None);
            assert_eq!(flag(std::ptr::null(), true), None);

            let empty = OwnedValue(cfstring_new(""));
            let missing = wrap(NO_VALUE);
            let timeout = wrap(kAXErrorCannotComplete);
            let full = details(&[
                empty.0,
                missing.0,
                missing.0,
                missing.0,
                missing.0,
                kCFBooleanTrue,
                missing.0,
            ]);
            assert!(full.title.is_none());
            assert!(full.title_complete);
            assert_eq!(full.focused, Some(false));
            assert_eq!(full.protected, Some(false));

            let partial = details(&[
                empty.0,
                timeout.0,
                missing.0,
                missing.0,
                missing.0,
                kCFBooleanTrue,
                timeout.0,
            ]);
            assert!(partial.title.is_none());
            assert!(!partial.title_complete);
            assert_eq!(partial.protected, None);
        }
    }
    #[test]
    fn metadata_has_fixed_shape_and_never_queries_an_unresolved_provider() {
        unsafe {
            let keys = names(["AXRole", "AXPosition", "AXSize"]);
            assert_eq!(CFGetTypeID(keys.0), CFArrayGetTypeID());
            assert_eq!(CFArrayGetCount(keys.0), 3);
            let first = CFArrayGetValueAtIndex(keys.0, 0);
            assert_eq!(cfstring_to_rust(first).as_deref(), Some("AXRole"));
            assert!(rect(first, first).is_none());
            assert!(rect(std::ptr::null(), first).is_none());
            assert!(layout(std::ptr::null_mut()).is_none());
            let system = RetainedAx(AXUIElementCreateSystemWide());
            assert!(control_details(system.0).is_none());
            assert!(button_layout(system.0).is_none());
            assert!(layout(system.0).is_none());
            assert!(focused_meta(std::ptr::null_mut()).is_none());
            assert!(focused_meta(system.0).is_none());
            assert!(target_meta(std::ptr::null_mut()).is_none());
            assert!(target_meta(system.0).is_none());
        }
    }
    #[test]
    fn ancestry_keeps_only_typed_references_for_a_single_probe() {
        unsafe {
            let leaf = OwnedValue(cfstring_new("AXGroup"));
            let wrong = OwnedValue(cfstring_new("not an element"));
            assert!(probe_ancestor(std::ptr::null_mut()).is_none());
            assert!(decode_ancestor(leaf.0, wrong.0).is_none());
            assert!(decode_ancestor(leaf.0, std::ptr::null()).is_none());
            assert!(decode_ancestor(kCFBooleanTrue, leaf.0).is_none());
            for role in ["AXWindow", "AXApplication", "AXWebArea"] {
                let r = OwnedValue(cfstring_new(role));
                let (actual, next) = decode_ancestor(r.0, wrong.0).unwrap();
                assert_eq!(actual, role);
                assert!(next.is_none());
            }
            let app = RetainedAx(AXUIElementCreateApplication(std::process::id() as i32));
            assert!(probe_ancestor(app.0).is_none());
            let (_, parent) = decode_ancestor(leaf.0, app.0).unwrap();
            drop(app);
            let mut pid = 0;
            assert_eq!(
                AXUIElementGetPid(parent.unwrap().0, &mut pid),
                kAXErrorSuccess
            );
            assert_eq!(pid, std::process::id() as i32);
            // Explicitly absent AXParent is an authoritative stop; transient errors are not.
            for err in [UNSUPPORTED, NO_VALUE] {
                let v = OwnedValue(AXValueCreate(ERROR_VALUE, (&err as *const AXError).cast()));
                let (role, next) = decode_ancestor(leaf.0, v.0).unwrap();
                assert_eq!(role, "AXGroup");
                assert!(next.is_none());
            }
            for err in [INVALID_ELEMENT, kAXErrorCannotComplete] {
                let v = OwnedValue(AXValueCreate(ERROR_VALUE, (&err as *const AXError).cast()));
                assert!(decode_ancestor(leaf.0, v.0).is_none());
            }
            assert!(press_meta(std::ptr::null_mut()).is_none());
        }
    }
    #[test]
    fn non_elements_and_bad_indexes_cannot_enter_an_ax_traversal() {
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(std::process::id() as i32));
            assert!(!app.0.is_null());
            let label = OwnedValue(cfstring_new("not an element"));
            let values = [label.0, app.0.cast_const(), kCFBooleanTrue];
            let array = OwnedValue(CFArrayCreate(
                std::ptr::null(),
                values.as_ptr(),
                values.len() as isize,
                std::ptr::addr_of!(kCFTypeArrayCallBacks),
            ));
            assert!(!array.0.is_null());
            for (object, i) in [
                (std::ptr::null(), 0),
                (label.0, 0),
                (array.0, -1),
                (array.0, 0),
                (array.0, 2),
                (array.0, 3),
            ] {
                MISSED_READ.set(false);
                assert!(child_at(object, i).is_none());
                assert!(MISSED_READ.get());
            }
            MISSED_READ.set(false);
            assert_eq!(child_at(array.0, 1), Some(app.0));
            let keep = retained_child(array.0, 1).unwrap();
            drop(array);
            drop(app);
            assert_eq!(CFGetTypeID(keep.0), AXUIElementGetTypeID());
            assert!(!MISSED_READ.get());
        }
    }
    #[test]
    fn failed_protection_queries_are_not_clearance_to_read_a_value() {
        assert!(!protected_result(Err(UNSUPPORTED)));
        assert!(!protected_result(Err(NO_VALUE)));
        for error in [INVALID_ELEMENT, kAXErrorCannotComplete, kAXErrorSuccess, -1] {
            assert!(protected_result(Err(error)));
        }
        unsafe {
            assert!(protected_result(Ok(OwnedValue(CFRetain(kCFBooleanTrue)))));
            assert!(protected_result(Ok(OwnedValue(cfstring_new("false")))));
        }
    }
    #[test]
    fn cached_names_are_immutable_and_local_to_the_reader() {
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for key in ["AXRole", "AXFocused", "AXProtectedContent", "AXValue"] {
                        with_key(key, |a| {
                            with_key(key, |b| {
                                assert_eq!(a, b);
                                assert_eq!(unsafe { cfstring_to_rust(a) }.as_deref(), Some(key));
                            });
                        });
                    }
                    with_key("Other", |a| {
                        assert_eq!(unsafe { cfstring_to_rust(a) }.as_deref(), Some("Other"));
                    });
                });
            }
        });
    }
}
