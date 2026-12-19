//! A single, interrupted-safe website search. Wait for the panel, its
//! editor and the browser to agree before typing or pressing Return.
//! Only absent observations are retried. No click, text or key is replayed.
use super::*;
use doudive_macos_sys::{ax::Document, FocusedText, WebPage};

pub(super) struct Panel {
    pub pid: i32,
    pub geom: DisplayGeometry,
    pub web: WebPage,
    pub doc: Arc<Document>,
    pub point: (f64, f64),
    pub abort: Arc<AtomicBool>,
}

fn reading(start: Instant) -> Option<FocusedText> {
    if start.elapsed() < Duration::from_millis(140) {
        doudive_macos_sys::focused_text()
    } else {
        doudive_macos_sys::ax::retry_focused_text()
    }
}

impl Panel {
    fn current(&self) -> Result<()> {
        ensure!(
            !self.abort.load(Ordering::Acquire)
                && self.doc.is_current()
                && bridge::frontmost_app_info().is_some_and(|(p, _)| p == self.pid),
            "网页已变化，已停止站内搜索"
        );
        Ok(())
    }
    fn focused(&self) -> Result<Option<(FocusedText, (f64, f64))>> {
        let start = Instant::now();
        let mut candidate: Option<FocusedText> = None;
        let mut saw_editor = false;
        while start.elapsed() < Duration::from_millis(1050) {
            ensure!(!self.abort.load(Ordering::Acquire), "操作已停止");
            if let Some(field) = reading(start) {
                ensure!(
                    field.pid == self.pid && !field.secure,
                    "焦点已离开网页，未输入"
                );
                if field.editable {
                    saw_editor = true;
                    if let Some(old) = &candidate {
                        ensure!(old.same_editor(&field), "定位期间搜索框已替换，未输入");
                    }
                    if let Some((l, t, w, h)) = field.frame {
                        let at = (l + w * 0.5, t + h * 0.5);
                        let (x, y) = self.geom.logical_to_norm(at.0, at.1);
                        ensure!(
                            self.web.contains(x, y),
                            "焦点在网页外，未向浏览器工具栏输入"
                        );
                        let search = field.is_search_field();
                        let inside = field.contains_point(self.point.0, self.point.1);
                        #[cfg(feature = "desktop-check")]
                        eprintln!("SITE field role={} xy=({x:.0},{y:.0}) in_page=true search={search} clicked_inside={inside} empty={:?} ms={}",field.role,field.value.as_deref().map(str::is_empty),start.elapsed().as_millis());
                        if search {
                            ensure!(
                                field.value.as_deref().is_none_or(str::is_empty),
                                "站内搜索框已有内容，未覆盖"
                            );
                            if field.value.is_some() {
                                if candidate.is_some()
                                    && (inside || start.elapsed() >= Duration::from_millis(55))
                                {
                                    return Ok(Some((field, at)));
                                }
                                candidate = Some(field);
                            }
                        }
                    }
                } else if candidate.is_some() && !field.role.is_empty() {
                    anyhow::bail!("搜索框已失去焦点，未输入");
                }
            }
            std::thread::sleep(Duration::from_millis(18));
        }
        ensure!(!saw_editor, "没有确认是可用的站内搜索框，未输入");
        Ok(None)
    }

    pub fn enter(&self, ctl: &InputController, query: &str) -> Result<bool> {
        let Some((field, at)) = self.focused()? else {
            return Ok(false);
        };
        self.current()?;
        ctl.fill_empty_search(query, &field, at)?;
        let start = Instant::now();
        // A site may update autocomplete as it consumes the key. Wait for
        // readback on that exact editor. A different value is conclusive.
        while start.elapsed() < Duration::from_millis(640) {
            self.current()?;
            if let Some(cur) = reading(start) {
                ensure!(
                    field.same_editor(&cur) && cur.contains_point(at.0, at.1),
                    "输入后网页焦点已改变，未按回车"
                );
                if let Some(value) = cur.value.as_deref() {
                    ensure!(value == query, "搜索文字已变化，未按回车");
                    ctl.press_hotkey("return", None)?;
                    return Ok(true);
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        anyhow::bail!("输入后没有读回搜索文字，未按回车")
    }
}
