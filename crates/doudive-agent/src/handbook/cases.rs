//! Cases with new vocabularies, not values from the live benchmarks.
use super::{criteria::Criteria, layout::Record, *};
use doudive_macos_sys::ReadableElement;
use serde_json::{json, Value};

fn control(role: &str, title: &str, cx: i32, cy: i32) -> ReadableElement {
    ReadableElement {
        occluded: false,
        id: format!("e{cx}-{cy}"),
        role: role.into(),
        title: title.into(),
        value: String::new(),
        focused: false,
        enabled: true,
        checked: None,
        cx,
        cy,
        x1: cx - 40,
        y1: cy - 10,
        x2: cx + 40,
        y2: cy + 10,
    }
}
pub(super) fn scene() -> AxSnapshot {
    AxSnapshot {
        app_pid: 8,
        app_name: "Example".into(),
        incomplete: false,
        elapsed_ms: 0.0,
        document: None,
        web: Some(doudive_macos_sys::WebPage {
            title: "".into(),
            origin: "".into(),
            in_dialog: false,
            bounds: [0, 110, 1000, 990],
        }),
        elements: vec![
            control("AXStaticText", "Folder", 290, 218),
            control("AXStaticText", "Weight", 410, 218),
            control("AXStaticText", "Label", 530, 218),
            control("AXStaticText", "Rose", 290, 239),
            control("AXStaticText", "25 kg", 410, 239),
            control("AXStaticText", "Fresh", 530, 239),
            control("AXButton", "Cerise", 100, 482),
            control("AXButton", "Pear", 225, 482),
            control("AXButton", "Leaf", 350, 482),
            control("AXButton", "Wood", 475, 482),
        ],
    }
}
fn source() -> (Vec<String>, Value) {
    let notes = [
        "If Label is Fresh use Pear.",
        "If Folder is Rose and Weight is at most 25 kg use Leaf.",
        "Otherwise use Wood.",
    ]
    .map(str::to_owned);
    let p = json!({"rules":[[
        {"if":[["Label","=","Fresh"]],"then":"Pear","quote":notes[0]},
        {"if":[["Folder","=","Rose"],["Weight","<=",25]],"then":"Leaf","quote":notes[1]},
        {"if":[],"then":"Wood","quote":notes[2]}
    ]],"updates":[]});
    (notes.to_vec(), p)
}

#[test]
fn read_the_order_in_the_manual_not_the_buttons() {
    let mut screen = scene();
    screen.elements.reverse();
    let mut row = Record::read(&screen).unwrap();
    assert_eq!(row.values["Label"], "Fresh");
    let (lines, j) = source();
    let c = Criteria::read(j, &row.shape).unwrap();
    assert!(c.validate(&row.shape, &lines));
    let result = |c: &Criteria, r: &Record| c.pick(r).map(|(i, _)| r.buttons[i].1.title.clone());
    assert_eq!(result(&c, &row).as_deref(), Some("Pear"));
    row.values.insert("Label".into(), "Sealed".into());
    assert_eq!(result(&c, &row).as_deref(), Some("Leaf"));
    row.values.insert("Weight".into(), "25.001 kg".into());
    assert_eq!(result(&c, &row).as_deref(), Some("Wood"));
    for wrong in [
        "25 lb",
        "2,500 kg",
        "25-27 kg",
        "25 kg ± 3",
        "25 k",
        "25.0001 kg",
        "1e20 kg",
        "未知",
    ] {
        row.values.insert("Weight".into(), wrong.into());
        assert_eq!(result(&c, &row), None, "{wrong}");
    }
}
#[test]
fn require_evidence_and_do_not_flip_directions() {
    let mut row = Record::read(&scene()).unwrap();
    let (lines, policy) = source();
    let c = Criteria::read(policy.clone(), &row.shape).unwrap();
    let change = "Replace Pear with Cerise.";
    row.shape.notices = vec![format!("Update. {change}")];
    assert!(!c.validate(&row.shape, &lines));
    let apply = |from: &str, to: &str| {
        c.revised(json!({"updates":[{"from":from,"to":to,"quote":change}]}))
            .unwrap()
    };
    let d = apply("Pear", "Cerise");
    assert!(d.validate(&row.shape, &lines));
    assert_eq!(row.buttons[d.pick(&row).unwrap().0].1.title, "Cerise");
    assert!(!apply("Cerise", "Pear").validate(&row.shape, &lines));
    for stale in [
        "If fragile, replace Pear with Cerise.",
        "Do not replace Pear with Cerise.",
        "Replace Wood with Cerise.",
    ] {
        row.shape.notices = vec![stale.into()];
        assert!(!d.validate(&row.shape, &lines), "{stale}");
    }
    row.shape.notices.clear();
    assert!(!d.validate(&row.shape, &lines));
    assert!(c.revised(policy.clone()).is_none());
    for bad in [
        json!(["Weight", "<", 25]),
        json!(["Weight", "<=", 125]),
        json!(["Weight", ">=", 25]),
        json!(["Folder", "!=", "Rose"]),
        json!(["Missing", "=", "Fresh"]),
    ] {
        let mut j = policy.clone();
        j["rules"][0][1]["if"][1] = bad.clone();
        assert!(
            !Criteria::read(j, &row.shape)
                .unwrap()
                .validate(&row.shape, &lines),
            "{bad}"
        );
    }
    let mut j = policy;
    j["rules"][0][0]["then"] = json!("Wood");
    assert!(!Criteria::read(j, &row.shape)
        .unwrap()
        .validate(&row.shape, &lines));
}
#[test]
fn reject_incomplete_or_inconsistent_buttons_and_fields() {
    let mut s = scene();
    s.elements[5].cx += 38;
    s.elements[5].x1 += 38;
    s.elements[5].x2 += 38;
    assert!(Record::read(&s).is_none());
    let mut s = scene();
    s.elements[2].title = "Folder".into();
    assert!(Record::read(&s).is_none());
    let mut s = scene();
    s.elements[8].title = "Wood".into();
    assert!(Record::read(&s).is_none());
    let mut s = scene();
    s.elements.push(control("AXTextArea", "", 320, 440));
    assert!(Record::read(&s).is_none());
    let mut s = scene();
    s.web.as_mut().unwrap().in_dialog = true;
    assert!(Record::read(&s).is_none());
}

#[test]
fn normalize_structurally_equivalent_lists_only() {
    let row = Record::read(&scene()).unwrap();
    let (lines, j) = source();
    let rules = j["rules"][0].clone();
    for equivalent in [
        rules.clone(),
        json!([[rules.clone()]]),
        json!([[[rules[0]], [rules[1]], [rules[2]]]]),
    ] {
        let p = Criteria::read(json!({"rules":equivalent,"updates":[]}), &row.shape).unwrap();
        assert!(p.validate(&row.shape, &lines));
    }
    assert!(Criteria::read(
        json!({"rules":[[rules.clone(),rules]],"updates":[]}),
        &row.shape
    )
    .is_none());
    assert!(Criteria::read(
        json!({"rules":j["rules"],"updates":[],"action":"click"}),
        &row.shape
    )
    .is_none());
}

#[test]
fn an_unlabelled_warning_or_disabled_control_breaks_a_sequence() {
    let mut s = scene();
    s.elements
        .push(control("AXStaticText", "0 of 4 checked", 760, 138));
    s.elements
        .push(control("AXStaticText", "Record 1", 306, 152));
    let a = Record::read(&s).unwrap();
    s.elements[3].title = "Violet".into();
    s.elements[10].title = "1 of 4 checked".into();
    s.elements[11].title = "Record 2".into();
    let b = Record::read(&s).unwrap();
    assert!(sequence::consistent(&a, &b));
    s.elements.push(control(
        "AXStaticText",
        "Ask supervisor before continuing",
        500,
        620,
    ));
    assert!(!sequence::consistent(&a, &Record::read(&s).unwrap()));
    s.elements.pop();
    s.elements[10].title = "1 of 4 checked with restrictions".into();
    assert!(!sequence::consistent(&a, &Record::read(&s).unwrap()));
    s.elements[10].title = "1 of 4 checked".into();
    s.elements[6].enabled = false;
    assert!(!sequence::consistent(&a, &Record::read(&s).unwrap()));
}

#[test]
fn a_heading_cannot_be_clicked_like_the_previous_button() {
    let mut s = scene();
    let a = AgentAction::Click {
        x: 380.,
        y: 460.,
        target: "Routing policy".into(),
    };
    let reference = Advice {
        reading: true,
        ..Default::default()
    };
    s.elements
        .push(control("AXStaticText", "Routing policy", 418, 260));
    assert!(reference.conflicts(&a, Some(&s)));
    s.elements
        .push(control("AXButton", "Routing policy", 380, 460));
    assert!(!reference.conflicts(&a, Some(&s)));
}

#[test]
fn first_match_and_unquoted_exception_are_not_optional() {
    let (mut lines, data) = source();
    let row = Record::read(&scene()).unwrap();
    let valid = Criteria::read(data.clone(), &row.shape).unwrap();
    lines.insert(0, "Use the first applicable rule.".into());
    assert!(valid.validate(&row.shape, &lines));
    let mut swapped = data;
    swapped["rules"][0].as_array_mut().unwrap().swap(0, 1);
    assert!(!Criteria::read(swapped, &row.shape)
        .unwrap()
        .validate(&row.shape, &lines));
    lines.push("Exception. If Folder is Violet, use Wood.".into());
    assert!(!valid.validate(&row.shape, &lines));
}
