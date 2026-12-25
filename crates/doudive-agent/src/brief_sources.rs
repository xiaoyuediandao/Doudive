//! A model can propose a source. Only a local observation can supply
//! its displayed label, target and the capability to point to it again.
use crate::task_ledger::{BriefSource, EgressSurface};
use crate::DoudiveRuntime;
use doudive_bridge as bridge;
use doudive_macos_sys::{AxEngine, AxSnapshot, ReadableElement};
use doudive_vision::DisplayGeometry;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Anchor {
    pid: i32,
    bundle: String,
    window: u32,
    geometry: DisplayGeometry,
    origin: Option<String>,
    role: String,
    name: String,
    area: [f64; 4],
}

fn area(el: &ReadableElement) -> [f64; 4] {
    [el.x1 as f64, el.y1 as f64, el.x2 as f64, el.y2 as f64]
}

fn valid(rect: [f64; 4]) -> bool {
    rect.iter().all(|x| (0.0..=1000.0).contains(x)) && rect[0] < rect[2] && rect[1] < rect[3]
}

fn visible(el: &ReadableElement) -> bool {
    !el.occluded
        && !el.title.trim().is_empty()
        && el.value != "[secure]"
        && !matches!(
            el.role.as_str(),
            "AXWindow" | "AXGroup" | "AXSecureTextField"
        )
        && valid(area(el))
}

impl Anchor {
    fn matches(&self, snap: &AxSnapshot) -> bool {
        if self.pid != snap.app_pid
            || self.origin.as_deref() != snap.web.as_ref().map(|w| w.origin.as_str())
        {
            return false;
        }
        snap.elements
            .iter()
            .filter(|e| {
                visible(e) && self.name == e.title && self.role == e.role && self.area == area(e)
            })
            .count()
            == 1
    }

    /// Read the current control independently of the video cache. Local
    /// navigation never reopens a microphone or forwards this AX snapshot.
    pub fn revalidate(&self) -> Option<[f64; 4]> {
        if cfg!(test) {
            return None;
        }
        let same_window = || {
            doudive_macos_sys::display_geometry(self.geometry.display_id) == self.geometry
                && bridge::frontmost_window_id() == Some(self.window)
                && bridge::frontmost_app_info().is_some_and(|(pid, _)| pid == self.pid)
                && bridge::frontmost_bundle_id().as_deref() == Some(&self.bundle)
        };
        if !same_window() {
            return None;
        }
        let geom = self.geometry;
        let ax = AxEngine::new().with_native_container(bridge::native_container);
        let snap = ax.capture_frontmost_bounded(Some(self.pid), None, geom, 96, 155);
        if !self.matches(&snap) || !same_window() {
            return None;
        }
        let [l, t, r, b] = self.area;
        let (l, t) = geom.norm_to_logical(l, t);
        let (r, b) = geom.norm_to_logical(r, b);
        Some([l, t, r, b])
    }
}

fn resolve(
    rt: &DoudiveRuntime,
    mut s: BriefSource,
    ax: Option<&AxSnapshot>,
    surface: Option<&EgressSurface>,
) -> Option<BriefSource> {
    if s.number == 0 || s.number > 99 || s.id.trim().is_empty() || s.id.len() > 128 {
        return None;
    }
    if let Some(n) = s.paragraph {
        let bound = rt.task_ledger.bound_word_documents();
        let [doc] = bound.as_slice() else { return None };
        let cache = rt.task_ledger.cached_doc_inspection(&doc.doc_id)?;
        let (_, text, _) = cache
            .paragraphs
            .iter()
            .find(|(p, t, _)| *p == n && !t.trim().is_empty())?;
        s.label = format!(
            "第 {n} 段 · {}",
            text.trim().chars().take(64).collect::<String>()
        );
        s.kind = "document".into();
        s.rect = None;
        return Some(s);
    }
    let rect = s.rect.filter(|r| valid(*r))?;
    let (ax, surface) = (ax?, surface?);
    if surface.unknown_surface
        || surface.screen_has_sensitive_window
        || surface.front_pid != Some(ax.app_pid)
    {
        return None;
    }
    let mut found = ax.elements.iter().filter(|e| {
        let name = e.title.trim();
        visible(e)
            && name.chars().count() >= 2
            && s.label.contains(name)
            && (rect[0]..=rect[2]).contains(&(e.cx as f64))
            && (rect[1]..=rect[3]).contains(&(e.cy as f64))
    });
    let el = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let geom = rt.frames.latest()?.geometry;
    if surface.display_id != Some(geom.display_id) {
        return None;
    }
    s.kind = "control".into();
    s.rect = Some(area(el));
    s.label = el.title.trim().chars().take(72).collect();
    s.anchor = Some(Anchor {
        pid: ax.app_pid,
        bundle: surface.front_bundle.clone()?,
        window: surface.window_id?,
        geometry: geom,
        origin: ax.web.as_ref().map(|w| w.origin.clone()),
        role: el.role.clone(),
        name: el.title.clone(),
        area: area(el),
    });
    Some(s)
}

pub(crate) fn verified(
    rt: &DoudiveRuntime,
    proposals: Vec<BriefSource>,
    ax: Option<&AxSnapshot>,
    surface: Option<&EgressSurface>,
) -> Vec<BriefSource> {
    let mut numbers = HashSet::new();
    let mut ids = HashSet::new();
    let mut dup_numbers = HashSet::new();
    let mut dup_ids = HashSet::new();
    for s in &proposals {
        if !numbers.insert(s.number) {
            dup_numbers.insert(s.number);
        }
        if !ids.insert(&s.id) {
            dup_ids.insert(s.id.clone());
        }
    }
    proposals
        .into_iter()
        .filter(|s| !dup_numbers.contains(&s.number) && !dup_ids.contains(&s.id))
        .filter_map(|s| resolve(rt, s, ax, surface))
        .take(24)
        .collect()
}
