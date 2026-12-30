//! Keep a local reference to the observed document. A browser can keep the
//! same process, window and coordinates across unrelated page transitions.
use super::*;
pub(super) mod jd;
pub(super) mod list;

pub struct Document {
    area: RetainedAx,
    window: RetainedAx,
    pid: i32,
    location: url::Url,
    native_resource: bool,
    viewport: (f64, f64, f64, f64),
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}
impl Document {
    pub(super) unsafe fn new(
        area: AXUIElementRef,
        window: AXUIElementRef,
        pid: i32,
        viewport: (f64, f64, f64, f64),
        location: url::Url,
        native_resource: bool,
    ) -> Option<Arc<Self>> {
        if !matches!(location.scheme(), "http" | "https" | "file") {
            return None;
        }
        CFRetain(area as _);
        CFRetain(window as _);
        Some(Arc::new(Self {
            area: RetainedAx(area),
            window: RetainedAx(window),
            pid,
            location,
            native_resource,
            viewport,
        }))
    }

    /// A bundled or system-owned renderer inside its verified non-browser
    /// host. This says nothing about arbitrary user files or web pages.
    pub fn native_resource(&self) -> bool {
        self.native_resource
    }

    /// Never expose URL paths, file names, credentials or query strings.
    pub(super) fn prompt_origin(&self) -> String {
        if matches!(self.location.scheme(), "https" | "http") {
            self.location.origin().ascii_serialization()
        } else {
            String::new()
        }
    }
    pub fn belongs_to(&self, site: &str) -> bool {
        within_site(&self.location, site)
    }
    /// Public viewing jobs are never allowed to operate on an account,
    /// management, billing or authentication redirect, even on the same site.
    pub fn public_view(&self, site: &str) -> bool {
        within_site(&self.location, site) && public_route(&self.location)
    }

    /// Return only an unparameterized public documentation address.
    /// Never derive a shortcut from an arbitrary user page or local file.
    pub fn public_document_address(&self, site: &str) -> Option<String> {
        public_document_address(&self.location, site)
    }
    /// A changed screenshot or a matching domain alone cannot prove
    /// arrival. Keep query and fragment identity for user-provided URLs.
    pub fn reached_url(&self, url: &url::Url) -> bool {
        self.location == *url || self.matches_public_navigation(url) || self.matches_search(url)
    }

    pub fn matches_destination(&self, url: &url::Url) -> bool {
        self.location.origin() == url.origin()
            && self.location.path().trim_end_matches('/') == url.path().trim_end_matches('/')
    }
    /// Used only to justify a new observation after an explicitly issued
    /// public navigation. This does not validate a control or a click.
    pub fn matches_public_navigation(&self, expected: &url::Url) -> bool {
        public_landing(expected, &self.location)
    }

    pub fn same_public_location(&self, other: &Self) -> bool {
        self.pid == other.pid
            && self.location == other.location
            && public_landing(&self.location, &other.location)
    }

    pub fn same_page(&self, other: &Self) -> bool {
        self.pid == other.pid
            && self.location == other.location
            && unsafe { CFEqual(self.area.0 as _, other.area.0 as _) }
    }

    /// The path, query and tracking parameters never leave this process.
    pub fn is_jd_search(&self) -> bool {
        jd_query(&self.location).is_some()
    }

    pub fn is_jd_home(&self) -> bool {
        self.location.origin().ascii_serialization() == "https://www.jd.com"
            && self.location.username().is_empty()
            && self.location.password().is_none()
            && self.location.path() == "/"
            && self.location.fragment().is_none()
    }

    pub fn jd_keyword_matches(&self, term: &str) -> bool {
        self.is_jd_search()
            && self
                .location
                .query_pairs()
                .any(|(k, v)| k == "keyword" && v.trim() == term)
    }

    /// A new result page may have a different WebArea and pagination
    /// parameters. Keep the same browser window, search and filters.
    pub fn same_jd_search(&self, other: &Self) -> bool {
        self.same_window_handle(other.pid, other.window.0)
            && jd_query(&self.location).is_some_and(|q| Some(q) == jd_query(&other.location))
    }

    pub(super) fn same_window_handle(&self, pid: i32, window: AXUIElementRef) -> bool {
        self.pid == pid && unsafe { CFEqual(self.window.0 as _, window as _) }
    }

    pub fn is_current(&self) -> bool {
        self.current_page(false)
    }

    /// After physical input, the same URL in another tab is insufficient.
    pub fn original_tab(&self) -> bool {
        self.current_page(true)
    }

    /// A retained background web area can still answer URL queries. Desktop
    /// action and completion checks need a positive hit on the original area
    /// even outside the sites with special-purpose reading policies.
    pub fn foreground_tab(&self) -> bool {
        self.verify_page(true, true)
    }

    fn current_page(&self, strict: bool) -> bool {
        self.verify_page(strict, false)
    }

    fn verify_page(&self, strict: bool, require_hit: bool) -> bool {
        // Only a missing reply gets a second attempt. A successful read of
        // a different window or URL invalidates all coordinates at once.
        match self.check_current(false, strict, require_hit) {
            Some(v) => v,
            None => {
                std::thread::sleep(Duration::from_millis(25));
                self.check_current(true, strict, require_hit)
                    .unwrap_or(false)
            }
        }
    }

    fn check_current(&self, retry: bool, strict: bool, require_hit: bool) -> Option<bool> {
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(self.pid));
            if app.0.is_null() {
                return None;
            }
            let timeout = if retry { 0.140 } else { 0.035 };
            AXUIElementSetMessagingTimeout(app.0, timeout);
            let window = RetainedAx(copy_ax_attr(app.0, "AXFocusedWindow")?);
            let must_hit = require_hit
                || strict && (self.is_help_article() || self.is_jd_search() || self.is_jd_home());
            if !CFEqual(window.0 as _, self.window.0 as _)
                && (must_hit || !FocusWindow::attached_dialog_of(self.pid, window.0, self.window.0))
            {
                return Some(false);
            }
            // The handle from the tree walk carries the walker's strict
            // per-node timeout. Identity checks can afford a little longer.
            AXUIElementSetMessagingTimeout(self.area.0, timeout);
            let url = element_url(self.area.0)?;
            if self.location != url {
                return Some(false);
            }
            let known_stops = [self.window.0, app.0];
            if let Some(current) = web_area_from_hit(
                app.0,
                self.pid,
                self.viewport,
                Instant::now() + Duration::from_millis(55),
                false,
                Some(self.area.0),
                &known_stops,
            ) {
                if !CFEqual(current.0 as _, self.area.0 as _) {
                    return Some(!strict && element_url(current.0)? == self.location);
                }
            } else if must_hit {
                // A retained background tab can continue to return its old
                // URL. Retry once, then refuse to disclose or move its text.
                return None;
            }
            Some(true)
        }
    }

    /// Document must still be at the signed-in user's explicitly opened,
    /// publicly cited article. A redirect may use another subdomain or
    /// canonical path. Match both the site and the page's own heading.
    fn matches_source(&self, domain: &str, cited: &[(url::Url, String)]) -> bool {
        let dest = &self.location;
        if !within_site(dest, domain) || dest.path() == "/" {
            return false;
        }
        let title = unsafe { control_name(self.area.0) };
        cited.iter().any(|(link, label)| {
            within_site(link, domain)
                && link.query().is_none()
                && link.fragment().is_none()
                && link.path() != "/"
                && (link.path().trim_end_matches('/') == dest.path().trim_end_matches('/')
                    || same_heading(label, &title))
        })
    }

    /// An implicit reading request can extend into the *current article*
    /// only. Never pass an address, URL fragment, form, link target, iframe
    /// or content from another tab on to the language model.
    pub fn is_help_article(&self) -> bool {
        help_article(&self.location)
    }

    pub fn help_article_text(&self) -> String {
        if !self.is_help_article() || !self.original_tab() {
            return String::new();
        }
        // This path alone can inspect clipped static paragraphs in a
        // verified public article. Search, posts, and ordinary screen
        // snapshots retain their normal viewport and character limits.
        let text = self.read_region(false, false, false, true).0;
        if self.original_tab() {
            text
        } else {
            String::new()
        }
    }

    /// Stronger than a process/window check. In particular, do not scroll a
    /// prompt, the browser toolbar or another tab at the same URL.
    pub fn article_hit(&self, x: f64, y: f64) -> bool {
        self.is_help_article() && self.reading_hit(x, y)
    }

    pub fn jd_grid_hit(&self, x: f64, y: f64) -> bool {
        self.is_jd_search() && self.reading_hit(x, y)
    }

    /// Geometry and focus evidence for an independently authorized scroll.
    /// No permission to read or navigate a site is conferred by this hit.
    pub fn reading_hit(&self, x: f64, y: f64) -> bool {
        let (l, t, r, b) = self.viewport;
        if !(l..r).contains(&x)
            || !(t..b).contains(&y)
            || !self.original_tab()
            || crate::hit_test(x, y).is_none_or(|hit| hit.pid != self.pid)
        {
            return false;
        }
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(self.pid));
            if app.0.is_null() {
                return false;
            }
            AXUIElementSetMessagingTimeout(app.0, 0.04);
            let mut raw = std::ptr::null_mut();
            if AXUIElementCopyElementAtPosition(app.0, x as f32, y as f32, &mut raw)
                != kAXErrorSuccess
                || raw.is_null()
            {
                return false;
            }
            let mut node = RetainedAx(raw);
            let deadline = Instant::now() + Duration::from_millis(75);
            for _ in 0..32 {
                if Instant::now() > deadline {
                    break;
                }
                if CFEqual(node.0 as _, self.area.0 as _) {
                    return true;
                }
                AXUIElementSetMessagingTimeout(node.0, 0.025);
                let Some(role) = copy_string_attr(node.0, "AXRole") else {
                    break;
                };
                if editable_role(&role)
                    || matches!(
                        role.as_str(),
                        "AXWebArea"
                            | "AXDialog"
                            | "AXWindow"
                            | "AXSlider"
                            | "AXComboBox"
                            | "AXListBox"
                            | "AXMenu"
                            | "AXScrollBar"
                            | "AXPopUpButton"
                            | "AXIncrementor"
                    )
                    || matches!(
                        copy_string_attr(node.0, "AXSubrole").as_deref(),
                        Some("AXApplicationDialog" | "AXSecureTextField")
                    )
                {
                    return false;
                }
                let Some(parent) = copy_ax_attr(node.0, "AXParent") else {
                    break;
                };
                node = RetainedAx(parent);
            }
        }
        false
    }

    /// Read only a public page actually opened in the browser.
    pub fn current_article(&self, domain: &str) -> String {
        if !within_site(&self.location, domain) || self.location.path() == "/" || !self.is_current()
        {
            return String::new();
        }
        // Only visible static text. A URL query from on-site search may be
        // present, but is never serialized or sent in this excerpt.
        self.static_article_text(true)
    }

    pub fn public_excerpt(&self, domain: &str, cited: &[(url::Url, String)]) -> String {
        if !self.matches_source(domain, cited) || !self.is_current() {
            return String::new();
        }
        self.static_article_text(false)
    }

    /// A caller-supplied public URL, including an explicitly named homepage.
    /// Only static article text is available, never values of form fields.
    pub fn public_page_text(&self, expected: &url::Url, domain: &str) -> String {
        if !self.public_view(domain)
            || !self.matches_public_navigation(expected)
            || !self.is_current()
        {
            return String::new();
        }
        self.static_article_text(false)
    }

    fn static_article_text(&self, visible_only: bool) -> String {
        self.read_static(visible_only, false).0
    }

    /// Search adapters may read static titles/snippets and observed links.
    /// A different query on the same domain has no authority to supply them.
    pub fn matches_search(&self, expected: &url::Url) -> bool {
        search_landing(expected, &self.location)
    }
    pub fn search_results(&self, expected: &url::Url) -> (String, Vec<(usize, url::Url)>) {
        self.search_region(expected, false)
    }
    /// A long card can fill the viewport without its identifying link.
    /// Inspect neighbouring card boundaries only on this same search.
    pub fn search_surroundings(&self, expected: &url::Url) -> (String, Vec<(usize, url::Url)>) {
        self.search_region(expected, true)
    }
    fn search_region(
        &self,
        expected: &url::Url,
        neighbours: bool,
    ) -> (String, Vec<(usize, url::Url)>) {
        if !self.matches_search(expected) || !self.is_current() {
            return Default::default();
        }
        self.read_region(false, true, neighbours, false)
    }
    // Find a wheel target in the observed web area, outside the toolbar and
    // sidebars. A cached point alone never authorizes input.
    pub fn search_wheel(&self, expected: &url::Url) -> Option<(f64, f64, i64)> {
        let (l, t, r, b) = self.viewport;
        let (w, h) = (r - l, b - t);
        if w < 230. || h < 160. || !self.matches_search(expected) || !self.is_current() {
            return None;
        }
        let point = (l + 0.46 * w, t + 0.57 * h);
        let hit = crate::hit_test(point.0, point.1)?;
        (hit.pid == self.pid).then_some((point.0, point.1, (0.81 * h).clamp(160., 1050.) as i64))
    }

    /// A detail view is read only at the exact canonical public location.
    /// Retain line boundaries for the caller to isolate the original post.
    pub fn post_text(&self, expected: &url::Url) -> (String, Vec<(usize, url::Url)>) {
        if expected.domain() != Some("x.com")
            || !self.public_view("x.com")
            || !self.matches_public_navigation(expected)
            || !self.is_current()
        {
            return Default::default();
        }
        self.read_static(false, true)
    }

    fn read_static(&self, visible_only: bool, links: bool) -> (String, Vec<(usize, url::Url)>) {
        self.read_region(visible_only, links, false, false)
    }

    fn read_region(
        &self,
        visible_only: bool,
        links: bool,
        neighbours: bool,
        help: bool,
    ) -> (String, Vec<(usize, url::Url)>) {
        let (l, t, r, b) = self.viewport;
        let w = r - l;
        let h = b - t;
        #[cfg(feature = "desktop-check")]
        let began = Instant::now();
        let mut reader = Reader {
            help_edge: help.then_some(b - 4.),
            left: l + w * 0.15,
            right: r - w * 0.12,
            top: if visible_only {
                t + h * 0.055
            } else if neighbours {
                t - 1.5 * h
            } else {
                t - 0.15 * h
            },
            bottom: if visible_only {
                b - 3.
            } else if neighbours {
                t + 3.25 * h
            } else if links && self.location.query().is_some() {
                // Overlap a small part of the next screen. Infinite lists
                // can expose stale, recycled cards outside the viewport.
                t + 1.55 * h
            } else {
                t + if help { 12. } else { 6. } * h
            },
            text: String::new(),
            detail: links
                && self.location.domain() == Some("x.com")
                && self.location.path().contains("/status/"),
            links: links.then(Vec::new),
            chars: 0,
            nodes: 0,
            deadline: Instant::now() + Duration::from_millis(if links { 900 } else { 480 }),
        };
        unsafe {
            reader.visit(self.area.0, 0);
        }
        if !self.is_current() {
            return Default::default();
        }
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "ARTICLE elapsed_ms={} nodes={} count={} visible={visible_only} capped={}",
            began.elapsed().as_millis(),
            reader.nodes,
            reader.chars,
            reader.done()
        );
        (reader.text, reader.links.unwrap_or_default())
    }
}

fn jd_query(url: &url::Url) -> Option<Vec<(String, String)>> {
    if url.scheme() != "https"
        || url.domain() != Some("search.jd.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url
            .path()
            .trim_end_matches('/')
            .eq_ignore_ascii_case("/search")
    {
        return None;
    }
    let mut filters = Vec::new();
    let mut keyword = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "keyword" if !keyword && !value.trim().is_empty() => keyword = true,
            "keyword" => return None,
            "ev" | "sort" | "psort" | "cid2" | "cid3" | "brand" | "price" | "area" | "stock" => {}
            _ => continue,
        }
        filters.push((key.into_owned(), value.into_owned()));
    }
    filters.sort_unstable();
    keyword.then_some(filters)
}

#[test]
fn jd_result_scope_checks_site_keyword_and_filters_without_exposing_urls() {
    let query = |s: &str| jd_query(&url::Url::parse(s).unwrap());
    let first = query("https://search.jd.com/Search?keyword=红茶&ev=1&pvid=ab");
    assert!(first.is_some());
    assert_eq!(
        first,
        query("https://search.jd.com/Search?ev=1&page=3&keyword=红茶&pvid=c")
    );
    for other in [
        "https://search.jd.com/Search?keyword=绿茶&ev=1",
        "https://search.jd.com/Search?keyword=红茶&ev=2",
    ] {
        assert_ne!(first, query(other));
    }
    for bad in [
        "http://search.jd.com/Search?keyword=x",
        "https://search.jd.com.invalid/Search?keyword=x",
        "https://user@search.jd.com/Search?keyword=x",
        "https://search.jd.com:8888/Search?keyword=x",
        "https://search.jd.com/login?keyword=x",
        "https://search.jd.com/Search?keyword=x&keyword=y",
        "https://search.jd.com/Search?keyword=",
    ] {
        assert!(query(bad).is_none());
    }
}

// Chromium clamps an offscreen paragraph's AXSize.height to zero
// at the lower edge of the web area. AX may still expose the full
// static text. Accept only that edge, with real horizontal extent.
// Never infer a hit point or a visibility claim from such a paragraph.
fn clipped_paragraph(edge: Option<f64>, y: f64, w: f64, h: f64) -> bool {
    w >= 2. && h == 0. && edge.is_some_and(|b| (b - y).abs() <= 1.)
}

#[test]
fn clipped_text_is_scoped_to_the_article_lower_edge() {
    assert!(clipped_paragraph(Some(820.), 820., 220., 0.));
    for (edge, y, w, h) in [
        (None, 820., 220., 0.),
        (Some(820.), 23., 220., 0.),
        (Some(820.), 820., 0., 0.),
        (Some(820.), 820., 220., 1.),
        (Some(820.), 745., 50., 0.),
    ] {
        assert!(!clipped_paragraph(edge, y, w, h));
    }
}

struct Reader {
    help_edge: Option<f64>,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    text: String,
    detail: bool,
    links: Option<Vec<(usize, url::Url)>>,
    chars: usize,
    nodes: usize,
    deadline: Instant,
}
impl Reader {
    fn done(&self) -> bool {
        let limit = if self.help_edge.is_some() {
            14_000
        } else {
            4100
        };
        self.chars >= limit || self.nodes >= 1450 || Instant::now() >= self.deadline
    }
    unsafe fn visit(&mut self, el: AXUIElementRef, depth: usize) {
        if self.done() || depth > 36 || el.is_null() {
            return;
        }
        self.nodes += 1;
        AXUIElementSetMessagingTimeout(el, 0.025);
        let Some(role) = copy_string_attr(el, "AXRole") else {
            return;
        };
        let subrole = copy_string_attr(el, "AXSubrole");
        if (depth > 0 && role == "AXWebArea")
            || (self.help_edge.is_some()
                && (matches!(role.as_str(), "AXForm" | "AXSheet")
                    || subrole.as_deref() == Some("AXLandmarkForm")
                    || hidden_or_unreadable(el)))
            || editable_role(&role)
            || matches!(
                role.as_str(),
                "AXButton"
                    | "AXMenu"
                    | "AXPopUpButton"
                    | "AXCheckBox"
                    | "AXRadioButton"
                    | "AXComboBox"
                    | "AXListBox"
                    | "AXDialog"
                    | "AXColumn"
                    | "AXImage"
                    | "AXToolbar"
            )
            || matches!(
                subrole.as_deref(),
                Some(
                    "AXLandmarkNavigation"
                        | "AXLandmarkBanner"
                        | "AXLandmarkContentInfo"
                        | "AXLandmarkComplementary"
                        | "AXLandmarkSearch"
                        | "AXSecureTextField"
                        | "AXApplicationDialog"
                )
            )
        {
            return;
        }
        if let Some((x, y, w, h)) = copy_frame_attrs(el) {
            if depth > 0
                && w > 0.
                && h > 0.
                && (x + w <= self.left || x >= self.right || y >= self.bottom || y + h <= self.top)
            {
                return;
            }
            if role == "AXLink" && w >= 2. && h >= 4. {
                if let Some(links) = self.links.as_mut() {
                    if let Some(url) = element_url(el).filter(|u| {
                        u.scheme() == "https"
                            && u.username().is_empty()
                            && u.password().is_none()
                            && public_route(u)
                    }) {
                        // X supplies the original timestamp as a link name
                        // on Safari. Keep the date at the posting boundary.
                        if self.detail
                            && url.domain() == Some("x.com")
                            && url.path().contains("/status/")
                            && url.path().rsplit('/').next().is_some_and(|id| {
                                id.len() >= 5 && id.bytes().all(|b| b.is_ascii_digit())
                            })
                        {
                            let title = control_name(el);
                            if title.chars().count() <= 62
                                && title.contains(':')
                                && title.chars().filter(char::is_ascii_digit).count() >= 6
                                && !title.contains(['@', '\n', '/'])
                            {
                                self.text.push_str(&title);
                                self.text.push('\n');
                                self.chars += title.chars().count() + 1;
                            }
                        }
                        links.push((self.text.len(), url));
                    }
                }
            }
            if role == "AXStaticText" {
                if w < 2.
                    || (h < 4. && !clipped_paragraph(self.help_edge, y, w, h))
                    || x + w <= self.left
                    || x >= self.right
                    || protected_content(el)
                {
                    return;
                }
                if let Some(s) = copy_string_attr(el, "AXValue") {
                    let line = s.replace(['\u{200b}', '\u{feff}'], "");
                    let line = truncate(
                        line.trim(),
                        if self.links.is_some() {
                            1300
                        } else if self.help_edge.is_some() {
                            720
                        } else {
                            190
                        },
                    );
                    if !line.is_empty() {
                        self.text.push_str(&line);
                        self.text.push('\n');
                        self.chars += line.chars().count() + 1;
                    }
                }
                return;
            }
        }
        if let Some(children) = copy_raw_attr(el, "AXChildren") {
            if CFGetTypeID(children) == CFArrayGetTypeID() {
                for i in 0..CFArrayGetCount(children).min(280) {
                    if self.done() {
                        break;
                    }
                    if let Some(child) = child_at(children, i) {
                        self.visit(child, depth + 1);
                    }
                }
            }
            CFRelease(children)
        }
    }
}

// This test classifies ordinary help articles, not arbitrary URLs containing
// "help". It intentionally excludes shared workspaces, custom ports, encoded
// path components, bearer links, signed queries and account/admin routes.
fn help_article(url: &url::Url) -> bool {
    let Some(host) = url.domain() else {
        return false;
    };
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || !public_route(url)
        || !host.contains('.')
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || url.path().len() > 720
    {
        return false;
    }
    let mut clean = url.clone();
    clean.set_fragment(None);
    let mut pieces = host.split('.');
    let prefix = pieces.next().unwrap_or("");
    let site = if matches!(
        prefix,
        "help" | "support" | "docs" | "developer" | "developers" | "www"
    ) {
        &host[prefix.len() + 1..]
    } else {
        host
    };
    if !site.contains('.') || site.split('.').count() > 3 {
        return false;
    }
    if !url.path().contains('%') && public_document_address(&clean, site).is_some() {
        return true;
    }
    let path = clean
        .path()
        .trim_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    let locale = |s: &str| {
        let mut parts = s.split('-');
        (2..=12).contains(&s.len())
            && parts.next().is_some_and(|p| {
                (2..=3).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_alphabetic())
            })
            && parts
                .all(|p| (2..=4).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_alphabetic()))
    };
    let slug = match path.as_slice() {
        ["articles" | "article", slug] => *slug,
        [lang, "articles" | "article", slug] if locale(lang) => *slug,
        ["hc", lang, "articles", slug] if locale(lang) => *slug,
        _ => return false,
    };
    // Locale-specific article slugs can contain escaped Chinese text.
    // Never unescape ASCII path separators, credentials or hidden tokens.
    let mut bytes = Vec::with_capacity(slug.len());
    let mut encoded = slug.bytes();
    while let Some(b) = encoded.next() {
        if b != b'%' {
            bytes.push(b);
            continue;
        }
        let Some(high) = encoded.next().and_then(|v| (v as char).to_digit(16)) else {
            return false;
        };
        let Some(low) = encoded.next().and_then(|v| (v as char).to_digit(16)) else {
            return false;
        };
        if high < 8 {
            return false;
        }
        bytes.push((high * 16 + low) as u8);
    }
    let Ok(slug) = std::str::from_utf8(&bytes) else {
        return false;
    };
    matches!(
        prefix,
        "help" | "support" | "docs" | "developer" | "developers"
    ) && (2..=220).contains(&slug.len())
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '一'..='鿿'))
        && slug.split(['-', '_']).all(|w| {
            w.chars().count() <= 26
                && !matches!(
                    w.to_ascii_lowercase().as_str(),
                    "private"
                        | "token"
                        | "signed"
                        | "redirect"
                        | "export"
                        | "login"
                        | "auth"
                        | "session"
                        | "secret"
                )
        })
}

#[test]
fn same_tab_reading_restricts_implicit_access_to_public_articles() {
    for url in [
        "https://help.example.org/en/articles/2391232-a-guide-to-updates#renewal",
        "https://support.example.org/hc/zh-cn/articles/23652825",
        "https://help.example.org/zh-hans-cn/articles/23652825-订阅赠送的积分",
        "https://docs.example.org/docs/updates",
    ] {
        assert!(help_article(&url::Url::parse(url).unwrap()), "{url}");
    }
    for url in [
        "https://help.example.org/en/articles/23?token=abbr",
        "https://help.example.org/account/pay",
        "https://example.org/account/articles/1234",
        "https://help.example.org/en/articles/a%2fb",
        "https://help.example.org/en/articles/%74oken",
        "https://help.example.org/en/articles/%E2%80%AEhidden",
        "https://wiki.team.example.com/docs/private",
        "https://example.org/console",
        "https://help.example.org/en/articles/a-signed-secret",
        "https://localhost/docs/test",
        "https://foo@help.example.org/article/post",
        "http://help.example.org/articles/old-page",
        "file:///docs/help",
    ] {
        assert!(!help_article(&url::Url::parse(url).unwrap()), "{url}");
    }
}

fn public_document_address(u: &url::Url, site: &str) -> Option<String> {
    if !within_site(u, site)
        || u.fragment().is_some()
        || u.as_str().len() > 210
        || u.query()
            .is_some_and(|q| !matches!(q, "lang=zh" | "lang=en" | "lang=zh-CN"))
    {
        return None;
    }
    let host = u.domain()?;
    if host != site
        && !["docs", "www", "support", "developer", "developers", "help"]
            .iter()
            .any(|sub| host.strip_prefix(sub).and_then(|h| h.strip_prefix('.')) == Some(site))
    {
        return None;
    }
    let mut parts = u.path().trim_matches('/').split('/');
    if !matches!(
        parts.next()?,
        "docs"
            | "documentation"
            | "reference"
            | "changelog"
            | "releases"
            | "release-notes"
            | "updates"
            | "manual"
            | "help"
    ) {
        return None;
    }
    let mut count = 0;
    for part in parts {
        if part.is_empty()
            || part.len() > 55
            || !part
                .bytes()
                .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || matches!(v, b'-' | b'_'))
            || part.split(['-', '_']).any(|word| {
                word.len() > 23
                    || matches!(
                        word,
                        "oauth"
                            | "session"
                            | "token"
                            | "reset"
                            | "redirect"
                            | "login"
                            | "user"
                            | "account"
                            | "profile"
                            | "auth"
                            | "private"
                            | "signed"
                            | "export"
                            | "download"
                            | "config"
                            | "delete"
                            | "console"
                            | "billing"
                            | "admin"
                            | "logout"
                            | "unsubscribe"
                    )
            })
        {
            return None;
        }
        count += 1;
    }
    (1..=6).contains(&count).then(|| u.to_string())
}
#[cfg(test)]
#[test]
fn reuse_only_public_documentation_with_no_redirect_or_identifier_parameters() {
    let get = |raw: &str| public_document_address(&url::Url::parse(raw).unwrap(), "example.org");
    for v in [
        "https://docs.example.org/docs/products/update-notes",
        "https://example.org/docs/123/52346?lang=zh",
    ] {
        assert_eq!(get(v).as_deref(), Some(v))
    }
    for v in [
        "https://docs.example.org/docs/x?a=3",
        "https://docs.example.org/docs/x?lang=zh&token=2",
        "https://intranet.example.org/docs/x",
        "https://docs.example.org/docs/x#id",
        "https://docs.example.org/docs/profile",
        "https://example.org/docs/redirect/login",
        "https://d.example.org/release/info",
        "https://www.example.org/docs/8%2fx",
        "https://example.org/docs/abcdef1234567890abcdef1234567890",
        "https://example.org/",
        "https://example.org.bad.org/docs/news",
        "http://docs.example.org/docs/history",
        "https://x@example.org/docs/history",
        "https://www.example.org/orders/1",
    ] {
        assert!(get(v).is_none(), "{v}");
    }
}
pub fn public_route(u: &url::Url) -> bool {
    let restricted = |segment: &str| {
        matches!(
            segment.to_ascii_lowercase().as_str(),
            "account"
                | "accounts"
                | "console"
                | "admin"
                | "login"
                | "sign-in"
                | "signin"
                | "signout"
                | "logout"
                | "session"
                | "auth"
                | "oauth"
                | "oauth2"
                | "sso"
                | "billing"
                | "pay"
                | "checkout"
                | "dashboard"
                | "manage"
                | "settings"
                | "profile"
                | "payment"
        )
    };
    u.domain()
        .is_some_and(|domain| !domain.split('.').any(restricted))
        && !u.path().split('/').any(restricted)
}

fn search_landing(expected: &url::Url, actual: &url::Url) -> bool {
    let Some(host) = expected.domain() else {
        return false;
    };
    if !within_site(expected, host)
        || !within_site(actual, host)
        || !public_route(expected)
        || expected.origin() != actual.origin()
        || expected.path() != actual.path()
        || expected.fragment().is_some()
        || actual.fragment().is_some()
    {
        return false;
    }
    let pairs = |u: &url::Url| {
        let mut values = u
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect::<Vec<_>>();
        values.sort_unstable();
        values
    };
    let desired = pairs(expected);
    desired
        .iter()
        .filter(|(key, v)| key == "q" && !v.is_empty())
        .count()
        == 1
        && desired
            .iter()
            .all(|(key, _)| matches!(key.as_str(), "q" | "src" | "type" | "f"))
        && desired == pairs(actual)
}
fn public_landing(expected: &url::Url, actual: &url::Url) -> bool {
    fn host(url: &url::Url) -> Option<&str> {
        let h = url.domain()?;
        let h = h.strip_prefix("www.").unwrap_or(h);
        (h.contains('.')
            && within_site(url, h)
            && public_route(url)
            && url.fragment().is_none()
            && url
                .query()
                .is_none_or(|v| matches!(v, "lang=zh" | "lang=zh-CN" | "lang=en")))
        .then_some(h)
    }
    host(expected)
        .zip(host(actual))
        .is_some_and(|(a, b)| a == b)
        && expected.path().trim_end_matches('/') == actual.path().trim_end_matches('/')
        && expected
            .query()
            .zip(actual.query())
            .is_none_or(|(a, b)| a == b)
}
pub(super) fn within_site(u: &url::Url, domain: &str) -> bool {
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && u.domain().is_some_and(|h| {
            h == domain || h.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
        })
}
fn same_heading(a: &str, b: &str) -> bool {
    fn heading(s: &str) -> &str {
        let mut end = s.len();
        for sep in [" - ", " – ", " | ", "--", "｜"] {
            if let Some(i) = s.find(sep) {
                end = end.min(i)
            }
        }
        s[..end].trim()
    }
    let a = heading(a);
    a.chars().count() >= 5 && a.eq_ignore_ascii_case(heading(b))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_reload_can_only_replan_the_expected_public_destination() {
        let source = url::Url::parse("https://www.example.org/announcements").unwrap();
        for ok in [
            "https://example.org/announcements/",
            "https://www.example.org/announcements?lang=zh",
        ] {
            assert!(public_landing(&source, &url::Url::parse(ok).unwrap()));
        }
        for other in [
            "https://example.org/account",
            "https://example.org/other",
            "https://console.example.org/announcements",
            "https://example.org/announcements?key=1",
            "https://example.org/announcements#different",
            "https://example.org.evil.test/announcements",
            "http://example.org/announcements",
            "https://example.org:8080/announcements",
            "https://name@example.org/announcements",
        ] {
            assert!(
                !public_landing(&source, &url::Url::parse(other).unwrap()),
                "{other}"
            );
        }
    }
    #[test]
    fn public_reading_rejects_private_redirects() {
        for dest in [
            "console.example.org/home",
            "example.org/Login",
            "www.example.org/zh-CN/billing/pay",
            "account.example.org",
            "example.org/oauth2/redirect",
        ] {
            assert!(
                !public_route(&url::Url::parse(&format!("https://{dest}")).unwrap()),
                "{dest}"
            );
        }
        assert!(public_route(
            &url::Url::parse("https://docs.example.org/updates/account-security").unwrap()
        ));
    }
    #[test]
    fn public_destinations_are_https_same_site_only() {
        for u in [
            "https://badexample.org/docs",
            "https://example.org.attacker.tld/docs",
            "https://user@example.org/docs",
            "http://example.org/docs",
            "https://www.example.org:123/docs",
        ] {
            assert!(!within_site(&url::Url::parse(u).unwrap(), "example.org"));
        }
        assert!(within_site(
            &url::Url::parse("https://docs.example.org/release").unwrap(),
            "example.org"
        ));
        assert!(same_heading(
            "Message history - Company",
            "Message history--Company Docs"
        ));
        assert!(!same_heading(
            "Message history - Company",
            "Personal profile - Company"
        ));
        assert!(!same_heading("文档", "文档"));
    }
}

#[test]
fn search_receipts_require_the_same_query_origin_and_route() {
    let u = |raw: &str| url::Url::parse(raw).unwrap();
    let expected = u("https://x.com/search?q=public+update&src=typed_query&f=live");
    assert!(search_landing(
        &expected,
        &u("https://x.com/search?f=live&src=typed_query&q=public%20update")
    ));
    for other in [
        "https://x.com/search?f=live&src=typed_query&q=old",
        "https://x.com/search?f=live&src=typed_query&q=public+update&token=x",
        "https://x.com/login?q=public+update&src=typed_query&f=live",
        "https://other.com/search?q=public+update&src=typed_query&f=live",
        "https://x.com/search?q=public+update&src=typed_query&f=live#other",
    ] {
        assert!(!search_landing(&expected, &u(other)))
    }
    assert!(!public_landing(&expected, &expected));
}
