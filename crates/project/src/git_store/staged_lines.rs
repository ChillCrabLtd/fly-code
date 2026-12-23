//! Works out what the index contains once single lines are staged or unstaged.
//!
//! Git itself only knows whole versions of a file in its index. A version with some of the changed
//! lines is put together here.

use collections::HashSet;
use language::line_diff;
use std::ops::Range;

/// Returns the text of the index with the changes that `working_copy` has in `rows`.
pub(super) fn stage_lines(index: &str, working_copy: &str, rows: &[Range<u32>]) -> String {
    merge(index, working_copy, |row| {
        rows.iter().any(|rows| rows.contains(&row))
    })
}

/// Returns the text of the index without the changes against `head` in `rows`, which are rows of
/// `visible`. That is the text the user looks at: the index, or the working copy.
pub(super) fn unstage_lines(head: &str, index: &str, visible: &str, rows: &[Range<u32>]) -> String {
    let rows = index_rows(index, visible, rows);
    merge(head, index, |row| !rows.contains(&row))
}

/// Finds the rows of `index` that are the same lines as `rows` of `visible`.
fn index_rows(index: &str, visible: &str, rows: &[Range<u32>]) -> HashSet<u32> {
    let mut unchanged = Vec::new();
    let (mut index_start, mut visible_start) = (0, 0);
    for (index_rows, visible_rows) in line_diff(index, visible) {
        unchanged.push((index_start, visible_start..visible_rows.start));
        (index_start, visible_start) = (index_rows.end, visible_rows.end);
    }
    unchanged.push((index_start, visible_start..u32::MAX));

    rows.iter()
        .flat_map(|rows| rows.clone())
        .filter_map(|row| {
            let (index_start, visible) = unchanged.iter().find(|(_, rows)| rows.contains(&row))?;
            Some(index_start + (row - visible.start))
        })
        .collect()
}

/// Takes the changes between two texts whose row in `new` is accepted, and `old` for the others.
fn merge(old: &str, new: &str, accepts: impl Fn(u32) -> bool) -> String {
    let old_lines = old.split_inclusive('\n').collect::<Vec<_>>();
    let new_lines = new.split_inclusive('\n').collect::<Vec<_>>();
    let mut lines = Vec::new();
    let mut unchanged_start = 0;
    for (old_rows, mut new_rows) in line_diff(old, new) {
        let old_range = old_rows.start as usize..old_rows.end as usize;
        lines.extend(&old_lines[unchanged_start..old_range.start]);
        unchanged_start = old_range.end;

        let mut old_changed = old_lines[old_range].iter();
        for row in new_rows.clone() {
            let old_line = old_changed.next();
            if accepts(row) {
                lines.push(new_lines[row as usize]);
            } else {
                lines.extend(old_line);
            }
        }
        let is_deletion_accepted = if new_rows.is_empty() {
            accepts(new_rows.start)
        } else {
            new_rows.all(&accepts)
        };
        if !is_deletion_accepted {
            lines.extend(old_changed);
        }
    }
    lines.extend(&old_lines[unchanged_start..]);

    let mut text = String::with_capacity(old.len().max(new.len()));
    for line in lines {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(line);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "a\nb\nc\nd\ne\n";

    #[test]
    fn test_stage_lines() {
        let new = "a\nB\nC\nd\nnew 1\nnew 2\ne\n";
        let stage = |rows: Range<u32>| stage_lines(OLD, new, &[rows]);
        assert_eq!(stage(0..1), OLD);
        assert_eq!(stage(1..2), "a\nB\nc\nd\ne\n");
        assert_eq!(stage(2..3), "a\nb\nC\nd\ne\n");
        assert_eq!(stage(5..6), "a\nb\nc\nd\nnew 2\ne\n");
        assert_eq!(stage(0..7), new);
        assert_eq!(
            stage_lines(OLD, new, &[1..2, 4..5]),
            "a\nB\nc\nd\nnew 1\ne\n"
        );
    }

    #[test]
    fn test_stage_deleted_lines() {
        let new = "a\nd\n";
        assert_eq!(stage_lines(OLD, new, &[0..1]), OLD);
        assert_eq!(stage_lines(OLD, new, &[1..2]), "a\nd\ne\n");
        assert_eq!(stage_lines(OLD, new, &[2..3]), "a\nb\nc\nd\n");

        let new = "a\nB\nD\ne\n";
        assert_eq!(stage_lines(OLD, new, &[1..2]), "a\nB\nc\nd\ne\n");
        assert_eq!(stage_lines(OLD, new, &[1..3]), new);
    }

    #[test]
    fn test_stage_lines_without_newline_at_the_end() {
        assert_eq!(stage_lines("a", "a\nb\nc", &[2..3]), "a\nc");
        assert_eq!(stage_lines("", "a\nb", &[1..2]), "b");
        assert_eq!(stage_lines("a\nb", "a\nb\n", &[1..2]), "a\nb\n");
    }

    #[test]
    fn test_unstage_lines() {
        let index = "a\nB\nC\nd\nnew 1\nnew 2\ne\n";
        let unstage = |rows: Range<u32>| unstage_lines(OLD, index, index, &[rows]);
        assert_eq!(unstage(0..1), index);
        assert_eq!(unstage(1..2), "a\nb\nC\nd\nnew 1\nnew 2\ne\n");
        assert_eq!(unstage(4..5), "a\nB\nC\nd\nnew 2\ne\n");
        assert_eq!(unstage(0..7), OLD);

        let working_copy = "top\na\nB\nC\nd!\nnew 1\nnew 2\ne\n";
        let unstage = |rows: Range<u32>| unstage_lines(OLD, index, working_copy, &[rows]);
        assert_eq!(unstage(0..1), index);
        assert_eq!(unstage(4..5), index);
        assert_eq!(unstage(2..3), "a\nb\nC\nd\nnew 1\nnew 2\ne\n");
        assert_eq!(unstage(0..8), OLD);

        assert_eq!(unstage_lines(OLD, "a\nb\n", "a\nb\n", &[2..3]), OLD);
    }
}
