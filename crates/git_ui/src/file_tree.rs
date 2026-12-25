//! Arranges the paths of a repository as a tree that can be shown in a list.

use collections::HashSet;
use git::repository::RepoPath;
use smallvec::SmallVec;
use std::ops::Range;
use ui::SharedString;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileTreeRow {
    Directory {
        path: SharedString,
        /// Several names, such as `src/bin`, if a directory contains nothing but another one.
        name: SharedString,
        depth: usize,
        is_expanded: bool,
    },
    File {
        /// The place of the file in the paths that the tree was built from.
        index: usize,
        name: SharedString,
        depth: usize,
    },
}

impl FileTreeRow {
    pub(crate) fn depth(&self) -> usize {
        match self {
            Self::Directory { depth, .. } | Self::File { depth, .. } => *depth,
        }
    }
}

/// Returns the depths of some rows, to draw the guides next to them.
pub(crate) fn row_depths(rows: &[FileTreeRow], range: Range<usize>) -> SmallVec<[usize; 64]> {
    let rows = rows.get(range.start.min(rows.len())..range.end.min(rows.len()));
    rows.into_iter().flatten().map(FileTreeRow::depth).collect()
}

/// Lists the visible rows. Directories come before files, and everything is expanded unless its
/// path is in `collapsed`.
pub(crate) fn file_tree_rows<'a>(
    paths: impl IntoIterator<Item = &'a RepoPath>,
    collapsed: &HashSet<SharedString>,
) -> Vec<FileTreeRow> {
    let mut root = Directory::default();
    for (index, path) in paths.into_iter().enumerate() {
        let path = path.as_unix_str();
        let mut directory = &mut root;
        let mut names = path.split('/').peekable();
        while let Some(name) = names.next() {
            if names.peek().is_none() {
                directory.files.push((name, index));
                break;
            }
            directory = directory.directories.entry(name).or_default();
        }
    }
    let mut rows = Vec::new();
    root.add_rows("", 0, collapsed, &mut rows);
    rows
}

#[derive(Default)]
struct Directory<'a> {
    directories: std::collections::BTreeMap<&'a str, Directory<'a>>,
    files: Vec<(&'a str, usize)>,
}

impl Directory<'_> {
    fn add_rows(
        &self,
        parent: &str,
        depth: usize,
        collapsed: &HashSet<SharedString>,
        rows: &mut Vec<FileTreeRow>,
    ) {
        for (name, directory) in &self.directories {
            let mut name = name.to_string();
            let mut directory = directory;
            while directory.files.is_empty()
                && directory.directories.len() == 1
                && let Some((child_name, child)) = directory.directories.iter().next()
            {
                name = format!("{name}/{child_name}");
                directory = child;
            }
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            };
            let is_expanded = !collapsed.contains(path.as_str());
            rows.push(FileTreeRow::Directory {
                path: path.clone().into(),
                name: name.into(),
                depth,
                is_expanded,
            });
            if is_expanded {
                directory.add_rows(&path, depth + 1, collapsed, rows);
            }
        }
        let mut files = self.files.clone();
        files.sort_unstable();
        rows.extend(files.into_iter().map(|(name, index)| FileTreeRow::File {
            index,
            name: name.to_string().into(),
            depth,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(paths: &[&str], collapsed: &[&'static str]) -> Vec<String> {
        let paths = paths
            .iter()
            .map(|path| RepoPath::new(path).unwrap())
            .collect::<Vec<_>>();
        let collapsed = collapsed
            .iter()
            .map(|path| SharedString::from(*path))
            .collect();
        file_tree_rows(&paths, &collapsed)
            .iter()
            .map(|row| {
                let label = match row {
                    FileTreeRow::Directory {
                        name, is_expanded, ..
                    } => format!("{} {name}", if *is_expanded { "v" } else { ">" }),
                    FileTreeRow::File { index, name, .. } => format!("{name} #{index}"),
                };
                format!("{}{label}", "  ".repeat(row.depth()))
            })
            .collect()
    }

    #[test]
    fn test_file_tree_rows() {
        let paths = [
            "z.txt",
            "src/bin/main.rs",
            "docs/b.md",
            "docs/a.md",
            "docs/x/y.md",
        ];
        assert_eq!(
            outline(&paths, &[]),
            [
                "v docs",
                "  v x",
                "    y.md #4",
                "  a.md #3",
                "  b.md #2",
                "v src/bin",
                "  main.rs #1",
                "z.txt #0",
            ]
        );
        assert_eq!(
            outline(&paths, &["docs", "src/bin"]),
            ["> docs", "> src/bin", "z.txt #0"]
        );
    }
}
