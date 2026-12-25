//! Gives each branch of the graph its color.
//!
//! The colors come from the lanes that the whole history needs, so they stay the same when merges
//! are folded and the lanes move together.

use super::*;

#[derive(Copy, Clone, Debug)]
pub(super) struct BranchColor(pub(super) u8);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Empty,
    Commits,
    Stash,
}

pub(super) struct BranchColors {
    color_count: usize,
    next_color: u8,
    lanes: Vec<Lane>,
    lane_colors: HashMap<usize, u8>,
    /// The lanes that lead to a commit that is still to come.
    lanes_to: HashMap<Oid, SmallVec<[usize; 1]>>,
    commits: HashMap<Oid, u8>,
}

impl BranchColors {
    pub fn new(color_count: usize) -> Self {
        Self {
            color_count,
            next_color: 0,
            lanes: Vec::new(),
            lane_colors: HashMap::default(),
            lanes_to: HashMap::default(),
            commits: HashMap::default(),
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.color_count);
    }

    pub fn get(&self, commit: Oid) -> BranchColor {
        BranchColor(self.commits.get(&commit).copied().unwrap_or_default())
    }

    /// Adds the commits that git lists next.
    pub fn add_commits(&mut self, commits: &[Arc<InitialGraphCommitData>]) {
        for commit in commits {
            let is_stash = is_stash(&commit.ref_names);
            let ended_lanes = self.lanes_to.remove(&commit.sha).unwrap_or_default();
            let lane = ended_lanes
                .iter()
                .copied()
                .filter(|lane| self.lanes[*lane] != Lane::Stash)
                .min()
                .unwrap_or_else(|| self.empty_lane(if is_stash { 1 } else { 0 }));
            if !is_stash {
                let color = self.lane_color(lane);
                self.commits.insert(commit.sha, color);
            }
            for lane in &ended_lanes {
                self.lanes[*lane] = Lane::Empty;
            }
            for (position, parent) in commit.parents.iter().enumerate() {
                let (lane, state) = if position == 0 {
                    (lane, if is_stash { Lane::Stash } else { Lane::Commits })
                } else {
                    let lane = self.empty_lane(0);
                    if ended_lanes.contains(&lane) {
                        self.lane_colors.remove(&lane);
                    }
                    (lane, Lane::Commits)
                };
                self.lanes[lane] = state;
                self.lanes_to.entry(*parent).or_default().push(lane);
            }
        }
    }

    fn empty_lane(&mut self, first: usize) -> usize {
        let empty = (first..self.lanes.len()).find(|lane| self.lanes[*lane] == Lane::Empty);
        empty.unwrap_or_else(|| {
            let lane = self.lanes.len().max(first);
            self.lanes.resize(lane + 1, Lane::Empty);
            lane
        })
    }

    fn lane_color(&mut self, lane: usize) -> u8 {
        *self.lane_colors.entry(lane).or_insert_with(|| {
            let color = self.next_color;
            let next = usize::from(color) + 1;
            self.next_color = if next < self.color_count {
                next as u8
            } else {
                1.min(self.color_count.saturating_sub(1)) as u8
            };
            color
        })
    }
}
