//! Item-local evidence shared by the accessible list, grid and OCR readers.
//! Never classify by the search term, a brand, another row or the host.
/// The noun following "for" often denotes a supported device, not the
/// item being sold. An unrecognized accessory must not inherit that noun
/// (or a shop category) just because the intended device is recognizable.
pub(super) fn compatibility_reference(title: &str) -> bool {
    [
        "适用于",
        "适用",
        "适配",
        "兼容",
        "专用配件",
        "替换件",
        "替换装",
        "配件包",
        "专用工具",
    ]
    .iter()
    .any(|s| title.contains(s))
}
pub(super) fn category(text: &str) -> &'static str {
    // "A bag for a phone" and "a phone with a free bag" are different items.
    // Exclude explicitly bundled gifts before giving accessory nouns priority.
    let mut main = text;
    for gift in [
        "赠送",
        "附赠",
        "加赠",
        "送礼品袋",
        "送手提袋",
        "含手提袋",
        "赠保护套",
        "赠手机壳",
        "送手机壳",
    ] {
        if let Some((prefix, _)) = main.split_once(gift) {
            if !prefix.trim().is_empty() {
                main = prefix;
            }
        }
    }
    if let Some(k) = [
        "摆件",
        "空酒瓶",
        "空瓶",
        "开瓶器",
        "起瓶器",
        "开罐器",
        "手提袋",
        "礼品袋",
        "收纳袋",
        "包装袋",
        "耳机保护套",
        "耳机套",
        "保护套",
        "收纳盒",
        "保护壳",
        "手机壳",
        "手机膜",
        "充电盒",
        "支架",
        "转接头",
        "数据线",
        "充电线",
        "充电器",
        "耳塞套",
        "替换头",
        "清洁套装",
        "冰淇淋",
        "沙发",
    ]
    .into_iter()
    .find(|k| main.contains(k) && !(*k == "耳机套" && main.contains("耳机套装")))
    {
        return k;
    }
    if compatibility_reference(main)
        || main.contains("仿真")
        || main.contains("空盒")
        || main.contains("包装盒")
    {
        return "未标明";
    }
    if main.contains("礼盒") && main.contains("酒具") && main.contains('含') {
        return "礼盒";
    }
    if let Some(k) = [
        "酒杯",
        "酒具",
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
        "手机",
        "音箱",
    ]
    .into_iter()
    .find(|k| main.contains(k))
    {
        return k;
    }
    if !main.as_bytes().iter().any(u8::is_ascii_alphabetic) {
        return "未标明";
    }
    // Match complete words, keeping specific accessories ahead of devices.
    let words = main
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    let words = format!(" {words} ");
    for (phrase, label) in [
        (" case for ", "保护套"),
        (" ear tips ", "耳塞套"),
        (" ear cushions ", "耳罩"),
        (" cushion kit ", "耳罩"),
        (" cleaning kit ", "清洁套装"),
        (" adapter ", "转接器"),
        (" transmitter ", "发射器"),
        (" lanyard ", "挂绳"),
        (" for ", "未标明"),
        (" compatible with ", "未标明"),
        (" headphones ", "耳机"),
        (" earphones ", "耳机"),
        (" earbuds ", "耳机"),
        (" speaker ", "音箱"),
    ] {
        if words.contains(phrase) {
            return label;
        }
    }
    "未标明"
}

/// A title can describe an auction even when the price line only contains a
/// number. Do not claim that the displayed amount is a final or opening bid.
pub(super) fn offer_note(title: &str) -> Option<&'static str> {
    let plain = title.replace(['*', '＊', '·', ' '], "");
    if ["起拍", "竞价", "竞拍", "拍卖"]
        .iter()
        .any(|s| plain.contains(s))
    {
        Some("标题含竞拍信息")
    } else if plain.contains("预售定金") || plain.contains("仅定金") {
        Some("标题含定金信息")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identify_whats_for_sale_not_what_it_can_hold() {
        for (title, want) in [
            ("白酒手提袋整箱加厚", "手提袋"),
            ("白酒500ml 送礼品袋", "白酒"),
            ("手机专用保护套", "保护套"),
            ("适用白酒啤酒的多功能开瓶器", "开瓶器"),
            ("适配手机新款通用配件", "未标明"),
            ("兼容平板电脑的充电线", "充电线"),
            ("Replacement parts for wireless earbuds", "未标明"),
            ("无线耳机套装", "耳机"),
            ("平板电脑赠送保护套", "平板电脑"),
            ("适用无线耳机收纳盒", "收纳盒"),
            ("笔记本电脑支架", "支架"),
            ("仿真耳机摆件", "摆件"),
            ("仿真牛奶空盒", "未标明"),
            ("Case for headphones", "保护套"),
            ("Ear\u{a0}tips for earbuds", "耳塞套"),
            ("Wireless headphones", "耳机"),
            ("headphone jack adapter", "转接器"),
            ("Speakerphone", "未标明"),
            ("空白款 500ml", "未标明"),
        ] {
            assert_eq!(category(title), want, "{title}");
        }
    }
    #[test]
    fn retain_offer_conditions_without_changing_the_amount() {
        assert_eq!(offer_note("【一元起*拍】相机"), Some("标题含竞拍信息"));
        assert_eq!(offer_note("仅定金，尾款另付"), Some("标题含定金信息"));
        assert_eq!(offer_note("运动相机 拍照套装"), None);
    }
}
