//! A small, closed grammar for an explicit typed order. The regular
//! model route retains anything with extra instructions, negation, a
//! custom destination, an unsupported column or a nonstandard scope.
use super::{search_term, Entry, Scope, Session};
use doudive_ark::{AgentAction, ToolInvocation};

/// Decide from the user's text alone, before looking at the current screen.
/// A missing, switched or protected page must never turn a closed-form
/// order into permission for an arbitrary mouse/keyboard fallback.
pub(crate) fn standard_order(goal: &str) -> bool {
    use doudive_ark::types::WebListKind::{List, Products, Table};
    let Some(scope) = Scope::requested(goal, false) else {
        return false;
    };
    let term = ["京东", "淘宝", "天猫"]
        .into_iter()
        .find_map(|site| super::search_term_for(goal, site));
    [Products, List, Table]
        .into_iter()
        .any(|kind| super::plan::standard(goal, kind, term) == Some(scope))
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
        if let Some(plan) = &self.plan {
            return plan.direct(goal, scope);
        }
        // The JD adapter differs in how it reads virtualized results. It
        // uses the same typed instructions as every other product grid.
        let term = search_term(goal);
        if self.entry != Entry::Results && term.is_none()
            || term.is_some_and(|v| !doudive_ark::types::valid_product_term(v))
            || ["淘宝", "天猫", "付款人数"]
                .iter()
                .any(|brand| goal.contains(brand))
            || super::plan::standard(goal, doudive_ark::types::WebListKind::Products, term)?
                != scope
        {
            return None;
        }
        let pages = if scope == Scope::Pages(1) { 1 } else { 2 };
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
    fn explicit_orders_reserve_the_route_without_inspecting_a_page() {
        for goal in [
            "把当前页面和下一页的商品名称、店铺名称、销量、价格导出为 Excel，并排版整齐。",
            "把这一页和下一页的所有商品整理到一份新 Excel 里，记录品类、品名、价格、销售情况和店铺名称，排版整齐。",
            "把当前网页的所有商品整理成新 Excel，排版整齐。",
            "把淘宝这一页的商品导出为 Excel",
            "把这一页和下一页的列表整理成新 Excel，排版整齐。",
            "把当前网页的新闻列表整理成新 Excel，排版整齐。",
            "把当前页面的文章列表整理成新 Excel。",
            "把当前页面的表格导出为新 Excel，排版整齐。",
            "打开天猫搜索相机，把前两页所有商品的品类、品名、价格、销量和店铺名称整理到一份新 Excel 里，排版整齐。",
            "在淘宝搜索台灯，把前两页所有商品的品类、品名、价格、销量和店铺名称整理到一份新 Excel 里，排版整齐。",
            "用 Safari 在京东搜索绿茶，把前两页所有商品的品类、品名、价格、销量和店铺名称整理到一份新 Excel 里，排版整齐。",
        ] { assert!(standard_order(goal),"{goal}"); }
        for goal in [
            "刚才那个表在哪",
            "如何把这一页商品导出为 Excel？",
            "不要把这页商品导出为 Excel",
            "把这一页商品导出为 Excel 后按销量排序",
        ] {
            assert!(!standard_order(goal), "{goal}");
        }
    }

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
        assert!(Session::default()
            .direct_export(
                "把当前页面和下一页的商品名称、店铺名称、销量、价格导出为 Excel，并排版整齐。",
                Scope::Pages(2),
                ""
            )
            .is_some());
        assert!(Session::default()
            .direct_export("把淘宝这一页的商品导出为 Excel", Scope::Pages(1), "")
            .is_none());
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
