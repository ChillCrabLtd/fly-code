//! Finds out which deleted files live on under another name.

use collections::{HashMap, HashSet};

/// How much of the text two files have to share, as git wants it.
const MIN_SIMILARITY: f32 = 0.5;
/// Comparing all files of a huge commit with each other would take too long.
const MAX_COMPARISONS: usize = 10_000;

/// Pairs the texts of deleted files with those of added ones, the most similar ones first. Returns
/// the indices of each pair.
pub(crate) fn find_renames(deleted: &[&str], added: &[&str]) -> Vec<(usize, usize)> {
    let mut candidates = Vec::new();
    let compares_lines = deleted.len() * added.len() <= MAX_COMPARISONS;
    let line_counts = |texts: &[&str]| {
        let count = |text: &&str| {
            let mut counts = HashMap::<u64, usize>::default();
            for line in text.lines() {
                *counts.entry(hash(line)).or_default() += 1;
            }
            (text.lines().count(), counts)
        };
        match compares_lines {
            true => texts.iter().map(count).collect::<Vec<_>>(),
            false => Vec::new(),
        }
    };
    let (deleted_lines, added_lines) = (line_counts(deleted), line_counts(added));
    let mut added_by_text = HashMap::<&str, Vec<usize>>::default();
    for (index, text) in added.iter().enumerate() {
        added_by_text.entry(text).or_default().push(index);
    }
    for (old, text) in deleted.iter().enumerate() {
        if text.is_empty() {
            continue;
        }
        for new in added_by_text.get(text).into_iter().flatten() {
            candidates.push((1.1, old, *new));
        }
        let Some((old_count, old_lines)) = deleted_lines.get(old) else {
            continue;
        };
        for (new, (new_count, new_lines)) in added_lines.iter().enumerate() {
            let shared = old_lines
                .iter()
                .filter_map(|(line, count)| Some(*new_lines.get(line)?.min(count)))
                .sum::<usize>();
            let similarity = 2. * shared as f32 / (old_count + new_count).max(1) as f32;
            if similarity >= MIN_SIMILARITY {
                candidates.push((similarity, old, new));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));

    let (mut old_seen, mut new_seen) = (HashSet::<usize>::default(), HashSet::<usize>::default());
    candidates
        .into_iter()
        .filter_map(|(_, old, new)| {
            let is_free = !old_seen.contains(&old) && !new_seen.contains(&new);
            is_free.then(|| {
                old_seen.insert(old);
                new_seen.insert(new);
                (old, new)
            })
        })
        .collect()
}

fn hash(line: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    line.trim().hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_renames() {
        let text = "one\ntwo\nthree\nfour\n";
        assert_eq!(find_renames(&[text], &["other\n", text]), [(0, 1)]);
        let changed = "one\ntwo\n3\nfour\nfive\n";
        assert_eq!(find_renames(&["x\n", text], &[changed, "one\n"]), [(1, 0)]);
        assert_eq!(
            find_renames(&[text, text], &[changed, text]),
            [(0, 1), (1, 0)]
        );
        assert_eq!(find_renames(&[""], &[""]), []);
        assert_eq!(find_renames(&["a\nb\nc\n"], &["a\nx\ny\n"]), []);
    }
}
