use super::*;
fn item(key: u64, id: &str, label: &str, value: Option<&str>) -> Control {
    Control {
        key,
        id: id.into(),
        label: label.into(),
        kind: if value.is_some() {
            Kind::Editor
        } else {
            Kind::Press
        },
        enabled: true,
        value: value.map(Into::into),
    }
}
fn frame(version: u64, controls: Vec<Control>) -> Observation {
    Observation { version, controls }
}
fn set(target: &str, value: &str) -> Step {
    Step {
        target: target.into(),
        value: Some(value.into()),
    }
}
fn press(target: &str) -> Step {
    Step {
        target: target.into(),
        value: None,
    }
}
fn plan(steps: Vec<Step>) -> Plan {
    Plan { steps }
}

#[test]
fn permutations_and_id_reuse_cannot_retarget_a_commit() {
    // Permute the AX walk and reuse a former id for an unrelated control.
    // These labels, ids and values are arbitrary. Identity is the sole join.
    for n in 2..=Plan::LIMIT {
        let mut nodes = (1..n)
            .map(|i| item(i as u64, &format!("e{i}"), "δ", Some("old")))
            .collect::<Vec<_>>();
        nodes.push(item(n as u64, "e0", "?", None));
        let mut steps = (1..n)
            .map(|i| set(&format!("e{i}"), &format!("{i}")))
            .collect::<Vec<_>>();
        steps.push(press("e0"));
        let program = plan(steps.clone());
        let old = frame(31, nodes.clone());
        for shift in 0..n {
            nodes.rotate_left(shift);
            for (i, c) in nodes.iter_mut().enumerate() {
                c.id = format!("e{i}");
                if c.kind == Kind::Editor {
                    c.value = Some(c.key.to_string())
                }
            }
            let new = frame(32, nodes.clone());
            let mut cursor = program.bind("", &old).unwrap();
            assert_eq!(
                cursor.decide(&old, false),
                Ok(Decision::Dispatch(Command::Set(steps[..n - 1].to_vec())))
            );
            cursor.receipt(Delivery::Issued).unwrap();
            assert_eq!(cursor.decide(&old, true), Ok(Decision::Observe));
            let expected = nodes.iter().find(|c| c.key == n as u64).unwrap();
            assert_eq!(
                cursor.decide(&new, true),
                Ok(Decision::Dispatch(Command::Press(expected.id.clone())))
            );
            cursor.receipt(Delivery::Issued).unwrap();
            assert_eq!(cursor.decide(&new, true), Ok(Decision::Observe));
            assert_eq!(
                cursor.decide(&frame(33, nodes.clone()), false),
                Ok(Decision::Observe)
            );
            assert_eq!(
                cursor.decide(&frame(34, nodes.clone()), true),
                Ok(Decision::Exhausted)
            );
            assert_eq!(cursor.observed(), n);
            assert_eq!(cursor.issued(), 2);
            for k in 0..n {
                let mut cursor = program.bind("", &old).unwrap();
                cursor.decide(&old, false).unwrap();
                cursor.receipt(Delivery::Issued).unwrap();
                let mut fake = nodes.clone();
                fake[k].key += 100;
                assert_eq!(cursor.decide(&frame(32, fake), true), Err(Fault::Changed));
                assert_eq!(cursor.decide(&new, true), Err(Fault::Retired));
            }
        }
    }
}

#[test]
fn names_never_grant_open_ended_authority() {
    let v = frame(9, vec![item(1, "e3", "◊", None)]);
    let p = plan(vec![press("e3"), press("αβ")]);
    assert!(p.bind("other", &v).is_err());
    assert!(p
        .bind(
            "αβ",
            &frame(
                9,
                vec![item(1, "e3", "◊", None), item(12, "e4", "αβ", None)]
            )
        )
        .is_err());
    let init = || {
        let mut c = p.bind("αβ", &v).unwrap();
        c.decide(&v, false).unwrap();
        c.receipt(Delivery::Issued).unwrap();
        c
    };
    let mut good = init();
    let sample = |s, id| frame(s, vec![item(id, "e1", "αβ", None)]);
    assert_eq!(good.decide(&sample(10, 4), true), Ok(Decision::Observe));
    assert_eq!(good.decide(&sample(10, 4), true), Ok(Decision::Observe));
    assert_eq!(
        good.decide(&sample(11, 4), true),
        Ok(Decision::Dispatch(Command::Press("e1".into())))
    );
    let mut swap = init();
    swap.decide(&sample(10, 4), true).unwrap();
    assert_eq!(swap.decide(&sample(11, 2), true), Err(Fault::Changed));
    let mut dup = init();
    assert_eq!(
        dup.decide(
            &frame(
                11,
                vec![item(4, "e1", "αβ", None), item(7, "e2", "αβ", None)]
            ),
            true
        ),
        Err(Fault::Ambiguous)
    );
}

#[test]
fn reject_whole_invalid_program_and_never_replay_an_uncertain_prefix() {
    let v = frame(
        1,
        vec![item(1, "e3", "a", Some("")), item(2, "e2", "b", None)],
    );
    for steps in [
        vec![set("e3", "1"), set("e2", "2")],
        vec![set("e3", "x"), press("e3")],
        vec![press("e2"), set("e3", "x")],
        vec![set("e3", "1"), press("e7")],
    ] {
        assert!(plan(steps).bind("e3 x", &v).is_err())
    }
    for outcome in [Delivery::Rejected, Delivery::Uncertain] {
        let mut c = plan(vec![set("e3", "1"), press("e2")])
            .bind("", &v)
            .unwrap();
        c.decide(&v, false).unwrap();
        c.receipt(outcome).unwrap();
        assert_eq!(c.decide(&v, false), Err(Fault::Retired));
    }
    assert!(
        serde_json::from_str::<Plan>(r#"{"steps":[{"target":"e2","keys":"return"}]}"#).is_err()
    );
}

#[test]
fn readback_requires_a_known_target_and_exact_value_not_a_new_frame() {
    let v = frame(
        1,
        vec![item(1, "e3", "a", Some("")), item(2, "e2", "b", None)],
    );
    let mut c = plan(vec![set("e3", " 1 "), press("e2")])
        .bind("", &v)
        .unwrap();
    c.decide(&v, false).unwrap();
    c.receipt(Delivery::Issued).unwrap();
    let mut next = frame(2, v.controls.clone());
    assert_eq!(c.decide(&next, true), Ok(Decision::Observe));
    next.version += 1;
    next.controls[0].value = Some("1".into());
    assert_eq!(c.decide(&next, true), Err(Fault::Changed));
}

#[test]
fn explicitly_ordered_buttons_keep_identity_when_the_layout_moves() {
    let controls = vec![
        item(1, "e3", "m1", None),
        item(2, "e4", "m2", None),
        item(3, "e7", "m3", None),
    ];
    let ordered = plan(vec![press("e3"), press("e4"), press("e7")]);
    let before = frame(10, controls.clone());
    for invalid in ["m1,m3", "m1, m3, m2", "e3,e4,e7", ""] {
        assert!(ordered.bind(invalid, &before).is_err());
    }
    for replace in [true, false] {
        let mut p = ordered.bind("m1 m2 m3", &before).unwrap();
        assert_eq!(
            p.decide(&before, false),
            Ok(Decision::Dispatch(Command::Press("e3".into())))
        );
        p.receipt(Delivery::Issued).unwrap();
        let mut moved = controls.clone();
        moved[1].id = "e9".into();
        if replace {
            moved[1].key = 7;
        }
        moved.rotate_left(2);
        assert_eq!(
            p.decide(&frame(11, moved.clone()), false),
            Ok(Decision::Observe)
        );
        let d = p.decide(&frame(12, moved), true);
        if replace {
            assert_eq!(d, Err(Fault::Changed))
        } else {
            assert_eq!(d, Ok(Decision::Dispatch(Command::Press("e9".into()))))
        }
    }
}

#[test]
fn explicit_literal_is_a_unique_reference_only_on_this_observation() {
    let v = frame(
        7,
        vec![item(1, "e1", "αβ", Some("a")), item(2, "e4", "γδ", None)],
    );
    let p = plan(vec![set("αβ", "b"), press("γδ")]);
    assert!(p.bind("αβ γδ", &v).is_ok());
    assert!(p.bind("αβ", &v).is_err());
    let mut labels = v.controls;
    labels.push(item(3, "e9", "αβ", Some("a")));
    assert!(p.bind("αβ γδ", &frame(8, labels)).is_err());
}
