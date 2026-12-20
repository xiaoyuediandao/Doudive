//! Ascend a handful of AX hits during a single read. If two paths reach
//! the same object at the same depth, there is one live parent to read.
//! No attribute, handle or relationship survives this invocation.

pub(super) enum Step<T> {
    Match,
    Stop,
    Parent(T),
}

pub(super) fn first<T>(
    mut level: Vec<T>,
    mut inspect: impl FnMut(&T) -> Option<Step<T>>,
    same: impl Fn(&T, &T) -> bool,
) -> Option<T> {
    let mut parents = Vec::with_capacity(level.len());
    let mut found = None;
    for _ in 0..30 {
        for element in level.drain(..) {
            match inspect(&element)? {
                Step::Match => {
                    // Earlier probes have precedence, even if their web
                    // container is farther away. Drop only later paths.
                    found = Some(element);
                    break;
                }
                Step::Parent(up) if !parents.iter().any(|prior| same(prior, &up)) => {
                    parents.push(up)
                }
                Step::Stop | Step::Parent(_) => {}
            }
        }
        if parents.is_empty() {
            break;
        }
        std::mem::swap(&mut parents, &mut level);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_read_of_each_shared_parent_and_no_reuse_in_another_pass() {
        let mut seen = vec![];
        for result in [false, true] {
            let answer = first(
                vec![1, 2, 3],
                |n| {
                    seen.push(*n);
                    Some(match n {
                        1..=3 => Step::Parent(4),
                        4 => Step::Parent(5),
                        5 if result => Step::Match,
                        _ => Step::Stop,
                    })
                },
                PartialEq::eq,
            );
            assert_eq!(answer, result.then_some(5));
            assert_eq!(seen, [1, 2, 3, 4, 5]);
            seen.clear();
        }
    }
    #[test]
    fn deeper_earlier_match_wins_and_expiration_cannot_promote_a_fallback() {
        for expired in [false, true] {
            let result = first(
                vec![1, 2, 3],
                |n| {
                    Some(match *n {
                        1 => Step::Parent(4),
                        4 if expired => return None,
                        4 => Step::Parent(5),
                        5 | 2 => Step::Match,
                        _ => panic!("later path should be discarded"),
                    })
                },
                PartialEq::eq,
            );
            assert_eq!(result, (!expired).then_some(5));
        }
    }
    #[test]
    fn agrees_with_each_path_in_order_for_shared_distinct_and_cyclic_trees() {
        for mut mask in 0usize..8usize.pow(5) {
            let mut branches = [0usize; 5];
            for v in &mut branches {
                *v = mask % 8;
                mask /= 8;
            }
            let classify = |v: &usize| match branches[*v] {
                0..=4 => Step::Parent(branches[*v]),
                5 | 6 => Step::Match,
                _ => Step::Stop,
            };
            let baseline = (0..3).find_map(|mut node| {
                for _ in 0..30 {
                    match classify(&node) {
                        Step::Match => return Some(node),
                        Step::Stop => break,
                        Step::Parent(v) => node = v,
                    }
                }
                None
            });
            let observed = first(vec![0, 1, 2], |x| Some(classify(x)), PartialEq::eq);
            assert_eq!(observed, baseline, "{branches:?}");
        }
    }
}
