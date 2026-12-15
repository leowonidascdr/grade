//! Schedule one compatible template revision and typography profile at a time.
//! All indices refer to input positions. No trimming, numeric parsing or case folding.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Player {
    pub name: String,
    pub number: String,
    pub size: String,
}
use std::collections::{BTreeMap, BTreeSet};

/// Lexicographic objective: field edits, size changes, rasterizations.
pub fn cost(rows: &[Player], order: &[usize]) -> (usize, usize, usize) {
    let mut changes = (0, 0, 0);
    let mut prev: Option<&Player> = None;
    for &i in order {
        let row = &rows[i];
        changes.0 += usize::from(prev.is_none_or(|p| p.name != row.name))
            + usize::from(prev.is_none_or(|p| p.number != row.number));
        changes.1 += usize::from(prev.is_none_or(|p| p.size != row.size));
        changes.2 += usize::from(prev != Some(row));
        prev = Some(row);
    }
    changes
}

/// Distinct pairs plus connected components of the name/number incidence graph.
/// Each new pair needs one edit, entering each component needs one more.
pub fn text_lower_bound(rows: &[Player]) -> usize {
    let mut edges = BTreeSet::new();
    let mut adj = BTreeMap::<_, Vec<_>>::new();
    for r in rows {
        let (a, b) = ((false, &r.name), (true, &r.number));
        if edges.insert((a, b)) {
            adj.entry(a).or_default().push(b);
            adj.entry(b).or_default().push(a);
        }
    }
    let mut bound = edges.len();
    while let Some((_, mut stack)) = adj.pop_first() {
        bound += 1;
        while let Some(key) = stack.pop() {
            if let Some(mut links) = adj.remove(&key) {
                stack.append(&mut links);
            }
        }
    }
    bound
}

/// Compare both primary keys and two greedy walks. Ordered indexes let us
/// exhaust a repeated pair before following an incident edge, in O(n log n).
pub fn schedule(rows: &[Player]) -> Vec<usize> {
    let mut best: Vec<_> = (0..rows.len()).collect();
    let mut score = cost(rows, &best);
    for swap in [false, true] {
        let mut by_a = BTreeSet::new();
        let mut by_b = BTreeSet::new();
        for (id, r) in rows.iter().enumerate() {
            let (a, b) = if swap {
                (&r.number, &r.name)
            } else {
                (&r.name, &r.number)
            };
            by_a.insert((a.as_str(), b.as_str(), r.size.as_str(), id));
            by_b.insert((b.as_str(), a.as_str(), r.size.as_str(), id));
        }
        let sorted = by_a.iter().map(|k| k.3).collect::<Vec<_>>();
        let mut walk = Vec::with_capacity(rows.len());
        let mut next = by_a.first().copied();
        while let Some((a, b, size, id)) = next {
            by_a.remove(&(a, b, size, id));
            by_b.remove(&(b, a, size, id));
            walk.push(id);
            next = by_a
                .range((a, b, size, 0)..)
                .next()
                .copied()
                .filter(|v| v.0 == a && v.1 == b && v.2 == size)
                .or_else(|| {
                    by_a.range((a, b, "", 0)..)
                        .next()
                        .copied()
                        .filter(|v| v.0 == a && v.1 == b)
                })
                .or_else(|| {
                    by_a.range((a, "", "", 0)..)
                        .next()
                        .copied()
                        .filter(|v| v.0 == a)
                })
                .or_else(|| {
                    by_b.range((b, "", "", 0)..)
                        .next()
                        .copied()
                        .filter(|v| v.0 == b)
                        .map(|(b, a, s, i)| (a, b, s, i))
                })
                .or_else(|| by_a.first().copied());
        }
        // Singleton secondary keys cannot connect two primary groups. Within
        // their contiguous runs we can freely align sizes with the last row.
        let primary = |i: usize| if swap { &rows[i].number } else { &rows[i].name };
        let secondary = |i: usize| if swap { &rows[i].name } else { &rows[i].number };
        let mut counts = BTreeMap::new();
        for i in 0..rows.len() {
            *counts.entry(secondary(i)).or_insert(0usize) += 1;
        }
        let align = |mut ids: Vec<usize>| {
            let mut last = None;
            for run in ids.chunk_by_mut(|&i, &j| {
                primary(i) == primary(j) && counts[secondary(i)] == 1 && counts[secondary(j)] == 1
            }) {
                run.sort_by_key(|&i| (last != Some(&rows[i].size), &rows[i].size));
                last = Some(&rows[*run.last().unwrap()].size);
            }
            ids
        };
        for order in [align(sorted.clone()), align(walk.clone()), sorted, walk] {
            let candidate = cost(rows, &order);
            if candidate < score {
                best = order;
                score = candidate;
            }
        }
    }
    best
}
#[cfg(test)]
mod tests {
    use super::*;
    fn p(n: &str, num: &str, s: &str) -> Player {
        Player {
            name: n.into(),
            number: num.into(),
            size: s.into(),
        }
    }
    #[test]
    fn duplicate_rows_keep_original_ids_and_exact_strings() {
        let a = [
            p("Á", "07", "M"),
            p("A", "7", "M"),
            p("Á", "07", "M"),
            p("Á", "07", "P"),
            p("Á", "7", "P"),
        ];
        let plan = schedule(&a);
        assert!(plan.windows(2).any(|w| w == [0, 2]));
        let mut ids = plan.clone();
        ids.sort();
        assert_eq!(ids, vec![0, 1, 2, 3, 4]);
        assert_eq!(plan, schedule(&a));
        assert_eq!(plan.windows(2).filter(|w| a[w[0]] != a[w[1]]).count(), 3);
    }
}
#[cfg(test)]
#[test]
fn align_sizes_without_extra_text_edits() {
    let rows: Vec<_> = (0..12)
        .map(|i| Player {
            name: format!("{i:02}"),
            number: format!("{}", i / 6),
            size: format!("{}", i % 3),
        })
        .collect();
    let plan = schedule(&rows);
    assert_eq!(text_lower_bound(&rows), 14);
    assert_eq!(cost(&rows, &plan), (14, 5, 12));
    assert!(schedule(&[]).is_empty());
}
