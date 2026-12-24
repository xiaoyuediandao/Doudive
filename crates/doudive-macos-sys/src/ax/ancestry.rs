//! Ascend a handful of AX hits during a single read. If two paths reach
//! the same object at the same depth, there is one live parent to read.
//! No attribute, handle or relationship survives this invocation.

pub(super) enum Step<T> {
    Match,
    Stop,
    Parent(T),
}

#[derive(Clone, Copy)]
enum Cached {
    Unknown,
    Match,
    Stop,
    Parent(usize),
}

struct Node<T> {
    element: T,
    edge: Cached,
}

pub(super) fn first<T>(
    level: Vec<T>,
    mut inspect: impl FnMut(&T) -> Option<Step<T>>,
    same: impl Fn(&T, &T) -> bool,
) -> Option<T> {
    let mut nodes: Vec<Node<T>> = Vec::with_capacity(level.len() * 4);
    let mut current = Vec::with_capacity(level.len());
    for element in level {
        let idx = if let Some(existing) = nodes.iter().position(|n| same(&n.element, &element)) {
            existing
        } else {
            let idx = nodes.len();
            nodes.push(Node {
                element,
                edge: Cached::Unknown,
            });
            idx
        };
        if !current.contains(&idx) {
            current.push(idx);
        }
    }

    let mut parents = Vec::with_capacity(current.len());
    let mut found: Option<usize> = None;
    for _ in 0..30 {
        for idx in current.drain(..) {
            let edge = match nodes[idx].edge {
                Cached::Unknown => {
                    let computed = match inspect(&nodes[idx].element)? {
                        Step::Match => Cached::Match,
                        Step::Stop => Cached::Stop,
                        Step::Parent(up) => {
                            let next = if let Some(existing) =
                                nodes.iter().position(|n| same(&n.element, &up))
                            {
                                existing
                            } else {
                                let next = nodes.len();
                                nodes.push(Node {
                                    element: up,
                                    edge: Cached::Unknown,
                                });
                                next
                            };
                            Cached::Parent(next)
                        }
                    };
                    nodes[idx].edge = computed;
                    computed
                }
                known => known,
            };
            match edge {
                Cached::Match => {
                    // Earlier probes have precedence, even if their web
                    // container is farther away. Drop only later paths.
                    found = Some(idx);
                    break;
                }
                Cached::Parent(up) if !parents.contains(&up) => parents.push(up),
                Cached::Stop | Cached::Parent(_) | Cached::Unknown => {}
            }
        }
        if parents.is_empty() {
            break;
        }
        std::mem::swap(&mut parents, &mut current);
    }
    found.map(|idx| nodes.swap_remove(idx).element)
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
    fn shared_ancestors_at_different_depths_are_inspected_at_most_once() {
        // Path 0: 10 -> 20 -> 30 -> 40 (Match)
        // Path 1: 50 -> 60 (Match)
        // Path 2: 20 -> 30 -> 40 (Match) — shares 20, 30, 40 at shallower depth!
        let mut reads = std::collections::HashMap::<usize, usize>::new();
        let result = first(
            vec![10, 50, 20],
            |&n| {
                *reads.entry(n).or_default() += 1;
                Some(match n {
                    10 => Step::Parent(20),
                    20 => Step::Parent(30),
                    30 => Step::Parent(40),
                    40 => Step::Match,
                    50 => Step::Parent(60),
                    60 => Step::Match,
                    _ => Step::Stop,
                })
            },
            PartialEq::eq,
        );
        // Earlier path 0 wins over path 1 even though path 1 matched earlier.
        assert_eq!(result, Some(40));
        // Every visited node must be queried at most once across all depths.
        assert!(reads.values().all(|&count| count == 1), "{reads:?}");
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
            let mut counts = [0usize; 5];
            let observed = first(
                vec![0, 1, 2],
                |x| {
                    counts[*x] += 1;
                    Some(classify(x))
                },
                PartialEq::eq,
            );
            assert_eq!(observed, baseline, "{branches:?}");
            assert!(
                counts.iter().all(|&c| c <= 1),
                "re-inspected node in {branches:?}: {counts:?}"
            );
        }
    }
}
