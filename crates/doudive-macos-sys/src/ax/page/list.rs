//! A local, bounded walk of the static content of the current web area.
//! It is deliberately separate from the AX prompt, its element IDs and
//! the input controller. A page can supply text, never an action plan.
use super::*;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRole {
    Group,
    List,
    Item,
    Table,
    Row,
    Cell,
    Header,
    Heading,
    Link,
    Text,
    Image,
    Button,
}

#[derive(Clone, Debug)]
pub struct ListNode {
    pub role: ListRole,
    pub text: String,
    /// Logical screen coordinates, including offscreen layout.
    pub rect: [i32; 4],
    /// Some browsers clip offscreen rows at the viewport boundary.
    /// Their tree order and width are still usable, their height is not.
    pub clipped: bool,
    pub parent: Option<usize>,
    /// One past this node's last descendant, in accessibility tree order.
    pub end: usize,
}

pub struct ListPage {
    pub nodes: Vec<ListNode>,
    pub page: Option<u16>,
    pub total: Option<u16>,
    pub next: Option<ListPager>,
    pub viewport: [i32; 4],
    pub blocked_frame: bool,
}

/// Not clonable/serializable. Constructed only from a local pagination
/// control. Never accept a model-supplied href, index, or click point.
pub struct ListPager {
    target: RetainedAx,
    area: RetainedAx,
    role: ListRole,
    label: String,
    page: u16,
    destination: Option<Url>,
    pub top: i32,
    used: bool,
    counter: Option<RetainedAx>,
    samples: Vec<(RetainedAx, String)>,
}

fn allowed(url: &Url) -> bool {
    if !matches!(url.scheme(), "https" | "http")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !public_route(url)
        || url
            .domain()
            .is_none_or(|s| !s.contains('.') || s.ends_with(".local") || s.ends_with(".localhost"))
    {
        return false;
    }
    let sensitive = |s: &str| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "my" | "me"
                | "member"
                | "members"
                | "passport"
                | "user"
                | "users"
                | "private"
                | "auth"
                | "sign_in"
                | "cart"
                | "basket"
                | "order"
                | "orders"
                | "buy"
                | "trade"
                | "pay"
                | "purchase"
                | "payments"
                | "purchases"
                | "inbox"
                | "email"
                | "mail"
                | "messages"
                | "chat"
                | "wallet"
                | "bank"
                | "password"
                | "reset"
                | "verification"
                | "captcha"
                | "verify"
                | "login"
                | "signin"
                | "logout"
                | "security"
                | "keys"
                | "apikeys"
                | "api-keys"
                | "api_keys"
                | "secrets"
                | "credentials"
                | "workbench"
                | "oauth"
                | "account"
                | "accounts"
                | "dashboard"
                | "settings"
                | "checkout"
                | "profile"
                | "console"
                | "admin"
                | "delete"
                | "remove"
        )
    };
    // A route may be percent-encoded. Treat fragments and embedded
    // single-page routes as part of the authorization boundary as well.
    let protected = |raw: &str| {
        let encoded = format!("path={raw}");
        url::form_urlencoded::parse(encoded.as_bytes()).any(|(k, v)| {
            [k, v]
                .iter()
                .any(|s| s.split(['/', '?', '#', '=', '&', '.', ':']).any(sensitive))
        })
    };
    !protected(url.path())
        && !url.fragment().is_some_and(protected)
        && !url.domain().unwrap_or_default().split('.').any(sensitive)
        && !url
            .path()
            .split('/')
            .any(|s| sensitive(s.split('.').next().unwrap_or("")))
        && !url.query_pairs().any(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "access_token"
                    | "auth"
                    | "token"
                    | "sessionid"
                    | "password"
                    | "code"
                    | "signature"
                    | "secret"
                    | "key"
                    | "ticket"
            )
        })
}

fn number(s: &str) -> Option<u16> {
    s.trim()
        .parse::<u16>()
        .ok()
        .filter(|n| (1..=9999).contains(n))
}

fn page_key(k: &str) -> bool {
    matches!(
        k.to_ascii_lowercase().as_str(),
        "page"
            | "p"
            | "pageindex"
            | "pageno"
            | "pagenum"
            | "page_no"
            | "page_number"
            | "currentpage"
    )
}

fn path_number(url: &Url) -> Option<(String, u16)> {
    let (prefix, tail) = url
        .path()
        .rsplit_once("/page-")
        .or_else(|| url.path().rsplit_once("/page/"))?;
    let digits = tail
        .trim_end_matches('/')
        .strip_suffix(".html")
        .unwrap_or(tail.trim_end_matches('/'));
    Some((prefix.to_string(), number(digits)?))
}

fn page_in_url(url: &Url) -> Option<u16> {
    let mut pages = url
        .query_pairs()
        .filter(|(k, _)| page_key(k))
        .map(|(_, v)| number(&v));
    let first = pages.next();
    match (first, pages.next(), path_number(url)) {
        (Some(n), None, None) => n,
        (None, None, Some((_, n))) => Some(n),
        _ => None,
    }
}

fn same_query(a: &Url, b: &Url) -> bool {
    let filters = |u: &Url| {
        let mut rest = u
            .query_pairs()
            .filter(|(k, _)| {
                !page_key(k)
                    && !matches!(
                        k.as_ref(),
                        "spm"
                            | "pvid"
                            | "clientPreloadId"
                            | "preLoadOrigin"
                            | "usePreLoad"
                            | "initiative_id"
                            | "utm_source"
                            | "utm_medium"
                    )
            })
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect::<Vec<_>>();
        rest.sort();
        rest
    };
    filters(a) == filters(b)
}

fn adjacent(from: &Url, to: &Url, page: u16) -> bool {
    if !allowed(from)
        || !allowed(to)
        || from.origin() != to.origin()
        || !same_query(from, to)
        || from.fragment() != to.fragment()
        || page_in_url(to) != page.checked_add(1)
        || page_in_url(from).is_some_and(|p| p != page)
    {
        return false;
    }
    if from.path() == to.path() {
        return true;
    }
    let Some((base, _)) = path_number(to) else {
        return false;
    };
    if let Some((old, n)) = path_number(from) {
        return n == page && old == base;
    }
    // A root listing may link to /catalogue/page-2.html. Do not follow
    // arbitrary sibling routes or a link whose keyword or filter changed.
    page == 1
        && (from.path().trim_end_matches('/') == base
            || (matches!(from.path(), "/" | "/index.html")
                && matches!(base.as_str(), "/catalogue" | "/catalog"))
            || from
                .path()
                .strip_suffix("/index.html")
                .is_some_and(|s| s == base))
}

fn next_label(s: &str) -> Option<Option<u16>> {
    let t = s.trim().trim_matches(['<', '>', '»', '›', '→', '⟩', ' ']);
    if matches!(
        t.to_ascii_lowercase().as_str(),
        "下一页" | "下页" | "next" | "next page" | "next ›"
    ) {
        return Some(None);
    }
    let rest = t
        .strip_prefix("下一页")?
        .trim_start_matches(['，', ',', ' ']);
    let n = number(rest.strip_prefix("当前第")?.strip_suffix('页')?)?;
    Some(Some(n))
}
fn ordinal(s: &str) -> Option<(u16, u16)> {
    let v = s
        .trim()
        .to_ascii_lowercase()
        .replace(char::is_whitespace, "");
    let s = v
        .trim_start_matches("page")
        .trim_start_matches('第')
        .trim_end_matches('页');
    let (a, b) = s.split_once("of").or_else(|| s.split_once('/'))?;
    let (p, total) = (number(a)?, number(b)?);
    (p <= total).then_some((p, total))
}

// Some pagers expose "Page", "1", "of 2" as three independent
// labels. Require the previous control, next control and number to share
// a visual row and container before accepting a button without an href.
fn split_counter(nodes: &[ListNode], next: usize) -> Option<(usize, u16, u16)> {
    use ListRole::*;
    let button = &nodes[next];
    if button.role != Button || !button.text.eq_ignore_ascii_case("next page") {
        return None;
    }
    let parent = button.parent?;
    if next - parent > 20 {
        return None;
    }
    let mut labels = nodes[parent + 1..next].iter().enumerate().filter(|(_, n)| {
        (n.role == Button || n.role == Text && !n.text.is_empty())
            && n.rect[1].abs_diff(button.rect[1]) <= 35
    });
    let (_, previous) = labels.next()?;
    let (_, prefix) = labels.next()?;
    let (idx, count) = labels.next()?;
    let (_, suffix) = labels.next()?;
    if previous.role != Button
        || previous.parent != Some(parent)
        || !previous.text.eq_ignore_ascii_case("previous page")
        || prefix.role != Text
        || !prefix.text.eq_ignore_ascii_case("page")
        || count.role != Text
        || count.parent != prefix.parent
        || !count
            .parent
            .is_some_and(|p| p == parent || nodes[p].parent == Some(parent))
        || suffix.role != Text
        || previous.rect[0] >= count.rect[0]
        || count.rect[0] >= button.rect[0]
    {
        return None;
    }
    let pos = number(&count.text)?;
    let suffix_label = suffix.text.to_ascii_lowercase();
    let rest = suffix_label.strip_prefix("of")?.trim();
    let total = if rest.is_empty() {
        let (_, t) = labels.next()?;
        if t.role != Text || t.parent != suffix.parent {
            return None;
        }
        number(&t.text)?
    } else {
        number(rest)?
    };
    (labels.next().is_none() && pos <= total).then_some((parent + 1 + idx, pos, total))
}

fn page_button(text: &str) -> Option<(u16, u16)> {
    let (a, b) = text
        .strip_prefix('第')?
        .strip_suffix('页')?
        .split_once("页，共")?;
    let pair = (number(a)?, number(b)?);
    (pair.0 <= pair.1).then_some(pair)
}

fn challenge(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.len() < 320
        && [
            "请完成安全验证",
            "拖动滑块",
            "请先登录后",
            "滑块验证",
            "请登录后查看",
            "登录后查看更多",
            "请完成验证",
            "人机验证",
            "请先登录再",
            "verify you are human",
            "verify you're human",
            "please sign in to continue",
            "sign in to see results",
        ]
        .iter()
        .any(|w| lower.contains(w))
}

struct Walk<'a> {
    nodes: Vec<ListNode>,
    edges: [i32; 2],
    seen: usize,
    bytes: usize,
    deadline: Instant,
    cancelled: &'a dyn Fn() -> bool,
    next: Vec<(usize, RetainedAx, Option<u16>)>,
    counters: Vec<(usize, RetainedAx)>,
    prices: Vec<(usize, RetainedAx)>,
    blocked_frame: bool,
}

// WebKit can expose all table cells as AXCell, including <th>. Compare
// references only. Header metadata must point at a cell we actually visit
// in this table, and cannot contribute text from elsewhere in the page.
unsafe fn column_headers(table: AXUIElementRef) -> Vec<RetainedAx> {
    let refs = |name| {
        let Some(items) = copy_raw_attr(table, name).map(OwnedValue) else {
            return Vec::new();
        };
        if CFGetTypeID(items.0) != CFArrayGetTypeID() {
            return Vec::new();
        }
        let count = CFArrayGetCount(items.0);
        if !(1..=64).contains(&count) {
            return Vec::new();
        }
        (0..count)
            .filter_map(|i| retained_child(items.0, i))
            .collect()
    };
    let headers = refs("AXColumnHeaderUIElements");
    if !headers.is_empty() {
        return headers;
    }
    refs("AXColumns")
        .iter()
        .filter_map(|c| copy_ax_attr(c.0, "AXHeader").map(RetainedAx))
        .collect()
}

impl Walk<'_> {
    unsafe fn visit(
        &mut self,
        el: AXUIElementRef,
        parent: Option<usize>,
        depth: u8,
        headers: &[RetainedAx],
    ) -> Result<()> {
        ensure!(depth < 35, "网页内容嵌套过深，未导出");
        let Some(items) = list_children(el).map_err(|_| anyhow::anyhow!("网页正在更新"))?
        else {
            return Ok(());
        };
        for i in 0..CFArrayGetCount(items.0) {
            self.seen += 1;
            ensure!(
                self.seen <= 9000 && self.bytes < 1_800_000,
                "网页内容超出本次读取上限，未导出"
            );
            ensure!(Instant::now() < self.deadline, "网页整页读取超时");
            ensure!(!(self.cancelled)(), "INTERRUPTED_BY_USER");
            let node = child_at(items.0, i).context("网页正在更新")?;
            AXUIElementSetMessagingTimeout(node, 0.07);
            let (meta, readable) = static_layout(node).context("网页正在更新")?;
            ensure!(
                !matches!(meta.role.as_str(), "AXSheet" | "AXDialog")
                    && !matches!(
                        meta.subrole.as_deref(),
                        Some(
                            "AXApplicationDialog"
                                | "AXApplicationAlertDialog"
                                | "AXSecureTextField"
                        )
                    ),
                "请先处理网页的登录、验证或弹窗"
            );
            if !readable || editable_role(&meta.role) {
                continue;
            }
            let rect = meta
                .frame
                .map(|(x, y, w, h)| {
                    [x, y, w, h].map(|v| v.round().clamp(-1_000_000., 1_000_000.) as i32)
                })
                .unwrap_or_default();
            let [_, _, w, h] = rect;
            use ListRole::*;
            let role = match meta.role.as_str() {
                "AXWebArea" | "AXScrollArea" => {
                    // Do not descend into third-party frames, login panels
                    // or their form controls. Large frames are a stop signal
                    // if there is no independent list in the main document.
                    if w >= 240 && h >= 145 {
                        self.blocked_frame = true;
                    }
                    continue;
                }
                "AXStaticText" => Text,
                "AXLink" => Link,
                "AXHeading" => Heading,
                "AXImage" => Image,
                "AXButton" => Button,
                "AXGroup" | "AXSection" | "AXArticle" | "AXLayoutArea" | "AXLandmark" => Group,
                "AXList" => List,
                "AXListItem" => Item,
                "AXTable" | "AXGrid" => Table,
                "AXRow" => Row,
                "AXCell" if headers.iter().any(|v| CFEqual(v.0 as _, node as _)) => Header,
                "AXCell" => Cell,
                "AXColumnHeader" => Header,
                "AXRowHeader" => Cell,
                _ => continue,
            };
            let clipped = w > 0
                && h >= 0
                && (rect[1].abs_diff(self.edges[0]) <= 6
                    || (rect[1] + h).abs_diff(self.edges[1]) <= 6);
            if (w <= 0 || h <= 0 && !clipped) && matches!(role, Text | Button | Image) {
                continue;
            }
            let label = match role {
                Text => copy_string_attr(node, "AXValue").context("网页正在更新")?,
                Link | Heading | Button | Image => list_label(node).context("网页正在更新")?,
                Group if w >= 64 && (h >= 14 || clipped) => {
                    copy_string_attr(node, "AXHelp").unwrap_or_default()
                }
                _ => String::new(),
            };
            let text = label.trim();
            ensure!(!challenge(text), "请先处理网页的登录或安全验证");
            let text = if text.len() <= 8192
                && !["http://", "https://", "data:"]
                    .iter()
                    .any(|s| text.starts_with(s))
            {
                text
            } else {
                ""
            };
            self.bytes += text.len();
            let index = self.nodes.len();
            self.nodes.push(ListNode {
                role,
                text: text.to_owned(),
                rect,
                clipped,
                parent,
                end: index + 1,
            });
            // For a client-side pager, a URL or a number alone may update
            // before the content. Keep references only for a short wait
            // hint, never as inputs to the next page's extraction.
            if role == Text
                && self.prices.len() < 240
                && text.len() < 64
                && text.starts_with(['¥', '￥', '£', '$', '€', '₹', '₩'])
                && text.bytes().any(|b| b.is_ascii_digit())
            {
                CFRetain(node);
                self.prices.push((index, RetainedAx(node)));
            }
            if role == Text
                && number(text).is_some()
                && index > 0
                && self.nodes[index - 1].text.eq_ignore_ascii_case("page")
                && self.counters.len() < 12
            {
                CFRetain(node);
                self.counters.push((index, RetainedAx(node)));
            }
            if matches!(role, Link | Button)
                && w > 0
                && (h > 0 || clipped && (role == Link || text.eq_ignore_ascii_case("next page")))
                && self.next.len() < 6
            {
                if let Some(n) = next_label(text) {
                    CFRetain(node);
                    self.next.push((index, RetainedAx(node), n));
                }
            }
            if role == Table {
                self.visit(node, Some(index), depth + 1, &column_headers(node))?;
                self.nodes[index].end = self.nodes.len();
            } else if !matches!(role, Text | Image | Button) {
                self.visit(node, Some(index), depth + 1, headers)?;
                self.nodes[index].end = self.nodes.len();
            }
        }
        Ok(())
    }
}

impl Document {
    pub fn can_read_list(&self) -> bool {
        allowed(&self.location) && !self.native_resource
    }
    pub fn list_tab(&self) -> bool {
        self.can_read_list() && self.verify_page(true, true)
    }
    pub fn at_public_home(&self) -> bool {
        self.can_read_list()
            && matches!(self.location.path(), "/" | "/index.html" | "/index.htm")
            && self.location.fragment().is_none()
    }
    pub fn list_host(&self) -> Option<&str> {
        self.can_read_list()
            .then(|| self.location.domain())
            .flatten()
    }
    pub fn list_path_is(&self, path: &str) -> bool {
        self.can_read_list() && self.location.path().trim_end_matches('/') == path
    }
    pub fn list_query_is(&self, key: &str, value: &str) -> bool {
        let mut pairs = self.location.query_pairs().filter(|(k, _)| k == key);
        self.can_read_list()
            && pairs.next().is_some_and(|(_, v)| v == value)
            && pairs.next().is_none()
    }
    pub fn same_list_window(&self, other: &Self) -> bool {
        self.same_window_handle(other.pid, other.window.0)
    }
    pub fn list_page(&self, cancelled: impl Fn() -> bool) -> Result<ListPage> {
        ensure!(self.list_tab(), "SCENE_CHANGED: 已离开原网页");
        let mut walk = Walk {
            nodes: Vec::new(),
            edges: [
                self.viewport.1.round() as i32,
                self.viewport.3.round() as i32,
            ],
            seen: 0,
            bytes: 0,
            deadline: Instant::now() + Duration::from_secs(5),
            cancelled: &cancelled,
            next: Vec::new(),
            counters: Vec::new(),
            prices: Vec::new(),
            blocked_frame: false,
        };
        unsafe { walk.visit(self.area.0, None, 0, &[])? };
        let mut current = page_in_url(&self.location);
        let mut total = None;
        let mut pager: Option<ListPager> = None;
        // Prefer the footer, not a carousel near the top of the page.
        for (idx, target, described) in walk.next.into_iter().rev() {
            let n = &walk.nodes[idx];
            let nearby = &walk.nodes[idx.saturating_sub(28)..walk.nodes.len().min(idx + 9)];
            let split = split_counter(&walk.nodes, idx);
            let description = nearby
                .iter()
                .filter(|v| v.rect[1].abs_diff(n.rect[1]) <= 70)
                .find_map(|v| ordinal(&v.text))
                .or_else(|| split.map(|(_, p, t)| (p, t)));
            let href = unsafe { element_url(target.0) };
            let linked = href
                .as_ref()
                .and_then(page_in_url)
                .and_then(|v| v.checked_sub(1))
                .filter(|v| *v > 0);
            let Some(p) = current
                .or(described)
                .or(description.map(|v| v.0))
                .or(linked)
            else {
                continue;
            };
            if described.is_some_and(|d| d != p) || description.is_some_and(|d| d.0 != p) {
                continue;
            }
            current = Some(p);
            // A second next control in a toolbar is common. A footer
            // button needs a matching, numbered sibling in the same row.
            let row_total = nearby
                .iter()
                .filter(|v| v.role == ListRole::Button && v.rect[1].abs_diff(n.rect[1]) <= 24)
                .filter_map(|v| page_button(&v.text))
                .find(|v| v.0 == p + 1)
                .map(|v| v.1);
            let evidence = description.map(|v| v.1).or(row_total);
            ensure!(
                total.is_none() || evidence.is_none() || evidence == total,
                "网页分页范围不一致"
            );
            total = total.or(evidence);
            let counter = split.and_then(|(i, _, _)| {
                let entry = walk.counters.iter().position(|(idx, _)| *idx == i)?;
                Some(walk.counters.swap_remove(entry).1)
            });
            let valid = match &href {
                Some(url) => adjacent(&self.location, url, p),
                None => {
                    n.role == ListRole::Button
                        && ((described == Some(p) && row_total.is_some())
                            || (counter.is_some() && total.is_some_and(|t| p < t)))
                }
            };
            if !valid
                || !unsafe { press_meta(target.0) }
                    .is_some_and(|(_, enabled)| enabled == Some(true))
            {
                continue;
            }
            if let Some(selected) = &pager {
                if selected.page == p && href.is_some() && selected.destination == href {
                    continue;
                }
                pager = None;
                break;
            }
            unsafe {
                CFRetain(self.area.0);
                AXUIElementSetMessagingTimeout(target.0, 0.15);
            }
            pager = Some(ListPager {
                target,
                area: RetainedAx(self.area.0),
                role: n.role,
                label: n.text.clone(),
                page: p,
                destination: href,
                top: n.rect[1],
                used: false,
                counter,
                samples: Vec::new(),
            });
        }
        if let Some(p) = pager.as_mut().filter(|p| p.destination.is_none()) {
            let len = walk.prices.len();
            if len >= 4 {
                for (j, (index, handle)) in walk.prices.into_iter().enumerate() {
                    if [len / 4, len / 2, 3 * len / 4].contains(&j) {
                        p.samples.push((handle, walk.nodes[index].text.clone()));
                    }
                }
            }
        }
        ensure!(self.list_tab(), "SCENE_CHANGED: 网页在读取期间已变化");
        let (x, y, r, b) = self.viewport;
        Ok(ListPage {
            nodes: walk.nodes,
            page: current,
            total,
            next: pager,
            blocked_frame: walk.blocked_frame,
            viewport: [x as i32, y as i32, r as i32, b as i32],
        })
    }
}

impl ListPager {
    /// Do not re-read hundreds of records while the original, visibly
    /// numbered page still owns the pager. This is only a wait hint. A
    /// negative result never proves that the new page is ready.
    pub fn still_on_previous_page(&self, doc: &Document) -> bool {
        self.used && (self.counter.is_some() || self.destination.is_some()) && self.current(doc)
    }
    pub fn content_still_present(&self, doc: &Document) -> bool {
        self.used
            && self.samples.len() == 3
            && unsafe { CFEqual(self.area.0 as _, doc.area.0 as _) }
            && doc.list_tab()
            && self.samples.iter().all(|(node, text)| unsafe {
                static_layout(node.0)
                    .is_some_and(|(m, readable)| readable && m.role == "AXStaticText")
                    && copy_string_attr(node.0, "AXValue")
                        .as_deref()
                        .map(str::trim)
                        == Some(text)
            })
    }

    pub fn current(&self, doc: &Document) -> bool {
        doc.list_tab()
            && unsafe {
                CFEqual(self.area.0 as _, doc.area.0 as _)
                    && static_layout(self.target.0).is_some_and(|(m, readable)| {
                        readable
                            && matches!(
                                (m.role.as_str(), self.role),
                                ("AXButton", ListRole::Button) | ("AXLink", ListRole::Link)
                            )
                    })
                    && list_label(self.target.0).as_deref().map(str::trim) == Some(&self.label)
                    && element_url(self.target.0) == self.destination
                    && self.counter.as_ref().is_none_or(|v| {
                        static_layout(v.0)
                            .is_some_and(|(m, readable)| readable && m.role == "AXStaticText")
                            && copy_string_attr(v.0, "AXValue").and_then(|s| number(&s))
                                == Some(self.page)
                    })
            }
    }
    pub fn permits_landing(&self, from: &Document, to: &Document) -> bool {
        from.same_list_window(to)
            && to.can_read_list()
            && match &self.destination {
                Some(url) => {
                    to.location == *url && adjacent(&from.location, &to.location, self.page)
                }
                None => {
                    from.location == to.location
                        || adjacent(&from.location, &to.location, self.page)
                }
            }
    }
    pub fn advance(&mut self, doc: &Document, authorized: impl FnOnce() -> bool) -> Result<()> {
        ensure!(
            !self.used && self.current(doc),
            "SCENE_CHANGED: 分页控件已变化"
        );
        unsafe {
            ensure!(
                press_meta(self.target.0).is_some_and(|(_, e)| e == Some(true)) && authorized(),
                "已停止翻页"
            );
            self.used = true;
            ensure!(press_once(self.target.0)?, "浏览器不支持安全翻页");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_proof_keeps_origin_filters_and_direction() {
        let u = |s: &str| Url::parse(s).unwrap();
        let first = u("https://store.example/items?q=tea&tab=mall");
        assert!(adjacent(
            &first,
            &u("https://store.example/items?page=2&tab=mall&q=tea"),
            1
        ));
        for to in [
            "https://other.example/items?page=2&tab=mall&q=tea",
            "https://store.example/buy?page=2&tab=mall&q=tea",
            "https://store.example/items?page=2&tab=all&q=tea",
            "https://store.example/items?page=3&tab=mall&q=tea",
            "https://store.example/items?page=2&q=coffee&tab=mall",
            "https://store.example/items?page=2&page=2&q=tea&tab=mall",
        ] {
            assert!(!adjacent(&first, &u(to), 1), "{to}");
        }
        assert!(adjacent(
            &u("https://public.example/catalogue/page-1.html"),
            &u("https://public.example/catalogue/page-2.html"),
            1
        ));
        assert_eq!(next_label("下一页，当前第1页"), Some(Some(1)));
        assert_eq!(next_label("下一页并购买"), None);
        assert_eq!(ordinal("Page 2 of 50"), Some((2, 50)));
    }
    #[test]
    fn protected_pages_and_credentials_are_not_lists() {
        for url in [
            "https://host.example/login.htm",
            "https://user:pass@host.example/items",
            "file:///tmp/data",
            "https://store.example/orders",
            "http://127.0.0.1/products",
            "https://mail.host.example/list",
            "https://store.example/items?token=abc",
        ] {
            assert!(!allowed(&Url::parse(url).unwrap()), "{url}");
        }
    }
}
