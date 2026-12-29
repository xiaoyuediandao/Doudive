//! Optional, read-only aggregate requests use exactly the same row extractor.
//! No mutation ticket, input controller, file, raw rows in prompts or logs.
use super::{extract, structured, Document};
use crate::orchestrator::Execution;
use doudive_ark::{types::WebListKind as Kind, AgentAction, ToolInvocation};
use doudive_documents::products::WebRows;
use doudive_macos_sys::AxSnapshot;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) struct Query {
    kind: Kind,
    prices: bool,
}
fn strip<'a>(s: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes.iter().find_map(|p| s.strip_prefix(p))
}
pub(crate) fn parse(goal: &str) -> Option<Query> {
    let normalized = goal
        .trim()
        .trim_end_matches(['。', '？', '?'])
        .replace(char::is_whitespace, "")
        .replace(['，', ','], "");
    let s = normalized.as_str();
    let s = strip(s, &["请帮我", "帮我", "请"]).unwrap_or(s);
    let s = strip(s, &["统计一下", "看一下", "统计", "数一下", "看看"]).unwrap_or(s);
    let s = strip(
        s,
        &[
            "当前网页",
            "当前页面",
            "当前页",
            "本页",
            "这一页",
            "这页",
            "这个网页",
            "这个页面",
        ],
    )?;
    let s = strip(s, &["里", "中", "上", "的"]).unwrap_or(s);
    let s = strip(s, &["已加载的", "已加载"]).unwrap_or(s);
    let (kind, prices) = match s {
        "有多少商品" | "有多少个商品" | "有几件商品" | "有多少件商品" | "有几个商品"
        | "商品数量" | "商品有几个" | "商品有多少件" => (Kind::Products, false),
        "商品数量和价格区间"
        | "商品的价格区间"
        | "商品价格区间"
        | "有多少商品最低价和最高价是多少"
        | "商品的最低价和最高价是多少" => (Kind::Products, true),
        "表格有多少行多少列"
        | "表格有几行几列"
        | "表格行列数"
        | "表格有多少行"
        | "表格有多少条数据" => (Kind::Table, false),
        "列表有多少条" | "列表有多少条记录" | "列表条数" | "有多少条记录" | "有多少条列表项" => {
            (Kind::List, false)
        }
        _ => return None,
    };
    Some(Query { kind, prices })
}
fn rows(doc: &Document, kind: Kind, stop: &impl Fn() -> bool) -> Option<WebRows> {
    if doc.is_jd_search() && kind == Kind::Products {
        let g = doc.jd_grid(stop).ok()??;
        if g.pager.provisional() {
            return None;
        }
        return Some(WebRows::Products {
            rows: structured::collect(g.page, &g.elements).ok()?.items,
            symbol: '¥',
        });
    }
    let page = doc.list_page(stop).ok()?;
    if page.blocked_frame {
        return None;
    }
    extract::read(&page, kind).ok()
}
impl Query {
    fn answer(self, data: &WebRows) -> Option<String> {
        let n = data.len();
        Some(match data {
            WebRows::Products { rows, symbol } => {
                let mut s = format!("本页已加载 {n} 条商品记录。");
                if self.prices {
                    let prices = rows.iter().map(|r| r.price_fen);
                    let display = |v: u64| format!("{symbol}{}.{:02}", v / 100, v % 100);
                    s.push_str(&format!(
                        "按卡片主价，最低 {}，最高 {}。",
                        display(prices.clone().min()?),
                        display(prices.max()?)
                    ));
                    if rows.iter().any(|r| {
                        r.note.contains("标题含竞拍信息")
                            || r.note.contains("标题含定金信息")
                            || matches!(r.price_label.as_str(), "起拍价" | "定金")
                    }) {
                        s.push_str("范围含竞拍或定金信息，不能视为成交价。");
                    }
                }
                s
            }
            WebRows::Records {
                is_table: true,
                headers,
                ..
            } => format!("本页表格共 {n} 行数据、{} 列。", headers.len()),
            WebRows::Records { .. } => format!("本页列表共 {n} 条已加载记录。"),
        })
    }
    pub(crate) async fn run(
        self,
        exec: &Execution,
        ax: Option<&AxSnapshot>,
        window: Option<u32>,
    ) -> Option<ToolInvocation> {
        let (ax, window) = (ax?, window?);
        if ax.web.as_ref()?.in_dialog || ax.elements.iter().any(|v| v.value == "[secure]") {
            return None;
        }
        let doc = ax.document.clone().filter(|d| d.can_read_list())?;
        let pid = ax.app_pid;
        let rt = exec.runtime_arc();
        let token = exec.token.clone();
        let ids = rt.task_ledger.current_ids();
        let share = rt.task_ledger.share_epoch();
        let epoch = rt.interrupt.observation_epoch();
        let start = Instant::now();
        let task = tokio::task::spawn_blocking(move || {
            let stop = || {
                token.load(Ordering::Acquire)
                    || rt.user_speaking.load(Ordering::Acquire)
                    || epoch != rt.interrupt.observation_epoch()
                    || start.elapsed() > Duration::from_secs(3)
            };
            let valid = || {
                !stop()
                    && rt.settings.read().enable_ax_tree
                    && ids == rt.task_ledger.current_ids()
                    && share == rt.task_ledger.share_epoch()
                    && doudive_bridge::frontmost_app_info().map(|a| a.0) == Some(pid)
                    && doudive_bridge::frontmost_window_id() == Some(window)
                    && doc.list_tab()
            };
            if !valid() {
                return None;
            }
            let first = rows(&doc, self.kind, &stop)?;
            if !valid() {
                return None;
            }
            // An asynchronous render may expose only a prefix on the first read.
            let second = rows(&doc, self.kind, &stop)?;
            if first != second || !valid() {
                return None;
            }
            self.answer(&second)
        });
        let summary = task.await.ok()??;
        doudive_bridge::append_log(&format!(
            "[PERF] 网页批读统计 · {}ms",
            start.elapsed().as_millis()
        ));
        Some(ToolInvocation {
            call_id: "local_web_summary".into(),
            name: "done".into(),
            arguments_raw: serde_json::json!({"summary":summary}).to_string(),
            action: AgentAction::Done { summary },
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_aggregate_queries_only() {
        for s in [
            "这一页有多少个商品？",
            "帮我统计当前网页的商品数量和价格区间",
            "本页列表有多少条",
            "当前页面的表格有几行几列？",
        ] {
            assert!(parse(s).is_some(), "{s}");
        }
        for s in [
            "这页商品导出Excel",
            "前两页有多少个商品",
            "只看本屏有多少商品",
            "本页有多少商品并导出",
            "本页商品数量减去广告",
            "这个页面有多少条记录然后发送",
        ] {
            assert!(parse(s).is_none(), "{s}");
        }
    }
}
