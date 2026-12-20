//! Pin the trigger before the pointer travels. Native menus can close
//! asynchronously or move the first responder to another field. A return
//! from AXPress alone does not confirm that the selected value reached it.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct Trigger {
    node: RetainedAx,
    x: f64,
    y: f64,
    role: String,
    pub(crate) has_popup: bool,
    label: String,
    before: Option<String>,
}

impl Trigger {
    pub fn at(pid: i32, x: f64, y: f64) -> Option<Self> {
        // Only retry an absent IPC answer. A different owner, a different
        // node under the pointer, or a changed option is conclusive.
        let node = element_at(x, y).or_else(|| {
            #[cfg(feature = "desktop-check")]
            eprintln!("PICKER probe=retry");
            element_at_with_timeout(x, y, 0.13)
        })?;
        unsafe {
            let mut owner = 0;
            if AXUIElementGetPid(node.0, &mut owner) != kAXErrorSuccess || owner != pid {
                #[cfg(feature = "desktop-check")]
                eprintln!("PICKER mismatch=owner");
                return None;
            }
            // One IPC observation for label, state and role. Keep the
            // protected-content check separate from the value request.
            // Only the pre-input element can spend a larger IPC budget.
            AXUIElementSetMessagingTimeout(node.0, 0.13);
            let role = copy_string_attr(node.0, "AXRole")?;
            if copy_bool_attr(node.0, "AXEnabled") == Some(false)
                || protected_content(node.0)
                || copy_string_attr(node.0, "AXSubrole").as_deref() == Some("AXSecureTextField")
            {
                #[cfg(feature = "desktop-check")]
                eprintln!("PICKER mismatch=disabled_or_private");
                return None;
            }
            let has_popup = matches!(
                role.as_str(),
                "AXTextField" | "AXSearchField" | "AXTextArea" | "AXEditableText"
            ) && copy_bool_attr(node.0, "AXHasPopup") == Some(true);
            let label = control_name(node.0);
            let before = matches!(role.as_str(), "AXPopUpButton" | "AXComboBox")
                .then(|| value(node.0))
                .flatten();
            Some(Self {
                node,
                x,
                y,
                role,
                has_popup,
                label,
                before,
            })
        }
    }
    pub fn already(&self, option: &str) -> bool {
        self.before
            .as_ref()
            .is_some_and(|v| norm_opt(v) == norm_opt(option))
    }
    pub fn popup(&self) -> bool {
        self.role == "AXPopUpButton"
    }
    pub(crate) fn role(&self) -> &str {
        &self.role
    }
    pub fn current(&self, pid: i32) -> bool {
        let Some(now) = Self::at(pid, self.x, self.y) else {
            #[cfg(feature = "desktop-check")]
            eprintln!("PICKER probe=unavailable");
            return false;
        };
        let same = unsafe { CFEqual(self.node.0, now.node.0) };
        let valid = same
            && self.role == now.role
            && self.has_popup == now.has_popup
            && self.label == now.label
            && self.before == now.before;
        #[cfg(feature = "desktop-check")]
        if !valid {
            eprintln!(
                "PICKER stale same_node={same} role={} label={} value={}",
                self.role == now.role,
                self.label == now.label,
                self.before == now.before
            );
        }
        valid
    }
    // Pin the value to the *original* handle. A second, independent
    // check of what's now under the pointer decides whether more input
    // can follow. A different field must never confirm the old one.
    pub fn committed(&self, pid: i32, label: &str) -> Option<Receipt> {
        if !self.popup() {
            return None;
        }
        let hit = element_at_with_timeout(self.x, self.y, 0.13)?;
        unsafe {
            let original = self.node.0;
            let mut owner = 0;
            if AXUIElementGetPid(hit.0, &mut owner) != kAXErrorSuccess || owner != pid {
                return None;
            }
            let visible = CFEqual(original, hit.0);
            if !visible {
                // Never adopt a replacement input, including a popup
                // with the same caption. Read the retained control only.
                let role = copy_string_attr(hit.0, "AXRole")?;
                if !matches!(
                    role.as_str(),
                    "AXWebArea"
                        | "AXGroup"
                        | "AXDialog"
                        | "AXSheet"
                        | "AXStaticText"
                        | "AXHeading"
                        | "AXButton"
                        | "AXScrollArea"
                        | "AXImage"
                ) {
                    #[cfg(feature = "desktop-check")]
                    eprintln!("PICKER verify=other_control");
                    return None;
                }
                let (left, top, width, height) = copy_frame_attrs(original)?;
                if !(left..=left + width).contains(&self.x)
                    || !(top..=top + height).contains(&self.y)
                    || control_name(original) != self.label
                {
                    return None;
                }
            }
            if copy_string_attr(original, "AXRole").as_deref() != Some("AXPopUpButton")
                || protected_content(original)
                || !value(original).is_some_and(|v| norm_opt(&v) == norm_opt(label))
            {
                return None;
            }
            Some(if visible {
                Receipt::Visible
            } else {
                Receipt::Covered
            })
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Receipt {
    Visible,
    Covered,
}

unsafe fn value(el: AXUIElementRef) -> Option<String> {
    copy_value_as_string(el)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| copy_string_attr(el, "AXTitle"))
}

fn active_menus(pid: i32) -> Option<Vec<RetainedAx>> {
    unsafe {
        let app = RetainedAx(AXUIElementCreateApplication(pid));
        if app.0.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(app.0, 0.09);
        let mut menus = Vec::new();
        let kids = copy_raw_attr(app.0, "AXChildren")?;
        let array = CFGetTypeID(kids) == CFArrayGetTypeID();
        if array {
            for i in 0..CFArrayGetCount(kids as CFArrayRef).min(32) {
                let Some(k) = child_at(kids, i) else {
                    continue;
                };
                if copy_string_attr(k, "AXRole").as_deref() == Some("AXMenu") {
                    CFRetain(k as CFTypeRef);
                    menus.push(RetainedAx(k));
                }
            }
        }
        CFRelease(kids);
        if !array {
            return None;
        }
        if let Some(win) =
            copy_ax_attr(app.0, "AXFocusedWindow").or_else(|| copy_ax_attr(app.0, "AXMainWindow"))
        {
            let win = RetainedAx(win);
            collect_native_menus_shallow(win.0, 0, &mut menus);
        } else if menus.is_empty() {
            return None;
        }
        let mut unique = Vec::<RetainedAx>::new();
        for m in menus {
            if !unique.iter().any(|v| CFEqual(v.0, m.0)) {
                unique.push(m);
            }
        }
        Some(unique)
    }
}

pub(crate) fn open(pid: i32) -> Option<bool> {
    active_menus(pid).map(|v| !v.is_empty())
}

// Pick only if the original request still resolves to the same full
// label. Do not let a late exact match, duplicate, disabled option or
// newly opened submenu turn a stale partial match into an action.
fn unique(labels: &[String], requested: &str, previous: &str) -> Option<usize> {
    let index = resolve(labels, requested)?;
    (labels[index] == norm_opt(previous)).then_some(index)
}

// Normalize once and use the same resolver for discovery and final
// verification. Exact duplicate labels fail even if one is closer.
// Partial values must be whole tokens: P1 may indicate "P1 紧急" but
// never P10, XP1, or a shorter ID than the requested one.
pub(super) fn resolve(labels: &[String], requested: &str) -> Option<usize> {
    let target = norm_opt(requested);
    if target.is_empty() {
        return None;
    }
    let exact = labels.contains(&target);
    let partial = !exact && target.chars().count() >= 2;
    let mut matches = labels
        .iter()
        .enumerate()
        .filter(|(_, s)| **s == target || (partial && option_token(s, &target)));
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

/// Match one native item on the current, open menu. The handles are
/// retained so a replacement menu with the same label can't inherit
/// an already validated pointer gesture.
pub(crate) struct NativeItem {
    menu: RetainedAx,
    item: RetainedAx,
}

impl NativeItem {
    pub fn press(&self, aborted: &AtomicBool) -> Result<bool> {
        ensure!(!aborted.load(Ordering::Acquire), "INTERRUPTED_BY_USER");
        unsafe { press_once(self.item.0) }
    }
    // Only a true native leaf at the exact visible position can use the
    // pointer route. AX groups, custom web lists and offscreen rows cannot.
    pub fn at(&self, pid: i32, point: (f64, f64)) -> bool {
        let (x, y) = point;
        let Some(hit) = element_at(x, y) else {
            return false;
        };
        unsafe {
            let node = self.item.0;
            let mut owner = 0;
            if AXUIElementGetPid(hit.0, &mut owner) != kAXErrorSuccess
                || owner != pid
                || !CFEqual(hit.0, node)
                || copy_string_attr(node, "AXRole").as_deref() != Some("AXMenuItem")
                || copy_bool_attr(node, "AXEnabled") == Some(false)
                || copy_bool_attr(node, "AXHidden") == Some(true)
            {
                return false;
            }
            let Some((l, t, w, h)) = copy_frame_attrs(node) else {
                return false;
            };
            w >= 10.
                && (8.0..=94.0).contains(&h)
                && (x - l - w * 0.5).abs() <= 1.5
                && (y - t - h * 0.5).abs() <= 1.5
                && copy_ax_attr(node, "AXParent")
                    .map(RetainedAx)
                    .is_some_and(|parent| CFEqual(parent.0, self.menu.0))
                && copy_raw_attr(node, "AXChildren").is_none_or(|raw| {
                    let leaf = CFGetTypeID(raw) == CFArrayGetTypeID()
                        && CFArrayGetCount(raw as CFArrayRef) == 0;
                    CFRelease(raw);
                    leaf
                })
        }
    }
    pub fn same(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.item.0, other.item.0) && CFEqual(self.menu.0, other.menu.0) }
    }
}

pub(crate) fn press(
    pid: i32,
    requested: &str,
    previous: &str,
    aborted: &AtomicBool,
) -> Result<bool> {
    match native(pid, requested, previous, aborted, None)? {
        Some(item) => item.press(aborted),
        None => Ok(false),
    }
}

fn menu_under_pointer(pid: i32, x: f64, y: f64) -> Option<RetainedAx> {
    let leaf = element_at(x, y)?;
    unsafe {
        let mut owner = 0;
        if AXUIElementGetPid(leaf.0, &mut owner) != kAXErrorSuccess || owner != pid {
            return None;
        }
        let role = copy_string_attr(leaf.0, "AXRole")?;
        let parent = RetainedAx(copy_ax_attr(leaf.0, "AXParent")?);
        let kind = copy_string_attr(parent.0, "AXRole")?;
        #[cfg(feature = "desktop-check")]
        eprintln!("NATIVE hit={role} parent={kind}");
        if role != "AXMenuItem"
            || kind != "AXMenu"
            || AXUIElementGetPid(parent.0, &mut owner) != kAXErrorSuccess
            || owner != pid
            || copy_bool_attr(parent.0, "AXHidden") == Some(true)
        {
            return None;
        }
        Some(parent)
    }
}

pub(crate) fn native(
    pid: i32,
    requested: &str,
    previous: &str,
    aborted: &AtomicBool,
    point: Option<(f64, f64)>,
) -> Result<Option<NativeItem>> {
    let mut menus = active_menus(pid).context("下拉菜单状态不明确，未选择")?;
    // WebKit may put an open menu in a separate popup window or deep
    // inside the page. Resolve it through the *visible leaf*, never an
    // arbitrary hidden AXMenu reached by walking a whole document.
    let anchored = menus.is_empty();
    if anchored {
        if let Some((x, y)) = point {
            if let Some(menu) = menu_under_pointer(pid, x, y) {
                menus.push(menu);
            }
        }
    }
    if menus.is_empty() {
        return Ok(None);
    }
    let [menu] = menus.as_slice() else {
        anyhow::bail!("出现多个菜单，未选择");
    };
    unsafe {
        let kids = copy_raw_attr(menu.0, "AXChildren").context("无法读取菜单，未选择")?;
        let mut entries = Vec::new();
        if CFGetTypeID(kids) == CFArrayGetTypeID() {
            let n = CFArrayGetCount(kids as CFArrayRef);
            if n <= 120 {
                for i in 0..n {
                    let Some(item) = child_at(kids, i) else {
                        continue;
                    };
                    CFRetain(item as CFTypeRef);
                    entries.push(RetainedAx(item));
                }
            }
        }
        CFRelease(kids);
        let mut labels = Vec::with_capacity(entries.len());
        for e in &entries {
            ensure!(!aborted.load(Ordering::Acquire), "INTERRUPTED_BY_USER");
            labels.push(norm_opt(&menu_item_label(e.0)));
        }
        let index = unique(&labels, requested, previous).context("菜单选项不再唯一，未选择")?;
        let it = entries[index].0;
        ensure!(
            copy_bool_attr(it, "AXEnabled") != Some(false)
                && norm_opt(&menu_item_label(it)) == labels[index],
            "菜单选项已变化，未选择"
        );
        ensure!(!aborted.load(Ordering::Acquire), "INTERRUPTED_BY_USER");
        let item = NativeItem {
            menu: menus.into_iter().next().context("菜单已关闭")?,
            item: entries.swap_remove(index),
        };
        if anchored {
            ensure!(
                point.is_some_and(|p| item.at(pid, p)),
                "选项位置已变化，未选择"
            );
        }
        #[cfg(feature = "desktop-check")]
        eprintln!("NATIVE anchored={anchored}");
        Ok(Some(item))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revalidate_an_open_native_menu_before_press() {
        let mut options = vec!["p10".into(), "p1 urgent".into(), "p20".into()];
        assert_eq!(unique(&options, "P1", "P1 urgent"), Some(1));
        assert_eq!(unique(&options, "p1", "p10"), None);
        assert_eq!(unique(&options, "p1", "p1"), None);
        assert_eq!(unique(&options, "", ""), None);
        options.push("p1 urgent".into());
        assert_eq!(unique(&options, "p1", "p1 urgent"), None);
        options[3] = "p1".into();
        assert_eq!(unique(&options, "p1", "p1 urgent"), None);
        assert_eq!(unique(&options, "p1", "p1"), Some(3));
        options.push("p1".into());
        assert_eq!(unique(&options, "p1", "p1"), None);
    }
}
