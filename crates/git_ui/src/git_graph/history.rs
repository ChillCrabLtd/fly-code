//! Which commits the graph shows, and which it folds into the merge that brought them in.

use super::*;
use collections::HashSet;

/// The root of the tree that leads from each commit to the merge that brought it in.
const ROOT: u32 = 0;

/// What the commits seen so far say about a parent that is still to come.
#[derive(Clone, Copy, Default)]
struct Link {
    /// The closest node that all paths to the parent go through.
    node: Option<u32>,
    is_on_head: bool,
}

/// A node of the tree in which the ancestors of a commit are what all paths to it go through.
/// Each commit has a node, and each merge has another one for what it brings in.
struct Node {
    parent: u32,
    /// An ancestor further up, which makes finding a common ancestor fast.
    jump: u32,
    depth: u32,
    /// The merge, if the node stands for what a merge brings in.
    merge: Option<u32>,
}

struct HistoryCommit {
    data: Arc<InitialGraphCommitData>,
    node: u32,
    /// Whether some commits are only there because this merge brings them in.
    is_foldable: bool,
    is_on_head: bool,
    /// Where the commit is shown, or the merge it is folded into.
    place: Place,
    /// How many commits are folded into this one.
    folded_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Row(usize),
    FoldedInto(u32),
}

/// All commits in the order in which git lists them, children before their parents.
#[derive(Default)]
pub(super) struct History {
    commits: Vec<HistoryCommit>,
    indices: HashMap<Oid, u32>,
    nodes: Vec<Node>,
    links: HashMap<Oid, Link>,
    /// Where the children of a commit that is still to come leave it, if any was seen.
    places: HashMap<Oid, Option<u32>>,
    row_count: usize,
    has_head: bool,
}

impl History {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn len(&self) -> usize {
        self.commits.len()
    }

    fn get(&self, sha: Oid) -> Option<&HistoryCommit> {
        self.commits.get(*self.indices.get(&sha)? as usize)
    }

    /// Whether the commit is loaded, no matter if it is folded.
    pub fn contains(&self, sha: Oid) -> bool {
        self.indices.contains_key(&sha)
    }

    /// Returns the row that shows the commit, unless it is folded.
    pub fn row(&self, sha: Oid) -> Option<usize> {
        match self.get(sha)?.place {
            Place::Row(row) => Some(row),
            Place::FoldedInto(_) => None,
        }
    }

    /// Returns the merge that the commit is folded into.
    pub fn folded_into(&self, sha: Oid) -> Option<Oid> {
        match self.get(sha)?.place {
            Place::Row(_) => None,
            Place::FoldedInto(merge) => Some(self.commits[merge as usize].data.sha),
        }
    }

    /// Whether the merge brings in commits that nothing else leads to.
    pub fn is_foldable(&self, sha: Oid) -> bool {
        self.get(sha).is_some_and(|commit| commit.is_foldable)
    }

    /// Whether the commit is part of what is checked out, or nothing listed is.
    pub fn is_on_head(&self, sha: Oid) -> bool {
        !self.has_head || self.get(sha).is_none_or(|commit| commit.is_on_head)
    }

    /// Returns how many commits are folded into a merge.
    pub fn folded_count(&self, sha: Oid) -> usize {
        self.get(sha).map_or(0, |commit| commit.folded_count)
    }

    pub fn foldable_merges(&self) -> impl Iterator<Item = Oid> + '_ {
        self.commits
            .iter()
            .filter(|commit| commit.is_foldable)
            .map(|commit| commit.data.sha)
    }

    /// Returns the merge that brought the commit in, which is the one it can be folded into.
    pub fn merge_of(&self, sha: Oid) -> Option<Oid> {
        let mut node = self.get(sha)?.node;
        while node != ROOT {
            let parent = self.nodes.get(node as usize)?;
            if let Some(merge) = parent.merge {
                return Some(self.commits[merge as usize].data.sha);
            }
            node = parent.parent;
        }
        None
    }

    /// Adds the commits that git lists next. Returns those that are shown.
    pub fn add_commits(
        &mut self,
        commits: &[Arc<InitialGraphCommitData>],
        folded: &HashSet<Oid>,
    ) -> Vec<Arc<InitialGraphCommitData>> {
        if self.nodes.is_empty() {
            self.nodes.push(Node {
                parent: ROOT,
                jump: ROOT,
                depth: 0,
                merge: None,
            });
        }
        let start = self.commits.len();
        for data in commits {
            self.add_commit(data);
        }
        self.show(start, folded)
    }

    /// Decides anew which commits are shown. Returns those that are.
    pub fn refold(&mut self, folded: &HashSet<Oid>) -> Vec<Arc<InitialGraphCommitData>> {
        self.places.clear();
        self.row_count = 0;
        self.show(0, folded)
    }

    fn add_commit(&mut self, data: &Arc<InitialGraphCommitData>) {
        let index = self.commits.len() as u32;
        let link = self.links.remove(&data.sha).unwrap_or_default();
        let is_head = is_checked_out(&data.ref_names);
        let is_on_head = is_head || link.is_on_head;
        self.has_head |= is_head;
        let parent = if is_head { None } else { link.node };
        if let Some(merge) = parent.and_then(|node| self.nodes[node as usize].merge) {
            self.commits[merge as usize].is_foldable = true;
        }
        let node = self.add_node(parent.unwrap_or(ROOT), None);

        let mut merge_node = None;
        for (position, parent) in data.parents.iter().enumerate() {
            let parent_node = if position == 0 {
                node
            } else {
                *merge_node.get_or_insert_with(|| self.add_node(node, Some(index)))
            };
            let link = self.links.get(parent).copied().unwrap_or_default();
            let closest = link
                .node
                .map_or(parent_node, |other| self.common_node(other, parent_node));
            self.links.insert(
                *parent,
                Link {
                    node: Some(closest),
                    is_on_head: is_on_head || link.is_on_head,
                },
            );
        }
        self.indices.insert(data.sha, index);
        self.commits.push(HistoryCommit {
            data: data.clone(),
            node,
            is_foldable: false,
            is_on_head,
            place: Place::Row(0),
            folded_count: 0,
        });
    }

    fn add_node(&mut self, parent: u32, merge: Option<u32>) -> u32 {
        let up = &self.nodes[parent as usize];
        let jump = &self.nodes[up.jump as usize];
        let is_even = up.depth - jump.depth == jump.depth - self.nodes[jump.jump as usize].depth;
        self.nodes.push(Node {
            parent,
            jump: if is_even { jump.jump } else { parent },
            depth: up.depth + 1,
            merge,
        });
        self.nodes.len() as u32 - 1
    }

    fn common_node(&self, mut a: u32, mut b: u32) -> u32 {
        let node = |index: u32| &self.nodes[index as usize];
        if node(a).depth < node(b).depth {
            std::mem::swap(&mut a, &mut b);
        }
        while node(a).depth > node(b).depth {
            a = if node(node(a).jump).depth >= node(b).depth {
                node(a).jump
            } else {
                node(a).parent
            };
        }
        while a != b {
            if node(a).jump != node(b).jump {
                (a, b) = (node(a).jump, node(b).jump);
            } else {
                (a, b) = (node(a).parent, node(b).parent);
            }
        }
        a
    }

    /// Places the commits from an index on. A commit is folded if all its children are, or are
    /// folded merges that bring it in.
    fn show(&mut self, start: usize, folded: &HashSet<Oid>) -> Vec<Arc<InitialGraphCommitData>> {
        let mut shown = Vec::with_capacity(self.commits.len() - start);
        for index in start..self.commits.len() {
            let data = self.commits[index].data.clone();
            let folded_into = self.places.remove(&data.sha).flatten();
            let folded_into = folded_into.filter(|_| !is_checked_out(&data.ref_names));
            let is_folded_merge = data.parents.len() > 1 && folded.contains(&data.sha);

            for (position, parent) in data.parents.iter().enumerate() {
                let folds = is_folded_merge && position > 0;
                let place = folded_into.or(folds.then_some(index as u32));
                self.places
                    .entry(*parent)
                    .and_modify(|other| *other = other.and(place))
                    .or_insert(place);
            }

            self.commits[index].folded_count = 0;
            self.commits[index].place = match folded_into {
                Some(merge) => {
                    self.commits[merge as usize].folded_count += 1;
                    Place::FoldedInto(merge)
                }
                None => {
                    self.row_count += 1;
                    shown.push(if is_folded_merge {
                        let mut data = (*data).clone();
                        data.parents.truncate(1);
                        Arc::new(data)
                    } else {
                        data
                    });
                    Place::Row(self.row_count - 1)
                }
            };
        }
        shown
    }
}

/// Loads which merges of a repository are folded.
pub(super) fn load_folded_merges(repository: &Entity<Repository>, cx: &App) -> HashSet<Oid> {
    let key = folded_merges_key(repository, cx);
    let saved = KeyValueStore::global(cx).read_kvp(&key).log_err().flatten();
    saved
        .iter()
        .flat_map(|merges| merges.split(' '))
        .filter_map(|sha| sha.parse().ok())
        .collect()
}

pub(super) fn save_folded_merges(repository: &Entity<Repository>, folded: &HashSet<Oid>, cx: &App) {
    let store = KeyValueStore::global(cx);
    let key = folded_merges_key(repository, cx);
    let merges = folded.iter().map(Oid::to_string).collect::<Vec<_>>();
    cx.background_spawn(async move {
        store.write_kvp(key, merges.join(" ")).await.log_err();
    })
    .detach();
}

fn folded_merges_key(repository: &Entity<Repository>, cx: &App) -> String {
    let path = &repository.read(cx).work_directory_abs_path;
    format!("git_graph_folded_merges:{}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(index: usize) -> Oid {
        Oid::from_bytes(&[index as u8; 20]).unwrap()
    }

    /// Creates a history from the parents of each commit; `head` is checked out.
    fn list_commits(parents: &[&[usize]], head: usize) -> Vec<Arc<InitialGraphCommitData>> {
        let commit = |(index, parents): (usize, &&[usize])| {
            Arc::new(InitialGraphCommitData {
                sha: oid(index),
                parents: parents.iter().map(|parent| oid(*parent)).collect(),
                ref_names: (index == head)
                    .then(|| "HEAD -> main".into())
                    .into_iter()
                    .collect(),
            })
        };
        parents.iter().enumerate().map(commit).collect()
    }

    fn folds(commits: &[Arc<InitialGraphCommitData>], merges: &[usize]) -> (History, Vec<usize>) {
        let folded = merges.iter().map(|merge| oid(*merge)).collect();
        let mut history = History::default();
        let mut shown = Vec::new();
        for commit in commits {
            shown.extend(history.add_commits(std::slice::from_ref(commit), &folded));
        }
        let again = history.refold(&folded);
        let index = |commit: &Arc<InitialGraphCommitData>| commit.sha.as_bytes()[0] as usize;
        let shown = shown.iter().map(index).collect::<Vec<_>>();
        assert_eq!(again.iter().map(index).collect::<Vec<_>>(), shown);
        (history, shown)
    }

    #[test]
    fn test_folding_nested_merges() {
        let commits = list_commits(&[&[6, 1], &[4, 2], &[3], &[5], &[5], &[6], &[]], 0);
        let (history, shown) = folds(&commits, &[]);
        assert_eq!(shown, [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(history.foldable_merges().count(), 2);
        assert_eq!(history.merge_of(oid(3)), Some(oid(1)));
        assert_eq!(history.merge_of(oid(5)), Some(oid(0)));
        assert_eq!(history.merge_of(oid(6)), None);

        let (history, shown) = folds(&commits, &[1]);
        assert_eq!(shown, [0, 1, 4, 5, 6]);
        assert_eq!(history.folded_into(oid(3)), Some(oid(1)));
        assert_eq!(history.folded_count(oid(1)), 2);
        assert_eq!(history.row(oid(5)), Some(3));

        let (history, shown) = folds(&commits, &[0, 1]);
        assert_eq!(shown, [0, 6]);
        assert_eq!(history.folded_count(oid(0)), 5);
    }

    #[test]
    fn test_what_else_leads_to_is_not_folded() {
        let commits = list_commits(&[&[3, 2], &[2], &[4], &[4], &[]], 0);
        let (history, _) = folds(&commits, &[]);
        assert!(!history.is_foldable(oid(0)));

        let commits = list_commits(&[&[3, 1], &[2], &[4], &[4], &[]], 2);
        let (history, shown) = folds(&commits, &[0]);
        assert_eq!(shown, [0, 2, 3, 4]);
        assert!(history.is_foldable(oid(0)));
        assert!(!history.is_on_head(oid(3)));
        assert!(history.is_on_head(oid(4)));
    }
}
