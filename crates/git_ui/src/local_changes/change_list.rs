//! One of the two lists of changed files, and what is selected in it.

use crate::{
    file_tree::{FileTreeRow, file_tree_rows},
    git_panel::GitStatusEntry,
    working_copy::{ChangedFiles, Rename, Renames, Side},
};
use collections::{HashMap, HashSet};
use git::repository::RepoPath;
use gpui::{ScrollStrategy, SharedString, UniformListScrollHandle};

impl Side {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
        }
    }

    /// What moves files to the other list.
    pub(crate) fn action(self) -> &'static str {
        match self {
            Self::Unstaged => "Stage",
            Self::Staged => "Unstage",
        }
    }
}

pub(super) struct ChangeList {
    pub(super) files: Vec<GitStatusEntry>,
    /// The deleted files that live on under another name, by that name. They are not listed.
    old_files: HashMap<RepoPath, GitStatusEntry>,
    renames: Renames,
    pub(super) rows: Vec<FileTreeRow>,
    collapsed: HashSet<SharedString>,
    selected: HashSet<RepoPath>,
    /// The file that the diff shows.
    cursor: Option<RepoPath>,
    /// Where a range that is selected with shift starts.
    anchor: Option<RepoPath>,
    pub(super) scroll_handle: UniformListScrollHandle,
}

impl ChangeList {
    pub(super) fn new() -> Self {
        Self {
            files: Vec::new(),
            old_files: HashMap::default(),
            renames: Renames::default(),
            rows: Vec::new(),
            collapsed: HashSet::default(),
            selected: HashSet::default(),
            cursor: None,
            anchor: None,
            scroll_handle: UniformListScrollHandle::new(),
        }
    }

    /// Replaces the files. If none of the selected ones is left, the file after them is selected,
    /// so that the user can go through the list.
    pub(super) fn set_files(&mut self, changed: ChangedFiles, renames: &Renames, is_tree: bool) {
        let old_order = self.visible_paths();
        self.files = changed.files;
        self.old_files = changed.old_files;
        self.renames = renames.clone();
        self.update_rows(is_tree);

        let paths = self
            .files
            .iter()
            .map(|file| file.repo_path.clone())
            .collect::<HashSet<_>>();
        let last_selected = old_order
            .iter()
            .rposition(|path| self.selected.contains(path));
        self.selected.retain(|path| paths.contains(path));
        if self.selected.is_empty() {
            let next = last_selected.and_then(|index| {
                let (before, after) = old_order.split_at(index);
                let mut candidates = after.iter().chain(before.iter().rev());
                candidates.find(|path| paths.contains(*path)).cloned()
            });
            self.clear_selection();
            if let Some(next) = next {
                self.select(next);
            }
        } else {
            self.keep_cursor_selected();
        }
    }

    pub(super) fn update_rows(&mut self, is_tree: bool) {
        self.rows = if is_tree {
            file_tree_rows(
                self.files.iter().map(|file| &file.repo_path),
                &self.collapsed,
            )
        } else {
            let files = self.files.iter().enumerate();
            files
                .map(|(index, file)| FileTreeRow::File {
                    index,
                    name: file
                        .repo_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string()
                        .into(),
                    depth: 0,
                })
                .collect()
        };
    }

    pub(super) fn toggle_directory(&mut self, path: &SharedString) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.clone());
            if !self.is_directory_selected(path) {
                let hidden = self
                    .files_in(path)
                    .map(|file| file.repo_path.clone())
                    .collect::<Vec<_>>();
                for path in &hidden {
                    self.selected.remove(path);
                }
                self.keep_cursor_selected();
            }
        }
        self.update_rows(true);
    }

    fn visible_paths(&self) -> Vec<RepoPath> {
        self.rows
            .iter()
            .filter_map(|row| match row {
                FileTreeRow::File { index, .. } => Some(self.files.get(*index)?.repo_path.clone()),
                FileTreeRow::Directory { .. } => None,
            })
            .collect()
    }

    pub(super) fn cursor(&self) -> Option<&RepoPath> {
        self.cursor.as_ref()
    }

    pub(super) fn has_selection(&self) -> bool {
        !self.selected.is_empty()
    }

    pub(super) fn is_selected(&self, path: &RepoPath) -> bool {
        self.selected.contains(path)
    }

    /// Whether a collapsed directory hides nothing but selected files.
    pub(super) fn is_directory_selected(&self, directory: &str) -> bool {
        self.has_selection()
            && self
                .files_in(directory)
                .all(|file| self.selected.contains(&file.repo_path))
    }

    /// Returns the selected files without the deleted ones that belong to renamed ones.
    pub(super) fn selected_rows(&self) -> Vec<GitStatusEntry> {
        let files = self.files.iter();
        files
            .filter(|file| self.selected.contains(&file.repo_path))
            .cloned()
            .collect()
    }

    pub(super) fn selected_files(&self) -> Vec<GitStatusEntry> {
        let files = self.files.iter();
        self.with_old_files(files.filter(|file| self.selected.contains(&file.repo_path)))
    }

    pub(super) fn all_files(&self) -> Vec<GitStatusEntry> {
        self.with_old_files(self.files.iter())
    }

    /// Adds the deleted file to each one that was renamed, since both belong together.
    fn with_old_files<'a>(
        &self,
        files: impl Iterator<Item = &'a GitStatusEntry>,
    ) -> Vec<GitStatusEntry> {
        files
            .flat_map(|file| {
                std::iter::once(file.clone()).chain(self.old_files.get(&file.repo_path).cloned())
            })
            .collect()
    }

    /// Returns what a file is that was renamed, if both parts of that are still in the list.
    pub(super) fn rename_of(&self, path: &RepoPath) -> Option<&Rename> {
        self.renames
            .get(path)
            .filter(|_| self.old_files.contains_key(path))
    }

    /// Counts the files, with renamed ones as one.
    pub(super) fn count_without_old(&self, files: &[GitStatusEntry]) -> usize {
        let is_old = |file: &&GitStatusEntry| {
            self.old_files
                .values()
                .any(|old| old.repo_path == file.repo_path)
        };
        files.len() - files.iter().filter(is_old).count()
    }

    fn files_in(&self, directory: &str) -> impl Iterator<Item = &GitStatusEntry> {
        self.files.iter().filter(move |file| {
            let path = file.repo_path.as_unix_str();
            path.strip_prefix(directory)
                .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
    }

    pub(super) fn select(&mut self, path: RepoPath) {
        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path.clone());
        self.cursor = Some(path);
        self.scroll_to_cursor();
    }

    pub(super) fn select_first(&mut self) -> bool {
        let first = self.visible_paths().into_iter().next();
        first.map(|path| self.select(path)).is_some()
    }

    pub(super) fn select_last(&mut self) {
        if let Some(path) = self.visible_paths().pop() {
            self.select(path);
        }
    }

    pub(super) fn select_all(&mut self) {
        self.selected = self
            .files
            .iter()
            .map(|file| file.repo_path.clone())
            .collect();
        self.keep_cursor_selected();
    }

    pub(super) fn select_directory(&mut self, directory: &str) {
        self.selected = self
            .files_in(directory)
            .map(|file| file.repo_path.clone())
            .collect();
        self.cursor = None;
        self.keep_cursor_selected();
    }

    pub(super) fn toggle(&mut self, path: RepoPath) {
        if self.selected.remove(&path) {
            self.keep_cursor_selected();
        } else {
            self.selected.insert(path.clone());
            self.anchor = Some(path.clone());
            self.cursor = Some(path);
        }
    }

    /// Selects everything between the anchor and a file.
    pub(super) fn extend_to(&mut self, path: RepoPath) {
        let order = self.visible_paths();
        let position = |path: &RepoPath| order.iter().position(|other| other == path);
        let anchor = self.anchor.clone().unwrap_or_else(|| path.clone());
        let (Some(from), Some(to)) = (position(&anchor), position(&path)) else {
            self.select(path);
            return;
        };
        self.selected = order[from.min(to)..=from.max(to)].iter().cloned().collect();
        self.anchor = Some(anchor);
        self.cursor = Some(path);
        self.scroll_to_cursor();
    }

    /// Moves the cursor one file down or up.
    pub(super) fn move_cursor(&mut self, down: bool, extend: bool) {
        let mut order = self.visible_paths();
        if !down {
            order.reverse();
        }
        let position = order.iter().position(|path| Some(path) == self.cursor());
        let index = position.map_or(0, |position| position + 1);
        let Some(path) = order.into_iter().nth(index) else {
            return;
        };
        if extend {
            self.extend_to(path);
        } else {
            self.select(path);
        }
    }

    fn keep_cursor_selected(&mut self) {
        let is_selected =
            |path: &Option<RepoPath>| path.as_ref().is_some_and(|path| self.is_selected(path));
        if is_selected(&self.cursor) {
            return;
        }
        let first = self.files.iter().map(|file| &file.repo_path);
        let first = first.into_iter().find(|path| self.is_selected(path));
        self.cursor = first.cloned();
        self.anchor = self.cursor.clone();
    }

    /// Returns the row of the file that the diff shows.
    pub(super) fn cursor_row(&self) -> Option<usize> {
        let cursor = self.cursor.as_ref()?;
        self.rows.iter().position(|row| match row {
            FileTreeRow::File { index, .. } => {
                let file = self.files.get(*index);
                file.is_some_and(|file| file.repo_path == *cursor)
            }
            FileTreeRow::Directory { .. } => false,
        })
    }

    fn scroll_to_cursor(&self) {
        if let Some(row) = self.cursor_row() {
            self.scroll_handle
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }
}
