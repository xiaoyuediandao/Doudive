//! Parse a complete local WebKit grid by card boundaries. Document order
//! resolves overlapping promotion layers. Geometry protects against records
//! borrowing a digit, shop, or sales count from a neighbouring card.
use super::{compact, evidence, grid, Collected, Product, MAX_ROWS};
use anyhow::{ensure, Context, Result};
use doudive_macos_sys::ax::{JdElement as Node, JdElementKind as Kind};

fn same_line(a: &Node, b: &Node) -> bool {
    let [_, y, _, h] = a.frame;
    let [_, top, _, height] = b.frame;
    (y + h / 2).abs_diff(top + height / 2) <= (h.max(height) / 3).max(3) as u32
}

fn in_card(photo: &Node, field: &Node) -> bool {
    let [x, y, w, h] = photo.frame;
    let [left, top, _, _] = field.frame;
    (x - 3..x + w).contains(&left) && (y + h - 5..y + h + w * 2).contains(&top)
}

fn main_price(parts: &[Node]) -> Result<(u64, String)> {
    let sign = &parts[0];
    // WebKit commonly exposes "¥", "1755", ".", "6", "PLUS到手价",
    // "¥1821.5". Only the adjacent number on the first baseline is money.
    let mut raw = sign.text.clone();
    let mut label = None;
    let mut previous = sign;
    for node in &parts[1..] {
        if node.kind != Kind::Text {
            break;
        }
        if !same_line(sign, node) {
            // A long price can push the subsidy onto the next baseline.
            // Accept only the immediately following amount at the left
            // edge of this card. Never concatenate a second row of digits.
            let height = sign.frame[3];
            if (-2..=height).contains(&(node.frame[0] - sign.frame[0]))
                && (height / 2..=height * 3 / 2).contains(&(node.frame[1] - sign.frame[1]))
                && node
                    .text
                    .strip_prefix("已补")
                    .and_then(|s| s.strip_suffix('元'))
                    .is_some_and(|s| {
                        s.len() <= 11
                            && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                            && grid::price(&format!("¥{s}")).is_some()
                    })
            {
                label = Some(node.text.as_str())
            }
            break;
        }
        if !node
            .text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b','))
        {
            ensure!(
                !node.text.starts_with(['~', '-', '至', '～', '万', '亿']),
                "需要核实区间价"
            );
            if (node.text.ends_with('价')
                || (node.text.starts_with("已补") && node.text.ends_with('元')))
                && node.text.chars().count() <= 14
            {
                label = Some(node.text.as_str())
            }
            break;
        }
        let gap = node.frame[0] - previous.frame[0] - previous.frame[2];
        ensure!((-4..=sign.frame[3] / 2).contains(&gap), "价格数字不相邻");
        raw.push_str(&node.text);
        previous = node;
    }
    let (fen, _) = grid::price(&raw).context("主价格式不完整")?;
    Ok((fen, label.unwrap_or("页面标价").to_owned()))
}

fn category(fields: &[Node], title: &str, shop: &str) -> (&'static str, bool) {
    if title.contains("空瓶") || title.contains("空盒") {
        return ("未标明", false);
    }
    let direct = evidence::category(title);
    if direct != "未标明" {
        return (direct, false);
    }
    if evidence::compatibility_reference(title) {
        return ("未标明", false);
    }
    for t in fields
        .iter()
        .filter(|t| t.kind == Kind::Photo || t.text.contains("榜") || t.text.contains("品类"))
    {
        let label = evidence::category(&t.text);
        if label != "未标明" {
            return (label, false);
        }
    }
    // Keep an inferred category distinguishable from the site's own words.
    // A search term alone never classifies an item or an unrelated ad.
    let wine = fields.iter().any(|s| {
        ["酱香型", "浓香型", "清香型", "酱香白酒"]
            .iter()
            .any(|k| s.text.contains(k))
    });
    let volume = title.to_ascii_lowercase().contains("ml") || title.contains("毫升");
    let vintage = shop.contains("老酒")
        && title.contains('度')
        && volume
        && fields.iter().any(|s| s.text.contains("老酒"));
    if title.contains("酒盒") || title.contains("仿真") || title.contains("包装盒") {
        return ("未标明", false);
    }
    let packaged = title.contains(['瓶', '箱']) || volume;
    // Only infer a specific category if the shop names that category
    // AND the title contains supporting product units. Otherwise keep the
    // broader class or leave it unresolved. A brand is never sufficient.
    if wine || vintage || shop.contains("白酒") && packaged {
        return ("白酒", true);
    }
    if shop.contains('酒')
        && packaged
        && (title.contains("酒厂") || title.contains("老酒") || title.contains("名酒"))
    {
        return ("酒类", true);
    }
    ("未标明", false)
}

fn sold(text: &str) -> bool {
    text.strip_prefix("已售").is_some_and(|s| {
        s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars()
                .all(|c| c.is_ascii_digit() || ".,万亿+＋件瓶套箱袋单人".contains(c))
    })
}

fn display_title<'a>(photo: &'a Node, before: &'a [Node], sign: &Node) -> Result<&'a str> {
    let title_line = |t: &Node| {
        t.kind == Kind::Text
            && in_card(photo, t)
            && t.frame[3] * 4 >= sign.frame[3] * 5
            && t.frame[1] < sign.frame[1]
            && !t.text.is_empty()
            && !matches!(t.text.as_str(), "广告" | "预约中" | "自营")
    };
    let at_top = |t: &Node| {
        let offset = t.frame[1] - photo.frame[1] - photo.frame[3];
        title_line(t) && (-3..=sign.frame[3] * 3 / 2).contains(&offset)
    };
    let start = before
        .iter()
        .position(at_top)
        .context("找不到主图下方的品名")?;
    let count = before[start..].iter().take_while(|n| title_line(n)).count();
    let parts = &before[start..start + count];
    ensure!(
        !before[start + count..].iter().any(at_top)
            && parts
                .iter()
                .all(|t| !t.text.ends_with(['…', '⋯']) && !t.text.ends_with("...")),
        "商品标题不唯一或被截断"
    );
    // A single displayed title takes precedence over a longer catalog
    // tooltip. Highlighted words, however, can split one title across
    // several adjacent text runs (including a wrapped third line). Only
    // restore whitespace if EVERY visible character matches the photo.
    if count == 1 {
        ensure!(parts[0].text.chars().count() >= 2, "品名不完整");
        return Ok(&parts[0].text);
    }
    let text = parts.iter().map(|t| t.text.as_str()).collect::<String>();
    ensure!(
        compact(&text) == compact(&photo.text),
        "商品标题分段与主图信息不符"
    );
    Ok(&photo.text)
}

fn parse_card(page: u16, card: &[Node]) -> Result<Product> {
    let photo = &card[0];
    let idx = card
        .iter()
        .position(|t| t.kind == Kind::Text && matches!(t.text.as_str(), "¥" | "￥"))
        .context("缺少主价")?;
    let before = &card[1..idx];
    let title = display_title(photo, before, &card[idx])?;
    let contact = card
        .iter()
        .position(|t| t.kind == Kind::Contact)
        .context("缺少店铺栏")?;
    ensure!(
        contact > idx + 2 && in_card(photo, &card[idx]),
        "价格或店铺位置不符"
    );
    let shop = &card[contact - 1];
    ensure!(
        shop.kind == Kind::Text
            && in_card(photo, shop)
            && same_line(shop, &card[contact])
            && shop.frame[0] < card[contact].frame[0]
            && !shop.text.starts_with("已售")
            && !matches!(
                shop.text.as_str(),
                "品牌超级店" | "自营" | "旗舰" | "官方认证"
            )
            && !shop.text.ends_with(['…', '⋯'])
            && !shop.text.ends_with("..."),
        "店铺名称不完整"
    );
    let price_line = &card[idx..contact - 1];
    let (price_fen, price_label) = main_price(price_line)?;
    let mut notes = Vec::new();
    if before.iter().any(|t| t.text == "广告") {
        notes.push("广告")
    }
    if before.iter().any(|t| t.text == "预约中") {
        notes.push("预约中")
    }
    let mut found = None;
    for node in &price_line[1..] {
        if node.text.starts_with("已售") {
            ensure!(
                sold(&node.text)
                    && in_card(photo, node)
                    && node.frame[1] < shop.frame[1]
                    && node.frame[1] > card[idx].frame[1]
                    && found.is_none(),
                "销量需要核对"
            );
            found = Some(node);
        }
    }
    let sales = if let Some(node) = found {
        node.text.clone()
    } else {
        // Ads can have impressions but no sales. Never use views, reviews
        // or repeat buyers as a substitute, and never interpret blanks as 0.
        if let Some(views) = price_line
            .iter()
            .find(|t| t.text.ends_with("人看过") && in_card(photo, t))
        {
            notes.push(views.text.as_str())
        }
        "未显示".to_owned()
    };
    if let Some(note) = evidence::offer_note(title) {
        notes.push(note)
    }
    let (category, inferred) = category(&card[..idx], title, &shop.text);
    if inferred {
        notes.push("品类推断")
    }
    if category == "未标明" {
        notes.push("品类待核")
    }
    Ok(Product {
        page,
        category: category.into(),
        name: title.to_owned(),
        price_fen,
        price_label,
        sales,
        shop: shop.text.clone(),
        note: notes.join(" · "),
    })
}

pub(super) fn collect((number, total): (u16, u16), nodes: &[Node]) -> Result<Collected> {
    let mut starts = Vec::<usize>::new();
    let mut prices = 0;
    let mut contacts = 0;
    for (i, node) in nodes.iter().enumerate() {
        match node.kind {
            Kind::Photo => {
                if let Some(&prev) = starts.last() {
                    let last = &nodes[prev];
                    // Swipeable photos on the same card share a rectangle.
                    // The same listing at a different position must survive.
                    if last
                        .frame
                        .iter()
                        .zip(node.frame)
                        .all(|(l, r)| l.abs_diff(r) <= 2)
                    {
                        ensure!(
                            compact(&last.text) == compact(&node.text),
                            "轮播商品内容已变化"
                        );
                        continue;
                    }
                }
                starts.push(i);
            }
            Kind::Text if matches!(node.text.as_str(), "¥" | "￥") => prices += 1,
            Kind::Contact => contacts += 1,
            _ => {}
        }
    }
    ensure!(
        (1..=MAX_ROWS).contains(&starts.len())
            && starts.len() == prices
            && starts.len() == contacts,
        "第 {number} 页加载不全，{} 个商品位、{prices} 个主价、{contacts} 家店铺",
        starts.len()
    );
    starts.push(nodes.len());
    let mut items = Vec::with_capacity(prices);
    for (i, pair) in starts.windows(2).enumerate() {
        let card = &nodes[pair[0]..pair[1]];
        items.push(
            parse_card(number, card)
                .map_err(|err| anyhow::anyhow!("第 {number} 页第 {} 件，{err}", i + 1))?,
        );
    }
    Ok(Collected {
        number,
        total,
        items,
    })
}
