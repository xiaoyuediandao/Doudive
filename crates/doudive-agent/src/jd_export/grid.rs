//! Interpret one *visible* search grid. Use each card's price/sales baseline
//! spacing as the local scale, never a fixed screen position or column count.
use doudive_bridge::ScreenLine;
use doudive_documents::products::Product;
use doudive_macos_sys::AxSnapshot;

#[derive(Debug, Default)]
pub(super) struct Grid {
    pub page: Option<(u16, u16)>,
    pub footer: bool,
    pub blocked: bool,
    pub missing: Vec<(i32, i32)>,
    pub cards: Vec<Card>,
}

#[derive(Debug, Clone)]
pub(super) struct Card {
    pub x: i32,
    pub y: i32,
    pub gap: i32,
    pub item: Product,
    pub visual: bool,
    pub shop_confidence: f32,
}

#[derive(Debug)]
struct Line {
    left: i32,
    right: i32,
    y: i32,
    height: i32,
    text: String,
    confidence: f32,
}

impl Line {
    fn new(bounds: [i32; 4], text: &str, aspect: f64, confidence: f32) -> Option<Self> {
        let [l, t, r, b] = bounds;
        let text = text
            .trim()
            .replace(['\u{200b}', '\u{feff}'], "")
            .replace('＋', "+")
            .replace('％', "%");
        if text.is_empty()
            || text.len() > 640
            || b <= t
            || r <= l
            || text.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self {
            left: (l as f64 * aspect).round() as i32,
            right: (r as f64 * aspect).round() as i32,
            y: (t + b) / 2,
            height: b - t,
            text,
            confidence,
        })
    }
}

pub(super) fn from_ax(ax: &AxSnapshot, aspect: f64) -> Grid {
    let Some(web) = &ax.web else {
        return Grid::default();
    };
    let lines = ax
        .elements
        .iter()
        .filter(|e| {
            matches!(e.role.as_str(), "AXStaticText" | "AXLink" | "AXButton")
                && !e.occluded
                && web.contains(e.cx.into(), e.cy.into())
                && e.title != "[secure]"
        })
        .filter_map(|e| Line::new([e.x1, e.y1, e.x2, e.y2], &e.title, aspect, 1.))
        .collect();
    parse(lines, web.bounds, aspect, false)
}

pub(super) fn from_pixels(lines: &[ScreenLine], bounds: [i32; 4], aspect: f64) -> Grid {
    parse(
        lines
            .iter()
            .filter_map(|l| Line::new(l.bounds, &l.text, aspect, l.confidence))
            .collect(),
        bounds,
        aspect,
        true,
    )
}

fn page_counter(text: &str) -> Option<(u16, u16)> {
    let s = text.trim_matches(|c: char| c.is_whitespace() || "<>‹›＜＞〈〉《》«»".contains(c));
    let (current, total) = s.split_once('/')?;
    let a: u16 = current.trim().parse().ok()?;
    let b: u16 = total.trim().parse().ok()?;
    (a > 0 && a <= b && b <= 9999).then_some((a, b))
}

// Strict decimal money parsing. The first amount belongs to the item;
// subsidy amounts, crossed-out prices and the '+' action never set it.
pub(super) fn price(text: &str) -> Option<(u64, String)> {
    let rest = text.trim().strip_prefix(['¥', '￥'])?.trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ','))
        .unwrap_or(rest.len());
    let (number, suffix) = rest.split_at(end);
    let (whole, frac) = match number.split_once('.') {
        Some((w, f)) if (1..=2).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()) => {
            (w, f)
        }
        Some(_) => return None,
        None => (number, ""),
    };
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if first.is_empty() || (whole.contains(',') && first.len() > 3) || groups.any(|s| s.len() != 3)
    {
        return None;
    }
    let whole: u64 = whole.replace(',', "").parse().ok()?;
    let cents = whole.checked_mul(100)?.checked_add(match frac.len() {
        1 => frac.parse::<u64>().ok()? * 10,
        2 => frac.parse().ok()?,
        _ => 0,
    })?;
    let suffix = suffix.trim().trim_end_matches('+').trim();
    if !(1..=99_999_999_999).contains(&cents)
        || suffix.starts_with(['万', '亿', '-', '~', '～', '至', 'k', 'K'])
    {
        return None;
    }
    let label = [
        "PLUS到手价",
        "政府补贴价",
        "到手价",
        "券后价",
        "预售价",
        "新人价",
        "会员价",
        "补贴价",
        "秒杀价",
    ]
    .into_iter()
    .find(|m| suffix.contains(m))
    .unwrap_or("");
    Some((cents, label.to_owned()))
}

pub(super) fn category(text: &str) -> &'static str {
    // A query alone doesn't establish the category of each result.
    [
        "白酒",
        "红葡萄酒",
        "葡萄酒",
        "啤酒",
        "黄酒",
        "威士忌",
        "牛奶",
        "奶粉",
        "咖啡",
        "洗发水",
        "纸巾",
        "耳机",
        "笔记本电脑",
        "平板电脑",
        "手机壳",
        "手机",
    ]
    .into_iter()
    .find(|s| text.contains(s))
    .unwrap_or("未标明")
}

fn clean(text: &str) -> String {
    let s = text.trim().trim_end_matches(['⑨', '◎', 'ⓒ', '☏']).trim();
    if s.ends_with(['…', '⋯', '•', '·', '.']) {
        format!(
            "{}…",
            s.trim_end_matches(['…', '⋯', '•', '·', '.']).trim_end()
        )
    } else {
        s.to_owned()
    }
}

fn title(text: &str, visual: bool) -> String {
    let mut s = text.trim();
    for tag in ["自营", "（全球购", "全球购"] {
        if let Some(t) = s.strip_prefix(tag) {
            s = t.trim_start();
        }
    }
    if visual {
        if let Some(rest) = s
            .strip_prefix(['自', '咱'])
            .and_then(|t| t.strip_prefix(['習', '閭', '営']))
        {
            s = rest.trim_start();
        }
        // A tiny badge sometimes survives as one glyph ahead of a label.
        if let Some(t) = s.strip_prefix(['自', '营', '】', '|', '｜']) {
            if t.starts_with('【') || (s.starts_with('自') && t.starts_with(' ')) {
                s = t.trim_start();
            }
        }
    }
    clean(s)
}

// Join only fragments on one baseline inside this column. AX often exposes
// currency, whole yuan, fractional yuan and promotion as four separate nodes.
fn band(lines: &[&Line], y: i32, tolerance: i32) -> String {
    let mut parts: Vec<_> = lines
        .iter()
        .copied()
        .filter(|l| (l.y - y).abs() <= tolerance)
        .collect();
    parts.sort_by_key(|l| (l.left, std::cmp::Reverse(l.right)));
    let mut out = String::new();
    let mut end = i32::MIN;
    for l in parts {
        if l.right <= end && out.contains(&l.text) {
            continue;
        }
        out.push_str(&l.text);
        end = end.max(l.right);
    }
    out
}

// AX labels may include arrows. Vision sometimes joins the adjacent
// page numbers to a button. A product title mentioning a page is not a pager.
fn pager_label(text: &str) -> Option<&'static str> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || "<>‹›＜＞〈〉《》«»".contains(c));
    ["上一页", "下一页"].into_iter().find(|label| {
        text.strip_prefix(label).is_some_and(|tail| {
            let tail = tail.trim();
            tail.is_empty()
                || tail.starts_with(|c: char| c.is_ascii_digit())
                || tail.starts_with("共")
                || tail.starts_with("到第")
        })
    })
}

fn parse(mut lines: Vec<Line>, bounds: [i32; 4], aspect: f64, visual: bool) -> Grid {
    let mut grid = Grid::default();
    let [l, t, r, b] = bounds;
    let mid = ((l + r) as f64 * 0.5 * aspect) as i32;
    let mut pager = None;
    let mut counter_y = None;
    if visual {
        for line in &mut lines {
            if let Some(rest) = line
                .text
                .strip_prefix(['巴', '己', '巳'])
                .and_then(|s| s.strip_prefix('售'))
            {
                if rest.trim_start().starts_with(|c: char| c.is_ascii_digit()) {
                    line.text = format!("已售{rest}");
                }
            }
        }
    }
    for line in &lines {
        let s = &line.text;
        if [
            "安全验证",
            "完成验证",
            "滑块验证",
            "访问受限",
            "请先登录",
            "请登录后",
            "拖动滑块",
            "网络不给力",
        ]
        .iter()
        .any(|m| s.contains(m))
        {
            grid.blocked = true;
        }
        if line.left > mid
            && s.len() < 24
            && (s.contains('/') || s.chars().all(|c| c.is_ascii_digit()))
        {
            let nearby: Vec<_> = lines
                .iter()
                .filter(|a| {
                    a.left >= line.left
                        && a.left - line.left <= line.height * 7
                        && a.text.len() <= 24
                })
                .collect();
            if let Some(n) = page_counter(s)
                .or_else(|| page_counter(&band(&nearby, line.y, (line.height / 2).max(2))))
            {
                if grid.page.is_some_and(|old| old != n) {
                    grid.blocked = true;
                }
                grid.page = Some(n);
                counter_y = Some(line.y);
            }
        }
        if pager_label(s).is_some() {
            let mut prev = false;
            let mut next = false;
            let mut jump = false;
            for other in lines.iter().filter(|a| (a.y - line.y).abs() <= line.height) {
                let label = pager_label(&other.text);
                prev |= label == Some("上一页");
                next |= label == Some("下一页");
                let tail = other.text.trim_start_matches("下一页").trim();
                jump |= tail.starts_with("到第")
                    || tail
                        .strip_prefix('共')
                        .and_then(|s| s.split_once('页'))
                        .is_some_and(|(n, _)| n.trim().parse::<u16>().is_ok_and(|n| n > 0));
            }
            if prev && next || jump {
                pager = Some(pager.map_or(line.y, |y: i32| y.max(line.y)));
            }
        }
    }

    let sales: Vec<_> = lines
        .iter()
        .filter(|l| l.text.starts_with("已售") && l.height > 2)
        .collect();
    let prices: Vec<_> = lines
        .iter()
        .filter(|l| l.text.starts_with(['¥', '￥']))
        .collect();
    // The compact pager adjacent to "1/100" at the top may expose
    // accessible previous/next names despite only showing chevrons.
    grid.footer =
        pager.is_some_and(|y| y > t + (b - t) / 8 && counter_y.is_none_or(|top| y > top + 30));
    for sale in &sales {
        if grid.footer && pager.is_some_and(|y| sale.y >= y) {
            continue;
        }
        let h = sale.height;
        let anchor = prices
            .iter()
            .copied()
            .filter(|p| {
                let dy = sale.y - p.y;
                (h..=h * 6).contains(&dy) && (p.left - sale.left).abs() <= h * 2
            })
            .min_by_key(|p| (p.left - sale.left).abs() * 2 + (sale.y - p.y - h * 3).abs());
        let Some(p) = anchor else {
            if sale.y - t > 10 * h && b - sale.y > 2 * h {
                grid.missing.push((sale.left, sale.y));
            }
            continue;
        };
        let gap = sale.y - p.y;
        // Safari may expose both an AXLink and its AXStaticText child.
        // One price anchor can only represent one card.
        if grid
            .cards
            .iter()
            .any(|card| (card.y - p.y).abs() < gap / 3 && (card.x - p.left).abs() < gap / 2)
        {
            continue;
        }
        // Partial cards at either edge will appear in the overlapping view.
        if p.y - gap * 17 / 10 < t || sale.y + gap * 3 / 5 > b {
            continue;
        }
        let x = p.left.min(sale.left);
        let next = sales
            .iter()
            .filter(|o| (o.y - sale.y).abs() < gap / 2)
            .chain(prices.iter().filter(|o| (o.y - p.y).abs() < gap / 2))
            .filter(|o| o.left > x + gap * 2)
            .map(|o| o.left)
            .min();
        let right = next.map_or(x + gap * 5, |n| (n - gap / 4).min(x + gap * 5));
        let column: Vec<_> = lines
            .iter()
            .filter(|a| {
                a.left >= x - gap / 4
                    && a.left < right
                    && a.right <= right + gap / 2
                    && a.height < gap * 2
            })
            .collect();
        let charge = band(&column, p.y, (gap / 4).max(2));
        let Some((price_fen, label)) = price(&charge) else {
            grid.missing.push((sale.left, sale.y));
            continue;
        };
        let mut sales = band(&column, sale.y, gap / 5).replace(' ', "");
        if !sales.starts_with("已售") || !sales.contains(|c: char| c.is_ascii_digit()) {
            grid.missing.push((sale.left, sale.y));
            continue;
        }
        if let Some((sold, extra)) = sales.split_once('+').filter(|(_, extra)| !extra.is_empty()) {
            sales = format!("{sold}+ · {extra}");
        }
        let mut names: Vec<_> = column
            .iter()
            .copied()
            .filter(|a| {
                let above = (p.y - a.y) * 100;
                (gap * 70..=gap * 178).contains(&above) && a.height < gap * 13 / 10
            })
            .collect();
        names.sort_by_key(|a| (a.y, a.left));
        let mut raw = String::new();
        while let Some(line) = names.first() {
            let line_y = line.y;
            raw.push_str(&band(&names, line_y, gap / 5));
            names.retain(|a| a.y > line_y + gap / 5);
        }
        let name = title(&raw, visual);
        if name.chars().count() < 2 || name.contains("大家都在搜") || name.contains("¥") {
            grid.missing.push((sale.left, sale.y));
            continue;
        }
        let shop_lines: Vec<_> = column
            .iter()
            .copied()
            .filter(|a| (a.left - sale.left).abs() < gap / 2 && a.text.chars().count() > 1)
            .collect();
        let mut shop = clean(&band(&shop_lines, sale.y + gap / 2, gap / 4));
        let shop_confidence = shop_lines
            .iter()
            .filter(|a| (a.y - sale.y - gap / 2).abs() <= gap / 4)
            .map(|a| a.confidence)
            .fold(0.0_f32, f32::max);
        let rank = band(&column, p.y - gap / 2, gap / 6);
        let mut category = category(&format!("{name} {rank}"));
        let shop_only = category == "未标明";
        if shop_only {
            category = self::category(&shop);
        }
        let mut notes = vec![];
        if visual {
            notes.push("画面识别待核");
        }
        if name.ends_with('…') {
            notes.push("品名省略");
        }
        if shop.ends_with('…') {
            notes.push("店名省略");
        }
        if shop.is_empty() {
            shop = "未读到".to_owned();
            notes.push("店名待核");
        }
        if category == "未标明" {
            notes.push("品类待核");
        } else if shop_only {
            notes.push("据店名判断品类待核");
        }
        grid.cards.push(Card {
            x,
            y: p.y,
            gap,
            visual,
            shop_confidence,
            item: Product {
                page: 0,
                name,
                price_fen,
                price_label: label,
                sales,
                shop,
                category: category.into(),
                note: notes.join("、"),
            },
        });
    }
    // A main price aligned with a known row must not disappear silently
    // when a sales label is absent. Ignore struck-through amounts, badges,
    // the clipped next row and recommendations after the pager.
    for p in prices {
        if pager.is_some_and(|y| grid.footer && p.y >= y) {
            continue;
        }
        let Some(row) = grid.cards.iter().find(|c| (c.y - p.y).abs() < c.gap / 4) else {
            continue;
        };
        let gap = row.gap;
        if p.y + gap * 8 / 5 > b || p.y - gap * 17 / 10 < t {
            continue;
        }
        if !sales
            .iter()
            .any(|a| (a.y - p.y - gap).abs() < gap / 2 && (a.left - p.left).abs() < gap * 2)
            && price(&p.text).is_some()
        {
            grid.missing.push((p.left, p.y + gap));
        }
    }
    grid.order();
    grid
}

impl Grid {
    pub(super) fn supplement(&mut self, mut pixels: Grid) {
        self.blocked |= pixels.blocked || self.page.zip(pixels.page).is_some_and(|(a, b)| a != b);
        self.footer |= pixels.footer;
        self.page = self.page.or(pixels.page);
        self.missing.append(&mut pixels.missing);
        for card in pixels.cards.drain(..) {
            if let Some(ax) = self
                .cards
                .iter_mut()
                .find(|a| (a.x - card.x).abs() < card.gap && (a.y - card.y).abs() < card.gap / 2)
            {
                if ax.item.price_fen != card.item.price_fen {
                    ax.item.note.push_str(" 价格待核");
                }
                if ax.item.shop == "未读到" && card.item.shop != "未读到" {
                    ax.item.shop = card.item.shop;
                    ax.shop_confidence = card.shop_confidence;
                    ax.item.note = ax.item.note.replace("店名待核", "店名由画面识别待核");
                }
            } else {
                self.cards.push(card);
            }
        }
        // A different product in another column cannot repair a missing one.
        self.missing.retain(|&(x, y)| {
            !self.cards.iter().any(|card| {
                (card.x - x).abs() < card.gap && (card.y + card.gap - y).abs() < card.gap / 2
            })
        });
        self.order();
    }

    fn order(&mut self) {
        self.cards.sort_by_key(|c| c.y);
        let mut rest = self.cards.as_mut_slice();
        while let Some(first) = rest.first() {
            let n = rest.partition_point(|c| c.y - first.y < (first.gap / 2).max(1));
            rest[..n].sort_by_key(|c| c.x);
            rest = &mut rest[n..];
        }
    }
}
