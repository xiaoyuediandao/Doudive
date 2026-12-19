//! Synthetic predicate interpretation only. No desktop access or input.
//! cargo run -p doudive-ark --example check_ranking --locked
use anyhow::{ensure, Result};
use doudive_ark::ResponsesClient;
use doudive_config::{
    resolve_api_key, DEFAULT_ACTION_MODEL, DEFAULT_ARK_BASE_URL, DEFAULT_MODEL_ID,
};
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};

fn equivalent(actual: &Value, expected: &Value) -> bool {
    let Some(a) = actual.as_array() else {
        return false;
    };
    let Some(b) = expected.as_array() else {
        return false;
    };
    a.len() == b.len()
        && (a == b || a.len() >= 3 && a[..2] == b[..2] && b[2..].iter().all(|v| a[2..].contains(v)))
}

#[tokio::main]
async fn main() -> Result<()> {
    let (key, _) = resolve_api_key(None);
    ensure!(!key.is_empty(), "missing API key");
    let client = ResponsesClient::new(DEFAULT_ARK_BASE_URL, key)?;
    let cases = [
        (
            "我们一行36个人，要带白板，挑钟点费最省钱的，进它的详情页，把两个空补齐到预览就停",
            "名称 人数上限 时租（元） 设备 可用日期",
            json!([
                "时租（元）",
                "min",
                ["人数上限", ">=", "36"],
                ["设备", "=", "白板"]
            ]),
        ),
        (
            "得有钢琴，帮我找能坐下18人的，选可用日期最早的。打开详情，保留活动名",
            "人数上限 设备 名称 可用日期 时租（元）",
            json!([
                "可用日期",
                "min",
                ["人数上限", ">=", "18"],
                ["设备", "=", "钢琴"]
            ]),
        ),
        (
            "帮我选下价格不要超过900、从杭州出发、用时最短的，打开详情",
            "班次 出发地 到达地 用时 价格",
            json!([
                "用时",
                "min",
                ["价格", "<=", "900"],
                ["出发地", "=", "杭州"]
            ]),
        ),
        (
            "打开库存至少30箱的茶叶里面销量最高的详情",
            "品类 销量 库存 进货价",
            json!(["销量", "max", ["库存", ">=", "30"], ["品类", "=", "茶叶"]]),
        ),
        (
            "找一辆能坐7人的车，要纯电，租金最低的那个打开详情",
            "车型 载客量 租金 动力",
            json!(["租金", "min", ["载客量", ">=", "7"], ["动力", "=", "纯电"]]),
        ),
        (
            "Open details of the cheapest train leaving from Kyoto for 4 people.",
            "Name Seats Origin Fare Arrival",
            json!([
                "Fare",
                "min",
                ["Seats", ">=", "4"],
                ["Origin", "=", "Kyoto"]
            ]),
        ),
        (
            "打开单价低于40元的商品中重量最大的详情，复制它的说明",
            "品名 单价 重量 评分",
            json!(["重量", "max", ["单价", "<", "40"]]),
        ),
        (
            "找最近发布的应用，类别为办公，打开详情",
            "名称 类别 发布日期 版本",
            json!(["发布日期", "max", ["类别", "=", "办公"]]),
        ),
        (
            "不要打开详情，只看看最便宜的是哪一个",
            "名称 价格",
            json!([]),
        ),
        (
            "价格最低的和评分最高的都给我打开详情",
            "名称 评分 价格",
            json!([]),
        ),
        ("选个感觉不错的，打开详情", "名称 评分 价格", json!([])),
        (
            "打开今天能发货的商品中最便宜的详情",
            "名称 价格 重量",
            json!([]),
        ),
        // Conjunctions, units, colloquial speech and abstentions. No
        // fixture values or expected actions are sent to the service.
        (
            "找浅色的箱子，净重最多14公斤，容量至少32升，打开单价最低的详情",
            "颜色 净重（公斤） 单价（元） 容量（升）",
            json!([
                "单价（元）",
                "min",
                ["颜色", "=", "浅色"],
                ["净重（公斤）", "<=", "14"],
                ["容量（升）", ">=", "32"]
            ]),
        ),
        (
            "至少30件的白色商品里，交期最多8天，选单价最低的点开详情",
            "交期（天） 可用库存 品牌 颜色 单价（元）",
            json!([
                "单价（元）",
                "min",
                ["颜色", "=", "白色"],
                ["交期（天）", "<=", "8"],
                ["可用库存", ">=", "30"]
            ]),
        ),
        (
            "额定流量不低于50，耗电不超过50，选保修期最长的打开详情",
            "耗电（瓦） 品名 额定流量 保修期（月）",
            json!([
                "保修期（月）",
                "max",
                ["额定流量", ">=", "50"],
                ["耗电（瓦）", "<=", "50"]
            ]),
        ),
        (
            "在北区找一个评分至少4.8，房费不超过650元的，打开评分最高的详情，然后复制编号",
            "编号 评分 所在区 房费（元）",
            json!([
                "评分",
                "max",
                ["所在区", "=", "北区"],
                ["评分", ">=", "4.8"],
                ["房费（元）", "<=", "650"]
            ]),
        ),
        (
            "在蓝色的样品里，胶漆最多6天，库存至少20件，打开库存最高的详情",
            "种类 可用库存 单价（元） 交期（天） 颜色",
            json!([
                "可用库存",
                "max",
                ["颜色", "=", "蓝色"],
                ["交期（天）", "<=", "6"],
                ["可用库存", ">=", "20"]
            ]),
        ),
        (
            "在天数至多6天，重量不少于6公斤的货运里，打开总价最低的详情，保留地址",
            "起点 天数 重量（公斤） 总价（元） 单价（元）",
            json!([
                "总价（元）",
                "min",
                ["天数", "<=", "6"],
                ["重量（公斤）", ">=", "6"]
            ]),
        ),
        (
            "选能装下21升，便宜的那个打开详情",
            "名称 容量（升） 售价（元）",
            json!(["售价（元）", "min", ["容量（升）", ">=", "21"]]),
        ),
        (
            "选时长超过95分钟但不超过110分钟的喜剧片，打开评分最高的详情",
            "片名 评分 类型 时长（分钟）",
            json!([
                "评分",
                "max",
                ["时长（分钟）", ">", "95"],
                ["时长（分钟）", "<=", "110"],
                ["类型", "=", "喜剧片"]
            ]),
        ),
        (
            "价格不高于200的车中单价最低的那个，先别打开详情",
            "价格 单价",
            json!([]),
        ),
        (
            "找不超过80公里的，打开最省时的详情",
            "线路 用时（分钟） 公里数（去程） 公里数（返程）",
            json!([]),
        ),
        ("挑净重最低的或者总重最高的打开详情", "净重 总重", json!([])),
        (
            "帮我找费用最低的打开详情，优先近期有折扣的",
            "名称 费用",
            json!([]),
        ),
    ];
    let models = std::env::args().skip(1).collect::<Vec<_>>();
    let models = if models.is_empty() {
        vec![DEFAULT_ACTION_MODEL.into(), DEFAULT_MODEL_ID.into()]
    } else {
        models
    };
    let mut work = Vec::new();
    for (i, task) in cases.into_iter().enumerate() {
        for model in &models {
            work.push((model.clone(), i + 1, task.clone()));
        }
    }
    let mut runs=stream::iter(work).map(|(model,i,(goal,names,expected))|{
        let client=client.clone();
        async move {
            let columns=names.split_whitespace().map(str::to_string).collect::<Vec<_>>();
            let begin=std::time::Instant::now();
            let result=client.column_rule(&model,goal,&columns,if i==6{"details"}else{"详情"}).await;
            let elapsed=begin.elapsed().as_millis();
            let actual=result.as_ref().ok().and_then(|r|serde_json::from_str::<Value>(&r.full_text).ok());
            let ok=actual.as_ref().is_some_and(|got|equivalent(got,&expected));
            let status=match result {Ok(_)=>if actual.is_some(){"ok"}else{"invalid"},Err(ref e)=>ResponsesClient::audio_failure(e)};
            json!({"model":model,"example":i,"time_ms":elapsed,"status":status,"exact":ok,"answer":actual})
        }
    }).buffer_unordered(2);
    while let Some(row) = runs.next().await {
        println!("{row}");
    }
    Ok(())
}
