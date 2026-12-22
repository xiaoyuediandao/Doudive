//! Plan validation includes an in-memory preview of the complete DOCX.
//! Publication never runs inside the retry path.
use super::*;

fn validate(raw: Value, docs: &[Document], goal: &str, input: &Value) -> Result<Plan> {
    let mut plan: Plan =
        serde_json::from_value(raw).context("编辑计划未遵守约定的 JSON 格式，未写入")?;
    ensure!(
        (1..=32).contains(&plan.edits.len()),
        "缺少操作或超出单次编辑范围，未写入"
    );
    constraints::bind_move(&compact(goal), &mut plan);
    check_plan(&plan, docs, goal, input)?;
    Ok(plan)
}

/// No rejected text, untrusted keys or extra paragraphs cross this boundary.
/// Only static validation diagnostics and the original, already scoped data.
fn repair(input: &mut Value, settings: &Settings, error: &anyhow::Error) -> bool {
    if !settings.allows_recovery_model() || input.get("validation_error").is_some() {
        return false;
    }
    input["validation_error"] = Value::String(error.to_string());
    true
}

impl Execution {
    pub(super) async fn checked_word_revision(
        &self,
        client: &ResponsesClient,
        settings: &Settings,
        docs: &Arc<Vec<Document>>,
        goal: &str,
        mut input: Value,
        pid: i32,
    ) -> Result<Revision> {
        let mut model = settings.effective_action_model();
        loop {
            self.check()?;
            let raw = client
                .edit_plan(model, settings.model_speed, RULES, &input)
                .await?;
            self.check()?;
            let trial = match validate(raw, docs, goal, &input) {
                Ok(plan) => preview(docs.clone(), plan).await.context(
                    "无法生成完整修订稿，请核对原文匹配、段号、动作顺序和实际改动，未写入",
                ),
                Err(reason) => Err(reason),
            };
            self.check()?;
            match trial {
                Ok(revision) => return Ok(revision),
                Err(error) => {
                    if !repair(&mut input, settings, &error) {
                        return Err(error);
                    }
                    ensure!(
                        bridge::frontmost_app_info().is_some_and(|v| v.0 == pid),
                        "编辑期间 Word 窗口已切换"
                    );
                    let originals = docs.clone();
                    let task = goal.to_owned();
                    tokio::task::spawn_blocking(move || -> Result<()> {
                        confirm_open(pid, &originals, &task)?;
                        originals.iter().try_for_each(Document::unchanged)
                    })
                    .await??;
                    #[cfg(feature = "desktop-check")]
                    eprintln!("WORD rejected before write reason={error}");
                    bridge::set_status(PillStatusCode::Thinking, "核对修改范围");
                    model = doudive_config::RECOVERY_MODEL;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_rejected_draft_never_becomes_input_or_authority() {
        let mut settings = Settings {
            operating_mode: OperatingMode::Live,
            model_speed: ModelSpeed::Fastest,
            enable_session_cache: false,
            adaptive_recovery: true,
            ..Default::default()
        };
        let clean = json!({"goal":"revise","documents":[]});
        let mut input = clean.clone();
        let rejection = validate(
            json!({"edits":["UNTRUSTED"],"target":"???","UNTRUSTED":true}),
            &[],
            "",
            &input,
        )
        .unwrap_err();
        settings.adaptive_recovery = false;
        assert!(!repair(&mut input, &settings, &rejection));
        assert_eq!(input, clean);
        settings.adaptive_recovery = true;
        assert!(repair(&mut input, &settings, &rejection));
        assert!(!input.to_string().contains("UNTRUSTED"));
        assert!(!repair(&mut input, &settings, &rejection));
        assert!(validate(json!({"edits":[],"target":"d1"}), &[], "", &input).is_err());
        input.as_object_mut().unwrap().remove("validation_error");
        assert_eq!(input, clean);
    }
}
