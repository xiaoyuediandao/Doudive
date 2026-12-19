//! Keep a local reference to the observed document. A browser can keep the
//! same process, window and coordinates across unrelated page transitions.
use super::*;

pub struct Document {
    area: RetainedAx,
    window: RetainedAx,
    pid: i32,
    location: url::Url,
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
    ) -> Option<Arc<Self>> {
        let location = element_url(area)?;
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
            viewport,
        }))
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

    pub fn is_current(&self) -> bool {
        // Only a missing reply gets a second attempt. A successful read of
        // a different window or URL invalidates all coordinates at once.
        match self.check_current(false) {
            Some(v) => v,
            None => {
                std::thread::sleep(Duration::from_millis(25));
                self.check_current(true).unwrap_or(false)
            }
        }
    }

    fn check_current(&self, retry: bool) -> Option<bool> {
        unsafe {
            let app = RetainedAx(AXUIElementCreateApplication(self.pid));
            if app.0.is_null() {
                return None;
            }
            let timeout = if retry { 0.140 } else { 0.035 };
            AXUIElementSetMessagingTimeout(app.0, timeout);
            let window = RetainedAx(copy_ax_attr(app.0, "AXFocusedWindow")?);
            if !CFEqual(window.0 as _, self.window.0 as _) {
                return Some(false);
            }
            // The handle from the tree walk carries the walker's strict
            // per-node timeout. Identity checks can afford a little longer.
            AXUIElementSetMessagingTimeout(self.area.0, timeout);
            let url = element_url(self.area.0)?;
            if self.location != url {
                return Some(false);
            }
            if let Some(current) = web_area_from_hit(
                app.0,
                self.pid,
                self.viewport,
                Instant::now() + Duration::from_millis(55),
            ) {
                if !CFEqual(current.0 as _, self.area.0 as _) {
                    return Some(element_url(current.0)? == self.location);
                }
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
        let (l, t, r, b) = self.viewport;
        let w = r - l;
        let h = b - t;
        #[cfg(feature = "desktop-check")]
        let began = Instant::now();
        let mut reader = Reader {
            left: l + w * 0.15,
            right: r - w * 0.12,
            top: if visible_only {
                t + h * 0.055
            } else {
                t - 0.15 * h
            },
            bottom: if visible_only { b - 3. } else { t + 6.0 * h },
            text: String::new(),
            chars: 0,
            nodes: 0,
            deadline: Instant::now() + Duration::from_millis(480),
        };
        unsafe {
            reader.visit(self.area.0, 0);
        }
        if !self.is_current() {
            return String::new();
        }
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "ARTICLE elapsed_ms={} nodes={} count={} visible={visible_only} capped={}",
            began.elapsed().as_millis(),
            reader.nodes,
            reader.chars,
            reader.done()
        );
        reader.text
    }
}

struct Reader {
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    text: String,
    chars: usize,
    nodes: usize,
    deadline: Instant,
}
impl Reader {
    fn done(&self) -> bool {
        self.chars >= 4100 || self.nodes >= 1450 || Instant::now() >= self.deadline
    }
    unsafe fn visit(&mut self, el: AXUIElementRef, depth: usize) {
        if self.done() || depth > 36 || el.is_null() {
            return;
        }
        self.nodes += 1;
        AXUIElementSetMessagingTimeout(el, 0.025);
        let Some(attrs) = NodeAttrs::read(el) else {
            return;
        };
        let Some(role) = cfstring_to_rust(attrs.get(0)) else {
            return;
        };
        if (depth > 0 && role == "AXWebArea")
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
                cfstring_to_rust(attrs.get(3)).as_deref(),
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
        if let Some((x, y, w, h)) = attrs.frame() {
            if depth > 0
                && w > 0.
                && h > 0.
                && (x + w <= self.left || x >= self.right || y >= self.bottom || y + h <= self.top)
            {
                return;
            }
            if role == "AXStaticText" {
                if w < 2. || h < 4. || copy_bool_attr(el, "AXProtectedContent") == Some(true) {
                    return;
                }
                if let Some(s) = copy_string_attr(el, "AXValue") {
                    let line = s.replace(['\u{200b}', '\u{feff}'], "");
                    let line = truncate(line.trim(), 190);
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
                    self.visit(
                        CFArrayGetValueAtIndex(children, i) as AXUIElementRef,
                        depth + 1,
                    );
                }
            }
            CFRelease(children)
        }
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
