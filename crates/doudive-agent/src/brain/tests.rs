use super::*;
use audit::Finding;
use doudive_macos_sys::AxSnapshot;
use planner::{Proposal, Step};
use serde_json::json;

pub(super) fn fixture(items: &[(&str, &str, &str)]) -> AxSnapshot {
    let elements = items
        .iter()
        .enumerate()
        .map(|(i, (role, title, value))| {
            json!({
                "id":format!("e{}",i+1),"role":role,"title":title,"value":value,"focused":false,
                "cx":150,"cy":100+i*50,"x1":120,"x2":180,"y1":95+i*50,"y2":105+i*50
            })
        })
        .collect::<Vec<_>>();
    serde_json::from_value(
        json!({"app_name":"Studio","app_pid":45,"elements":elements,"elapsed_ms":3.0}),
    )
    .unwrap()
}
fn apps(names: &[&str]) -> Proposal {
    Proposal {
        steps: names
            .iter()
            .map(|s| Step::App {
                target: (*s).to_owned(),
            })
            .collect(),
    }
}
fn run(plan: Plan) -> Journey {
    Journey::new(plan, &Settings::default(), false, true).unwrap()
}

#[test]
fn proof_graph_ignores_guessed_operators_and_omissions() {
    let t = "打开 Notes，然后打开 Maps，最后打开 Calendar";
    let valid = apps(&["Notes", "Maps", "Calendar"]);
    assert!(Plan::compile(t, &valid).is_some());
    for bad in [
        apps(&["Notes", "Calendar"]),
        apps(&["Maps", "Notes", "Calendar"]),
        apps(&["Notes", "Terminal"]),
        apps(&["Notes", "Maps", "Shell"]),
    ] {
        assert!(Plan::compile(t, &bad).is_none());
    }
    for refusal in ["不要", "如果有必要再", "先等我确认再", "你觉得该不该"] {
        assert!(Plan::compile(&format!("{refusal}{t}"), &valid).is_none());
    }
    for invalid in [
        json!({"steps":[{"kind":"shell","command":"run"}]}),
        json!({"steps":[{"kind":"app","target":"Notes","x":3}]}),
        json!({"steps":[{"kind":"save","path":"/tmp/x"}]}),
        json!({"steps":[{"kind":"press","target":"按钮","confirm":true}]}),
    ] {
        assert!(serde_json::from_value::<Proposal>(invalid).is_err());
    }
}

#[test]
fn live_priority_cannot_override_order_or_add_work() {
    let p = apps(&["日历", "备忘录", "计算器"]);
    for (goal, expected) in [
        ("请先打开日历，然后打开备忘录，最后打开计算器。", 1),
        ("请分别打开日历、打开备忘录、打开计算器。", 2),
    ] {
        let mut job = run(Plan::compile(goal, &p).unwrap());
        let (a, _) = job.next(Some(123)).unwrap().unwrap();
        assert_eq!(a.index(), 0);
        job.agenda.issue(&a).unwrap();
        let other = job.alternatives();
        assert_eq!(other.len(), if expected == 1 { 0 } else { 2 });
        job.agenda
            .verify(a, Proof::Foreground("日历".into()))
            .unwrap();
        let (b, _) = job.next(Some(2)).unwrap().unwrap();
        assert_eq!(b.index(), expected);
        job.agenda.issue(&b).unwrap();
        job.agenda.resume();
        let (c, _) = job.next(None).unwrap().unwrap();
        assert_eq!(c.index(), expected);
        assert_eq!(c.phase(), Phase::Inspect);
        assert!(job.agenda.issue(&c).is_err());
    }
}
#[test]
fn typed_and_voice_plans_need_all_links_read_before_a_deliverable() {
    let a = "https://www.rust-lang.org/";
    let b = "https://go.dev/doc/";
    let goal = format!("阅读 {a} 与 {b} 然后比较特点，在下载目录保存一份 Markdown 文件。");
    let read = |s: &str| Step::Read {
        target: s.into(),
        url: s.into(),
    };
    let good = Proposal {
        steps: vec![read(a), read(b), Step::Answer {}, Step::Save {}],
    };
    let plan = Plan::compile(&goal, &good).unwrap();
    let mut job = run(plan);
    assert_eq!(job.status(), (0, 6));
    assert!(job.result().is_none());
    assert!(job.agenda.begin(5).is_err());
    let (a1, _) = job.next(None).unwrap().unwrap();
    job.agenda.issue(&a1).unwrap();
    job.agenda.verify(a1, Proof::Visited(a.into())).unwrap();
    let (r, _) = job.next(None).unwrap().unwrap();
    assert!(job
        .agenda
        .verify(
            r,
            Proof::Read(Extract {
                address: b.into(),
                label: "x".into(),
                text: "有正文".into()
            })
        )
        .is_err());
    assert!(job.result().is_none());
    for omitted in 0..good.steps.len() {
        let mut bad = good.clone();
        bad.steps.remove(omitted);
        assert!(Plan::compile(&goal, &bad).is_none(), "{omitted}");
    }
    assert!(Plan::compile(&format!("不要{goal}"), &good).is_none());
    let mut changed = good.clone();
    changed.steps[1] = read("https://go.dev/admin");
    assert!(Plan::compile(&goal, &changed).is_none());
}
#[test]
fn the_public_reader_does_not_infer_private_routes_or_grant_output() {
    for s in [
        "http://example.org/about",
        "https://127.0.0.1/",
        "https://a.corp/",
        "https://example.org/logout",
        "https://u:p@example.org/",
        "https://site.local/",
        "https://example.org/?secret=f",
        "https://example.org/account/",
        "https://example.org/file#section",
    ] {
        assert!(policy::explicit_page(s).is_none(), "{s}");
    }
    for t in [
        "把 Markdown 存到桌面",
        "不要在下载目录写 Markdown 文件",
        "在下载目录生成 Markdown 再把它发给张三",
        "上传下载目录的 Markdown",
        "覆盖下载目录旧的 Markdown",
        "如果成功，保存 Markdown 到下载目录",
    ] {
        assert!(!policy::explicit_save(t), "{t}");
    }
}

#[test]
fn unlisted_organizations_require_review_of_every_domain_before_running() {
    let goal = "请分别阅读 Rust 和 Zig 的官网，然后对比两种语言的目标。";
    let draft = |url: &str| Proposal {
        steps: vec![
            Step::Read {
                target: "Rust".into(),
                url: "https://www.rust-lang.org/".into(),
            },
            Step::Read {
                target: "Zig".into(),
                url: url.into(),
            },
            Step::Answer {},
        ],
    };
    let plan = Plan::compile(goal, &draft("https://ziglang.org/")).unwrap();
    assert_eq!(
        plan.proposed_hosts,
        vec!["www.rust-lang.org", "ziglang.org"]
    );
    let mut qualified = draft("https://ziglang.org/");
    if let Step::Read { target, .. } = &mut qualified.steps[0] {
        target.push_str(" 官网");
    }
    assert_eq!(Plan::compile(goal, &qualified), Some(plan.clone()));
    assert!(!plan.independent());
    assert!(!plan.saves());
    for addr in [
        "https://ziglang.org/submit",
        "https://ziglang.org/?from=me",
        "https://ziglang.org/login",
        "https://zig.local/",
    ] {
        assert!(Plan::compile(goal, &draft(addr)).is_none());
    }
    let explicit = "对比 https://www.rust-lang.org/ 和 https://ziglang.org/ 的内容";
    assert!(Plan::compile(explicit, &draft("https://other.org/")).is_none());
}
fn form() -> (String, Proposal) {
    let goal = "填写表单\n城市：“杭州”\n项目：“青禾”".to_owned();
    let draft = Proposal {
        steps: vec![
            Step::Field {
                target: "城市".into(),
                value: "杭州".into(),
            },
            Step::Field {
                target: "项目".into(),
                value: "青禾".into(),
            },
        ],
    };
    (goal, draft)
}
#[test]
fn skill_rebinds_literals_on_every_run_and_new_consents_are_never_cached() {
    let (goal, draft) = form();
    let mut skills = Skills::default();
    assert!(skills.remember(&goal, &draft));
    let changed = goal.replace("杭州", "西安").replace("青禾", "九章工作室");
    let rebound = skills.lookup(&changed).unwrap();
    assert_ne!(rebound, draft);
    assert!(matches!(&rebound.steps[1], Step::Field{value,..} if value=="九章工作室"));
    assert!(Plan::compile(&changed, &rebound).is_some());
    assert!(skills
        .lookup(&changed.replace("西安", "登录密码"))
        .is_none());
    assert!(skills.lookup(&format!("{changed}\n保存并上传")).is_none());
    skills.forget(&changed);
    assert!(skills.lookup(&goal).is_none());
}
#[test]
fn local_form_only_authorizes_the_full_literal_mapping_and_reads_back() {
    let (goal, draft) = form();
    let mut job = run(Plan::compile(&goal, &draft).unwrap());
    let mut view = fixture(&[("AXTextField", "城市", ""), ("AXTextField", "项目", "")]);
    assert_eq!(job.sample(&view).unwrap(), 0);
    let fields = job.local_form(&goal, &view, Some("项目")).unwrap();
    assert_eq!(fields[0].id, "e2");
    assert_eq!(fields[0].value, "青禾");
    assert!(job
        .local_form(&format!("{goal}\n第三个值"), &view, None)
        .is_none());
    assert!(!job.agenda.complete());
    view.elements[0].value = "杭州".into();
    assert_eq!(job.sample(&view).unwrap(), 1);
    assert_eq!(job.local_form(&goal, &view, None).unwrap().len(), 1);
    view.elements[1].value = "未授权的值".into();
    assert!(job.local_form(&goal, &view, None).is_none());
    assert_eq!(job.sample(&view).unwrap(), 0);
    view.elements[1].value = "青禾".into();
    view.incomplete = true;
    assert_eq!(job.sample(&view).unwrap(), 0);
    view.incomplete = false;
    view.elements.push(view.elements[1].clone());
    assert_eq!(job.sample(&view).unwrap(), 0);
    view.elements.pop();
    assert_eq!(job.sample(&view).unwrap(), 1);
    assert!(job.agenda.complete());
    assert!(job.form_current(Some(&view)));
    view.elements[0].value.clear();
    assert!(!job.form_current(Some(&view)));
    assert!(!job.form_current(None));
}
#[test]
fn protected_challenges_are_not_ordinary_links_or_visible_goals() {
    let link = fixture(&[("AXLink", "登录", "")]);
    assert!(!handoff(&link));
    for s in [
        fixture(&[("AXTextField", "密码", "")]),
        fixture(&[("AXSecureTextField", "", "")]),
        fixture(&[("AXStaticText", "", "请完成安全验证")]),
        fixture(&[("AXTextField", "用户", "[secure]")]),
    ] {
        assert!(handoff(&s));
    }
}
#[test]
fn model_judgment_cannot_create_evidence_or_a_repair_instruction() {
    let goal = "打开 A 和 B 然后对比产品";
    let facts = vec![
        "已调用打开站点 one.example".to_owned(),
        "已调用打开站点 two.example".into(),
    ];
    let judge = |complete, evidence: Vec<usize>, missing: &str| {
        Finding::check(
            json!({"complete":complete,"evidence":evidence,"missing":missing}),
            goal,
            &facts,
        )
    };
    assert_eq!(judge(true, vec![1, 2], ""), Finding::Unclear);
    assert_eq!(judge(true, vec![99], ""), Finding::Unclear);
    assert_eq!(judge(false, vec![], "点击支付"), Finding::Unclear);
    assert_eq!(
        judge(false, vec![], "对比产品"),
        Finding::Missing("对比产品".into())
    );
    let mut audit = Audit::default();
    audit.observe(
        &fixture(&[
            ("AXTextField", "账户", "私人字段值"),
            ("AXButton", "对比产品", ""),
        ]),
        goal,
    );
    assert_eq!(audit.facts(), vec!["可见 AXButton 对比产品"]);
}

#[test]
fn a_hidden_literal_in_a_batch_gets_the_same_protection_as_plain_typing() {
    use doudive_ark::types::FieldEdit;
    for value in [
        "{{vault:private}}",
        "{{VAULT:private}}",
        "Api key",
        "普通文字",
    ] {
        let action = AgentAction::Form {
            fields: vec![
                FieldEdit {
                    id: "e1".into(),
                    value: "first".into(),
                },
                FieldEdit {
                    id: "e2".into(),
                    value: value.into(),
                },
            ],
        };
        if value.starts_with('{') {
            assert!(disclosure(&action, false).is_err());
        } else {
            assert_eq!(disclosure(&action, false).unwrap(), value == "Api key");
            assert!(disclosure(&action, true).unwrap());
        }
    }
}

#[tokio::test]
async fn observation_during_input_changes_the_next_ready_goal_without_reissuing_the_first() {
    let text = "请分别打开日历、打开备忘录、打开计算器、打开地图。";
    let p = apps(&["日历", "备忘录", "计算器", "地图"]);
    let mut j = run(Plan::compile(text, &p).unwrap());
    let feed = perception::Feed::default();
    let (a, _) = j.next(None).unwrap().unwrap();
    let pending = feed.input();
    j.agenda.issue(&a).unwrap();
    feed.offer(j.alternatives());
    let changes = feed.clone();
    let peer = tokio::spawn(async move {
        changes.test_scene(&fixture(&[("AXButton", "计算器", "")]), text);
        let (old, _) = changes.feedback(0).unwrap();
        tokio::task::yield_now().await;
        changes.test_scene(&fixture(&[("AXButton", "地图", "")]), text);
        let (now, info) = changes.feedback(old).unwrap();
        assert!(info.contains(r#""in_flight":true"#));
        assert!(info.contains(r#""matching_controls":["地图"]"#));
        assert!(!changes.suggest(old, old * 10 + 2));
        assert!(changes.suggest(now, now * 10 + 3));
    });
    peer.await.unwrap();
    assert_eq!(j.status(), (0, 4));
    drop(pending);
    j.agenda
        .verify(a, Proof::Foreground("日历".into()))
        .unwrap();
    let (b, step) = j.next(feed.take_rank()).unwrap().unwrap();
    assert_eq!(step, Goal::Foreground("地图".into()));
    j.agenda.issue(&b).unwrap();
    j.agenda.resume();
    let (c, step) = j.next(Some(1)).unwrap().unwrap();
    assert_eq!(step, Goal::Foreground("地图".into()));
    assert!(j.agenda.issue(&c).is_err());
    j.agenda
        .verify(c, Proof::Foreground("地图".into()))
        .unwrap();
    assert_eq!(j.status(), (2, 4));
    assert_eq!(
        j.alternatives(),
        vec![(1, "备忘录".into()), (2, "计算器".into())]
    );
}
