use super::*;
use doudive_bridge::ScreenLine;

fn line(x: i32, y: i32, w: i32, text: &str) -> ScreenLine {
    ScreenLine {
        bounds: [x, y - 7, x + w, y + 7],
        text: text.into(),
        confidence: 1.0,
    }
}

fn example(page: u16, year: &str, shop: &str) -> Grid {
    let lines = [
        line(790, 90, 50, &format!("{page}/100")),
        line(180, 210, 118, "大家都在搜"),
        line(180, 250, 105, "白酒 53度"),
        line(409, 210, 130, &format!("自营 {year}年白酒")),
        line(409, 230, 70, "53度500ml"),
        line(409, 250, 80, "白酒热卖榜"),
        line(409, 270, 10, "￥"),
        line(420, 270, 42, "2406"),
        line(463, 273, 25, ".74"),
        line(490, 270, 52, "已补50元"),
        line(410, 290, 80, "超级补贴"),
        line(412, 310, 32, "已售"),
        line(445, 310, 60, "3万＋"),
        line(411, 330, 121, shop),
        line(522, 615, 120, "上一页"),
        line(670, 615, 120, "下一页"),
    ];
    grid::from_pixels(&lines, [0, 0, 1000, 900], 1.0)
}

#[test]
fn split_price_sales_and_vintages() {
    let mut page = Page::default();
    let mut grid = example(1, "2014", "商家一");
    assert!(grid.footer);
    assert_eq!(grid.page, Some((1, 100)));
    assert_eq!(grid.cards.len(), 1);
    let item = &grid.cards[0].item;
    assert_eq!(item.name, "2014年白酒53度500ml");
    assert_eq!(item.price_fen, 240674);
    assert_eq!(item.sales, "已售3万+");
    assert_eq!(item.shop, "商家一");
    grid.footer = false;
    page.add(grid).unwrap();
    for (year, shop) in [("2014", "商家一"), ("2013", "商家一"), ("2013", "商家二")] {
        let mut grid = example(1, year, shop);
        grid.footer = shop == "商家二";
        page.add(grid).unwrap();
    }
    assert_eq!(page.finish().unwrap().items.len(), 3);
}

#[test]
fn no_partial_export_or_duplicate_next_page() {
    let mut partial = Page::default();
    let mut grid = example(1, "2014", "商家一");
    grid.footer = false;
    partial.add(grid).unwrap();
    assert!(partial.finish().is_err());
    let collect = |p, year| {
        let mut page = Page::default();
        page.add(example(p, year, "商家一")).unwrap();
        page.finish().unwrap()
    };
    let first = collect(1, "2014");
    assert!(first.join(&collect(1, "2013")).is_err());
    assert!(first.join(&collect(3, "2013")).is_err());
    assert!(first.join(&collect(2, "2014")).is_err());
    let items = first.join(&collect(2, "2013")).unwrap();
    assert_eq!((items[0].page, items[1].page), (1, 2));
}

#[test]
fn changed_page_or_verification_is_not_an_end_marker() {
    let mut page = Page::default();
    let mut grid = example(1, "2014", "商家一");
    grid.footer = false;
    page.add(grid).unwrap();
    assert!(page.add(example(2, "2014", "商家一")).is_err());
    let mut conflict = example(1, "2014", "商家一");
    conflict.supplement(grid::from_pixels(
        &[line(40, 50, 80, "请完成验证")],
        [0, 0, 1000, 900],
        1.0,
    ));
    assert!(page.add(conflict).is_err());
}

#[test]
fn jd_tool_cannot_import_page_supplied_fields() {
    let parse = |s| doudive_ark::types::parse_tool_call("gui_jd_excel", s);
    for bad in [
        "{}",
        r#"{"pages":0}"#,
        r#"{"pages":3}"#,
        r#"{"pages":1,"path":"/tmp/x"}"#,
        r#"{"pages":1,"rows":[]}"#,
    ] {
        assert!(parse(bad).is_err());
    }
    assert!(parse(r#"{"pages":2}"#).unwrap().is_mutating_os_action());
}

#[test]
fn no_scope_expansion_from_typed_goals_or_opaque_labels() {
    let two =
        "把这一页和下一页的品类、品名、价格、销售情况以及店铺名字记下来，写到 Excel 表格里边去";
    let request = |s: &str| Scope::requested(s, false);
    assert_eq!(request(two), Some(Scope::Pages(2)));
    assert_eq!(request(&format!("{two}，不要下单")), Some(Scope::Pages(2)));
    assert_eq!(request("把前两页商品整理到Excel"), Some(Scope::FirstTwo));
    assert!(Scope::FirstTwo.permits(2));
    assert!(!Scope::FirstTwo.permits(1));
    assert!(!request(two).unwrap().permits(1));
    assert_eq!(request("导出这一页商品到Excel"), Some(Scope::Pages(1)));
    assert!(!request("导出这一页商品到Excel").unwrap().permits(2));
    for goal in [
        "只看这页商品，别写 Excel",
        "教我怎么导出商品到 Excel",
        "把商品整理进已有 Excel",
        "商品价格写入Excel，先别操作",
        "商品价格写入Excel保存到桌面",
        "导出前3页商品到Excel",
        "导出前12页商品到Excel",
        "导出第2页商品到Excel",
        "导出第二页商品到Excel",
        "导出下一页和第三页商品到Excel",
        "导出所有商品到Excel",
        "只要这页前三种商品，写入Excel",
        "这页和下两页商品写入Excel",
        "不要把这页商品保存到Excel",
        "导出下一页商品到Excel",
        "只要价格",
        "整理 Excel",
        "原声语音指令（3500ms）",
        "帮我把这页价格写进Excel吗？",
    ] {
        assert_eq!(request(goal), None, "{goal}");
    }
    assert_eq!(
        Scope::requested("原声语音指令（3500ms）", true),
        Some(Scope::Spoken)
    );
    assert_eq!(
        Scope::requested("原声语音指令（3500ms），别写文件", true),
        None
    );
}

#[test]
fn only_a_verified_export_can_be_reused_and_read_only_blocks_it() {
    use crate::task_ledger::{CheckStage, TaskLedger, TurnCapability, WriteDecision};
    let ledger = TaskLedger::new();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let action = doudive_ark::AgentAction::JdExcel {
        pages: 2,
        spoken_keyword: None,
    };
    ledger.begin_task("把这一页和下一页的商品价格写到Excel");
    ledger.observe_scene(Some(10), Some("com.apple.Safari"), 123);
    let ticket = ledger.prepare_write_ticket(&action, Some(10), Some("com.apple.Safari"));
    let check = || ledger.authorize_write(&ticket, CheckStage::FinalCommit, Some(10), &stop);
    assert_eq!(check().unwrap(), WriteDecision::Proceed);
    assert_eq!(check().unwrap(), WriteDecision::Proceed);
    ledger.record_write_outcome(&ticket, "导出", Ok("已保存到下载目录"));
    assert!(matches!(check().unwrap(), WriteDecision::ReuseVerified(_)));
    for capability in [
        TurnCapability::InspectOnly,
        TurnCapability::ReadOnlyPage,
        TurnCapability::GuideOnly,
    ] {
        ledger.set_capability(capability);
        assert!(!capability.allows_tool_name("gui_jd_excel"));
        assert!(check().is_err());
    }
}

#[test]
fn repeated_rows_keep_columns_when_one_badge_changes() {
    let make = |y: i32, names: &[&str]| {
        let mut lines = vec![];
        for (i, n) in names.iter().enumerate() {
            let x = 50 + i as i32 * 210;
            lines.extend([
                line(x, y - 40, 160, n),
                line(x, y, 99, "¥123.45 到手价"),
                line(x, y + 40, 100, "已售1万+"),
                line(x, y + 60, 100, "同一家店"),
            ]);
        }
        grid::from_pixels(&lines, [0, 0, 1000, 950], 1.0)
    };
    let mut grid = make(
        610,
        &["自【精选】白酒2024", "白酒2013年双瓶", "白酒2014年双瓶"],
    );
    grid.page = Some((5, 20));
    let mut page = Page::default();
    page.add(grid).unwrap();
    let mut second = make(
        225,
        &["【精选】白酒2024", "白酒2013年双瓶", "白酒2014年双瓶"],
    );
    second.cards.extend(make(690, &["白酒2015年双瓶"]).cards);
    second.footer = true;
    page.add(second).unwrap();
    let page = page.finish().unwrap();
    assert_eq!(page.items.len(), 4);
    assert!(page
        .items
        .iter()
        .all(|c| c.page == 5 && c.shop == "同一家店" && c.price_fen == 12345));
}

fn synthetic_view(page: u16, start: usize) -> Vec<ScreenLine> {
    let mut lines = vec![];
    if start == 0 {
        lines.extend([
            line(780, 135, 50, &format!("{page}/20")),
            line(720, 135, 48, "上一页"),
            line(850, 135, 52, "下一页"),
        ]);
    }
    for row in 0..3 {
        let y = 230 + 265 * row as i32;
        for column in 0..5 {
            let x = 20 + 193 * column as i32;
            let id = (page as usize - 1) * 60 + (row + start) * 5 + column + 1;
            lines.extend([
                line(x, y - 48, 150, &format!("咖啡豆 {id} 号 250g")),
                line(x, y, 140, &format!("￥{id}.05 已补50元")),
                line(x + 3, y + 40, 130, "已售2万+ 99%好评"),
                line(x + 3, y + 60, 110, &format!("商家{column}")),
            ]);
        }
    }
    if start == 9 {
        lines.extend([
            line(305, 915, 80, "上一页"),
            line(637, 915, 80, "下一页"),
            line(737, 915, 84, "共 20 页"),
            line(20, 945, 130, "¥1.00"),
            line(20, 985, 110, "已售100万+"),
        ]);
    }
    lines
}

fn accessible(lines: &[ScreenLine]) -> Grid {
    use doudive_macos_sys::ax::{ReadableElement, WebPage};
    let ax = AxSnapshot {
        app_name: "Safari".into(),
        app_pid: 10,
        incomplete: false,
        document: None,
        elapsed_ms: 5.,
        web: Some(WebPage {
            bounds: [0, 0, 1000, 1000],
            title: "京东".into(),
            in_dialog: false,
            origin: "https://search.jd.com".into(),
        }),
        elements: lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let [x1, y1, x2, y2] = l.bounds;
                ReadableElement {
                    id: format!("e{i}"),
                    role: "AXStaticText".into(),
                    title: l.text.clone(),
                    value: String::new(),
                    focused: false,
                    enabled: false,
                    occluded: false,
                    checked: None,
                    x1,
                    y1,
                    x2,
                    y2,
                    cx: (x1 + x2) / 2,
                    cy: (y1 + y2) / 2,
                }
            })
            .collect(),
    };
    grid::from_ax(&ax, 1.)
}

#[test]
fn two_pages_of_overlapping_views_reconcile_ax_and_pixels_without_column_drift() {
    let collect = |n| {
        let mut page = Page::default();
        for offset in [0, 2, 4, 6, 8, 9] {
            let lines = synthetic_view(n, offset);
            let mut partial = lines.clone();
            // One missing price and one clipped shop. Neither is enough
            // evidence on its own, but both can be repaired at the same x,y.
            partial.retain(|l| {
                !(l.bounds[0] == 213 && l.text.starts_with('￥'))
                    && !(l.bounds[0] == 409 && l.text.starts_with("商家"))
            });
            let mut view = accessible(&partial);
            assert!(!view.missing.is_empty());
            view.supplement(grid::from_pixels(&lines, [0, 0, 1000, 1000], 1.));
            assert_eq!(view.cards.len(), 15);
            assert!(view.missing.is_empty());
            assert_eq!(view.footer, offset == 9);
            page.add(view).unwrap();
        }
        page.finish().unwrap()
    };
    let first = collect(1);
    let rows = first.join(&collect(2)).unwrap();
    assert_eq!(rows.len(), 120);
    for (i, item) in rows.iter().enumerate() {
        assert_eq!(item.page, 1 + (i / 60) as u16);
        assert_eq!(item.price_fen, (i + 1) as u64 * 100 + 5);
        assert_eq!(item.shop, format!("商家{}", i % 5));
        assert_eq!(item.name, format!("咖啡豆 {} 号 250g", i + 1));
    }
    let mut stale = collect(1);
    stale.number = 2;
    stale.items[20].price_fen += 1;
    assert!(first.join(&stale).is_err());
}

#[test]
fn unrelated_column_cannot_repair_missing_sales_or_price() {
    let mut lines = synthetic_view(1, 0);
    lines.retain(|l| !(l.bounds[0] == 23 && l.text.starts_with("已售")));
    let mut view = accessible(&lines);
    assert!(!view.missing.is_empty());
    view.supplement(grid::from_pixels(&lines, [0, 0, 1000, 1000], 1.));
    assert!(Page::default().add(view).is_err());
}

#[test]
fn an_unreadable_card_in_an_overlapping_row_does_not_duplicate_its_neighbors() {
    let screen = |offset| grid::from_pixels(&synthetic_view(1, offset), [0, 0, 1000, 1000], 1.);
    let mut page = Page::default();
    let mut first = screen(0);
    first.cards[11].item.shop = "商甲1".into();
    first.cards[11].shop_confidence = 0.3;
    page.add(first).unwrap();
    let mut next = screen(2);
    next.cards.remove(2);
    page.add(next).unwrap();
    assert_eq!(page.len(), 25);
    assert_eq!(page.rows[2][1].item.shop, "商家1");
    assert_eq!(page.rows[2][2].item.name, "咖啡豆 13 号 250g");
    let mut changed = screen(4);
    changed.cards[1].item.name = "咖啡豆 22 号 500g".into();
    assert!(!same_row(page.rows.last().unwrap(), &changed.cards[..5]));
}

#[test]
fn only_this_intent_may_use_the_saved_receipt() {
    let mut session = Session::default();
    session.bind_intent(1, 1, 1);
    assert!(!session.pending());
    session.started = true;
    assert!(session.pending());
    session.interrupt();
    assert!(!session.pending());
    session.interrupted = false;
    session.saved = Some("已核验".into());
    assert!(!session.pending());
    session.bind_intent(1, 1, 1);
    assert_eq!(session.receipt(), Some("已核验"));
    session.interrupt();
    assert!(session.receipt().is_none());
    session.bind_intent(1, 1, 2);
    assert!(session.saved.is_none());
    session.saved = Some("新回执".into());
    session.bind_intent(1, 2, 2);
    assert!(session.saved.is_none());
}

#[test]
fn a_spoken_scope_survives_formatting_but_a_veto_blocks_it() {
    let mut memory = crate::working_memory::TaskWorkingMemory::new("原声语音指令（1000ms）");
    memory.record_spoken_goal("打开京东");
    memory.record_spoken_goal("搜咖啡豆");
    memory.record_spoken_goal("本页和下一页的商品价格与店铺写进新 Excel，别下单");
    memory.record_spoken_goal("给我整理好");
    assert_eq!(Scope::Spoken.narrowed(Some(&memory)), Some(Scope::Pages(2)));
    memory.record_spoken_goal("先别写文件");
    assert_eq!(Scope::Spoken.narrowed(Some(&memory)), None);
    let mut page = crate::working_memory::TaskWorkingMemory::new("原声语音指令（1200ms）");
    page.record_finding("导出本页商品到 Excel");
    assert_eq!(Scope::Spoken.narrowed(Some(&page)), None);
}

#[test]
fn duplicate_accessible_nodes_do_not_duplicate_card_or_fake_a_footer() {
    let mut lines = synthetic_view(1, 0);
    let duplicates: Vec<_> = lines
        .iter()
        .filter(|l| l.text.starts_with("已售") || l.text.starts_with('￥'))
        .cloned()
        .collect();
    lines.extend(duplicates);
    lines.extend([
        line(560, 420, 115, "下一页商品"),
        line(710, 420, 115, "上一页商品"),
        line(835, 420, 145, "共创好口碑"),
    ]);
    let grid = accessible(&lines);
    assert_eq!(grid.cards.len(), 15);
    assert!(!grid.footer);
    assert_eq!(grid.cards[0].item.price_fen, 105);
    assert_eq!(grid.cards[0].item.sales, "已售2万+ · 99%好评");
    lines.extend([
        line(455, 900, 148, "上一页12345"),
        line(620, 900, 200, "下一页 共20页"),
    ]);
    assert!(accessible(&lines).footer);
}

fn web_card(x: i32, sales: &str) -> Vec<doudive_macos_sys::ax::JdElement> {
    use doudive_macos_sys::ax::{JdElement, JdElementKind::*};
    let node = |kind, text: &str, x_offset, y, w, h| JdElement {
        kind,
        text: text.into(),
        frame: [x + x_offset, y - 400, w, h],
    };
    vec![
        node(Photo, "精选酱香型白酒 两瓶", 0, 0, 228, 228),
        node(Photo, "精选酱香型白酒 两瓶", 0, 0, 228, 228),
        node(Text, "广告", 187, 207, 23, 14),
        node(Text, "窖藏双瓶礼盒", 8, 237, 183, 48),
        node(Text, "人气热卖榜第2名", 28, 239, 140, 18),
        node(Text, "¥", 8, 316, 11, 16),
        node(Text, "1755", 20, 311, 48, 23),
        node(Text, ".", 67, 316, 4, 16),
        node(Text, "6", 70, 316, 10, 16),
        node(Text, "PLUS到手价", 85, 316, 71, 16),
        node(Text, "¥1821.5", 162, 316, 58, 16),
        node(Text, "每1800减47.69", 16, 340, 78, 15),
        node(Text, sales, 14, 360, 65, 21),
        node(Text, "99%好评", 98, 360, 62, 21),
        node(Text, "酱香名酒专营店", 14, 387, 125, 21),
        node(Contact, "", 165, 389, 17, 17),
    ]
}

#[test]
fn full_grid_preserves_distinct_positions_and_uses_the_displayed_title() {
    let mut cells = web_card(20, "已售80万+");
    cells.extend(web_card(264, "13人看过"));
    let page = structured::collect((2, 100), &cells).unwrap();
    assert_eq!(page.items.len(), 2);
    let first = &page.items[0];
    assert_eq!(first.page, 2);
    assert_eq!(first.name, "窖藏双瓶礼盒");
    assert_eq!(first.category, "白酒");
    assert_eq!(first.shop, "酱香名酒专营店");
    assert_eq!(first.price_fen, 175560);
    assert_eq!(first.price_label, "PLUS到手价");
    assert_eq!(first.sales, "已售80万+");
    let ad = &page.items[1];
    assert_eq!(ad.sales, "未显示");
    assert_eq!(ad.note, "广告 · 13人看过");
    let mut zero = web_card(0, "100%好评");
    zero[8].text = "02".into();
    zero[9].text = "已补72.5元".into();
    let page = structured::collect((1, 10), &zero).unwrap();
    assert_eq!(page.items[0].sales, "未显示");
    assert_eq!(page.items[0].price_fen, 175502);
    assert_eq!(page.items[0].price_label, "已补72.5元");
}

#[test]
fn wrapped_subsidy_is_a_label_never_a_second_price() {
    let mut cells = web_card(20, "已售20万+");
    cells[9].frame = [32, -65, 91, 16];
    let get = |grid: &[_]| structured::collect((2, 100), grid).unwrap().items.remove(0);
    cells[9].text = "已补1571.82元".to_owned();
    let offer = get(&cells);
    assert_eq!(offer.price_fen, 175560);
    assert_eq!(offer.price_label, "已补1571.82元");
    cells[9].frame[0] += 244;
    assert_eq!(get(&cells).price_label, "页面标价");
    cells[9].frame[0] -= 244;
    for other in ["首购礼金10元", "已补1.234元", "999", "¥1821.5"] {
        cells[9].text = other.to_owned();
        let offer = get(&cells);
        assert_eq!(offer.price_label, "页面标价");
        assert_eq!(offer.price_fen, 175560);
    }
}

#[test]
fn highlighted_title_runs_must_match_the_same_photo_in_full() {
    let mut cells = web_card(378, "20人看过");
    let name = "飞天茅台酒 酱香型白酒 53度 500mL 1瓶 飞天茅台";
    for cell in &mut cells[..2] {
        cell.text = name.into();
    }
    let parts = [
        ("飞天茅台", 237, 97, 23),
        ("酒 酱香型白酒 53度 500mL 1瓶", 237, 204, 47),
        ("飞天茅台", 285, 65, 23),
    ]
    .map(|(text, y, w, h)| doudive_macos_sys::ax::JdElement {
        kind: cells[3].kind,
        frame: [386, y - 400, w, h],
        text: text.into(),
    });
    cells.splice(3..4, parts);
    let read = |nodes: &[_]| structured::collect((2, 100), nodes);
    let result = read(&cells).unwrap();
    assert_eq!(result.items[0].name, name);
    assert_eq!(result.items[0].sales, "未显示");
    cells[5].frame[0] += 244;
    assert!(read(&cells).is_err());
    cells[5].frame[0] -= 244;
    cells[4].text = cells[4].text.replace("500mL", "50mL");
    assert!(read(&cells).is_err());
    cells.swap(3, 4);
    assert!(read(&cells).is_err());
}

#[test]
fn structured_grid_rejects_incomplete_or_cross_column_evidence() {
    for idx in [3, 5, 6, 8, 14, 15] {
        let mut cells = web_card(20, "已售10+");
        cells.remove(idx);
        cells.extend(web_card(264, "已售1万+"));
        assert!(
            structured::collect((1, 100), &cells).is_err(),
            "removed {idx}"
        );
    }
    for idx in [3, 5, 6, 7, 8, 12, 14] {
        let mut cells = web_card(20, "已售10+");
        cells[idx].frame[0] += 244;
        assert!(
            structured::collect((1, 100), &cells).is_err(),
            "shifted {idx}"
        );
    }
    for (idx, bad) in [
        (8, "023"),
        (9, "～"),
        (12, "已售"),
        (3, "酱香…"),
        (14, "老酒…"),
    ] {
        let mut cells = web_card(20, "已售10+");
        cells[idx].text = bad.into();
        assert!(structured::collect((1, 100), &cells).is_err(), "{bad}");
    }
}

#[test]
fn home_keyword_is_taken_only_from_a_single_literal_search() {
    for (goal, expected) in [
        ("在京东搜索“茅台飞天”，仅浏览搜索结果。", "茅台飞天"),
        (
            "用 Safari 在京东搜索茅台飞天，把前两页商品整理到新 Excel",
            "茅台飞天",
        ),
        (
            "打开京东，然后搜索一下「耳机 Pro 3」，把这一页整理到 Excel",
            "耳机 Pro 3",
        ),
        ("京东搜咖啡豆，导出这一页", "咖啡豆"),
    ] {
        assert_eq!(search_term(goal), Some(expected));
    }
    for goal in [
        "原声语音指令（3500ms）",
        "搜索白酒，把本页导出Excel",
        "京东搜咖啡，按销量排序后导出",
        "京东搜索咖啡，接着搜耳机",
        "京东搜https://example.org/，导出本页",
        "从京东搜索框输入牛奶，再导出",
        "京东搜牛奶&ev=1，导出本页",
        "京东金融搜索白酒，导出本页",
        "京东搜茅台飞天把前两页导出excel",
    ] {
        assert_eq!(search_term(goal), None, "{goal}");
    }
    assert_eq!(
        Scope::requested("京东搜索牛奶，把第一页和第二页的商品整理到Excel", false),
        Some(Scope::FirstTwo)
    );
}

#[test]
fn cannot_report_a_success_or_transfer_tsv_without_the_local_receipt() {
    use doudive_ark::AgentAction;
    let mut session = Session::default();
    let two = Some(Scope::Pages(2));
    let draw = AgentAction::ScreenDraw {
        payload_json: "{}".into(),
    };
    let type_rows = AgentAction::TypeText {
        content: "a\tb\nc\td".into(),
        submit: false,
    };
    assert!(!session.needs_receipt(Some(Scope::Spoken)));
    assert!(session.blocks_manual_output(two, &draw));
    assert!(session.blocks_manual_output(two, &type_rows));
    assert!(!session.blocks_manual_output(
        two,
        &AgentAction::JdExcel {
            pages: 2,
            spoken_keyword: None
        }
    ));
    session.started = true;
    assert!(session.blocks_manual_output(None, &draw));
    session.saved = Some("已保存".into());
    assert!(!session.needs_receipt(two));
    session.interrupt();
    assert!(session.receipt().is_none());
}

#[test]
fn shop_badge_and_view_counts_are_not_shops_or_sales() {
    use doudive_macos_sys::ax::{JdElement, JdElementKind};
    let mut cells = web_card(20, "12人看过");
    cells[14].frame[0] += 64;
    cells[14].frame[2] = 89;
    cells.insert(
        14,
        JdElement {
            kind: JdElementKind::Text,
            text: "品牌超级店".into(),
            frame: [34, -13, 59, 21],
        },
    );
    let page = structured::collect((1, 100), &cells).unwrap();
    assert_eq!(page.items[0].shop, "酱香名酒专营店");
    assert_eq!(page.items[0].sales, "未显示");
    cells.remove(15);
    assert!(structured::collect((1, 100), &cells).is_err());
}

#[test]
fn speech_search_has_no_url_or_path_and_cannot_retarget_results() {
    let parse = |raw| doudive_ark::types::parse_tool_call("gui_jd_search_excel", raw);
    assert!(parse(r#"{"pages":2,"keyword":"茅台飞天"}"#).is_ok());
    for raw in [
        r#"{"pages":1,"keyword":"https://example.org"}"#,
        r#"{"pages":3,"keyword":"奶粉"}"#,
        r#"{"pages":1,"keyword":"搜索","url":"https://example.org"}"#,
        r#"{"pages":1,"keyword":"手机 12345678901"}"#,
        r#"{"pages":1,"keyword":"验证码1234"}"#,
        r#"{"pages":2,"keyword":"","rows":[]}"#,
    ] {
        assert!(parse(raw).is_err())
    }
    let mut session = Session::default();
    assert!(!session.accepts("gui_jd_search_excel", Some("苹果")));
    session.entry = Entry::TypedHome;
    assert!(!session.accepts("gui_jd_search_excel", Some("苹果")));
    assert!(session.accepts("gui_jd_excel", None));
    session.entry = Entry::SpokenHome;
    assert!(session.accepts("gui_jd_search_excel", Some("苹果")));
    assert!(!session.accepts("gui_jd_excel", None));
    assert!(!session.accepts("gui_jd_search_excel", Some("file:///tmp")));
}

#[test]
fn footer_replacement_requires_an_identical_grid_and_another_page() {
    let mut cells = web_card(20, "已售2万+");
    cells.extend(web_card(264, "已售300+"));
    let page = |p| structured::collect(p, &cells).unwrap();
    let first = page((1, 100));
    assert!(first.verify_refresh(&page((1, 100))).is_ok());
    assert!(first.verify_refresh(&page((1, 99))).is_err());
    assert!(first.verify_refresh(&page((2, 100))).is_err());
    assert!(page((1, 1)).verify_refresh(&page((1, 1))).is_err());
    let mut changed = page((1, 100));
    changed.items.reverse();
    assert!(first.verify_refresh(&changed).is_err());
    changed.items.reverse();
    changed.items[1].price_fen += 1;
    assert!(first.verify_refresh(&changed).is_err());
    changed.items.pop();
    assert!(first.verify_refresh(&changed).is_err());
}

#[test]
fn vintage_only_with_supporting_liquor_evidence_is_marked_inferred() {
    let mut cells = web_card(20, "已售1000+");
    for i in [0, 1, 3] {
        cells[i].text = "2021年 飞天 53度 500ml 双支礼盒装".into();
    }
    cells[14].text = "陈年老酒专营店".into();
    let item = |grid: &[_]| structured::collect((1, 100), grid).unwrap().items.remove(0);
    assert_eq!(item(&cells).category, "未标明");
    cells[4].text = "稀缺老酒".into();
    let product = item(&cells);
    assert_eq!(product.category, "白酒");
    assert!(product.note.contains("品类推断"));
    cells[3].text.push_str(" 空瓶");
    assert_eq!(item(&cells).category, "未标明");
}
