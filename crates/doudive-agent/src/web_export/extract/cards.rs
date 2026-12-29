//! Currency markers supply anchors. Walk upward to the smallest enclosing
//! visual tile with a title and image/heading. This works for a single
//! composite link, nested catalogue cards and horizontal result rows.
use super::*;
use crate::web_export::evidence;
use std::collections::BTreeMap;

const SIGNS: [char; 7] = ['¥', '￥', '£', '$', '€', '₹', '₩'];
#[derive(Debug)]
struct Price {
    symbol: char,
    minor: u64,
    label: String,
}
fn amount(value: &str) -> Option<u64> {
    let (whole, cents) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || cents.len() > 2
        || !cents.bytes().all(|b| b.is_ascii_digit())
        || value.ends_with('.')
    {
        return None;
    }
    if whole.contains(',') {
        let mut parts = whole.split(',');
        if !(1..=3).contains(&parts.next()?.len()) || parts.any(|x| x.len() != 3) {
            return None;
        }
    }
    let digits = whole.replace(',', "");
    if !digits.bytes().all(|b| b.is_ascii_digit()) || digits.len() > 9 {
        return None;
    }
    let v = digits.parse::<u64>().ok()? * 100
        + match cents.len() {
            0 => 0,
            1 => cents.parse::<u64>().ok()? * 10,
            _ => cents.parse::<u64>().ok()?,
        };
    (v > 0).then_some(v)
}

fn badge(s: &str) -> bool {
    matches!(
        s,
        "优惠后"
            | "券后"
            | "券后价"
            | "到手价"
            | "活动价"
            | "折后"
            | "折后价"
            | "补贴后"
            | "补贴价"
            | "首单价"
            | "首购价"
            | "新客价"
            | "会员价"
            | "预售价"
            | "定金"
            | "起拍价"
            | "当前价"
            | "拼单价"
            | "预估到手"
            | "起"
            | "起售"
            | "限时价"
            | "Sale"
            | "Sale price"
    )
}
fn aligned(a: &Node, b: &Node) -> bool {
    let [x, y, w, h] = a.rect;
    let [l, t, _, bh] = b.rect;
    (y + h / 2).abs_diff(t + bh / 2) <= (h.max(bh) / 2 + 3) as u32 && l >= x - 4 && l <= x + w + 22
}
fn primary(nodes: &[Node], idx: usize, end: usize) -> Option<Price> {
    let marker = &nodes[idx];
    let raw = marker.text.trim();
    let (mut remaining, mut label) = (raw, "");
    if let Some(pos) = raw.find(SIGNS) {
        let prefix = raw[..pos].trim_matches([' ', ':', '：']);
        if !prefix.is_empty()
            && !badge(prefix)
            && !matches!(
                prefix,
                "价格" | "售价" | "Price" | "现价" | "RMB" | "US" | "USD"
            )
        {
            return None;
        }
        label = prefix;
        remaining = &raw[pos..];
    }
    let mut symbol = remaining.chars().next()?;
    let mut tail = if SIGNS.contains(&symbol) {
        remaining.get(symbol.len_utf8()..)?.trim_start()
    } else {
        symbol = '¥';
        remaining.strip_suffix('元')?.trim()
    };
    if symbol == '￥' {
        symbol = '¥'
    }
    let k = tail
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
        .unwrap_or(tail.len());
    let mut digits = tail[..k].to_owned();
    tail = tail[k..].trim();
    let mut compared = None;
    // Two prices in one label can denote a range or a second edition.
    // Only use the leading amount when an explicit discount disambiguates it.
    if !tail.is_empty() {
        if badge(tail) {
            label = tail;
        } else {
            let rest = tail.strip_prefix(symbol)?;
            let marked = idx
                .checked_sub(1)
                .and_then(|p| nodes.get(p))
                .is_some_and(|v| {
                    v.role == Text
                        && v.parent == marker.parent
                        && v.rect[1].abs_diff(marker.rect[1]) <= 18
                        && matches!(
                            v.text.to_ascii_lowercase().trim(),
                            "now" | "sale price" | "优惠价" | "现价" | "到手价"
                        )
                });
            let original = rest.split_whitespace().next()?;
            let discount = rest.contains('折') || rest.contains('%');
            if !(marked || discount) || amount(original)? < amount(&digits)? {
                return None;
            }
            compared = Some(format!("对比价 {tail}"));
        }
    }
    let mut prev = marker;
    for node in nodes[idx + 1..end]
        .iter()
        .filter(|n| n.role == Text)
        .take(5)
    {
        if !aligned(prev, node) {
            break;
        }
        let s = node.text.trim();
        if badge(s) {
            label = s;
            break;
        }
        if !s.is_empty()
            && (digits.is_empty() || s.starts_with('.') || digits.ends_with('.'))
            && s.bytes()
                .all(|b| b.is_ascii_digit() || b == b'.' || b == b',')
        {
            digits.push_str(s);
            prev = node;
        } else {
            break;
        }
    }
    Some(Price {
        symbol,
        minor: amount(&digits)?,
        label: if let Some(name) = compared {
            name
        } else if label.is_empty() {
            "页面标价".into()
        } else {
            clean(label)
        },
    })
}
fn numeric_count(v: &str) -> bool {
    let v = v
        .trim()
        .trim_end_matches('+')
        .trim_end_matches(['万', '千', '亿', 'k', 'K', 'M'])
        .trim_end_matches('+');
    let (a, b) = v.split_once('.').unwrap_or((v, "0"));
    !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|b| b.is_ascii_digit())
}
fn sales(s: &str) -> bool {
    let folded = s.replace(char::is_whitespace, "");
    let t = folded.as_str();
    [
        "人付款",
        "人已付款",
        "人支付",
        "人已买",
        "人购买",
        "人收货",
        "人已拼",
        "人下单",
        "人买过",
        "件已售",
        "sold",
    ]
    .iter()
    .any(|u| t.strip_suffix(u).is_some_and(numeric_count))
        || [
            "已售出",
            "已售",
            "月销",
            "销量",
            "月售",
            "总销量",
            "已拼",
            "售出",
            "Sold",
        ]
        .iter()
        .any(|prefix| {
            t.strip_prefix(prefix).is_some_and(|v| {
                numeric_count(
                    v.trim_start_matches([':', '：'])
                        .trim_end_matches(['件', '笔', '单', '个', '份', '人']),
                )
            })
        })
}
fn title_like(s: &str) -> bool {
    (2..=512).contains(&s.chars().count())
        && s.chars().any(char::is_alphabetic)
        && !sales(s)
        && !s.starts_with(SIGNS)
        && !matches!(
            s,
            "图片"
                | "商品图片"
                | "商品主图"
                | "包邮"
                | "查看详情"
                | "广告"
                | "In stock"
                | "Add to cart"
                | "Add to basket"
                | "加入购物车"
                | "收藏"
        )
}
fn title(nodes: &[Node], root: usize, stop: usize) -> Option<String> {
    let before = &nodes[root + 1..stop];
    let w = nodes[root].rect[2];
    let picture = before
        .iter()
        .filter(|n| {
            n.role == Image
                && n.rect[2] >= 48
                && (n.rect[3] >= 48 || n.clipped)
                && title_like(&n.text)
        })
        .max_by_key(|n| i64::from(n.rect[2]) * i64::from(n.rect[3]))
        .map(|n| clean(&n.text));
    let headline = before.iter().enumerate().find_map(|(i, n)| {
        if n.role == Heading
            || n.role == Group
                && n.rect[2] * 2 >= w
                && ((14..=110).contains(&n.rect[3]) || n.clipped && n.rect[3] < 14)
                && n.end <= stop
                && n.parent == Some(root)
                && (title_like(&n.text)
                    || contents(nodes, root + i + 1)
                        .iter()
                        .any(|t| t.role == Text && t.rect[3] >= 18))
        {
            let v = if title_like(&n.text) {
                clean(&n.text)
            } else if n.role == Group {
                clean(
                    &contents(nodes, root + i + 1)
                        .iter()
                        .filter(|v| v.role == Text)
                        .map(|n| n.text.as_str())
                        .collect::<String>(),
                )
            } else {
                text(nodes, root + i + 1)
            };
            if title_like(&v) {
                return Some(v);
            }
        }
        None
    });
    // A picture may still be lazy or zero-sized. A longer, matching
    // link title in this very card is sufficient, even before it paints.
    if let Some(label) = headline
        .as_deref()
        .filter(|s| s.ends_with(['…', '⋯']) || s.ends_with("..."))
    {
        let prefix = label.trim_end_matches(['…', '⋯', '.', ' ']);
        if let Some(full) = before
            .iter()
            .filter(|n| {
                matches!(n.role, Image | Link)
                    && n.text.starts_with(prefix)
                    && n.text.len() > prefix.len()
                    && n.text != label
                    && title_like(&n.text)
                    && !n.text.contains(SIGNS)
            })
            .max_by_key(|n| n.text.len())
        {
            return Some(clean(&full.text));
        }
    }
    let best = match (headline, picture) {
        (Some(v), _) | (_, Some(v)) => v,
        _ => {
            let links = before
                .iter()
                .filter(|v| matches!(v.role, Link | Text) && title_like(&v.text));
            let v = links.max_by_key(|v| (v.role == Link, v.rect[2] * v.rect[3].clamp(1, 90)))?;
            clean(&v.text)
        }
    };
    Some(best)
}
fn store(nodes: &[Node], root: usize, price: usize) -> String {
    let scope = &nodes[price + 1..nodes[root].end];
    for n in scope.iter().filter(|v| v.role == Text) {
        if let Some(value) = ["店铺：", "店铺:", "商家：", "Sold by ", "Seller: "]
            .iter()
            .find_map(|p| n.text.strip_prefix(p))
        {
            if title_like(value) {
                return clean(value);
            }
        }
    }
    let links = scope
        .iter()
        .enumerate()
        .filter(|(_, n)| n.role == Link && n.rect[3] <= 56 && n.rect[1] >= nodes[price].rect[1] - 5)
        .filter_map(|(i, n)| {
            let key = contents(nodes, price + i + 1)
                .iter()
                .rev()
                .find(|v| v.role == Text && !v.text.is_empty())
                .unwrap_or(n);
            let s = key.text.trim();
            if !title_like(s)
                || s.chars().count() > 100
                || [
                    "评论",
                    "详情",
                    "购物车",
                    "包邮",
                    "退货",
                    "店铺评分",
                    "人看过",
                    "回头客",
                    "年老店",
                    "评价",
                    "优惠券",
                    "收藏",
                    "相似",
                    "compare",
                    "wishlist",
                    "review",
                    "basket",
                    "delivery",
                    "shipping",
                    "add to",
                    "more info",
                ]
                .iter()
                .any(|v| s.to_ascii_lowercase().contains(v))
            {
                return None;
            }
            let is_footer = nodes[root].role == Link
                && n.parent == Some(root)
                && n.rect[1] >= nodes[root].rect[1] + nodes[root].rect[3] * 2 / 3;
            (is_footer || s.ends_with(['店', '铺']) || s.ends_with("超市")).then(|| clean(s))
        })
        .collect::<Vec<_>>();
    if links.len() == 1 {
        links[0].clone()
    } else {
        "未显示".into()
    }
}
fn product(nodes: &[Node], root: usize, prices: &[usize], page: u16) -> Result<(char, Product)> {
    let n = &nodes[root];
    let candidates = prices
        .iter()
        .filter_map(|&idx| primary(nodes, idx, n.end).map(|p| (idx, p)))
        .collect::<Vec<_>>();
    let mut compared = None;
    let (idx, p) = match &candidates[..] {
        [only] => only,
        [current @ (a, first), (b, second)]
            if *a > root + 1
                && *b == *a + 1
                && nodes[*a - 1].role == Text
                && nodes[*a - 1].parent == nodes[*a].parent
                && nodes[*a].parent == nodes[*b].parent
                && first.symbol == second.symbol
                && first.minor < second.minor
                && matches!(
                    nodes[*a - 1].text.to_ascii_lowercase().as_str(),
                    "now" | "sale price" | "优惠价" | "现价" | "到手价"
                ) =>
        {
            compared = Some(format!("对比价 {}", nodes[*b].text));
            current
        }
        more => {
            let mut featured = more.iter().filter(|(_, v)| badge(&v.label));
            let one = featured
                .next()
                .context("卡片内主价不明确，未把划线价或优惠额当主价")?;
            ensure!(featured.next().is_none(), "商品卡片包含多个活动价");
            one
        }
    };
    let name = title(nodes, root, *idx).context("未能核对商品名称")?;
    let shop = store(nodes, root, *idx);
    let texts = contents(nodes, root)
        .iter()
        .filter(|v| v.role == Text)
        .map(|v| v.text.trim())
        .collect::<Vec<_>>();
    let sales = texts
        .iter()
        .find(|s| sales(s))
        .map_or_else(|| "未显示".into(), |v| clean(v));
    let mut notes = vec![];
    if let Some(note) = evidence::offer_note(&name) {
        notes.push(note)
    }
    if texts.contains(&"广告") {
        notes.push("广告")
    }
    if name.ends_with(['…', '⋯']) || name.ends_with("...") {
        notes.push("品名省略")
    }
    if shop.ends_with(['…', '⋯']) || shop.ends_with("...") {
        notes.push("店名省略")
    }
    // An explicit field in this card outranks product words in the title.
    // Never use the search term or another item's type as a default.
    let explicit = texts.iter().find_map(|t| {
        let (key, value) = t.split_once([':', '：'])?;
        let value = value.trim();
        (matches!(
            key.trim().to_ascii_lowercase().as_str(),
            "品类" | "分类" | "类目" | "商品分类" | "category"
        ) && (1..=32).contains(&value.chars().count())
            && value.chars().any(char::is_alphabetic)
            && !value.contains(SIGNS))
        .then_some(value)
    });
    let mut category = if let Some(value) = explicit {
        value
    } else if texts.iter().any(|v| v.ends_with("出版社")) {
        notes.push("品类按出版信息推断");
        "图书"
    } else {
        evidence::category(&name)
    };
    if category == "未标明"
        && explicit.is_none()
        && !evidence::compatibility_reference(&name)
        && texts.iter().any(|v| {
            matches!(
                *v,
                "酱香型" | "浓香型" | "清香型" | "酱香型白酒" | "浓香型白酒"
            )
        })
        && (!name.contains("酒盒") || name.contains("酒盒装"))
        && !name.contains("仿真")
    {
        category = "白酒";
        notes.push("品类按香型推断");
    }
    Ok((
        p.symbol,
        Product {
            page,
            category: category.to_owned(),
            name,
            price_fen: p.minor,
            price_label: compared.unwrap_or_else(|| p.label.clone()),
            sales,
            shop,
            note: notes.join(" · "),
        },
    ))
}

fn card(n: &Node) -> bool {
    matches!(n.role, Group | Link | Item | Row)
        && (95..=1800).contains(&n.rect[2])
        && ((68..=1080).contains(&n.rect[3]) || n.clipped && n.rect[3] < 68)
}
fn compatible(a: &Node, b: &Node) -> bool {
    a.role == b.role
        && a.parent == b.parent
        && a.rect[2].abs_diff(b.rect[2]) <= (a.rect[2] / 7) as u32
        && (a.clipped || b.clipped || a.rect[3].abs_diff(b.rect[3]) <= (a.rect[3] / 2) as u32)
}
fn marker(n: &Node) -> bool {
    n.role == Text && (n.text.contains(SIGNS) || n.text.ends_with('元'))
}
fn anchor(nodes: &[Node], i: usize) -> Option<usize> {
    let mut parent = nodes[i].parent;
    while let Some(root) = parent {
        let n = &nodes[root];
        if card(n)
            && n.end - root <= 240
            && nodes[root + 1..i].iter().any(|v| {
                v.role == Image && v.rect[2] >= 42 && (v.rect[3] >= 42 || v.clipped)
                    || v.role == Heading
                    || v.role == Link && title_like(&v.text)
                    || n.role == Link && matches!(v.role, Group | Text) && title_like(&v.text)
            })
        {
            // Some renderers add a one-child wrapper for every tile. Lift
            // that wrapper only when it adds no neighbours or text.
            let mut outer = root;
            while let Some(p) = nodes[outer].parent {
                if p + 1 != outer
                    || nodes[p].end != n.end
                    || nodes[p].role != Group
                    || !card(&nodes[p])
                    || n.role == Link
                {
                    break;
                }
                outer = p;
            }
            return Some(outer);
        }
        parent = n.parent;
    }
    None
}
mod geometry;
pub(super) fn products(nodes: &[Node], page: u16) -> Result<WebRows> {
    containers(nodes, page, true)
}
fn containers(nodes: &[Node], page: u16, allow_geometry: bool) -> Result<WebRows> {
    let mut cards = BTreeMap::<usize, Vec<usize>>::new();
    for (i, node) in nodes.iter().enumerate().filter(|(_, n)| marker(n)) {
        if !node.text.starts_with(SIGNS) && primary(nodes, i, i + 1).is_none() {
            continue;
        }
        if let Some(root) = anchor(nodes, i) {
            cards.entry(root).or_default().push(i);
        }
    }
    if cards.len() < 2 && allow_geometry {
        if let Some(data) = geometry::headings(nodes, page) {
            return data;
        }
        return geometry::tiles(nodes, page);
    }
    ensure!(
        (2..=MAX_ROWS).contains(&cards.len()),
        "未发现可核实的重复商品卡片"
    );
    // Never merge nested shelves or include a differently laid out sidebar.
    let roots = cards.keys().copied().collect::<Vec<_>>();
    let mut chosen = roots
        .iter()
        .map(|&i| {
            roots
                .iter()
                .copied()
                .filter(|&j| compatible(&nodes[i], &nodes[j]))
                .collect::<Vec<_>>()
        })
        .max_by_key(|group| group.len())
        .context("无法确定商品区域")?;
    ensure!(
        chosen.len() >= 2 && chosen.len() * 2 > roots.len(),
        "网页存在多个无法区分的商品区域"
    );
    let sample = chosen
        .iter()
        .map(|&i| &nodes[i])
        .find(|v| v.rect[3] >= 68)
        .context("未看到可用作参照的商品卡片")?;
    // A featured card can span two or more columns. Keep differently
    // sized siblings in their original position only if they share a
    // single-heading layout and the same parent. Never drop their price.
    let one_heading = |i| {
        contents(nodes, i)
            .iter()
            .filter(|v| v.role == Heading)
            .count()
            == 1
    };
    for &i in &roots {
        let other = &nodes[i];
        if other.parent == sample.parent && other.role == sample.role && !chosen.contains(&i) {
            ensure!(
                sample.parent.is_some() && one_heading(i) && one_heading(chosen[0]),
                "同级商品布局不同，未保存不完整的表格"
            );
            chosen.push(i);
        }
    }
    chosen.sort_unstable();
    for (i, node) in nodes.iter().enumerate() {
        if !cards.contains_key(&i)
            && compatible(sample, node)
            && card(node)
            && contents(nodes, i)
                .iter()
                .any(|n| n.role == Image && n.rect[2] >= 60 && (n.rect[3] >= 60 || n.clipped))
            && contents(nodes, i)
                .iter()
                .any(|n| n.role == Text && title_like(&n.text))
        {
            anyhow::bail!("同一商品区域有卡片缺少可核实的价格，未保存部分结果");
        }
    }
    let mut rows = Vec::with_capacity(chosen.len());
    let mut currency = None;
    for i in chosen {
        let (c, item) = product(nodes, i, &cards[&i], page)?;
        ensure!(
            currency.is_none_or(|prev| prev == c),
            "商品包含多种货币，未合并统计"
        );
        currency = Some(c);
        rows.push(item);
    }
    Ok(WebRows::Products {
        rows,
        symbol: currency.context("无法核实主价单位")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use doudive_macos_sys::ax::ListRole;
    fn leaf(role: ListRole, text: &str, rect: [i32; 4], idx: usize, parent: Option<usize>) -> Node {
        Node {
            clipped: false,
            role,
            text: text.into(),
            rect,
            parent,
            end: idx + 1,
        }
    }
    fn samples() -> Vec<Node> {
        let mut ns = vec![];
        for (shop, caption, metric) in [
            ("ABC百货", "红  线耳机", "1万+人付款"),
            ("二号店", "Mini 耳机", "20人看过"),
            ("商场", "入耳式耳机", "0人付款"),
        ] {
            let base = ns.len();
            let x = 200 + base as i32 * 22;
            let mut add = |role, t: &str, left, y, w, h, p| {
                ns.push(leaf(role, t, [x + left, y, w, h], ns.len(), p))
            };
            add(Link, caption, 0, 200, 220, 366, None);
            add(Image, "", 0, 200, 220, 213, Some(base));
            add(Group, caption, 0, 420, 214, 38, Some(base));
            add(Text, "回头客1000万", 0, 469, 122, 16, Some(base));
            add(Text, "¥", 0, 484, 10, 17, Some(base));
            add(Text, "139", 11, 482, 36, 21, Some(base));
            add(Text, ".80", 49, 483, 27, 17, Some(base));
            add(Text, "优惠后", 78, 482, 42, 19, Some(base));
            add(Text, metric, 122, 485, 50, 17, Some(base));
            add(Link, shop, 5, 539, 130, 19, Some(base));
            add(Text, "12年老店", 5, 539, 45, 19, Some(base + 9));
            add(Text, shop, 58, 539, 72, 19, Some(base + 9));
            ns[base].end = ns.len();
            ns[base + 9].end = ns.len();
        }
        ns
    }
    #[test]
    fn title_spacing_sale_badges_and_decimal_fragments_are_bound_to_their_own_card() {
        let mut ns = samples();
        let WebRows::Products { rows, symbol } = products(&ns, 1).unwrap() else {
            panic!()
        };
        assert_eq!(rows.len(), 3);
        assert_eq!(symbol, '¥');
        assert_eq!(rows[0].name, "红  线耳机");
        assert_eq!(rows[0].shop, "ABC百货");
        assert_eq!(rows[0].price_fen, 13980);
        assert_eq!(rows[0].price_label, "优惠后");
        assert_eq!(rows[0].sales, "1万+人付款");
        assert_eq!(rows[1].sales, "未显示");
        assert_eq!(rows[2].sales, "0人付款");
        ns[16].text.clear();
        assert!(products(&ns, 1).is_err());
    }
    #[test]
    fn conditions_and_explicit_classifications_stay_in_their_own_cards() {
        let mut nodes = samples();
        nodes[2].text = "一元起*拍 复古随身听".into();
        nodes[7].text = "首单价".into();
        nodes[19].text = "补贴价".into();
        nodes[15].text = "品类：音频配件".into();
        nodes[27].text = "艺术出版社".into();
        let WebRows::Products { rows, .. } = products(&nodes, 1).unwrap() else {
            panic!()
        };
        assert_eq!(rows[0].price_fen, 13980);
        assert_eq!(rows[0].price_label, "首单价");
        assert_eq!(rows[0].note, "标题含竞拍信息");
        assert_eq!(rows[1].price_label, "补贴价");
        assert_eq!(rows[1].category, "音频配件");
        assert_eq!(rows[2].category, "图书");
    }
    #[test]
    fn clipped_records_and_wide_featured_cards_keep_their_original_positions() {
        let mut ns = vec![leaf(Group, "", [0, 0, 720, 580], 0, None)];
        for item in 0..10 {
            let start = ns.len();
            let w = if item == 0 { 420 } else { 210 };
            let clipped = item >= 2;
            let name = format!("Speaker {item}");
            for (role, value, h) in [
                (Group, "", 225),
                (Heading, &name[..], 24),
                (Text, "Now", 18),
                (Text, "$79.99", 20),
                (Text, "$99.00", 17),
            ] {
                let root = ns.len() == start;
                let mut node = leaf(
                    role,
                    value,
                    [10, 50, w, if clipped { 0 } else { h }],
                    ns.len(),
                    Some(if root { 0 } else { start }),
                );
                node.clipped = clipped;
                ns.push(node);
            }
            ns[start].end = ns.len();
        }
        ns[0].end = ns.len();
        let WebRows::Products { rows, .. } = products(&ns, 1).unwrap() else {
            panic!()
        };
        assert_eq!(rows.len(), 10);
        assert_eq!(rows[0].name, "Speaker 0");
        assert_eq!(rows[9].name, "Speaker 9");
        assert!(rows
            .iter()
            .all(|r| r.price_fen == 7999 && r.price_label == "对比价 $99.00"));
        ns[3].text = "From".into();
        assert!(products(&ns, 1).is_err());
    }
    #[test]
    fn no_promo_coupon_cross_currency_or_unknown_range_as_main_price() {
        for (s, value) in [
            ("限时直降¥8", None),
            ("电子书：¥5.99", None),
            ("¥45-¥89", None),
            ("£22$31", None),
            ("¥25.123", None),
            ("¥42.00 ¥55.00 (7.6折)", Some(4200)),
            ("$1,249.30", Some(124930)),
            ("£.95", None),
            ("38元", Some(3800)),
            ("￥120", Some(12000)),
            ("¥1,20", None),
        ] {
            assert_eq!(
                primary(&[leaf(Text, s, [0; 4], 0, None)], 0, 1).map(|p| p.minor),
                value,
                "{s}"
            );
        }
        for metric in [
            "3人看过",
            "7天120人浏览",
            "100条评论",
            "回头客1000万",
            "3年老店",
            "推荐100%",
            "人付款",
            "优惠30元",
        ] {
            assert!(!sales(metric));
        }
    }
    #[test]
    fn flat_lazy_grid_uses_every_heading_even_when_no_photo_has_loaded() {
        let mut ns = vec![];
        for i in 0..11 {
            let pos = ns.len();
            let y = i * 160 + 50;
            ns.push(leaf(
                Heading,
                &format!("Desk Lamp {i}"),
                [30, y, 205, 25],
                pos,
                None,
            ));
            ns.push(leaf(Text, "Now", [77, y + 47, 20, 21], pos + 1, None));
            ns.push(leaf(
                Text,
                "$15.99$29.99",
                [77, y + 47, 124, 21],
                pos + 2,
                None,
            ));
        }
        let WebRows::Products { rows, symbol } = products(&ns, 1).unwrap() else {
            panic!()
        };
        assert_eq!(rows.len(), 11);
        assert_eq!(symbol, '$');
        assert_eq!(rows[10].name, "Desk Lamp 10");
        assert_eq!(rows[1].price_fen, 1599);
        ns[4].text.clear();
        assert!(products(&ns, 1).is_err());
    }
    #[test]
    fn full_label_is_accepted_only_with_matching_prefix() {
        let mut nodes = samples();
        nodes[2].text = "Glass case ...".into();
        nodes[1].text = "Other item".into();
        assert_eq!(title(&nodes, 0, 4).unwrap(), "Glass case ...");
        nodes[1] = leaf(Link, "Glass case with cover", [0, 0, 0, 0], 1, Some(0));
        assert_eq!(title(&nodes, 0, 4).unwrap(), "Glass case with cover");
    }
}
