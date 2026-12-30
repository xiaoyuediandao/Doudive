//! A scroll receipt proves a wheel was posted, not what is now visible.
//! Keep the source in memory only until this turn has finished.
use super::{compact, Window};
use crate::orchestrator::DoudiveRuntime;
use anyhow::{ensure, Result};
use doudive_macos_sys::{ax::WebPage, AxSnapshot, ReadableElement};

#[cfg(not(test))]
type Tab = std::sync::Arc<doudive_macos_sys::ax::Document>;

#[cfg(not(test))]
fn tab(ax: &AxSnapshot) -> Option<Tab> {
    ax.document.clone()
}

// No operating system handles in the fixture. Make a unique, explicitly
// visible web area mandatory for both initial and subsequent observations.
#[cfg(test)]
#[derive(Clone)]
struct Tab(String);
#[cfg(test)]
impl Tab {
    fn same_page(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
#[cfg(test)]
fn tab(ax: &AxSnapshot) -> Option<Tab> {
    let mut hits = ax
        .elements
        .iter()
        .filter(|e| e.role == "AXWebArea" && !e.occluded);
    let first = hits.next()?;
    (hits.next().is_none() && !first.id.is_empty()).then(|| Tab(first.id.clone()))
}

pub(super) fn section(goal: &str) -> Option<String> {
    let s = compact(goal);
    let s = s.trim_end_matches('。');
    let s = [
        "在刚才页面找到",
        "在刚才的页面找到",
        "在当前页面找到",
        "在当前网页找到",
        "在本页找到",
        "在本页定位",
    ]
    .into_iter()
    .find_map(|p| s.strip_prefix(p))?;
    let (name, limit) = s.split_once("第一段并完整显示")?;
    if !matches!(
        limit.trim_start_matches(['，', ',', '；', ';']),
        "不新开页" | "不要新开页" | "不新开标签" | "不新开标签页" | "不要新开标签页" | "不另开页面"
    ) {
        return None;
    }
    let name = name
        .trim_end_matches('的')
        .trim_matches(['“', '”', '「', '」', '"']);
    if name.is_empty()
        || name.chars().count() > 90
        || name.contains(['，', ',', '。', '；', ';', '?', '？', '！'])
    {
        return None;
    }
    Some(name.into())
}

fn explicit_heading(goal: &str) -> Option<String> {
    let s = compact(goal);
    let (source, _) = s.split_once("第一段")?;
    let (_, name) = source.rsplit_once('的')?;
    let name = name.trim_matches(['“', '”', '「', '」', '"']);
    (!name.is_empty() && name.len() <= 160 && !name.contains(['，', ',', '。', '；', ';']))
        .then(|| name.to_owned())
}

fn inside(e: &ReadableElement, w: &WebPage) -> bool {
    !e.occluded
        && e.x1 < e.x2
        && e.y1 < e.y2
        && w.contains(e.x1 as f64, e.y1 as f64)
        && w.contains(e.x2 as f64, e.y2 as f64)
}

fn text(e: &ReadableElement) -> &str {
    if e.value.trim().is_empty() {
        e.title.trim()
    } else {
        e.value.trim()
    }
}

fn body_in_view(ax: &AxSnapshot, web: &WebPage, heading: Option<&str>) -> bool {
    let label = |e: &&ReadableElement| {
        matches!(
            e.role.as_str(),
            "AXStaticText" | "AXParagraph" | "AXHeading"
        )
    };
    let body = |e: &ReadableElement| {
        matches!(e.role.as_str(), "AXStaticText" | "AXParagraph")
            && inside(e, web)
            && !text(e).is_empty()
    };
    let Some(heading) = heading else {
        // An unnamed transfer has no unique section anchor. A single
        // toolbar noun, repeated title or short section label is not prose.
        return ax.elements.iter().any(|e| {
            body(e)
                && text(e) != web.title
                && (e.role == "AXParagraph"
                    || text(e).chars().count() >= 15
                        && text(e).contains(['。', '！', '？', '.', '!', '?', '，', ',']))
        });
    };
    let mut names = ax.elements.iter().enumerate().filter(|(_, e)| {
        label(e) && inside(e, web) && (compact(&e.title) == heading || compact(&e.value) == heading)
    });
    let Some((index, anchor)) = names.next() else {
        return false;
    };
    if names.next().is_some() {
        return false;
    }
    // Some producers expose a named paragraph with the body in AXValue.
    if body(anchor)
        && compact(&anchor.title) == heading
        && !anchor.value.trim().is_empty()
        && compact(&anchor.value) != heading
    {
        return true;
    }
    // Otherwise only the immediately following text block in the same
    // column can stand in for the paragraph. Never skip a clipped block.
    ax.elements[index + 1..]
        .iter()
        .filter(label)
        .find(|e| !text(e).is_empty())
        .is_some_and(|e| {
            e.y1 >= anchor.y2 - 2
                && e.x1 < anchor.x2
                && e.x2 > anchor.x1
                && body(e)
                && compact(text(e)) != heading
        })
}

#[derive(Clone)]
pub(crate) struct Source {
    window: Window,
    origin: String,
    pub(super) title: String,
    bounds: [i32; 4],
    doc: Tab,
    pub(crate) visible: bool,
}

impl Source {
    pub(super) fn bind(
        previous: Option<&Self>,
        window: Window,
        bundle: Option<&str>,
        ax: Option<&AxSnapshot>,
        heading: Option<&str>,
        transfer_goal: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            bundle.is_some_and(crate::page_read::browser) && window.id.is_some_and(|id| id > 0),
            "请先显示来源网页，未进行操作"
        );
        let ax = ax
            .filter(|a| Some(a.app_pid) == window.pid && a.app_pid > 0 && !a.incomplete)
            .ok_or_else(|| anyhow::anyhow!("无法完整读取浏览器窗口，已停止操作"))?;
        let web = ax
            .web
            .as_ref()
            .filter(|w| {
                !w.in_dialog
                    && !w.title.trim().is_empty()
                    && (w.origin.starts_with("https://") || w.origin.starts_with("http://"))
            })
            .ok_or_else(|| anyhow::anyhow!("无法核对来源页标题和可见正文，已停止操作"))?;
        let [l, t, r, b] = web.bounds;
        ensure!(
            l >= 0 && t >= 0 && l < r && t < b && r <= 1000 && b <= 1000,
            "无法核对网页可视范围，已停止操作"
        );
        let doc = tab(ax).ok_or_else(|| anyhow::anyhow!("无法识别当前标签页，已停止操作"))?;
        if let Some(old) = previous {
            ensure!(
                old.window == window
                    && old.origin == web.origin
                    && old.title == web.title
                    && old.bounds == web.bounds
                    && old.doc.same_page(&doc),
                "原窗口、页面或可视范围已改变，已停止操作"
            );
        }
        let named = transfer_goal.and_then(explicit_heading);
        let visible = body_in_view(ax, web, heading.or(named.as_deref()));
        ensure!(
            transfer_goal.is_none() || visible,
            "无法核对来源页标题和可见正文，未输入文字"
        );
        Ok(Self {
            window,
            origin: web.origin.clone(),
            title: web.title.clone(),
            bounds: web.bounds,
            doc,
            visible,
        })
    }

    pub(super) fn contains(&self, x: f64, y: f64) -> bool {
        let [l, t, r, b] = self.bounds;
        x > l as f64 && x < r as f64 && y > t as f64 && y < b as f64
    }

    pub(crate) fn current(&self, rt: &DoudiveRuntime) -> bool {
        self.current_at(rt, None)
    }

    // A point inside the viewport can belong to a toolbar or a dialog.
    // Require the exact scroll point to hit a descendant of this tab.
    pub(crate) fn current_at(&self, rt: &DoudiveRuntime, point: Option<(f64, f64)>) -> bool {
        if !rt.settings.read().enable_ax_tree || point.is_some_and(|(x, y)| !self.contains(x, y)) {
            return false;
        }
        #[cfg(test)]
        {
            let scene = rt.test_scene_override.lock().clone().unwrap_or_default();
            self.window.pid == scene.front_pid
                && self.window.id == scene.window_id
                && !scene.focus_ambiguous
                && scene
                    .front_bundle
                    .as_deref()
                    .is_some_and(crate::page_read::browser)
                && rt.test_ax_override.lock().as_ref().is_some_and(|a| {
                    Some(a.app_pid) == self.window.pid
                        && !a.incomplete
                        && tab(a).is_some_and(|current| self.doc.same_page(&current))
                        && point.is_none_or(|(x, y)| {
                            !a.elements.iter().any(|e| {
                                !e.occluded
                                    && matches!(
                                        e.role.as_str(),
                                        "AXDialog" | "AXTextField" | "AXMenu" | "AXSlider"
                                    )
                                    && (e.x1 as f64..=e.x2 as f64).contains(&x)
                                    && (e.y1 as f64..=e.y2 as f64).contains(&y)
                            })
                        })
                        && a.web.as_ref().is_some_and(|w| {
                            !w.in_dialog
                                && w.title == self.title
                                && w.origin == self.origin
                                && w.bounds == self.bounds
                        })
                })
        }
        #[cfg(not(test))]
        {
            doudive_macos_sys::check_accessibility()
                && self.window.pid == doudive_bridge::frontmost_app_info().map(|a| a.0)
                && self.window.id == doudive_bridge::frontmost_window_id()
                && match point {
                    None => self.doc.foreground_tab(),
                    Some((x, y)) => rt.frames.latest().is_some_and(|f| {
                        let (lx, ly) = f.geometry.norm_to_logical(x, y);
                        self.doc.reading_hit(lx, ly)
                    }),
                }
        }
    }
}
