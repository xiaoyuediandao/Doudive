use super::*;
use doudive_kernel::{Control, Kind, Observation};
use doudive_macos_sys::ax::{ControlIdentity, Document};

/// An action program cannot authorize leaving this document, dialog,
/// display or window. A new destination gets its own planner observation.
pub(super) struct Surface {
    window: focus::Surface,
    document: Option<Arc<Document>>,
    dialog: Option<bool>,
    geometry: DisplayGeometry,
}

impl Surface {
    pub fn capture(scene: &desktop::Scene) -> Option<Self> {
        let s = scene.controls.as_ref()?;
        if !eligible(s) {
            return None;
        }
        let window = scene.surface.clone().filter(|w| w.identifies(s.app_pid))?;
        Some(Self {
            window,
            document: s.document.clone(),
            dialog: s.web.as_ref().map(|p| p.in_dialog),
            geometry: scene.frame.geometry,
        })
    }

    pub fn capture_for_values(scene: &desktop::Scene) -> Option<Self> {
        let s = scene.controls.as_ref()?;
        if !eligible_for_values(s) {
            return None;
        }
        let window = scene.surface.clone().filter(|w| w.identifies(s.app_pid))?;
        Some(Self {
            window,
            document: s.document.clone(),
            dialog: s.web.as_ref().map(|p| p.in_dialog),
            geometry: scene.frame.geometry,
        })
    }

    pub fn contains(&self, scene: &desktop::Scene) -> bool {
        let g = scene.frame.geometry;
        if g.display_id != self.geometry.display_id
            || g.logical_width != self.geometry.logical_width
            || g.logical_height != self.geometry.logical_height
            || g.origin_x != self.geometry.origin_x
            || g.origin_y != self.geometry.origin_y
            || g.scale_factor != self.geometry.scale_factor
            || !scene
                .surface
                .as_ref()
                .is_some_and(|w| w.same_window(&self.window))
        {
            return false;
        }
        scene.controls.as_ref().is_some_and(|s| self.same_page(s))
    }

    fn same_page(&self, s: &AxSnapshot) -> bool {
        self.window.identifies(s.app_pid)
            && self.dialog == s.web.as_ref().map(|p| p.in_dialog)
            && match (&self.document, &s.document) {
                (Some(a), Some(b)) => a.same_page(b),
                (None, None) => true,
                _ => false,
            }
    }
}

pub fn eligible(s: &AxSnapshot) -> bool {
    !s.incomplete
        && s.app_pid > 0
        && s.document.is_some() == s.web.is_some()
        && !s
            .elements
            .iter()
            .any(|e| matches!(e.role.as_str(), "AXOption" | "AXMenuItem"))
}

/// Embedded local web views (e.g. `about:blank` WKWebView) may omit `AXURL`.
/// `FinalValues` still pins the exact retained window and every control handle
/// via `CFEqual`, so a blank-origin view can safely complete value readback.
fn eligible_for_values(s: &AxSnapshot) -> bool {
    !s.incomplete
        && s.app_pid > 0
        && (s.document.is_some() == s.web.is_some()
            || (s.document.is_none() && s.web.as_ref().is_some_and(|w| w.origin.is_empty())))
        && !s
            .elements
            .iter()
            .any(|e| matches!(e.role.as_str(), "AXOption" | "AXMenuItem"))
}

pub(super) fn inside(s: &AxSnapshot, e: &ReadableElement) -> bool {
    e.enabled && visible(s, e)
}

/// Native read-only labels have no AX action. They can still disprove
/// a claimed target. Never use visibility to authorize a press.
pub(super) fn visible(s: &AxSnapshot, e: &ReadableElement) -> bool {
    let p = (e.cx as f64, e.cy as f64);
    !e.occluded
        && e.value != "[secure]"
        && e.covers(p.0, p.1)
        && valid_point(p.0, p.1)
        && s.web.as_ref().is_none_or(|w| w.contains(p.0, p.1))
}

fn kind(s: &AxSnapshot, e: &ReadableElement) -> Kind {
    match e.role.as_str() {
        "AXButton" | "AXTab" => Kind::Press,
        "AXTextField" | "AXTextArea" | "AXSearchField" => Kind::Editor,
        "AXPopUpButton" => Kind::Menu,
        "AXSwitch" | "AXCheckBox" if s.document.is_some() => Kind::Toggle,
        "AXRadioButton" if s.document.is_some() => Kind::Radio,
        _ => Kind::Unsupported,
    }
}

pub fn has_actions(s: &AxSnapshot, goal: &str) -> bool {
    // The bound applies to the proposed steps, not all visible inputs.
    // A plan still needs a button the user identified.
    let mut named = false;
    for e in s.elements.iter().filter(|e| inside(s, e)) {
        if e.role == "AXSlider" {
            return false;
        }
        match kind(s, e) {
            Kind::Press if !e.title.is_empty() && goal.contains(&e.title) => named = true,
            // Retain the dedicated row and choice tool for these screens.
            Kind::Radio | Kind::Toggle => return false,
            _ => {}
        }
    }
    named
}

// A full-group edit on a large form may exceed the program limit.
// Keep the bounded native form tool available alongside short plans.
pub fn wide(s: &AxSnapshot) -> bool {
    s.elements
        .iter()
        .filter(|e| inside(s, e) && matches!(kind(s, e), Kind::Editor | Kind::Menu))
        .nth(doudive_kernel::Plan::LIMIT - 1)
        .is_some()
}

struct Tracked {
    key: u64,
    handle: ControlIdentity,
}

/// Retain only the handful of objects mentioned by this program, one
/// observation at a time. AX ids are discarded on every adoption.
#[derive(Default)]
pub(super) struct Tracker {
    next: u64,
    previous: Vec<Tracked>,
}
impl Tracker {
    pub fn read(
        &mut self,
        s: &AxSnapshot,
        ax: &AxEngine,
        version: u64,
        plan: &doudive_kernel::Plan,
    ) -> Observation {
        let mut controls = Vec::new();
        let mut next = Vec::new();
        for e in &s.elements {
            if !plan
                .steps
                .iter()
                .any(|v| v.target == e.id || v.target == e.title)
                && !self.previous.iter().any(|v| v.handle.matches(ax, e))
            {
                continue;
            }
            let key = if let Some(existing) = self.previous.iter().find(|v| v.handle.matches(ax, e))
            {
                existing.key
            } else {
                self.next += 1;
                self.next
            };
            let handle = ax.control_identity(e);
            let role = kind(s, e);
            let value = match role {
                Kind::Editor => ax.original_value(e),
                Kind::Menu => Some(e.value.clone()),
                Kind::Toggle | Kind::Radio => e
                    .checked
                    .map(|flag| if flag { "on" } else { "off" }.to_owned()),
                _ => None,
            };
            let enabled = handle.is_some() && inside(s, e) && role != Kind::Unsupported;
            controls.push(Control {
                key,
                id: e.id.clone(),
                label: e.title.clone(),
                kind: role,
                enabled,
                value,
            });
            if let Some(handle) = handle {
                next.push(Tracked { key, handle });
            }
        }
        self.previous = next;
        Observation { version, controls }
    }
}

/// Preserve the dependency on an exact previously written value until
/// mouse-down. A replacement with the same title and displayed (trimmed)
/// value must not inherit a program's authority.
struct Dependency {
    handle: ControlIdentity,
    role: String,
    title: String,
    value: String,
    checked: Option<bool>,
}
impl Dependency {
    fn value(ax: &AxEngine, e: &ReadableElement) -> Option<String> {
        if e.is_text_editor() {
            ax.original_value(e)
        } else {
            Some(e.value.clone())
        }
    }
    fn current(&self, ax: &AxEngine, s: &AxSnapshot) -> bool {
        s.elements.iter().any(|e| {
            e.role == self.role
                && e.title == self.title
                && e.checked == self.checked
                && inside(s, e)
                && self.handle.matches(ax, e)
                && Self::value(ax, e).as_ref() == Some(&self.value)
        })
    }
    fn is_live_current(&self) -> bool {
        let exact_text = matches!(
            self.role.as_str(),
            "AXTextField" | "AXTextArea" | "AXSearchField" | "AXEditableText"
        );
        self.handle.verify_live(
            &self.role,
            &self.title,
            &self.value,
            self.checked,
            exact_text,
        )
    }
}

/// A planner may say that a write is the entire task. This statement
/// never grants permission. On the next, independent observation verify
/// the exact values of the destinations *and* all untouched peers.
/// A fresh control, a rerender, or a partial view requires the planner.
pub(in crate::orchestrator) struct FinalValues {
    surface: Surface,
    expected: Vec<Dependency>,
    after: Instant,
}

fn tracked(e: &ReadableElement) -> bool {
    e.is_text_editor()
        || matches!(
            e.role.as_str(),
            "AXSlider"
                | "AXPopUpButton"
                | "AXCheckBox"
                | "AXSwitch"
                | "AXRadioButton"
                | "AXTab"
                | "AXIncrementor"
                | "AXComboBox"
        )
}

impl FinalValues {
    pub(in crate::orchestrator) fn capture(
        scene: &desktop::Scene,
        inv: &ToolInvocation,
    ) -> Option<Self> {
        let surface = Surface::capture_for_values(scene)?;
        let view = scene.controls.as_ref()?;
        let ax = &scene.handles;
        let mut expected = Vec::new();
        let mut n = match &inv.action {
            AgentAction::Form { fields } if inv.name == "gui_form" => fields.len(),
            AgentAction::Fill { replace: true, .. } if inv.name == "gui_edit" => 1,
            _ => return None,
        };
        if n == 0 || view.elements.iter().any(|e| e.value == "[secure]") {
            return None;
        }
        for e in view
            .elements
            .iter()
            .filter(|e| tracked(e) && inside(view, e))
        {
            let wanted = match &inv.action {
                AgentAction::Form { fields } => fields
                    .iter()
                    .find(|f| f.id == e.id)
                    .map(|f| f.value.as_str()),
                AgentAction::Fill {
                    x,
                    y,
                    target,
                    content,
                    ..
                } if e.title == *target && e.cx as f64 == *x && e.cy as f64 == *y => {
                    Some(content.as_str())
                }
                _ => None,
            };
            let value = if let Some(wanted) = wanted {
                n = n.checked_sub(1)?;
                if e.is_text_editor() {
                    wanted.to_owned()
                } else if e.role == "AXSlider" {
                    edit::slider_value(view, e, wanted).ok()?.to_string()
                } else {
                    return None;
                }
            } else {
                Dependency::value(ax, e)?
            };
            expected.push(Dependency {
                handle: ax.control_identity(e)?,
                role: e.role.clone(),
                title: e.title.clone(),
                value,
                checked: e.checked,
            });
        }
        (n == 0).then(|| Self {
            surface,
            expected,
            after: Instant::now(),
        })
    }

    pub(in crate::orchestrator) fn verified(self, scene: &desktop::Scene) -> bool {
        if scene.began <= self.after || !self.surface.contains(scene) {
            return false;
        }
        scene.controls.as_ref().is_some_and(|s| {
            eligible_for_values(s)
                && !s.elements.iter().any(|e| e.value == "[secure]")
                && s.elements
                    .iter()
                    .filter(|e| tracked(e) && inside(s, e))
                    .count()
                    == self.expected.len()
                && self.expected.iter().all(|d| d.current(&scene.handles, s))
        })
    }
}

/// Plans do not get a raw-coordinate path. Verify the original button
/// after hover, along with all values on which that press was based.
pub(super) struct Press {
    scope: Arc<Surface>,
    button: ReadableElement,
    identity: ControlIdentity,
    dependencies: Vec<Dependency>,
}
impl Press {
    pub fn bind(
        scope: Arc<Surface>,
        s: &AxSnapshot,
        e: &ReadableElement,
        ax: &AxEngine,
        snapshot: &Observation,
    ) -> Option<Self> {
        if !inside(s, e)
            || kind(s, e) != Kind::Press
            || e.title.is_empty()
            || s.elements
                .iter()
                .filter(|other| other.title == e.title && kind(s, other) == Kind::Press)
                .count()
                != 1
        {
            return None;
        }
        let dependencies = snapshot
            .controls
            .iter()
            .filter(|c| c.enabled && !matches!(c.kind, Kind::Press | Kind::Unsupported))
            .map(|c| {
                let el = s.elements.iter().find(|el| el.id == c.id)?;
                Some(Dependency {
                    handle: ax.control_identity(el)?,
                    role: el.role.clone(),
                    title: el.title.clone(),
                    value: Dependency::value(ax, el)?,
                    checked: el.checked,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            scope,
            dependencies,
            button: e.clone(),
            identity: ax.control_identity(e)?,
        })
    }
}
impl BoundClick for Press {
    fn validates(
        &self,
        _ax: &AxEngine,
        surface: &focus::Surface,
        _g: DisplayGeometry,
        lx: f64,
        ly: f64,
    ) -> bool {
        if !surface.same_window(&self.scope.window) {
            return false;
        }
        let waited = self.scope.document.is_some() && !self.dependencies.is_empty();
        if waited {
            if !surface.current() {
                return false;
            }
            // Give WebKit's main thread a full frame after pointer arrival to
            // dispatch `pointerenter` handlers before reading dependent values.
            std::thread::sleep(Duration::from_millis(8));
        }
        let e = &self.button;
        if !surface.current_with_document(self.scope.document.as_deref()) {
            #[cfg(feature = "desktop-check")]
            eprintln!("KERNEL document or surface changed");
            return false;
        }
        if !self.identity.matches_hit(lx, ly, &e.role, &e.title) {
            #[cfg(feature = "desktop-check")]
            eprintln!("KERNEL hover changed");
            return false;
        }
        if !self.dependencies.iter().all(Dependency::is_live_current) {
            #[cfg(feature = "desktop-check")]
            eprintln!("KERNEL state changed");
            return false;
        }
        true
    }
}
