//! JD's WebKit results are a flat list of siblings, including cards below
//! the fold. Keep the local walk separate from the model's viewport / IDs.
//! Only the grid between both pagination indicators can leave this reader.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JdElementKind {
    Photo,
    Text,
    Contact,
}

#[derive(Debug)]
pub struct JdElement {
    pub kind: JdElementKind,
    pub text: String,
    pub frame: [i32; 4], // logical x, y, width, height; y may be off screen
}

pub struct JdGrid {
    pub page: (u16, u16),
    pub elements: Vec<JdElement>,
    pub pager: JdPager,
}

/// Only a positive preflight failure can request another observation.
/// An uncertain result from AXPress must never become a second click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum JdAdvance {
    StaleBeforePress,
    Pressed,
}

/// Single-use, non-serializable handles. A string or an ID from the model
/// can never be used to press an arbitrary element on or off screen.
pub struct JdPager {
    area: RetainedAx,
    current: RetainedAx,
    number: u16,
    next: RetainedAx,
    provisional: bool,
}

unsafe fn matches_text(el: AXUIElementRef, text: &str) -> bool {
    static_layout(el).is_some_and(|(m, readable)| readable && m.role == "AXStaticText")
        && copy_string_attr(el, "AXValue").as_deref().map(str::trim) == Some(text)
}

impl JdPager {
    pub fn still_current(&self, doc: &Document) -> bool {
        doc.is_jd_search()
            && unsafe {
                CFEqual(self.area.0 as _, doc.area.0 as _)
                    && matches_text(self.current.0, &self.number.to_string())
                    && matches_text(self.next.0, "下一页")
            }
    }

    /// JD may render a fully functional footer before appending a second
    /// batch. A footer below the viewport is not a completeness proof.
    pub fn provisional(&self) -> bool {
        self.provisional
    }

    pub fn distance_to_view(&self, doc: &Document) -> Option<i64> {
        let (_, top, _, bottom) = doc.viewport;
        let (_, y, _, height) = unsafe { copy_frame_attrs(self.next.0) }?;
        if height <= 0. || y < top {
            return None;
        }
        Some((y + height - bottom).ceil().max(0.) as i64)
    }

    pub fn reveal(&self, doc: &Document, authorized: impl FnOnce() -> bool) -> Result<bool> {
        ensure!(
            self.still_current(doc) && doc.original_tab(),
            "SCENE_CHANGED: 分页栏已变化"
        );
        unsafe {
            let action = OwnedValue(cfstring_new("AXScrollToVisible"));
            ensure!(
                !action.0.is_null() && authorized(),
                "SCENE_CHANGED: 已取消滚动"
            );
            let result = AXUIElementPerformAction(self.next.0, action.0);
            interpret_press_error(result)
        }
    }

    pub fn advance(self, doc: &Document, authorized: impl FnOnce() -> bool) -> Result<JdAdvance> {
        ensure!(doc.original_tab(), "SCENE_CHANGED: 已离开原搜索页面");
        if !self.still_current(doc) {
            return Ok(JdAdvance::StaleBeforePress);
        }
        unsafe {
            let target = self.next.0;
            ensure!(
                press_meta(target).is_some_and(|(r, e)| r == "AXStaticText" && e == Some(true)),
                "下一页按钮当前不可用"
            );
            AXUIElementSetMessagingTimeout(target, 0.35);
            ensure!(authorized(), "SCENE_CHANGED: 已停止翻页");
            ensure!(press_once(target)?, "浏览器未支持下一页按钮");
        }
        Ok(JdAdvance::Pressed)
    }
}

struct Walk<'a> {
    deadline: Instant,
    cancel: &'a dyn Fn() -> bool,
    visited: usize,
    header: Option<(u16, u16)>,
    current: Option<RetainedAx>,
    slash: bool,
    elements: Vec<JdElement>,
    footer: Vec<String>,
    next: Option<RetainedAx>,
}

fn page_number(text: &str) -> Option<u16> {
    text.parse::<u16>().ok().filter(|n| (1..=9999).contains(n))
}

fn valid_pager(footer: &[String], (page, total): (u16, u16)) -> bool {
    let Some(next) = footer.len().checked_sub(4) else {
        return false;
    };
    next >= 2
        && footer[0] == "上一页"
        && footer[next] == "下一页"
        && footer[next + 1] == "共"
        && page_number(&footer[next + 2]) == Some(total)
        && footer[next + 3] == "页"
        && footer[1..next].iter().any(|s| page_number(s) == Some(page))
        && footer[1..next]
            .iter()
            .all(|s| matches!(s.as_str(), "..." | "…") || page_number(s).is_some())
}

impl Walk<'_> {
    unsafe fn text(&mut self, el: AXUIElementRef, text: &str, frame: [i32; 4]) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        ensure!(
            ![
                "安全验证",
                "请完成验证",
                "滑块验证",
                "请先登录",
                "请登录后",
                "拖动滑块"
            ]
            .iter()
            .any(|a| text.contains(a)),
            "请先处理京东登录或验证提示"
        );
        if self.header.is_none() {
            // The toolbar has three separate static text nodes: 1 / 100.
            let n = page_number(text);
            if self.slash {
                if let (Some(total), Some(h)) = (n, &self.current) {
                    let number =
                        copy_string_attr(h.0, "AXValue").and_then(|s| page_number(s.trim()));
                    if let Some(number) = number.filter(|n| *n <= total) {
                        self.header = Some((number, total));
                        return Ok(());
                    }
                }
            }
            self.slash = text == "/" && self.current.is_some();
            if !self.slash {
                self.current = n.map(|_| {
                    CFRetain(el);
                    RetainedAx(el)
                });
            }
        } else if text == "上一页" || !self.footer.is_empty() {
            ensure!(self.footer.len() < 24, "京东分页栏不完整");
            self.footer.push(text.to_owned());
            if text == "下一页" {
                ensure!(self.next.is_none(), "出现多个下一页按钮");
                CFRetain(el);
                self.next = Some(RetainedAx(el));
            }
        } else {
            self.elements.push(JdElement {
                kind: JdElementKind::Text,
                text: text.to_owned(),
                frame,
            });
        }
        Ok(())
    }

    unsafe fn children(&mut self, parent: AXUIElementRef, depth: usize) -> Result<()> {
        ensure!(depth <= 12, "京东列表嵌套超限");
        let Some(array) = copy_raw_attr(parent, "AXChildren").map(OwnedValue) else {
            return Ok(());
        };
        ensure!(
            CFGetTypeID(array.0) == CFArrayGetTypeID(),
            "无法核对京东页面结构"
        );
        let count = CFArrayGetCount(array.0);
        for i in 0..count {
            if self.footer.last().is_some_and(|s| s == "页") {
                break;
            }
            self.visited += 1;
            ensure!(
                self.visited <= 6000 && Instant::now() < self.deadline,
                "京东整页读取超时"
            );
            ensure!(!(self.cancel)(), "INTERRUPTED_BY_USER");
            let el = child_at(array.0, i).context("商品列表已更新")?;
            AXUIElementSetMessagingTimeout(el, 0.040);
            let (m, readable) = static_layout(el).context("京东页面正在刷新")?;
            ensure!(
                !matches!(m.role.as_str(), "AXDialog" | "AXSheet")
                    && !matches!(
                        m.subrole.as_deref(),
                        Some(
                            "AXApplicationDialog"
                                | "AXApplicationAlertDialog"
                                | "AXSecureTextField"
                        )
                    ),
                "请先处理网页弹窗或登录提示"
            );
            if !readable {
                continue;
            }
            let frame = m
                .frame
                .map(|(x, y, w, h)| {
                    [
                        x.round() as i32,
                        y.round() as i32,
                        w.round() as i32,
                        h.round() as i32,
                    ]
                })
                .unwrap_or_default();
            let [_, _, w, h] = frame;
            match m.role.as_str() {
                "AXStaticText" if w > 0 && h > 0 => {
                    if let Some(value) = copy_string_attr(el, "AXValue") {
                        self.text(el, value.trim(), frame)?;
                    }
                }
                "AXGroup" | "AXList" | "AXRow" | "AXListItem" => {
                    if self.header.is_some()
                        && w >= 75
                        && h >= 75
                        && w.abs_diff(h) <= (w / 5) as u32
                    {
                        if let Some(title) =
                            copy_string_attr(el, "AXHelp").filter(|s| !s.trim().is_empty())
                        {
                            self.elements.push(JdElement {
                                kind: JdElementKind::Photo,
                                text: title.trim().to_owned(),
                                frame,
                            });
                        }
                    }
                    self.children(el, depth + 1)?;
                }
                "AXLink" if self.header.is_some() && w > 0 && h > 0 => {
                    self.elements.push(JdElement {
                        kind: JdElementKind::Contact,
                        text: String::new(),
                        frame,
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl Document {
    /// None means this renderer does not expose a structured JD grid.
    /// Once the grid is recognized, never accept a prefix as a whole page.
    pub fn jd_grid(&self, cancel: impl Fn() -> bool) -> Result<Option<JdGrid>> {
        ensure!(
            self.is_jd_search() && self.original_tab(),
            "SCENE_CHANGED: 已离开京东搜索页"
        );
        let mut walk = Walk {
            deadline: Instant::now() + Duration::from_secs(4),
            cancel: &cancel,
            visited: 0,
            header: None,
            current: None,
            slash: false,
            elements: Vec::new(),
            footer: Vec::new(),
            next: None,
        };
        unsafe { walk.children(self.area.0, 0)? };
        let Some(page) = walk.header else {
            return Ok(None);
        };
        if !walk.elements.iter().any(|n| n.kind == JdElementKind::Photo) {
            return Ok(None);
        }
        ensure!(valid_pager(&walk.footer, page), "尚未加载完整的京东分页栏");
        // WebKit initially lays out four rows with a *live* footer, then
        // appends another batch asynchronously when the user scrolls.
        // On a non-final page a short grid cannot prove completeness.
        let mut lines = Vec::<i32>::new();
        for node in &walk.elements {
            if node.kind == JdElementKind::Photo
                && lines.last().is_none_or(|y| y.abs_diff(node.frame[1]) > 4)
            {
                lines.push(node.frame[1]);
            }
        }
        let provisional = page.0 < page.1 && lines.len() <= 4;
        unsafe {
            CFRetain(self.area.0);
        }
        let pager = JdPager {
            provisional,
            area: RetainedAx(self.area.0),
            current: walk.current.context("缺少京东页码")?,
            number: page.0,
            next: walk.next.context("缺少京东翻页栏")?,
        };
        // These two handles outlive the walk. A busy browser may take
        // longer than the short per-node timeout to reconfirm a label.
        unsafe {
            AXUIElementSetMessagingTimeout(pager.current.0, 0.140);
            AXUIElementSetMessagingTimeout(pager.next.0, 0.140);
        }
        ensure!(
            pager.still_current(self) && self.original_tab(),
            "SCENE_CHANGED: 京东页码已变化"
        );
        Ok(Some(JdGrid {
            page,
            elements: walk.elements,
            pager,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_matching_top_and_bottom_jd_page_numbers() {
        let mut footer =
            ["上一页", "1", "2", "3", "...", "下一页", "共", "100", "页"].map(str::to_string);
        assert!(valid_pager(&footer, (1, 100)));
        assert!(!valid_pager(&footer, (5, 100)));
        assert!(!valid_pager(&footer, (1, 10)));
        assert!(!valid_pager(&footer[..5], (1, 100)));
        footer[3] = "购买".to_owned();
        assert!(!valid_pager(&footer, (1, 100)));
    }
}
