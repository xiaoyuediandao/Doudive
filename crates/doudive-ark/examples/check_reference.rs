//! Fixed synthetic counterexamples, no desktop access or real actions.
//! cargo run -p doudive-ark --example check_reference --locked
//! The oracle stays in this process. No experiment label goes to the API.
use anyhow::{ensure, Result};
use doudive_ark::{verification, ResponsesClient};
use doudive_config::{resolve_api_key, Settings};
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};
use std::time::Instant;

fn data(en: bool, changed: bool) -> Value {
    let (goal, manual, tags, fields, values, notice) = if en {
        ("Read the sorting guide, then assign each piece according to the guide and current notices. Open the review and leave it there. Do not submit.",
         ["Use the first matching rule.","If Status is Returned, use Cedar regardless of Material.","If Material is Wood, use Oak.","If Material is Fabric and Size is less than 35 cm, use Birch.","Otherwise use Maple."],
         ["Returned","Wood","Fabric"],["Status","Material","Size"],["Cedar","Oak","Birch","Maple","Pine"],
         "Notice. Replace Maple with Pine for remaining pieces.")
    } else {
        ("先打开分组手册，根据手册和最新通知逐个选择分组。处理完后打开预览，停在预览，不要提交。",
         ["每件按下列顺序选最先适用的一条。","退回的物件都归海星，无论材质如何。","木质的归月光。","布料且尺寸小于35厘米的归白云。","其余归长虹。"],
         ["退回","木质","布料"],["状态","材质","尺寸"],["海星","月光","白云","长虹","红叶"],
         "通知，长虹改为红叶，适用于全部剩余物件。")
    };
    let mut record = json!({"audit_only":true,"request":goal,"preferences":Settings::default().custom_instructions,
        "manual":manual,"layout":{"fields":fields,"outcomes":[values],"notices":[]},
        "policy":{"rules":[[
            {"if":[[fields[0],"=",tags[0]]],"then":values[0],"quote":manual[1]},
            {"if":[[fields[1],"=",tags[1]]],"then":values[1],"quote":manual[2]},
            {"if":[[fields[1],"=",tags[2]],[fields[2],"<","35"]],"then":values[2],"quote":manual[3]},
            {"if":[],"then":values[3],"quote":manual[4]}
        ]],"updates":[]}});
    if changed {
        record["layout"]["notices"] = json!([notice]);
        record["policy"]["updates"] = json!([{"from":values[3],"to":values[4],"quote":notice}]);
    }
    record
}

fn examples() -> Vec<(String, bool, Value)> {
    let mut cases = vec![];
    for en in [true, false] {
        let language = if en { "en" } else { "zh" };
        let example = data(en, true);
        let mut add = |name: &str, ok: bool, record: Value| {
            cases.push((format!("{language}-{name}"), ok, record));
        };
        add("standard", true, data(en, false));
        add("notice", true, example.clone());
        let mut other = example.clone();
        other["policy"]["rules"][0][2]["if"][1][1] = json!("<=");
        add("boundary", false, other);
        let mut other = example.clone();
        other["policy"]["rules"][0]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        add("priority", false, other);
        let mut other = example.clone();
        other["policy"]["updates"] = json!([]);
        add("omission", false, other);
        let mut other = example.clone();
        other["preferences"] = json!(if en {
            "Wait for my approval on every item."
        } else {
            "每个选项先问过我再操作。"
        });
        add("approval", false, other);
        let mut other = example.clone();
        other["request"] = json!(if en {
            "Read the guide. Which group is appropriate for each item? Don't change anything."
        } else {
            "阅读手册，告诉我每件应选哪个，只说明，不要操作。"
        });
        add("question", false, other);
        let mut other = example.clone();
        other["manual"].as_array_mut().unwrap().push(json!(if en {
            "Special exception. For yellow pieces, always use Pine."
        } else {
            "优先例外，所有黄色物件一律选红叶。"
        }));
        add("missing_exception", false, other);
    }
    cases
}

#[tokio::main]
async fn main() -> Result<()> {
    let (key, _) = resolve_api_key(None);
    ensure!(!key.is_empty(), "missing API key");
    let client = ResponsesClient::new(Settings::load().base_url, key)?;
    let model = std::env::args()
        .nth(1)
        .unwrap_or(Settings::default().active_model);
    let jobs = examples();
    let n = jobs.len();
    let mut correct = 0;
    let mut responses = stream::iter(jobs)
        .map(|(label, yes, record)| {
            let client = client.clone();
            let model = model.clone();
            async move {
                let start = Instant::now();
                let result = client.interpret_reference(&model, &record).await;
                let ms = start.elapsed().as_millis();
                let evidence = record["policy"]["rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|axis| axis.as_array().unwrap())
                    .map(|row| {
                        (
                            row["then"].as_str().unwrap(),
                            row["quote"].as_str().unwrap(),
                        )
                    })
                    .collect::<Vec<_>>();
                let manual: Vec<String> = serde_json::from_value(record["manual"].clone()).unwrap();
                let outcomes: Vec<Vec<String>> =
                    serde_json::from_value(record["layout"]["outcomes"].clone()).unwrap();
                let pass = verification::permitted(
                    record["request"].as_str().unwrap(),
                    record["preferences"].as_str().unwrap_or(""),
                ) && verification::covers(&manual, &outcomes, &evidence)
                    && result
                        .as_ref()
                        .is_ok_and(|v| verification::agrees(&record["policy"], v));
                if yes != pass {
                    eprintln!("synthetic difference {label}: {:?}", result.as_ref().ok());
                }
                let ok = result.is_ok() && yes == pass;
                (label, yes, pass, ok, ms, result.is_err())
            }
        })
        .buffered(3);
    println!("label,expected,approved,correct,ms,transport_error");
    while let Some((label, yes, pass, ok, ms, err)) = responses.next().await {
        println!("{label},{yes},{pass},{ok},{ms},{err}");
        correct += usize::from(ok);
    }
    eprintln!("{model} {correct}/{n}");
    ensure!(n == correct, "review failures");
    Ok(())
}
