//! A small, closed grammar for an explicit typed order. The regular
//! model route retains anything with extra instructions, negation, a
//! custom destination, an unsupported column or a nonstandard scope.
use super::{search_term, Entry, Scope, Session};
use doudive_ark::{AgentAction, ToolInvocation};

fn take(text: &mut &str, phrases: &[&str]) -> bool {
    if let Some(rest) = phrases.iter().find_map(|p| text.strip_prefix(p)) {
        *text = rest;
        return true;
    }
    false
}

fn fields(mut text: &str) -> bool {
    // Omitted field list means the standard report. An explicit list
    // must describe the entire supported set, in any order.
    if text.is_empty() {
        return true;
    }
    take(&mut text, &["包括", "包含", "记录", "列出", "含", "的"]);
    let mut seen = 0;
    for i in 0..5 {
        if i > 0 {
            take(&mut text, &["和", "及"]);
        }
        let Some(bit) = [
            &["商品品类", "品类", "类别"][..],
            &["商品名称", "商品名", "品名"],
            &["商品价格", "价格", "主价"],
            &["销售情况", "销量"],
            &["店铺名称", "店铺名字", "店铺名", "店铺", "店名"],
        ]
        .iter()
        .position(|choices| take(&mut text, choices)) else {
            return false;
        };
        seen |= 1 << bit;
    }
    seen == 31 && text.is_empty()
}

fn standard_export(goal: &str, entry: Entry) -> Option<u8> {
    let normalize = |s: &str| {
        s.to_ascii_lowercase()
            .replace(char::is_whitespace, "")
            .replace(
                ['，', ',', '、', '。', '“', '”', '「', '」', '"', '：', ':'],
                "",
            )
    };
    let tail = if let Some(word) = search_term(goal) {
        if !doudive_ark::types::valid_jd_product_term(word) {
            return None;
        }
        let (prefix, rest) = goal.split_once(word)?;
        let normalized = normalize(prefix);
        let mut prefix = normalized.as_str();
        take(&mut prefix, &["请帮我", "帮我", "请"]);
        take(&mut prefix, &["用safari", "使用safari"]);
        take(&mut prefix, &["在", "打开"]);
        if !take(&mut prefix, &["京东首页", "京东网站", "京东上", "京东"]) {
            return None;
        }
        take(&mut prefix, &["然后"]);
        if !matches!(prefix, "搜索" | "搜一下" | "搜索一下" | "搜") {
            return None;
        }
        normalize(rest)
    } else if entry == Entry::Results {
        normalize(goal)
    } else {
        return None;
    };
    let mut body = tail.as_str();
    take(&mut body, &["请帮我", "请", "帮我", "然后"]);
    take(&mut body, &["把", "将"]);
    take(&mut body, &["京东"]);
    let pages = if take(
        &mut body,
        &[
            "前两页",
            "前2页",
            "第一页和第二页",
            "第一页和下一页",
            "这一页和下一页",
            "当前页和下一页",
            "本页和下一页",
            "这页和下页",
        ],
    ) {
        2
    } else if take(
        &mut body,
        &["当前这一页", "这一页", "这页", "本页", "当前页"],
    ) {
        1
    } else {
        return None;
    };
    take(&mut body, &["的"]);
    if !take(&mut body, &["所有商品", "全部商品", "商品"]) {
        return None;
    }
    while let Some(rest) = [
        "排版整齐",
        "排版整洁",
        "整理好",
        "别下单",
        "不要下单",
        "仅浏览搜索结果",
        "使用整表导出",
        "遇到验证请暂停",
        "遇到验证或无法导出请暂停",
    ]
    .iter()
    .find_map(|s| body.strip_suffix(s))
    {
        body = rest;
    }
    let (head, mut suffix) = body.split_once("新excel")?;
    take(&mut suffix, &["表格", "表"]);
    take(&mut suffix, &["里", "中"]);
    let action = head
        .strip_suffix("一份")
        .or_else(|| head.strip_suffix("一个"))
        .unwrap_or(head);
    let prefix = [
        "整理到",
        "整理成",
        "放到",
        "写入",
        "写进",
        "写到",
        "保存到",
        "导出为",
        "导出到",
        "做成",
        "汇总到",
    ]
    .iter()
    .find_map(|s| action.strip_suffix(s))?;
    ((prefix.is_empty() || suffix.is_empty()) && fields(prefix) && fields(suffix)).then_some(pages)
}

impl Session {
    pub(crate) fn direct_export(
        &self,
        goal: &str,
        scope: Scope,
        preferences: &str,
    ) -> Option<ToolInvocation> {
        if self.started
            || self.interrupted
            || self.entry == Entry::SpokenHome
            || scope == Scope::Spoken
            || Scope::requested(goal, false) != Some(scope)
            || (!preferences.trim().is_empty()
                && preferences.trim() != doudive_config::Settings::default().custom_instructions)
        {
            return None;
        }
        let pages = standard_export(goal, self.entry)?;
        scope.permits(pages).then(|| ToolInvocation {
            call_id: "local_jd_export".into(),
            name: "gui_jd_excel".into(),
            arguments_raw: serde_json::json!({"pages":pages}).to_string(),
            action: AgentAction::JdExcel {
                pages,
                spoken_keyword: None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_entire_standard_instruction_can_dispatch_locally() {
        let home = Session {
            entry: Entry::TypedHome,
            ..Default::default()
        };
        let pref = doudive_config::Settings::default().custom_instructions;
        for (s,scope) in [
            ("用 Safari 在京东搜索茅台飞天，把前两页所有商品的品类、品名、价格、销量和店铺名称整理到一份新 Excel 里，排版整齐。",Scope::FirstTwo),
            ("在京东搜索“咖啡豆”，把这一页和下一页的全部商品整理到一份新 Excel，记录品类、品名、价格、销售情况和店铺名称，排版整齐。仅浏览搜索结果，使用整表导出，遇到验证或无法导出请暂停。",Scope::Pages(2)),
            ("京东搜耳机，把本页商品整理成新Excel",Scope::Pages(1)),
        ]{
            let call=home.direct_export(s,scope,&pref).unwrap();
            assert_eq!(call.action,doudive_ark::parse_tool_call(&call.name,&call.arguments_raw).unwrap());
            assert!(home.direct_export(s,scope,"任何文件操作都先问我").is_none());
            assert!(home.direct_export(s,Scope::Spoken,"").is_none());
            assert!(home.direct_export(&format!("{s}然后打开文件"),scope,"").is_none());
        }
        assert!(Session::default()
            .direct_export("把这一页和下一页的所有商品写到新Excel", Scope::Pages(2), "")
            .is_some());
        for text in [
            "如果可以在京东搜耳机，把前两页商品写到新Excel",
            "京东搜耳机，把前两页商品的价格写到新Excel",
            "京东搜耳机，把前两页商品按销售额排序写到新Excel",
            "京东搜耳机，把前两页商品写到新Excel，再发邮件",
            "京东搜耳机，把前两页商品写到新Excel，先别执行",
            "把前两页所有商品整理成新Excel",
            "京东搜耳机，把前两页商品写到新Excel吗？",
        ] {
            assert!(
                home.direct_export(text, Scope::FirstTwo, "").is_none(),
                "{text}"
            );
        }
    }
}
