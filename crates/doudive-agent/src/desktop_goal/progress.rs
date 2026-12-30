//! Correlate fresh readback, window identity and one-shot completion.
use super::{page, transfer_lines, AgentAction, Observation, Target, EDITOR};
use crate::orchestrator::{DoudiveRuntime, Execution};
use anyhow::{ensure, Result};
use std::{sync::atomic::Ordering, time::Duration};

/// Binds the first target window. Once a write has been attempted we only
/// read back. A later model turn cannot use another window as a substitute.
#[derive(Default)]
pub(crate) struct Progress {
    window: Option<(i32, u32)>,
    observations: u8,
    opened: bool,
    dispatched: bool,
    rejected: u8,
    source: Option<page::Source>,
    typed: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    pub pid: Option<i32>,
    pub id: Option<u32>,
}

/// Only a local observation can construct a readback. It has a single
/// consumer in the ledger, where identity and authorization are rechecked.
pub(crate) struct Readback {
    goal: Target,
    window: Window,
    ids: (u64, u64, u64),
    share: u64,
    takeover: u64,
}
impl Readback {
    pub(crate) fn matches(
        &self,
        goal: Option<&Target>,
        window: Window,
        bundle: Option<&str>,
        ids: (u64, u64, u64),
        share: u64,
        takeover: u64,
    ) -> bool {
        goal == Some(&self.goal)
            && window == self.window
            && bundle.is_some_and(|b| self.goal.accepts(b))
            && ids == self.ids
            && share == self.share
            && takeover == self.takeover
    }
}

impl Target {
    fn read(
        &self,
        rt: &DoudiveRuntime,
        w: Window,
        front: Option<&str>,
        transfer: Option<&str>,
    ) -> Observation {
        if !rt.settings.read().enable_ax_tree {
            return Observation::Uncertain;
        }
        let Some(_pid) = w.pid else {
            return Observation::Uncertain;
        };
        if !front.is_some_and(|b| self.accepts(b)) {
            return self.inspect(w, front, None, None, None, transfer);
        }
        #[cfg(test)]
        {
            let scene = rt.test_scene_override.lock().clone().unwrap_or_default();
            let ax = rt.test_ax_override.lock().clone();
            if scene.focus_ambiguous
                || scene.front_bundle.as_deref() != front
                || w.pid != scene.front_pid
                || w.id != scene.window_id
            {
                return Observation::Conflict;
            }
            let display = ax
                .as_deref()
                .filter(|a| Some(a.app_pid) == w.pid && !a.incomplete)
                .and_then(|a| {
                    let mut fields = a.elements.iter().filter(|e| {
                        matches!(
                            e.role.as_str(),
                            "AXStaticText" | "AXTextField" | "AXTextArea" | "AXValueIndicator"
                        ) && doudive_macos_sys::ax::calculator_display_name(&e.title)
                    });
                    let field = fields.next()?;
                    (fields.next().is_none()
                        && !field.occluded
                        && field.x1 < field.x2
                        && field.y1 < field.y2
                        && field.value != "[secure]")
                        .then_some(field.value.as_str())
                });
            if let Self::Transfer(name) = self {
                if transfer.is_none()
                    && !ax.as_ref().is_some_and(|a| {
                        !a.incomplete
                            && Some(a.app_pid) == w.pid
                            && a.elements
                                .iter()
                                .filter(|e| e.role == "AXWindow" && e.title == *name)
                                .count()
                                == 1
                    })
                {
                    return Observation::Conflict;
                }
            }
            self.inspect(
                w,
                front,
                display,
                scene.finder_documents,
                scene.focused_editable_value.as_deref(),
                transfer,
            )
        }
        #[cfg(not(test))]
        {
            let pid = _pid;
            let Some(frame) = rt.frames.latest() else {
                return Observation::Uncertain;
            };
            if !doudive_macos_sys::check_accessibility() {
                return Observation::Uncertain;
            }
            let current = || {
                doudive_bridge::frontmost_app_info().is_some_and(|a| a.0 == pid)
                    && w.id.is_some()
                    && doudive_bridge::frontmost_window_id() == w.id
                    && doudive_bridge::frontmost_bundle_id().as_deref() == front
            };
            if !current() {
                return Observation::Conflict;
            }
            let Some(window) = doudive_macos_sys::ax::FocusWindow::capture(pid) else {
                return Observation::Uncertain;
            };
            if window.is_dialog()
                || !window
                    .normalized_bounds(frame.geometry)
                    .is_some_and(|[l, t, r, b]| l < 1000 && t < 1000 && r > 0 && b > 0)
            {
                return Observation::Uncertain;
            }
            let mut display = None;
            let mut directory = None;
            let mut editor = None;
            match self {
                Self::Section(_) => return Observation::Uncertain,
                Self::Documents => directory = window.is_documents_directory(),
                Self::Product(..) => display = window.calculator_value(frame.geometry),
                Self::Transfer(name) if transfer.is_none() && !window.unique_title(name) => {
                    return Observation::Conflict
                }
                Self::Verbatim(_) | Self::Transfer(_) => {
                    editor = window.focused_editor_value(frame.geometry)
                }
            }
            if !current()
                || !window.exact_focus()
                || !rt
                    .frames
                    .latest()
                    .is_some_and(|f| f.geometry == frame.geometry)
            {
                return Observation::Conflict;
            }
            self.inspect(
                w,
                front,
                display.as_deref(),
                directory,
                editor.as_deref(),
                transfer,
            )
        }
    }
}

impl Progress {
    pub(crate) fn bind_source(
        &mut self,
        target: &Target,
        window: Window,
        front: Option<&str>,
        ax: Option<&doudive_macos_sys::AxSnapshot>,
        goal: &str,
    ) -> Result<()> {
        let (heading, transfer) = match target {
            Target::Section(h) => (Some(h.as_str()), None),
            Target::Transfer(_) if self.opened => {
                ensure!(
                    self.source.is_some() && front.is_some_and(|b| b.eq_ignore_ascii_case(EDITOR)),
                    "未找到指定文稿，已停止切换"
                );
                return Ok(());
            }
            Target::Transfer(_) => (None, Some(goal)),
            _ => return Ok(()),
        };
        self.source = Some(page::Source::bind(
            self.source.as_ref(),
            window,
            front,
            ax,
            heading,
            transfer,
        )?);
        Ok(())
    }

    pub(crate) fn pending_source(&self) -> Option<page::Source> {
        self.source.clone().filter(|_| !self.opened)
    }

    pub(crate) fn matches_source(&self, action: &AgentAction) -> bool {
        match (&self.source, action) {
            (Some(source), AgentAction::TypeText { content, .. }) => {
                self.opened && transfer_lines(content) == Some(source.title.as_str())
            }
            (Some(source), AgentAction::Scroll { x, y, .. }) => source.contains(*x, *y),
            _ => true,
        }
    }

    /// A verified terminal read may close the task before the model has
    /// another chance to navigate. Silence, stale focus and ambiguous reads
    /// must never lead to re-typing or to a fabricated success.
    pub(crate) async fn observe(
        &mut self,
        exec: &Execution,
        target: &Target,
        window: Window,
        front: Option<&str>,
    ) -> Result<Option<Readback>> {
        use Observation::*;
        let ids = exec.task_ledger.current_ids();
        let share = exec.task_ledger.share_epoch();
        let takeover = exec.interrupt.takeover_epoch();
        self.observations += 1;
        ensure!(
            self.observations <= 5,
            "多次核对仍未达到目标，已停止重复操作"
        );
        let runtime = exec.runtime_arc();
        if matches!(target, Target::Section(_)) {
            let source = self
                .pending_source()
                .ok_or_else(|| anyhow::anyhow!("请先显示来源页"))?;
            let visible = source.visible;
            let current = tokio::task::spawn_blocking(move || source.current(&runtime));
            ensure!(
                tokio::time::timeout(Duration::from_millis(800), current)
                    .await
                    .map_err(|_| anyhow::anyhow!("网页回读超时，已停止操作"))??,
                "原页面已变化，已停止滚动"
            );
            if visible {
                return Ok(Some(Readback {
                    goal: target.clone(),
                    window,
                    ids,
                    share,
                    takeover,
                }));
            }
            ensure!(self.observations < 5, "未能完整核对标题和正文，已停止滚动");
            return Ok(None);
        }
        let read = || {
            let rt = runtime.clone();
            let t = target.clone();
            let front = front.map(str::to_owned);
            let expected = self.typed.clone();
            tokio::task::spawn_blocking(move || {
                t.read(&rt, window, front.as_deref(), expected.as_deref())
            })
        };
        let mut observation = Uncertain;
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(80 * attempt)).await;
            }
            ensure!(!exec.token.load(Ordering::Acquire), "INTERRUPTED_BY_USER");
            observation = tokio::time::timeout(Duration::from_millis(800), read())
                .await
                .map_err(|_| anyhow::anyhow!("窗口回读超时，已停止操作"))??;
            match observation {
                Uncertain => continue,
                Ready if self.dispatched => continue,
                _ => break,
            }
        }
        if observation == OtherApp {
            ensure!(
                self.window.is_none() && !self.opened,
                "未能确认目标应用的前台窗口，未重放操作"
            );
            return Ok(None);
        }
        ensure!(
            observation != Conflict,
            "窗口、焦点或原文发生变化，已停止操作"
        );
        ensure!(
            observation != Uncertain,
            "无法核对目标窗口或控件，请检查辅助功能权限与当前画面"
        );
        let identity = window
            .pid
            .zip(window.id)
            .ok_or_else(|| anyhow::anyhow!("无法确认目标窗口"))?;
        ensure!(
            *self.window.get_or_insert(identity) == identity,
            "已切换到同名或其他窗口，已停止操作"
        );
        if observation == Reached && (!matches!(target, Target::Product(..)) || self.dispatched) {
            return Ok(Some(Readback {
                goal: target.clone(),
                window,
                ids,
                share,
                takeover,
            }));
        }
        ensure!(
            !self.dispatched,
            "回读结果与指令不一致，已停止，未重复输入或导航"
        );
        Ok(None)
    }

    pub(crate) fn reject(&mut self) -> bool {
        self.rejected += 1;
        self.rejected >= 2
    }

    pub(crate) fn record(&mut self, action: &AgentAction) {
        if matches!(action, AgentAction::OpenApp { .. }) {
            self.opened = true;
        } else {
            self.dispatched = true;
            if let AgentAction::TypeText { content, .. } = action {
                self.typed = Some(content.clone());
            }
        }
    }
}

pub(crate) fn current_for_input(rt: &DoudiveRuntime, target: &Target, window: Window) -> bool {
    let state = target.read(rt, window, target.native_bundle(), None);
    state == Observation::Ready
        || (matches!(target, Target::Product(..)) && state == Observation::Reached)
}
