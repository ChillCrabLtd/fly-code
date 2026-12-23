pub use crate::commit_context_menu::{CopyCommitSha, CopyCommitTag, OpenCommitView};
use crate::{
    commit_context_menu::{
        CommitContextMenuData, CommitContextMenuSource, commit_context_menu,
        git_context_menu_tasks, git_task_context,
    },
    commit_details_pane::{CommitDetailsEvent, CommitDetailsPane},
    commit_tooltip::CommitAvatar,
    commit_view::{CommitView, CommitViewOptions},
    git_operations::{GitContext, GitRef, render_operation_in_progress},
    git_panel::GitPanel,
    git_timestamp::format_git_timestamp,
    git_workflow::{self, BuildWorkflowMenu},
    local_changes::LocalChangesView,
    refs_sidebar::{Page, remote_icons},
};
mod toolbar;

use collections::{BTreeMap, HashMap, IndexSet};
use db::kvp::KeyValueStore;
use editor::Editor;
use flycode_actions::{
    buffer_search,
    search::{SelectNextMatch, SelectPreviousMatch, ToggleCaseSensitive},
};
use git::{
    GitHostingProviderRegistry, GitRemote, Oid, parse_git_remote_url,
    repository::{InitialGraphCommitData, LogOrder, LogSource, SearchCommitArgs},
};
use gpui::{
    Action, Anchor, AnyElement, App, AvailableSpace, Bounds, ClickEvent, ClipboardItem,
    DefiniteLength, DevicePixels, DismissEvent, Div, DragMoveEvent, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, MouseButton, MouseDownEvent,
    PathBuilder, Pixels, Point, ScrollStrategy, SharedString, Subscription, Task,
    TextStyleRefinement, WeakEntity, Window, actions, anchored, container_query, deferred, point,
    prelude::*, px,
};
use menu::{Cancel, SelectFirst, SelectLast, SelectNext, SelectPrevious};
use picker::{Picker, PickerDelegate};
use project::project_settings::ProjectSettings;
use project::{
    ProjectPath, TaskSourceKind,
    git_store::{
        CommitDataState, GitGraphEvent, GitStore, GitStoreEvent, GraphDataResponse, Repository,
        RepositoryEvent, RepositoryId,
    },
};
use settings::{GitDateStyle, RegisterSetting, Settings};
use smallvec::{SmallVec, smallvec};
use std::{
    cell::Cell,
    ops::Range,
    rc::Rc,
    sync::{Arc, OnceLock},
};
use task::ResolvedTask;

use theme::AccentColors;
use time::{OffsetDateTime, UtcOffset, format_description::BorrowedFormatItem};
use ui::{
    ButtonLike, ColumnWidthConfig, CommonAnimationExt as _, ContextMenu, ContextMenuEntry,
    HighlightedLabel, ListItem, ListItemSpacing, RedistributableColumnsState, Table,
    TableInteractionState, TableResizeBehavior, Tooltip, bind_redistributable_columns, prelude::*,
    redistribute_hidden_fractions, render_redistributable_columns_resize_handles,
    table_row::TableRow,
};
use util::ResultExt;
use workspace::{
    ItemNavHistory, ModalView, Workspace,
    item::{Item, ItemEvent, TabTooltipContent},
};

const COMMIT_CIRCLE_RADIUS: Pixels = px(3.5);
const COMMIT_CIRCLE_STROKE_WIDTH: Pixels = px(1.5);
const COMMIT_CIRCLE_HALO_WIDTH: Pixels = px(1.0);
const LANE_WIDTH: Pixels = px(14.0);
const LEFT_PADDING: Pixels = px(4.0);
const LINE_WIDTH: Pixels = px(2.0);
const RESIZE_HANDLE_WIDTH: f32 = 8.0;
const COMMIT_TAG_LIST_WIDTH_IN_REMS: Rems = rems(10.);
const COLUMN_COUNT: usize = 4;
/// Below this width, the view leaves out labels and columns that would not fit.
const COMPACT_WIDTH: Pixels = px(620.);
const COLUMN_LABELS: [&str; COLUMN_COUNT] = ["Description", "Author", "Commit", "Date"];
/// How much of the first column the graph can take from the descriptions.
const MAX_GRAPH_FRACTION: f32 = 0.6;
const DEFAULT_DETAILS_FRACTION: f32 = 0.45;
const DETAILS_HIDDEN_KEY: &str = "git_graph_details_hidden";
const ROW_HEIGHT: Rems = rems(1.5);

const REF_CHIP_GAP: Rems = rems(0.25);
/// How much of the space for the description the references can take.
const MAX_REFS_FRACTION: f32 = 0.5;

fn ref_badge() -> Div {
    h_flex()
        .px_1()
        .gap_0p5()
        .border_1()
        .rounded_sm()
        .overflow_hidden()
}

fn ref_count_badge(count: usize) -> Div {
    ref_badge().flex_none().child(
        Label::new(format!("+{count}"))
            .size(LabelSize::Small)
            .color(Color::Muted),
    )
}

/// A reference, with the branches of the same name that remotes have at the same commit.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RefGroup {
    name: SharedString,
    remote_branches: Vec<SharedString>,
}

enum RefChipMeasurement {
    Reference(usize),
    Overflow(usize),
}

fn fitting_ref_count(
    ref_count: usize,
    available_width: DevicePixels,
    gap: DevicePixels,
    mut measure: impl FnMut(RefChipMeasurement) -> DevicePixels,
) -> usize {
    if ref_count <= 1 {
        return ref_count;
    }

    let mut prefix_width = DevicePixels(0);
    let mut visible_count = 1;
    for index in 0..ref_count {
        if index > 0 {
            prefix_width += gap;
        }
        prefix_width += measure(RefChipMeasurement::Reference(index));
        if prefix_width > available_width {
            break;
        }
        let count = index + 1;
        if count == ref_count {
            return count;
        }
        if prefix_width + gap + measure(RefChipMeasurement::Overflow(ref_count - count))
            <= available_width
        {
            visible_count = count;
        }
    }
    visible_count
}

/// Resizes the details of the selected commit.
struct DraggedDetailsHandle;
struct CommitTagPicker {
    picker: Entity<Picker<CommitTagPickerDelegate>>,
}

impl CommitTagPicker {
    fn new(tag_names: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let delegate = CommitTagPickerDelegate {
            picker: cx.entity().downgrade(),
            tag_names,
            selected_index: 0,
        };
        let picker = cx.new(|cx| {
            Picker::nonsearchable_uniform_list(delegate, window, cx)
                .initial_width(COMMIT_TAG_LIST_WIDTH_IN_REMS)
        });
        Self { picker }
    }
}

impl EventEmitter<DismissEvent> for CommitTagPicker {}
impl ModalView for CommitTagPicker {}

impl Focusable for CommitTagPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for CommitTagPicker {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().child(self.picker.clone())
    }
}

struct CommitTagPickerDelegate {
    picker: WeakEntity<CommitTagPicker>,
    tag_names: Vec<SharedString>,
    selected_index: usize,
}

impl PickerDelegate for CommitTagPickerDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "commit-tag"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Copy Tag".into()
    }

    fn match_count(&self) -> usize {
        self.tag_names.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(
        &mut self,
        ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = ix;
    }

    fn update_matches(
        &mut self,
        _query: String,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        Task::ready(())
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        if let Some(tag_name) = self.tag_names.get(self.selected_index) {
            cx.write_to_clipboard(ClipboardItem::new_string(tag_name.to_string()));
        }
        self.dismissed(window, cx);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.picker
            .update(cx, |_this, cx| cx.emit(DismissEvent))
            .ok();
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        Some(
            ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .child(Label::new(self.tag_names.get(ix)?.clone())),
        )
    }
}

enum QueryState {
    Pending(SharedString),
    Confirmed((SharedString, Task<()>)),
    Empty,
}

impl QueryState {
    fn next_state(&mut self) {
        match self {
            Self::Confirmed((query, _)) => *self = Self::Pending(std::mem::take(query)),
            _ => {}
        };
    }
}

struct SearchState {
    case_sensitive: bool,
    editor: Entity<Editor>,
    state: QueryState,
    matches: IndexSet<Oid>,
    selected_index: Option<usize>,
}

actions!(
    git_graph,
    [
        /// Opens the Git Graph Tab.
        Open,
        /// Focuses the search field.
        FocusSearch,
        /// Focuses the next git graph tab stop.
        FocusNextTabStop,
        /// Focuses the previous git graph tab stop.
        FocusPreviousTabStop,
        /// Selects a commit half a page above the current selection.
        ScrollUp,
        /// Selects a commit half a page below the current selection.
        ScrollDown,
        /// Shows or hides the details of the selected commit.
        ToggleCommitDetails,
        /// Shows the changes of the working copy, to stage and commit them.
        ShowLocalChanges,
        /// Shows the commits.
        ShowAllCommits,
        /// Shows or hides the list of branches, tags, stashes, worktrees and submodules.
        /// Shows or hides commits that no branch or tag leads to anymore, to restore them.
        ToggleLostCommits,
    ]
);

/// Opens the Git Graph Tab at a specific commit.
#[derive(Clone, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = git_graph)]
pub struct OpenAtCommit {
    pub sha: String,
}

fn date_format() -> &'static [BorrowedFormatItem<'static>] {
    static FORMAT: OnceLock<Vec<BorrowedFormatItem<'static>>> = OnceLock::new();
    FORMAT.get_or_init(|| {
        time::format_description::parse(
            "[day padding:none] [month repr:short] [year] at [hour]:[minute]",
        )
        .unwrap_or_default()
    })
}

#[derive(Clone, Debug, RegisterSetting)]
pub(crate) struct GitGraphSettings {
    pub date_style: GitDateStyle,
}

impl Settings for GitGraphSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        Self {
            date_style: content.git_graph.as_ref().unwrap().date_style.unwrap(),
        }
    }
}

fn format_timestamp(timestamp: i64, date_style: GitDateStyle, cx: &App) -> String {
    let Ok(datetime) = OffsetDateTime::from_unix_timestamp(timestamp) else {
        return "Unknown".to_string();
    };

    if date_style == GitDateStyle::Relative {
        return format_git_timestamp(datetime, time_format::TimestampFormat::Relative, cx);
    }
    let local_offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    let local_datetime = datetime.to_offset(local_offset);

    ProjectSettings::get_global(cx)
        .git
        .date_format
        .format(local_datetime)
        .unwrap_or_else(|| {
            let now = OffsetDateTime::now_utc().to_offset(local_offset);
            format_absolute_timestamp(local_datetime, now)
        })
}

/// Formats the date of a commit where there is space for all of it.
pub(crate) fn format_commit_date(timestamp: i64, cx: &App) -> String {
    format_timestamp(timestamp, GitDateStyle::Absolute, cx)
}

fn format_absolute_timestamp(datetime: OffsetDateTime, now: OffsetDateTime) -> String {
    let time = format!("{:02}:{:02}", datetime.hour(), datetime.minute());
    if datetime.date() == now.date() {
        return format!("Today at {time}");
    }
    if Some(datetime.date()) == now.date().previous_day() {
        return format!("Yesterday at {time}");
    }
    datetime.format(date_format()).unwrap_or_default()
}

fn accent_colors_count(accents: &AccentColors) -> usize {
    accents.0.len()
}

#[derive(Copy, Clone, Debug)]
struct BranchColor(u8);

#[derive(Debug)]
enum LaneState {
    Empty,
    Active {
        child: Oid,
        parent: Oid,
        color: Option<BranchColor>,
        starting_row: usize,
        starting_col: usize,
        destination_column: Option<usize>,
        segments: SmallVec<[CommitLineSegment; 1]>,
    },
}

impl LaneState {
    fn to_commit_lines(
        &mut self,
        ending_row: usize,
        lane_column: usize,
        parent_column: usize,
        parent_color: BranchColor,
    ) -> Option<CommitLine> {
        let state = std::mem::replace(self, LaneState::Empty);

        match state {
            LaneState::Active {
                #[cfg_attr(not(test), allow(unused_variables))]
                parent,
                #[cfg_attr(not(test), allow(unused_variables))]
                child,
                color,
                starting_row,
                starting_col,
                destination_column,
                mut segments,
            } => {
                let final_destination = destination_column.unwrap_or(parent_column);
                let final_color = color.unwrap_or(parent_color);

                Some(CommitLine {
                    #[cfg(test)]
                    child,
                    #[cfg(test)]
                    parent,
                    child_column: starting_col,
                    full_interval: starting_row..ending_row,
                    color_idx: final_color.0 as usize,
                    segments: {
                        match segments.last_mut() {
                            Some(CommitLineSegment::Straight { to_row })
                                if *to_row == usize::MAX =>
                            {
                                if final_destination != lane_column {
                                    *to_row = ending_row - 1;

                                    let curved_line = CommitLineSegment::Curve {
                                        to_column: final_destination,
                                        on_row: ending_row,
                                        curve_kind: CurveKind::Checkout,
                                    };

                                    if *to_row == starting_row {
                                        let last_index = segments.len() - 1;
                                        segments[last_index] = curved_line;
                                    } else {
                                        segments.push(curved_line);
                                    }
                                } else {
                                    *to_row = ending_row;
                                }
                            }
                            Some(CommitLineSegment::Curve {
                                on_row,
                                to_column,
                                curve_kind,
                            }) if *on_row == usize::MAX => {
                                if *to_column == usize::MAX {
                                    *to_column = final_destination;
                                }
                                if matches!(curve_kind, CurveKind::Merge) {
                                    *on_row = starting_row + 1;
                                    if *on_row < ending_row {
                                        if *to_column != final_destination {
                                            segments.push(CommitLineSegment::Straight {
                                                to_row: ending_row - 1,
                                            });
                                            segments.push(CommitLineSegment::Curve {
                                                to_column: final_destination,
                                                on_row: ending_row,
                                                curve_kind: CurveKind::Checkout,
                                            });
                                        } else {
                                            segments.push(CommitLineSegment::Straight {
                                                to_row: ending_row,
                                            });
                                        }
                                    } else if *to_column != final_destination {
                                        segments.push(CommitLineSegment::Curve {
                                            to_column: final_destination,
                                            on_row: ending_row,
                                            curve_kind: CurveKind::Checkout,
                                        });
                                    }
                                } else {
                                    *on_row = ending_row;
                                    if *to_column != final_destination {
                                        segments.push(CommitLineSegment::Straight {
                                            to_row: ending_row,
                                        });
                                        segments.push(CommitLineSegment::Curve {
                                            to_column: final_destination,
                                            on_row: ending_row,
                                            curve_kind: CurveKind::Checkout,
                                        });
                                    }
                                }
                            }
                            Some(CommitLineSegment::Curve {
                                on_row, to_column, ..
                            }) => {
                                if *on_row < ending_row {
                                    if *to_column != final_destination {
                                        segments.push(CommitLineSegment::Straight {
                                            to_row: ending_row - 1,
                                        });
                                        segments.push(CommitLineSegment::Curve {
                                            to_column: final_destination,
                                            on_row: ending_row,
                                            curve_kind: CurveKind::Checkout,
                                        });
                                    } else {
                                        segments.push(CommitLineSegment::Straight {
                                            to_row: ending_row,
                                        });
                                    }
                                } else if *to_column != final_destination {
                                    segments.push(CommitLineSegment::Curve {
                                        to_column: final_destination,
                                        on_row: ending_row,
                                        curve_kind: CurveKind::Checkout,
                                    });
                                }
                            }
                            _ => {}
                        }

                        segments
                    },
                })
            }
            LaneState::Empty => None,
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            LaneState::Empty => true,
            LaneState::Active { .. } => false,
        }
    }
}

struct CommitEntry {
    data: Arc<InitialGraphCommitData>,
    lane: usize,
    color_idx: usize,
}

type ActiveLaneIdx = usize;

enum AllCommitCount {
    NotLoaded,
    Loading(usize),
    FullyLoaded(usize),
}

#[derive(Debug)]
enum CurveKind {
    Merge,
    Checkout,
}

#[derive(Debug)]
enum CommitLineSegment {
    Straight {
        to_row: usize,
    },
    Curve {
        to_column: usize,
        on_row: usize,
        curve_kind: CurveKind,
    },
}

#[derive(Debug)]
struct CommitLine {
    #[cfg(test)]
    child: Oid,
    #[cfg(test)]
    parent: Oid,
    child_column: usize,
    full_interval: Range<usize>,
    color_idx: usize,
    segments: SmallVec<[CommitLineSegment; 1]>,
}

impl CommitLine {
    fn get_first_visible_segment_idx(&self, first_visible_row: usize) -> Option<(usize, usize)> {
        if first_visible_row > self.full_interval.end {
            return None;
        } else if first_visible_row <= self.full_interval.start {
            return Some((0, self.child_column));
        }

        let mut current_column = self.child_column;

        for (idx, segment) in self.segments.iter().enumerate() {
            match segment {
                CommitLineSegment::Straight { to_row } => {
                    if *to_row >= first_visible_row {
                        return Some((idx, current_column));
                    }
                }
                CommitLineSegment::Curve {
                    to_column, on_row, ..
                } => {
                    if *on_row >= first_visible_row {
                        return Some((idx, current_column));
                    }
                    current_column = *to_column;
                }
            }
        }

        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CommitLineKey {
    child: Oid,
    parent: Oid,
}

struct GraphData {
    lane_states: SmallVec<[LaneState; 8]>,
    lane_colors: HashMap<ActiveLaneIdx, BranchColor>,
    parent_to_lanes: HashMap<Oid, SmallVec<[usize; 1]>>,
    next_color: BranchColor,
    accent_colors_count: usize,
    commits: Vec<Rc<CommitEntry>>,
    max_commit_count: AllCommitCount,
    max_lanes: usize,
    lines: Vec<Rc<CommitLine>>,
    active_commit_lines: HashMap<CommitLineKey, usize>,
    active_commit_lines_by_parent: HashMap<Oid, SmallVec<[usize; 1]>>,
}

impl GraphData {
    fn new(accent_colors_count: usize) -> Self {
        GraphData {
            lane_states: SmallVec::default(),
            lane_colors: HashMap::default(),
            parent_to_lanes: HashMap::default(),
            next_color: BranchColor(0),
            accent_colors_count,
            commits: Vec::default(),
            max_commit_count: AllCommitCount::NotLoaded,
            max_lanes: 0,
            lines: Vec::default(),
            active_commit_lines: HashMap::default(),
            active_commit_lines_by_parent: HashMap::default(),
        }
    }

    fn clear(&mut self) {
        self.lane_states.clear();
        self.lane_colors.clear();
        self.parent_to_lanes.clear();
        self.commits.clear();
        self.lines.clear();
        self.active_commit_lines.clear();
        self.active_commit_lines_by_parent.clear();
        self.next_color = BranchColor(0);
        self.max_commit_count = AllCommitCount::NotLoaded;
        self.max_lanes = 0;
    }

    fn first_empty_lane_idx(&mut self) -> ActiveLaneIdx {
        self.lane_states
            .iter()
            .position(LaneState::is_empty)
            .unwrap_or_else(|| {
                self.lane_states.push(LaneState::Empty);
                self.lane_states.len() - 1
            })
    }

    fn get_lane_color(&mut self, lane_idx: ActiveLaneIdx) -> BranchColor {
        let accent_colors_count = self.accent_colors_count;
        *self.lane_colors.entry(lane_idx).or_insert_with(|| {
            let color_idx = self.next_color;
            self.next_color = BranchColor((self.next_color.0 + 1) % accent_colors_count as u8);
            color_idx
        })
    }

    fn add_commits(&mut self, commits: &[Arc<InitialGraphCommitData>]) {
        self.commits.reserve(commits.len());
        self.lines.reserve(commits.len() / 2);

        for commit in commits.iter() {
            let commit_row = self.commits.len();

            let commit_lane = self
                .parent_to_lanes
                .get(&commit.sha)
                .and_then(|lanes| lanes.iter().min().copied());

            let commit_lane = commit_lane.unwrap_or_else(|| self.first_empty_lane_idx());

            let commit_color = self.get_lane_color(commit_lane);

            if let Some(lanes) = self.parent_to_lanes.remove(&commit.sha) {
                for lane_column in lanes {
                    let state = &mut self.lane_states[lane_column];

                    if let LaneState::Active {
                        starting_row,
                        segments,
                        ..
                    } = state
                    {
                        if let Some(CommitLineSegment::Curve {
                            to_column,
                            curve_kind: CurveKind::Merge,
                            ..
                        }) = segments.first_mut()
                        {
                            let curve_row = *starting_row + 1;
                            let would_overlap =
                                if lane_column != commit_lane && curve_row < commit_row {
                                    self.commits[curve_row..commit_row]
                                        .iter()
                                        .any(|c| c.lane == commit_lane)
                                } else {
                                    false
                                };

                            if would_overlap {
                                *to_column = lane_column;
                            }
                        }
                    }

                    if let Some(commit_line) =
                        state.to_commit_lines(commit_row, lane_column, commit_lane, commit_color)
                    {
                        self.lines.push(Rc::new(commit_line));
                    }
                }
            }

            commit
                .parents
                .iter()
                .enumerate()
                .for_each(|(parent_idx, parent)| {
                    if parent_idx == 0 {
                        self.lane_states[commit_lane] = LaneState::Active {
                            parent: *parent,
                            child: commit.sha,
                            color: Some(commit_color),
                            starting_col: commit_lane,
                            starting_row: commit_row,
                            destination_column: None,
                            segments: smallvec![CommitLineSegment::Straight { to_row: usize::MAX }],
                        };

                        self.parent_to_lanes
                            .entry(*parent)
                            .or_default()
                            .push(commit_lane);
                    } else {
                        let new_lane = self.first_empty_lane_idx();

                        self.lane_states[new_lane] = LaneState::Active {
                            parent: *parent,
                            child: commit.sha,
                            color: None,
                            starting_col: commit_lane,
                            starting_row: commit_row,
                            destination_column: None,
                            segments: smallvec![CommitLineSegment::Curve {
                                to_column: usize::MAX,
                                on_row: usize::MAX,
                                curve_kind: CurveKind::Merge,
                            },],
                        };

                        self.parent_to_lanes
                            .entry(*parent)
                            .or_default()
                            .push(new_lane);
                    }
                });

            self.max_lanes = self.max_lanes.max(self.lane_states.len());

            self.commits.push(Rc::new(CommitEntry {
                data: commit.clone(),
                lane: commit_lane,
                color_idx: commit_color.0 as usize,
            }));
        }

        self.max_commit_count = AllCommitCount::Loading(self.commits.len());
    }
}

pub fn init(cx: &mut App) {
    workspace::register_serializable_item::<GitGraph>(cx);

    cx.observe_new(|workspace: &mut workspace::Workspace, _, _| {
        workspace.register_action_renderer(|div, workspace, window, cx| {
            div.when_some(
                resolve_file_history_target(workspace, window, cx),
                |div, (repo_id, log_source)| {
                    let git_store = workspace.project().read(cx).git_store().clone();
                    let workspace = workspace.weak_handle();

                    div.on_action(move |_: &git::FileHistory, window, cx| {
                        let git_store = git_store.clone();
                        workspace
                            .update(cx, |workspace, cx| {
                                open_or_reuse_graph(
                                    workspace,
                                    repo_id,
                                    git_store,
                                    log_source.clone(),
                                    None,
                                    window,
                                    cx,
                                );
                            })
                            .ok();
                    })
                },
            )
            .when(
                workspace.project().read(cx).active_repository(cx).is_some(),
                |div| {
                    let workspace = workspace.weak_handle();

                    div.on_action({
                        let workspace = workspace.clone();
                        move |_: &Open, window, cx| {
                            workspace
                                .update(cx, |workspace, cx| {
                                    workspace.open_panel::<GitPanel>(window, cx);
                                    show_git_view(workspace, true, window, cx);
                                })
                                .ok();
                        }
                    })
                    .on_action(move |action: &OpenAtCommit, window, cx| {
                        let sha = action.sha.clone();
                        workspace
                            .update(cx, |workspace, cx| {
                                let Some(repo) = workspace.project().read(cx).active_repository(cx)
                                else {
                                    return;
                                };
                                let selected_repo_id = repo.read(cx).id;

                                let git_store = workspace.project().read(cx).git_store().clone();
                                open_or_reuse_graph(
                                    workspace,
                                    selected_repo_id,
                                    git_store,
                                    LogSource::All,
                                    Some(sha),
                                    window,
                                    cx,
                                );
                            })
                            .ok();
                    })
                },
            )
        });
    })
    .detach();
}

/// Resolves a `git::FileHistory` target from a known project path (used by
/// callers like `project_panel` that own a focused selection but cannot be
/// referenced from this module due to dependency direction).
pub fn resolve_file_history_target_from_project_path(
    workspace: &Workspace,
    project_path: &ProjectPath,
    cx: &App,
) -> Option<(RepositoryId, LogSource)> {
    let git_store = workspace.project().read(cx).git_store();
    let (repo, repo_path) = git_store
        .read(cx)
        .repository_and_path_for_project_path(project_path, cx)?;
    let log_source = if repo_path.is_empty() {
        LogSource::All
    } else {
        LogSource::Path(repo_path)
    };
    Some((repo.read(cx).id, log_source))
}

fn resolve_file_history_target(
    workspace: &Workspace,
    window: &Window,
    cx: &App,
) -> Option<(RepositoryId, LogSource)> {
    if let Some(panel) = workspace.panel::<crate::git_panel::GitPanel>(cx)
        && panel.read(cx).focus_handle(cx).contains_focused(window, cx)
        && let Some((repository, repo_path)) = panel.read(cx).selected_file_history_target()
    {
        return Some((repository.read(cx).id, LogSource::Path(repo_path)));
    }

    let editor = workspace.active_item_as::<Editor>(cx)?;

    let file = editor
        .read(cx)
        .file_at(editor.read(cx).selections.newest_anchor().head(), cx)?;
    let project_path = ProjectPath {
        worktree_id: file.worktree_id(cx),
        path: file.path().clone(),
    };

    let git_store = workspace.project().read(cx).git_store();
    let (repo, repo_path) = git_store
        .read(cx)
        .repository_and_path_for_project_path(&project_path, cx)?;
    Some((repo.read(cx).id, LogSource::Path(repo_path)))
}

/// Shows the commits or changes of the active repository, whichever the user looked at last.
pub(crate) fn show_git_view(
    workspace: &mut Workspace,
    focus: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<GitGraph>> {
    let project = workspace.project().read(cx);
    let repository = project.active_repository(cx)?.read(cx).id;
    let git_store = project.git_store().clone();
    let source = LogSource::All;
    Some(open_graph(
        workspace, repository, git_store, source, focus, window, cx,
    ))
}

pub fn open_or_reuse_graph(
    workspace: &mut Workspace,
    repo_id: RepositoryId,
    git_store: Entity<GitStore>,
    log_source: LogSource,
    sha: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let git_graph = open_graph(workspace, repo_id, git_store, log_source, true, window, cx);
    if let Some(sha) = sha {
        cx.defer(move |cx| {
            git_graph.update(cx, |graph, cx| {
                graph.select_commit_by_sha(sha.as_str(), cx);
            });
        });
    }
}

fn open_graph(
    workspace: &mut Workspace,
    repo_id: RepositoryId,
    git_store: Entity<GitStore>,
    log_source: LogSource,
    focus: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<GitGraph> {
    let existing = workspace.items_of_type::<GitGraph>(cx).find(|graph| {
        let graph = graph.read(cx);
        let is_same_source =
            graph.log_source == log_source || (graph.log_source.is_all() && log_source.is_all());
        graph.repo_id == repo_id && is_same_source
    });
    if let Some(existing) = existing {
        workspace.activate_item(&existing, true, focus, window, cx);
        return existing;
    }
    let workspace_handle = workspace.weak_handle();
    let git_graph = cx.new(|cx| {
        let mut graph = GitGraph::new(
            repo_id,
            git_store,
            workspace_handle,
            Some(log_source),
            window,
            cx,
        );
        graph.select_initial_commit(cx);
        graph
    });
    workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, focus, window, cx);
    git_graph
}

fn lane_center_x(bounds: Bounds<Pixels>, lane: f32) -> Pixels {
    bounds.origin.x + LEFT_PADDING + lane * LANE_WIDTH + LANE_WIDTH / 2.0
}

fn to_row_center(
    to_row: usize,
    row_height: Pixels,
    scroll_offset: Pixels,
    bounds: Bounds<Pixels>,
) -> Pixels {
    bounds.origin.y + to_row as f32 * row_height + row_height / 2.0 - scroll_offset
}

fn fill_circle(
    center_x: Pixels,
    center_y: Pixels,
    radius: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let mut builder = PathBuilder::fill();

    builder.move_to(point(center_x + radius, center_y));

    builder.arc_to(
        point(radius, radius),
        px(0.),
        false,
        true,
        point(center_x - radius, center_y),
    );
    builder.arc_to(
        point(radius, radius),
        px(0.),
        false,
        true,
        point(center_x + radius, center_y),
    );
    builder.close();

    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Draws the dot of a commit, with some space around it that lines do not cross.
fn draw_commit_circle(
    center_x: Pixels,
    center_y: Pixels,
    color: Hsla,
    background: Hsla,
    window: &mut Window,
) {
    fill_circle(
        center_x,
        center_y,
        COMMIT_CIRCLE_RADIUS + COMMIT_CIRCLE_HALO_WIDTH,
        background,
        window,
    );

    fill_circle(center_x, center_y, COMMIT_CIRCLE_RADIUS, color, window);
}

struct GitGraphContextMenu {
    menu: Entity<ContextMenu>,
    position: Point<Pixels>,
    target_entry_index: Option<usize>,
    _subscription: Subscription,
}

#[derive(Clone)]
struct RefMenuEntry {
    ref_name: Option<SharedString>,
    git_ref: Option<(GitRef, GitContext)>,
    git_tasks: Vec<(TaskSourceKind, ResolvedTask)>,
}

impl RefMenuEntry {
    fn add_entries(
        self,
        mut menu: ContextMenu,
        git_graph: &Entity<GitGraph>,
        window: &mut Window,
        cx: &App,
    ) -> ContextMenu {
        if let Some(ref_name) = self.ref_name {
            menu = menu.entry("Copy Ref Name", None, move |_window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(ref_name.to_string()));
            });
        }
        if let Some((git_ref, git)) = &self.git_ref {
            menu = git_ref.add_menu_entries(menu, git, cx);
        }

        if self.git_tasks.is_empty() {
            return menu;
        }
        menu = menu.separator().header("Custom Commands");

        for (task_source_kind, resolved_task) in self.git_tasks {
            let label = resolved_task.display_label().to_string();
            menu = menu.entry(
                label,
                None,
                window.handler_for(git_graph, move |this, window, cx| {
                    this.schedule_git_task(
                        task_source_kind.clone(),
                        resolved_task.clone(),
                        window,
                        cx,
                    );
                }),
            );
        }

        menu
    }
}

pub struct GitGraph {
    focus_handle: FocusHandle,
    search_state: SearchState,
    graph_data: GraphData,
    git_store: Entity<GitStore>,
    workspace: WeakEntity<Workspace>,
    context_menu: Option<GitGraphContextMenu>,
    table_interaction_state: Entity<TableInteractionState>,
    column_widths: Entity<RedistributableColumnsState>,
    /// Per-column visibility mask owned by the view (not the resize state) so columns can be
    /// hidden regardless of whether the table is resizable. `true` means the column is hidden.
    column_visibility: TableRow<bool>,
    /// Whether the view is too narrow for all columns and for labels in the toolbar.
    is_compact: bool,
    selected_entry_idx: Option<usize>,
    selected_commit_sha: Option<Oid>,
    hovered_entry_idx: Option<usize>,
    graph_canvas_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    log_source: LogSource,
    log_order: LogOrder,
    /// The commit is not among those listed if it is a stash.
    is_selected_commit_detached: bool,
    details: Option<Entity<CommitDetailsPane>>,
    is_details_open: bool,
    /// How much of the height the details take.
    details_fraction: f32,
    repo_id: RepositoryId,
    pending_select_sha: Option<Oid>,
    nav_history: Option<ItemNavHistory>,
    /// The icons of the services that the remotes are on, by the name of the remote.
    remote_icons: Rc<HashMap<String, IconName>>,
    remote_icons_task: Task<()>,
    page: Page,
    /// Created once the user looks at the page.
    local_changes: Option<Entity<LocalChangesView>>,
    is_search_open: bool,
    /// The history of a file starts with its latest change.
    selects_first_commit: bool,
}

impl GitGraph {
    fn invalidate_state(&mut self, cx: &mut Context<Self>) {
        if self.pending_select_sha.is_none() {
            self.pending_select_sha = self.selected_commit_sha;
        }
        self.selected_entry_idx = None;
        self.hovered_entry_idx = None;
        self.graph_data.clear();
        self.search_state.matches.clear();
        self.search_state.selected_index = None;
        self.search_state.state.next_state();
        self.context_menu = None;
        cx.emit(ItemEvent::Edit);
        cx.notify();
    }

    fn clear_selection(&mut self) {
        self.pending_select_sha = None;
        self.selected_entry_idx = None;
        self.selected_commit_sha = None;
        self.is_selected_commit_detached = false;
    }

    fn pending_selection_not_found(&mut self) {
        self.pending_select_sha = None;
        if self.selected_entry_idx.is_none() {
            self.clear_selection();
        }
    }

    /// Computes the height of a single commit row in the git graph.
    ///
    /// The returned value is snapped to the nearest physical pixel. This is
    /// required so that the canvas's float math and the `uniform_list` layout
    /// (which snaps to device pixels) agree on row positions; otherwise rows
    /// drift apart as the user scrolls when `ui_font_size` is fractional.
    fn row_height(window: &Window, _cx: &App) -> Pixels {
        let raw = ROW_HEIGHT.to_pixels(window.rem_size());
        let scale = window.scale_factor();

        (raw * scale).round() / scale
    }

    fn visible_row_count(&self, window: &Window, cx: &App) -> usize {
        let row_height = Self::row_height(window, cx);
        let viewport_height = self
            .table_interaction_state
            .read(cx)
            .scroll_handle
            .0
            .borrow()
            .last_item_size
            .map_or(window.viewport_size().height, |size| size.item.height);

        ((viewport_height / row_height).ceil() as usize).min(self.graph_data.commits.len())
    }

    fn is_path_history(&self) -> bool {
        matches!(self.log_source, LogSource::Path(_))
    }

    /// Returns which columns are not shown: those the user hid, and in a narrow view also the
    /// author and the hash, as long as another column is left.
    fn hidden_columns(&self) -> TableRow<bool> {
        let mut hidden = self.column_visibility.clone();
        if self.is_compact && (self.is_column_visible(0) || self.is_column_visible(3)) {
            hidden.as_mut_slice()[1] = true;
            hidden.as_mut_slice()[2] = true;
        }
        hidden
    }

    /// Follows the width of the view to switch between the full and the compact layout.
    fn track_width(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        gpui::canvas(
            move |bounds, window, cx| {
                let is_compact = bounds.size.width < COMPACT_WIDTH;
                let has_changed = this
                    .read_with(cx, |this, _| this.is_compact != is_compact)
                    .unwrap_or(false);
                if has_changed {
                    window.defer(cx, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.is_compact = is_compact;
                            cx.notify();
                        })
                        .ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    fn is_column_visible(&self, col_idx: usize) -> bool {
        !self
            .column_visibility
            .get(col_idx)
            .copied()
            .unwrap_or(false)
    }

    /// Returns the rightmost lane that is in use in each of the rows.
    fn rightmost_lanes(&self, rows: Range<usize>) -> Vec<usize> {
        let mut lanes = vec![0; rows.len()];
        let mut mark = |from: usize, to: usize, lane: usize| {
            for row in from.max(rows.start)..to.saturating_add(1).min(rows.end) {
                let rightmost = &mut lanes[row - rows.start];
                *rightmost = lane.max(*rightmost);
            }
        };
        if !self.is_path_history() {
            let loaded = rows.start..rows.end.min(self.graph_data.commits.len());
            for (row, commit) in loaded
                .clone()
                .zip(self.graph_data.commits.get(loaded).into_iter().flatten())
            {
                mark(row, row, commit.lane);
            }
            for line in &self.graph_data.lines {
                if line.full_interval.start >= rows.end || line.full_interval.end < rows.start {
                    continue;
                }
                let mut row = line.full_interval.start;
                let mut lane = line.child_column;
                for segment in &line.segments {
                    match segment {
                        CommitLineSegment::Straight { to_row } => {
                            mark(row, *to_row, lane);
                            row = *to_row;
                        }
                        CommitLineSegment::Curve {
                            to_column, on_row, ..
                        } => {
                            mark(row, *on_row, lane.max(*to_column));
                            row = *on_row;
                            lane = *to_column;
                        }
                    }
                }
            }
        }
        lanes
    }

    /// Returns where the description starts in a row whose graph ends at a lane.
    fn description_offset(rightmost_lane: usize) -> Pixels {
        LEFT_PADDING + LANE_WIDTH * (rightmost_lane + 1) as f32
    }

    /// Returns how much of the width each column takes; hidden ones take nothing.
    fn column_fractions(&self, window: &Window, cx: &App) -> [f32; COLUMN_COUNT] {
        let raw = self
            .column_widths
            .read(cx)
            .preview_fractions(window.rem_size());
        let fractions = redistribute_hidden_fractions(&raw, Some(&self.hidden_columns()));
        std::array::from_fn(|column| {
            if !self.hidden_columns().as_slice()[column] {
                fractions[column]
            } else {
                0.0
            }
        })
    }

    pub fn new(
        repo_id: RepositoryId,
        git_store: Entity<GitStore>,
        workspace: WeakEntity<Workspace>,
        log_source: Option<LogSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        cx.on_focus(&focus_handle, window, |_, _, cx| cx.notify())
            .detach();

        let accent_colors = cx.theme().accents();
        let graph = GraphData::new(accent_colors_count(accent_colors));
        let log_source = log_source.unwrap_or_default();
        let log_order = LogOrder::default();

        cx.subscribe(&git_store, |this, _, event, cx| match event {
            GitStoreEvent::RepositoryUpdated(updated_repo_id, repo_event, _) => {
                if this.repo_id == *updated_repo_id {
                    if let Some(repository) = this.get_repository(cx) {
                        this.on_repository_event(repository, repo_event, cx);
                    }
                }
            }
            _ => {}
        })
        .detach();

        let search_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search commits…", window, cx);
            editor
        });

        let table_interaction_state = cx.new(|cx| {
            let mut state = TableInteractionState::new(cx);
            state.focus_handle = state.focus_handle.tab_index(1).tab_stop(true);
            state
        });

        let column_widths = cx.new(|_cx| {
            RedistributableColumnsState::new(
                COLUMN_COUNT,
                vec![
                    DefiniteLength::Fraction(0.61),
                    DefiniteLength::Fraction(0.16),
                    DefiniteLength::Fraction(0.08),
                    DefiniteLength::Fraction(0.15),
                ],
                vec![TableResizeBehavior::Resizable; COLUMN_COUNT],
            )
        });
        let column_visibility = TableRow::from_element(false, COLUMN_COUNT);
        let mut row_height = Self::row_height(window, cx);
        let mut was_date_style = GitGraphSettings::get_global(cx).date_style;
        let mut was_date_format = ProjectSettings::get_global(cx).git.date_format.clone();

        cx.observe_global_in::<settings::SettingsStore>(window, move |this, window, cx| {
            let date_style = GitGraphSettings::get_global(cx).date_style;
            let date_format = &ProjectSettings::get_global(cx).git.date_format;
            if date_style != was_date_style || *date_format != was_date_format {
                was_date_style = date_style;
                was_date_format = date_format.clone();
                cx.notify();
            }
            let new_row_height = Self::row_height(window, cx);
            if new_row_height != row_height {
                this.table_interaction_state.update(cx, |state, _cx| {
                    state.scroll_handle.0.borrow_mut().last_item_size = None;
                });
                row_height = new_row_height;
                cx.notify();
            }
        })
        .detach();

        let mut this = GitGraph {
            focus_handle,
            git_store,
            search_state: SearchState {
                case_sensitive: false,
                editor: search_editor,
                matches: IndexSet::default(),
                selected_index: None,
                state: QueryState::Empty,
            },
            workspace,
            graph_data: graph,
            context_menu: None,
            table_interaction_state,
            column_widths,
            column_visibility,
            is_compact: false,
            selected_entry_idx: None,
            selected_commit_sha: None,
            hovered_entry_idx: None,
            graph_canvas_bounds: Rc::new(Cell::new(None)),
            is_selected_commit_detached: false,
            details: None,
            is_details_open: !KeyValueStore::global(cx)
                .read_kvp(DETAILS_HIDDEN_KEY)
                .log_err()
                .flatten()
                .is_some_and(|is_hidden| is_hidden == "true"),
            details_fraction: DEFAULT_DETAILS_FRACTION,
            log_source,
            log_order,
            repo_id,
            pending_select_sha: None,
            nav_history: None,
            remote_icons: Rc::default(),
            remote_icons_task: Task::ready(()),
            page: Page::default(),
            local_changes: None,
            is_search_open: false,
            selects_first_commit: false,
        };

        this.create_panes(window, cx);
        cx.observe_in(&cx.entity(), window, |this, _, window, cx| {
            this.show_selected_commit(window, cx);
        })
        .detach();

        this.fetch_initial_graph_data(cx);
        this
    }

    fn git_context(&self, cx: &App) -> Option<GitContext> {
        Some(GitContext {
            repository: self.get_repository(cx)?.downgrade(),
            workspace: self.workspace.clone(),
        })
    }

    /// Creates what is shown around the commits.
    fn create_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(git) = self.git_context(cx) else {
            return;
        };
        let details = cx.new(|cx| {
            let mut details = CommitDetailsPane::new(git.clone(), window, cx);
            if let LogSource::Path(path) = &self.log_source {
                details.prefer_path(path.clone());
            }
            details
        });
        cx.subscribe_in(&details, window, |this, _, event, window, cx| match event {
            CommitDetailsEvent::SelectCommit(commit) => this.select_commit_by_sha(*commit, cx),
            CommitDetailsEvent::Close => {
                this.toggle_commit_details(&ToggleCommitDetails, window, cx);
            }
        })
        .detach();
        self.details = Some(details);

        self.load_remote_icons(cx);
    }

    fn load_remote_icons(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.get_repository(cx) else {
            return;
        };
        let remote_urls = repository.update(cx, |repository, _| repository.remote_urls());
        self.remote_icons_task = cx.spawn(async move |this, cx| {
            let Ok(Ok(remote_urls)) = remote_urls.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.remote_icons = Rc::new(remote_icons(&remote_urls, cx));
                cx.notify();
            })
            .log_err();
        });
    }

    /// Returns the page that is shown for all commits of a repository.
    pub(crate) fn shown_page(&self, repository: RepositoryId) -> Option<Page> {
        (self.repo_id == repository && self.log_source.is_all()).then_some(self.page)
    }

    /// Shows a page, and a commit on it.
    pub(crate) fn show(
        &mut self,
        page: Page,
        commit: Option<Oid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_page(page, window, cx);
        if let Some(commit) = commit {
            self.show_commit(commit, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn draft(&self, cx: &App) -> String {
        self.local_changes
            .as_ref()
            .map(|view| view.read(cx).subject(cx))
            .unwrap_or_default()
    }

    pub(crate) fn write_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(Page::LocalChanges, window, cx);
        if let Some(local_changes) = &self.local_changes {
            local_changes.update(cx, |view, cx| view.focus_message(window, cx));
        }
    }

    fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_path_history() {
            return;
        }
        if page == Page::LocalChanges && self.local_changes.is_none() {
            let Some(git) = self.git_context(cx) else {
                return;
            };
            self.local_changes = Some(cx.new(|cx| LocalChangesView::new(git, window, cx)));
        }
        self.set_page(page, cx);
        self.focus_handle(cx).focus(window, cx);
    }

    fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        self.page = page;
        cx.notify();
    }

    /// Selects a commit, or only shows its details if it is not among those listed.
    fn show_commit(&mut self, commit: Oid, cx: &mut Context<Self>) {
        let is_stash = self
            .git_context(cx)
            .is_some_and(|git| git.stash_at(commit, cx).is_some());
        let is_listed = self
            .graph_data
            .commits
            .iter()
            .any(|entry| entry.data.sha == commit);
        if !is_stash || is_listed {
            self.select_commit_by_sha(commit, cx);
            return;
        }
        self.clear_selection();
        self.selected_commit_sha = Some(commit);
        self.is_selected_commit_detached = true;
        cx.notify();
    }

    fn show_selected_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selects_first_commit && !self.graph_data.commits.is_empty() {
            self.selects_first_commit = false;
            if self.selected_commit_sha.is_none() && self.pending_select_sha.is_none() {
                self.select_entry(0, ScrollStrategy::Nearest, cx);
            }
        }
        let Some(details) = &self.details else {
            return;
        };
        let ref_names = self
            .selected_entry_idx
            .and_then(|index| self.graph_data.commits.get(index))
            .map(|commit| commit.data.ref_names.clone())
            .unwrap_or_default();
        if self.selected_commit_sha.is_some()
            && self.selected_entry_idx.is_none()
            && !self.is_selected_commit_detached
        {
            return;
        }
        details.update(cx, |details, cx| {
            details.show(self.selected_commit_sha, ref_names.to_vec(), window, cx);
        });
    }

    fn toggle_commit_details(
        &mut self,
        _: &ToggleCommitDetails,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_details_open = !self.is_details_open;
        self.save_flag(DETAILS_HIDDEN_KEY, !self.is_details_open, cx);
        cx.notify();
    }

    fn save_flag(&self, key: &'static str, value: bool, cx: &App) {
        let store = KeyValueStore::global(cx);
        cx.background_spawn(async move {
            store
                .write_kvp(key.to_string(), value.to_string())
                .await
                .log_err();
        })
        .detach();
    }

    fn open_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(Page::AllCommits, window, cx);
        self.is_search_open = true;
        self.search_state
            .editor
            .update(cx, |editor, cx| editor.focus_handle(cx).focus(window, cx));
        self.activate_search_editor_if_focused(window, cx);
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_search_open = false;
        self.search_state
            .editor
            .update(cx, |editor, cx| editor.clear(window, cx));
        self.search(SharedString::default(), cx);
        self.focus_handle.focus(window, cx);
        cx.emit(ItemEvent::Edit);
    }

    fn on_repository_event(
        &mut self,
        repository: Entity<Repository>,
        event: &RepositoryEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            RepositoryEvent::GraphEvent((source, order), event)
                if source == &self.log_source && order == &self.log_order =>
            {
                match event {
                    GitGraphEvent::FullyLoaded => {
                        if let Some(oid) = self.pending_select_sha {
                            let pending_sha_index = repository
                                .read(cx)
                                .get_graph_data(source.clone(), *order)
                                .and_then(|data| data.commit_oid_to_index.get(&oid).copied());
                            match pending_sha_index {
                                Some(index) => {
                                    self.select_entry(index, ScrollStrategy::Nearest, cx)
                                }
                                None => self.pending_selection_not_found(),
                            }
                        }
                        let count = match self.graph_data.max_commit_count {
                            AllCommitCount::FullyLoaded(count) | AllCommitCount::Loading(count) => {
                                count
                            }
                            AllCommitCount::NotLoaded => 0,
                        };
                        self.graph_data.max_commit_count = AllCommitCount::FullyLoaded(count);
                        cx.notify();
                    }
                    GitGraphEvent::LoadingError => {
                        cx.notify();
                    }
                    GitGraphEvent::CountUpdated(commit_count) => {
                        let old_count = self.graph_data.commits.len();

                        if let Some(pending_selection_index) =
                            repository.update(cx, |repository, cx| {
                                let GraphDataResponse {
                                    commits,
                                    is_loading,
                                    error: _,
                                } = repository.graph_data(
                                    source.clone(),
                                    *order,
                                    old_count..*commit_count,
                                    cx,
                                );
                                self.graph_data.add_commits(commits);

                                let pending_sha_index = self.pending_select_sha.and_then(|oid| {
                                    repository.get_graph_data(source.clone(), *order).and_then(
                                        |data| data.commit_oid_to_index.get(&oid).copied(),
                                    )
                                });

                                if !is_loading && pending_sha_index.is_none() {
                                    self.pending_selection_not_found();
                                }

                                pending_sha_index
                            })
                        {
                            self.select_entry(pending_selection_index, ScrollStrategy::Nearest, cx);
                        }

                        cx.notify();
                    }
                }
            }
            RepositoryEvent::TagsChanged => {
                self.invalidate_state(cx);
            }
            RepositoryEvent::HeadChanged | RepositoryEvent::BranchListChanged => {
                self.load_remote_icons(cx);
                if repository.read(cx).scan_id > 1 {
                    self.invalidate_state(cx);
                }
            }
            RepositoryEvent::StashEntriesChanged if self.log_source.is_all() => {
                if repository.read(cx).scan_id > 2 {
                    self.invalidate_state(cx);
                }
            }
            RepositoryEvent::StatusesChanged => cx.notify(),
            RepositoryEvent::GraphEvent(_, _) => {}
            _ => {}
        }
    }

    fn fetch_initial_graph_data(&mut self, cx: &mut App) {
        if let Some(repository) = self.get_repository(cx) {
            repository.update(cx, |repository, cx| {
                let commits = repository
                    .graph_data(self.log_source.clone(), self.log_order, 0..usize::MAX, cx)
                    .commits;
                self.graph_data.add_commits(commits);
            });
        }
    }

    fn get_repository(&self, cx: &App) -> Option<Entity<Repository>> {
        let git_store = self.git_store.read(cx);
        git_store.repositories().get(&self.repo_id).cloned()
    }

    /// Checks whether a ref name from git's `%D` decoration
    ///  format refers to the currently checked-out branch.
    fn is_head_ref(ref_name: &str, head_branch_name: &Option<SharedString>) -> bool {
        head_branch_name.as_ref().is_some_and(|head| {
            ref_name == head.as_ref() || ref_name.strip_prefix("HEAD -> ") == Some(head.as_ref())
        })
    }

    /// Extracts a ref name (branch, remote ref, or tag) from a decoration in
    /// git's `%D` format, returning `None` for a detached `HEAD`.
    fn ref_name_from_decoration(decoration: &str) -> Option<SharedString> {
        let name = decoration
            .strip_prefix("tag: ")
            .or_else(|| decoration.strip_prefix("HEAD -> "))
            .unwrap_or(decoration);
        if name.is_empty() || name == "HEAD" {
            return None;
        }
        Some(SharedString::from(name.to_string()))
    }

    fn ref_chip(
        name: &SharedString,
        accent_color: Hsla,
        is_head: bool,
        background: Hsla,
        remote_icons: &HashMap<String, IconName>,
    ) -> Div {
        let label = Self::ref_name_from_decoration(name).unwrap_or_else(|| name.clone());
        let remote_icon = name
            .split_once('/')
            .and_then(|(remote, _)| remote_icons.get(remote));
        let icon = if is_head {
            Some(IconName::Check)
        } else if name.starts_with("tag: ") {
            Some(IconName::Hash)
        } else {
            remote_icon.copied()
        };
        let (fill, border) = if is_head { (0.35, 0.8) } else { (0.12, 0.5) };
        ref_badge()
            .min_w_0()
            .bg(background.blend(accent_color.opacity(fill)))
            .border_color(accent_color.opacity(border))
            .children(icon.map(|icon| Icon::new(icon).size(IconSize::XSmall)))
            .child(
                Label::new(label)
                    .size(LabelSize::Small)
                    .when(is_head, |label| label.weight(FontWeight::BOLD))
                    .truncate(),
            )
    }

    /// Puts remote branches next to the local branch of the same name.
    fn group_refs(
        ref_names: &[SharedString],
        head_branch_name: &Option<SharedString>,
        remote_icons: &HashMap<String, IconName>,
    ) -> Vec<RefGroup> {
        let mut ref_names = ref_names
            .iter()
            .filter(|name| !name.ends_with("/HEAD"))
            .cloned()
            .collect::<Vec<_>>();
        Self::prioritize_head_ref(&mut ref_names, head_branch_name);
        let mut groups = Vec::<RefGroup>::new();
        let (remote_branches, others): (Vec<_>, Vec<_>) = ref_names.into_iter().partition(|name| {
            name.split_once('/')
                .is_some_and(|(remote, _)| remote_icons.contains_key(remote))
        });
        groups.extend(others.into_iter().map(|name| RefGroup {
            name,
            remote_branches: Vec::new(),
        }));
        for remote_branch in remote_branches {
            let branch = remote_branch.split_once('/').map(|(_, branch)| branch);
            let local = groups.iter_mut().find(|group| {
                !group.name.starts_with("tag: ")
                    && Self::ref_name_from_decoration(&group.name).as_deref() == branch
            });
            match local {
                Some(group) => group.remote_branches.push(remote_branch),
                None => groups.push(RefGroup {
                    name: remote_branch,
                    remote_branches: Vec::new(),
                }),
            }
        }
        groups
    }

    fn prioritize_head_ref(
        ref_names: &mut [SharedString],
        head_branch_name: &Option<SharedString>,
    ) {
        if let Some(index) = ref_names
            .iter()
            .position(|name| Self::is_head_ref(name, head_branch_name))
        {
            ref_names[..=index].rotate_right(1);
        }
    }

    fn render_fitting_ref_chips(
        &self,
        groups: Vec<RefGroup>,
        head_branch_name: &Option<SharedString>,
        accent_color: Hsla,
        remote_icons: &HashMap<String, IconName>,
        commit_idx: usize,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let available_space = gpui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let scale_factor = window.scale_factor();
        let device_pixels = |width: Pixels| DevicePixels((width * scale_factor).round().to_i32());
        let gap = device_pixels(window.pixel_snap(REF_CHIP_GAP.to_pixels(window.rem_size())));
        let visible_count = fitting_ref_count(groups.len(), device_pixels(width), gap, |chip| {
            let mut element = match chip {
                RefChipMeasurement::Reference(index) => self.render_ref_group(
                    &groups[index],
                    accent_color,
                    head_branch_name,
                    remote_icons,
                    commit_idx,
                    cx,
                ),
                RefChipMeasurement::Overflow(hidden_count) => {
                    ref_count_badge(hidden_count).into_any_element()
                }
            };
            device_pixels(element.layout_as_root(available_space, window, cx).width)
        });

        h_flex()
            .max_w(width)
            .min_w_0()
            .flex_none()
            .gap(REF_CHIP_GAP)
            .children(
                groups
                    .iter()
                    .take(visible_count)
                    .enumerate()
                    .map(|(index, group)| {
                        div()
                            .min_w_0()
                            .when(index > 0, |this| this.flex_none())
                            .child(self.render_ref_group(
                                group,
                                accent_color,
                                head_branch_name,
                                remote_icons,
                                commit_idx,
                                cx,
                            ))
                    }),
            )
            .when(visible_count < groups.len(), |this| {
                let hidden_refs = groups[visible_count..]
                    .iter()
                    .flat_map(|group| std::iter::once(&group.name).chain(&group.remote_branches))
                    .cloned()
                    .collect();
                this.child(self.render_ref_count_chip(
                    hidden_refs,
                    groups.len() - visible_count,
                    accent_color,
                    commit_idx,
                    cx,
                ))
            })
            .into_any_element()
    }

    /// Renders a reference, after the icons of the remotes that have it at the same commit.
    fn render_ref_group(
        &self,
        group: &RefGroup,
        accent_color: Hsla,
        head_branch_name: &Option<SharedString>,
        remote_icons: &HashMap<String, IconName>,
        commit_idx: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let background = cx.theme().colors().editor_background;
        let remotes = group.remote_branches.iter().map(|name| {
            let icon = name
                .split_once('/')
                .and_then(|(remote, _)| remote_icons.get(remote))
                .copied()
                .unwrap_or(IconName::Server);
            let content = h_flex()
                .h_full()
                .px_0p5()
                .rounded_sm()
                .border_1()
                .border_color(accent_color.opacity(0.5))
                .bg(background.blend(accent_color.opacity(0.12)))
                .child(Icon::new(icon).size(IconSize::Small));
            self.render_ref_chip(name.clone(), content.into_any_element(), commit_idx, cx)
        });
        let chip = Self::ref_chip(
            &group.name,
            accent_color,
            Self::is_head_ref(&group.name, head_branch_name),
            background,
            remote_icons,
        );
        h_flex()
            .min_w_0()
            .items_stretch()
            .gap_0p5()
            .children(remotes.collect::<Vec<_>>())
            .child(self.render_ref_chip(
                group.name.clone(),
                chip.into_any_element(),
                commit_idx,
                cx,
            ))
            .into_any_element()
    }

    /// Renders a ref chip for the commit at `commit_idx`. Chips get a
    /// right-click handler that opens a ref-specific context menu, so that
    /// custom commands can be resolved against the clicked ref.
    fn render_ref_chip(
        &self,
        name: SharedString,
        content: AnyElement,
        commit_idx: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tooltip_text = name.clone();
        let chip_id = SharedString::from(format!("git-graph-ref-chip-{commit_idx}-{name}"));

        div()
            .debug_selector({
                let chip_id = chip_id.clone();
                move || chip_id.to_string()
            })
            .id(chip_id)
            .min_w_0()
            .overflow_hidden()
            .child(content)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();

                        this.deploy_ref_context_menu(
                            event.position,
                            commit_idx,
                            name.clone(),
                            window,
                            cx,
                        );
                    }
                }),
            )
            .tooltip(move |_window, cx| Tooltip::simple(tooltip_text.clone(), cx))
            .into_any_element()
    }

    fn render_ref_count_chip(
        &self,
        hidden_refs: Vec<SharedString>,
        hidden_count: usize,
        accent_color: gpui::Hsla,
        commit_idx: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hidden_refs_text = hidden_refs
            .iter()
            .map(|ref_name| format!("- {ref_name}"))
            .collect::<Vec<_>>()
            .join("\n");
        let chip_id = SharedString::from(format!("git-graph-ref-count-chip-{commit_idx}"));

        div()
            .id(chip_id)
            .debug_selector(move || format!("git-graph-ref-count-chip-{commit_idx}-{hidden_count}"))
            .flex_none()
            .cursor_pointer()
            .child(ref_count_badge(hidden_count).border_color(accent_color.opacity(0.25)))
            .tooltip(move |_window, cx| Tooltip::simple(hidden_refs_text.clone(), cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();

                    this.deploy_hidden_refs_context_menu(
                        event.position,
                        commit_idx,
                        hidden_refs.clone(),
                        window,
                        cx,
                    );
                }),
            )
            .into_any_element()
    }

    fn render_table_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Vec<AnyElement>> {
        let repository = self.get_repository(cx);

        let row_height = Self::row_height(window, cx);

        let remote = repository.as_ref().and_then(|repository| {
            let remote_url = repository.read(cx).default_remote_url()?;
            let provider_registry = GitHostingProviderRegistry::default_global(cx);
            let (provider, parsed) = parse_git_remote_url(provider_registry, &remote_url)?;
            Some(GitRemote {
                host: provider,
                owner: parsed.owner.into(),
                repo: parsed.repo.into(),
            })
        });

        let head_branch_name = repository.as_ref().and_then(|repository| {
            let branch = repository.read(cx).branch.as_ref()?;
            Some(SharedString::from(branch.name().to_string()))
        });
        let remote_icons = self.remote_icons.clone();
        let accent_colors = cx.theme().accents().clone();
        let rightmost_lanes = self.rightmost_lanes(range.clone());
        let first_row = range.start;

        if let Some(repository) = repository.as_ref() {
            const FETCH_RANGE: usize = 100;
            repository.update(cx, |repository, cx| {
                self.graph_data.commits[range.start.saturating_sub(FETCH_RANGE)
                    ..(range.end + FETCH_RANGE)
                        .min(self.graph_data.commits.len().saturating_sub(1))]
                    .iter()
                    .for_each(|commit| {
                        repository.fetch_commit_data(commit.data.sha, false, cx);
                    });
            });
        }

        range
            .map(|idx| {
                let Some((commit, repository)) =
                    self.graph_data.commits.get(idx).zip(repository.as_ref())
                else {
                    return (0..COLUMN_COUNT)
                        .map(|_| div().h(row_height).into_any_element())
                        .collect();
                };

                let data = repository.update(cx, |repository, cx| {
                    repository
                        .fetch_commit_data(commit.data.sha, false, cx)
                        .clone()
                });

                let short_sha = commit.data.sha.display_short();
                let mut formatted_time = String::new();
                let subject: SharedString;
                let author_name: SharedString;
                let author_email: Option<SharedString>;
                let mut has_description = false;

                if let CommitDataState::Loaded(ref data) = data {
                    subject = data.subject.clone();
                    has_description = data.message.trim().contains('\n');
                    author_name = data.author_name.clone();
                    author_email =
                        (!data.author_email.is_empty()).then(|| data.author_email.clone());
                    formatted_time = format_timestamp(
                        data.commit_timestamp,
                        GitGraphSettings::get_global(cx).date_style,
                        cx,
                    );
                } else {
                    subject = "Loading…".into();
                    author_name = SharedString::default();
                    author_email = None;
                }

                let weight = if is_checked_out(&commit.data.ref_names) {
                    FontWeight::BOLD
                } else {
                    FontWeight::NORMAL
                };
                let is_matched = self.search_state.matches.contains(&commit.data.sha);
                let column_label = |label: SharedString| {
                    Label::new(label)
                        .size(LabelSize::Small)
                        .weight(weight)
                        .truncate()
                        .into_any_element()
                };

                let subject_label = if is_matched {
                    let query = match &self.search_state.state {
                        QueryState::Confirmed((query, _)) => Some(query.clone()),
                        _ => None,
                    };
                    let highlight_ranges = query
                        .and_then(|q| {
                            let ranges = if self.search_state.case_sensitive {
                                subject
                                    .match_indices(q.as_str())
                                    .map(|(start, matched)| start..start + matched.len())
                                    .collect::<Vec<_>>()
                            } else {
                                let q = q.to_lowercase();
                                let subject_lower = subject.to_lowercase();

                                subject_lower
                                    .match_indices(&q)
                                    .filter_map(|(start, matched)| {
                                        let end = start + matched.len();
                                        subject.is_char_boundary(start).then_some(()).and_then(
                                            |_| subject.is_char_boundary(end).then_some(start..end),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            };

                            (!ranges.is_empty()).then_some(ranges)
                        })
                        .unwrap_or_default();
                    HighlightedLabel::from_ranges(subject, highlight_ranges)
                        .size(LabelSize::Small)
                        .weight(weight)
                        .truncate()
                        .into_any_element()
                } else {
                    column_label(subject)
                };

                let description = h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().min_w_0().child(subject_label))
                    .when(has_description, |this| {
                        this.child(
                            Icon::new(IconName::Return)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                    });
                let groups =
                    Self::group_refs(&commit.data.ref_names, &head_branch_name, &remote_icons);
                let description = if groups.is_empty() {
                    description.into_any_element()
                } else {
                    let accent_color = accent_colors.color_for_index(commit.color_idx as u32);
                    let head_branch_name = head_branch_name.clone();
                    let remote_icons = remote_icons.clone();
                    let graph = cx.weak_entity();
                    let content = container_query(move |size, window, cx| {
                        let refs = graph.update(cx, |graph, cx| {
                            graph.render_fitting_ref_chips(
                                groups,
                                &head_branch_name,
                                accent_color,
                                &remote_icons,
                                idx,
                                size.width * MAX_REFS_FRACTION,
                                window,
                                cx,
                            )
                        });
                        h_flex()
                            .size_full()
                            .gap_1p5()
                            .children(refs.log_err())
                            .child(description)
                    });
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(content)
                        .into_any_element()
                };
                let graph_space = (!self.is_path_history()).then(|| {
                    let lane = rightmost_lanes.get(idx - first_row).copied();
                    div()
                        .flex_none()
                        .w(Self::description_offset(lane.unwrap_or_default()))
                        .max_w(DefiniteLength::Fraction(MAX_GRAPH_FRACTION))
                });
                let avatar_sha: SharedString = commit.data.sha.to_string().into();
                let avatar = CommitAvatar::new(&avatar_sha, author_email, remote.as_ref())
                    .size(px(16.))
                    .render(window, cx);
                let cell = |name: &'static str| {
                    h_flex()
                        .id(ElementId::NamedInteger(name.into(), idx as u64))
                        .h(row_height)
                        .overflow_hidden()
                };

                vec![
                    cell("commit-subject")
                        .pr_2()
                        .gap_1p5()
                        .children(graph_space)
                        .child(description)
                        .into_any_element(),
                    cell("commit-author")
                        .px_2()
                        .gap_1p5()
                        .child(div().flex_none().child(avatar))
                        .child(div().min_w_0().child(column_label(author_name)))
                        .into_any_element(),
                    cell("commit-sha")
                        .px_2()
                        .child(column_label(short_sha.into()))
                        .into_any_element(),
                    cell("commit-date")
                        .px_2()
                        .child(column_label(formatted_time.into()))
                        .into_any_element(),
                ]
            })
            .collect()
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_search_open {
            self.close_search(window, cx);
            return;
        }
        self.clear_selection();
        cx.emit(ItemEvent::Edit);
        cx.notify();
    }

    fn select_first(&mut self, _: &SelectFirst, _window: &mut Window, cx: &mut Context<Self>) {
        self.select_entry(0, ScrollStrategy::Nearest, cx);
    }

    fn select_prev(&mut self, _: &SelectPrevious, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selected_entry_idx) = &self.selected_entry_idx {
            self.select_entry(
                selected_entry_idx.saturating_sub(1),
                ScrollStrategy::Nearest,
                cx,
            );
        } else {
            self.select_first(&SelectFirst, window, cx);
        }
    }

    fn select_next(&mut self, _: &SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selected_entry_idx) = &self.selected_entry_idx {
            self.select_entry(
                selected_entry_idx
                    .saturating_add(1)
                    .min(self.graph_data.commits.len().saturating_sub(1)),
                ScrollStrategy::Nearest,
                cx,
            );
        } else {
            self.select_prev(&SelectPrevious, window, cx);
        }
    }

    fn select_last(&mut self, _: &SelectLast, _window: &mut Window, cx: &mut Context<Self>) {
        self.select_entry(
            self.graph_data.commits.len().saturating_sub(1),
            ScrollStrategy::Nearest,
            cx,
        );
    }

    fn scroll_up(&mut self, _: &ScrollUp, window: &mut Window, cx: &mut Context<Self>) {
        let step = (self.visible_row_count(window, cx) / 2).max(1);
        let target_idx = self.selected_entry_idx.unwrap_or(0).saturating_sub(step);

        self.select_entry(target_idx, ScrollStrategy::Nearest, cx);
    }

    fn scroll_down(&mut self, _: &ScrollDown, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last_entry_idx) = self.graph_data.commits.len().checked_sub(1) else {
            return;
        };

        let step = (self.visible_row_count(window, cx) / 2).max(1);
        let target_idx = self
            .selected_entry_idx
            .unwrap_or(0)
            .saturating_add(step)
            .min(last_entry_idx);

        self.select_entry(target_idx, ScrollStrategy::Nearest, cx);
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        self.open_selected_commit_view(window, cx);
    }

    fn search(&mut self, query: SharedString, cx: &mut Context<Self>) {
        let Some(repo) = self.get_repository(cx) else {
            return;
        };

        self.search_state.matches.clear();
        self.search_state.selected_index = None;
        self.search_state.editor.update(cx, |editor, _cx| {
            editor.set_text_style_refinement(Default::default());
        });

        if query.as_str().is_empty() {
            self.search_state.state = QueryState::Empty;
            cx.notify();
            return;
        }

        let (request_tx, request_rx) = async_channel::unbounded::<Oid>();

        repo.update(cx, |repo, cx| {
            repo.search_commits(
                self.log_source.clone(),
                SearchCommitArgs {
                    query: query.clone(),
                    case_sensitive: self.search_state.case_sensitive,
                },
                request_tx,
                cx,
            );
        });

        let search_task = cx.spawn(async move |this, cx| {
            while let Ok(first_oid) = request_rx.recv().await {
                let mut pending_oids = vec![first_oid];
                while let Ok(oid) = request_rx.try_recv() {
                    pending_oids.push(oid);
                }

                this.update(cx, |this, cx| {
                    if this.search_state.selected_index.is_none() {
                        this.search_state.selected_index = Some(0);
                        this.select_commit_by_sha(first_oid, cx);
                    }

                    this.search_state.matches.extend(pending_oids);
                    cx.notify();
                })
                .ok();
            }

            this.update(cx, |this, cx| {
                if this.search_state.matches.is_empty() {
                    this.search_state.editor.update(cx, |editor, cx| {
                        editor.set_text_style_refinement(TextStyleRefinement {
                            color: Some(Color::Error.color(cx)),
                            ..Default::default()
                        });
                    });
                }
            })
            .ok();
        });

        self.search_state.state = QueryState::Confirmed((query, search_task));
        cx.emit(ItemEvent::Edit);
    }

    fn confirm_search(&mut self, _: &menu::Confirm, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search_state.editor.read(cx).text(cx).into();
        self.search(query, cx);
    }

    fn activate_search_editor_if_focused(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_state.editor.update(cx, |editor, cx| {
            if editor.is_focused(window) {
                editor.select_all(&Default::default(), window, cx);
                editor.show_cursor(cx);
            }
        });
    }

    fn focus_next_tab_stop(
        &mut self,
        _: &FocusNextTabStop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus_next(cx);
        self.activate_search_editor_if_focused(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn focus_previous_tab_stop(
        &mut self,
        _: &FocusPreviousTabStop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus_prev(cx);
        self.activate_search_editor_if_focused(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn select_entry(
        &mut self,
        idx: usize,
        scroll_strategy: ScrollStrategy,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.graph_data.commits.len() {
            debug_assert!(
                idx < self.graph_data.commits.len(),
                "attempted to select out of bounds index: {idx}, commits.len: {}",
                self.graph_data.commits.len()
            );
            return;
        }

        self.pending_select_sha = None;
        if self.selected_entry_idx == Some(idx) {
            return;
        }

        let Some(commit) = self.graph_data.commits.get(idx) else {
            return;
        };
        let sha = commit.data.sha;

        self.selected_entry_idx = Some(idx);
        self.table_interaction_state.update(cx, |state, cx| {
            state.scroll_handle.scroll_to_item(idx, scroll_strategy);
            cx.notify();
        });

        if self.selected_commit_sha == Some(sha) {
            cx.emit(ItemEvent::Edit);
            cx.notify();
            return;
        }

        self.selected_commit_sha = Some(sha);
        self.is_selected_commit_detached = false;

        cx.emit(ItemEvent::Edit);
        cx.notify();
    }

    fn select_previous_match(&mut self, cx: &mut Context<Self>) {
        if self.search_state.matches.is_empty() {
            return;
        }

        let mut prev_selection = self.search_state.selected_index.unwrap_or_default();

        if prev_selection == 0 {
            prev_selection = self.search_state.matches.len() - 1;
        } else {
            prev_selection -= 1;
        }

        let Some(&oid) = self.search_state.matches.get_index(prev_selection) else {
            return;
        };

        self.search_state.selected_index = Some(prev_selection);
        self.select_commit_by_sha(oid, cx);
    }

    fn select_next_match(&mut self, cx: &mut Context<Self>) {
        if self.search_state.matches.is_empty() {
            return;
        }

        let mut next_selection = self
            .search_state
            .selected_index
            .map(|index| index + 1)
            .unwrap_or_default();

        if next_selection >= self.search_state.matches.len() {
            next_selection = 0;
        }

        let Some(&oid) = self.search_state.matches.get_index(next_selection) else {
            return;
        };

        self.search_state.selected_index = Some(next_selection);
        self.select_commit_by_sha(oid, cx);
    }

    pub fn set_repo_id(
        &mut self,
        repo_id: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if repo_id != self.repo_id
            && self
                .git_store
                .read(cx)
                .repositories()
                .contains_key(&repo_id)
        {
            self.repo_id = repo_id;
            self.clear_selection();
            self.local_changes = None;
            self.set_page(Page::AllCommits, cx);
            self.create_panes(window, cx);
            self.invalidate_state(cx);
        }
    }

    /// Selects the commit that is checked out or the latest one of a file, once it is loaded.
    fn select_initial_commit(&mut self, cx: &mut Context<Self>) {
        if self.is_path_history() {
            self.selects_first_commit = true;
            return;
        }
        let head = self.get_repository(cx).and_then(|repository| {
            let head_commit = repository.read(cx).head_commit.as_ref()?;
            head_commit.sha.parse::<Oid>().ok()
        });
        if let Some(head) = head
            && self.log_source.is_all()
        {
            self.select_commit_by_sha(head, cx);
        }
    }

    pub fn select_commit_by_sha(&mut self, sha: impl TryInto<Oid>, cx: &mut Context<Self>) {
        fn inner(this: &mut GitGraph, oid: Oid, cx: &mut Context<GitGraph>) {
            let Some(selected_repository) = this.get_repository(cx) else {
                return;
            };

            let Some(index) = selected_repository
                .read(cx)
                .get_graph_data(this.log_source.clone(), this.log_order)
                .and_then(|data| data.commit_oid_to_index.get(&oid))
                .copied()
            else {
                this.pending_select_sha = Some(oid);
                return;
            };

            this.pending_select_sha = None;
            this.select_entry(index, ScrollStrategy::Center, cx);
        }

        if let Ok(oid) = sha.try_into() {
            self.set_page(Page::AllCommits, cx);
            inner(self, oid, cx);
        }
    }

    fn open_selected_commit_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected_entry_index) = self.selected_entry_idx else {
            return;
        };

        self.open_commit_view(selected_entry_index, window, cx);
    }

    fn open_commit_view(
        &mut self,
        entry_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commit_entry) = self.graph_data.commits.get(entry_index) else {
            return;
        };

        let Some(repository) = self.get_repository(cx) else {
            return;
        };

        let commit_view_options = CommitViewOptions {
            reveal_file: match &self.log_source {
                LogSource::Path(path) => Some(path.clone()),
                _ => None,
            },
            ..Default::default()
        };

        CommitView::open(
            commit_entry.data.sha.to_string(),
            repository.downgrade(),
            self.workspace.clone(),
            commit_view_options,
            window,
            cx,
        );
    }

    fn copy_commit_sha(&mut self, entry_index: usize, cx: &mut Context<Self>) {
        let Some(commit) = self.graph_data.commits.get(entry_index) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(commit.data.sha.to_string()));
    }

    fn copy_selected_commit_sha(
        &mut self,
        _: &CopyCommitSha,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selected_entry_index) = self.selected_entry_idx else {
            return;
        };
        self.copy_commit_sha(selected_entry_index, cx);
    }

    fn copy_commit_tag(&mut self, entry_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(commit) = self.graph_data.commits.get(entry_index) else {
            return;
        };

        let tag_names = commit
            .data
            .tag_names()
            .into_iter()
            .map(|tag_name| SharedString::from(tag_name.to_string()))
            .collect::<Vec<_>>();

        match tag_names.as_slice() {
            [] => {}
            [tag_name] => cx.write_to_clipboard(ClipboardItem::new_string(tag_name.to_string())),
            _ => {
                self.workspace
                    .update(cx, |workspace, cx| {
                        workspace.toggle_modal(window, cx, |window, cx| {
                            CommitTagPicker::new(tag_names, window, cx)
                        });
                    })
                    .ok();
            }
        }
    }

    fn copy_selected_commit_tag(
        &mut self,
        _: &CopyCommitTag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selected_entry_index) = self.selected_entry_idx else {
            return;
        };
        self.copy_commit_tag(selected_entry_index, window, cx);
    }

    fn schedule_git_task(
        &mut self,
        task_source_kind: TaskSourceKind,
        resolved_task: ResolvedTask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.schedule_resolved_task(
                    task_source_kind,
                    resolved_task,
                    false,
                    window,
                    cx,
                );
            })
            .ok();
    }

    fn deploy_ref_context_menu(
        &mut self,
        position: Point<Pixels>,
        index: usize,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commit) = self.graph_data.commits.get(index) else {
            return;
        };

        let ref_entry = self.ref_menu_entry(commit.data.sha, &name, cx);
        let git_graph = cx.entity();
        let context_menu = ContextMenu::build(window, cx, move |menu, window, cx| {
            menu.header(format!("Ref {name}"))
                .map(|menu| ref_entry.add_entries(menu, &git_graph, window, cx))
        });

        self.set_context_menu(context_menu, position, Some(index), window, cx);
    }

    /// Builds a context menu listing the refs that aren't shown inline in the
    /// gutter. Each ref is a submenu exposing that ref's actions, so users can
    /// still act on refs hidden behind the "+N" badge.
    fn deploy_hidden_refs_context_menu(
        &mut self,
        position: Point<Pixels>,
        index: usize,
        hidden_refs: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commit) = self.graph_data.commits.get(index) else {
            return;
        };

        let ref_entries = hidden_refs
            .into_iter()
            .map(|name| (self.ref_menu_entry(commit.data.sha, &name, cx), name))
            .collect::<Vec<_>>();

        let git_graph = cx.entity();
        let context_menu = ContextMenu::build(window, cx, move |mut menu, _window, _| {
            menu = menu.header("Refs");
            for (ref_entry, name) in ref_entries {
                let git_graph = git_graph.clone();
                menu = menu.submenu(name, move |submenu, window, cx| {
                    ref_entry
                        .clone()
                        .add_entries(submenu, &git_graph, window, cx)
                });
            }
            menu
        });

        self.set_context_menu(context_menu, position, Some(index), window, cx);
    }

    /// Resolves the data needed to populate a single ref's context-menu entries
    /// (its short name and any custom git command tasks). Kept separate so the
    /// same entries can be rendered both as a standalone menu and as a submenu.
    fn ref_menu_entry(&self, sha: Oid, name: &SharedString, cx: &App) -> RefMenuEntry {
        let ref_name = Self::ref_name_from_decoration(name);
        let repository = self.get_repository(cx);
        let git_ref = repository.as_ref().and_then(|repository| {
            let git = GitContext {
                repository: repository.downgrade(),
                workspace: self.workspace.clone(),
            };
            let git_ref = match git.stash_at(sha, cx) {
                Some(stash) => GitRef::Stash(stash),
                None => GitRef::from_decoration(name, &repository.read(cx).branch_list)?,
            };
            Some((git_ref, git))
        });
        let repository = repository.map(|repository| repository.downgrade());
        let git_tasks = git_context_menu_tasks(
            git_task_context(&repository, sha, ref_name.as_deref(), cx),
            &self.workspace,
            cx,
        );
        RefMenuEntry {
            ref_name,
            git_ref,
            git_tasks,
        }
    }

    fn deploy_entry_context_menu(
        &mut self,
        position: Point<Pixels>,
        index: usize,
        ref_name: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commit) = self.graph_data.commits.get(index) else {
            return;
        };
        let repository = self
            .get_repository(cx)
            .map(|repository| repository.downgrade());
        let context_menu = commit_context_menu(
            CommitContextMenuData {
                sha: commit.data.sha,
                tag_names: commit
                    .data
                    .tag_names()
                    .into_iter()
                    .map(|tag_name| SharedString::from(tag_name.to_string()))
                    .collect(),
            },
            CommitContextMenuSource::GitGraph,
            ref_name,
            self.focus_handle.clone(),
            None,
            repository,
            self.workspace.clone(),
            window,
            cx,
        );
        self.set_context_menu(context_menu, position, Some(index), window, cx);
    }

    fn set_context_menu(
        &mut self,
        context_menu: Entity<ContextMenu>,
        position: Point<Pixels>,
        target_entry_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&context_menu.focus_handle(cx), cx);

        let subscription = cx.subscribe_in(
            &context_menu,
            window,
            |this, _, _: &DismissEvent, window, cx| {
                if this.context_menu.as_ref().is_some_and(|context_menu| {
                    context_menu
                        .menu
                        .focus_handle(cx)
                        .contains_focused(window, cx)
                }) {
                    cx.focus_self(window);
                }
                this.context_menu.take();
                cx.notify();
            },
        );
        self.context_menu = Some(GitGraphContextMenu {
            menu: context_menu,
            position,
            target_entry_index,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn toggle_column_visibility(&mut self, col_idx: usize, cx: &mut Context<Self>) {
        if let Some(slot) = self.column_visibility.as_mut_slice().get_mut(col_idx) {
            *slot = !*slot;
            cx.emit(ItemEvent::Edit);
        }
    }

    /// Whether the panel with the branches is open.
    /// Shows or hides the commits that no branch or tag leads to anymore.
    fn toggle_lost_commits(
        &mut self,
        _: &ToggleLostCommits,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.log_source = match self.log_source {
            LogSource::All => LogSource::AllWithLostCommits,
            LogSource::AllWithLostCommits => LogSource::All,
            LogSource::Branch(_) | LogSource::Sha(_) | LogSource::Path(_) => return,
        };
        self.invalidate_state(cx);
        self.fetch_initial_graph_data(cx);
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.theme().colors();
        let query_focus_handle = self
            .search_state
            .editor
            .focus_handle(cx)
            .tab_index(1)
            .tab_stop(true);

        h_flex()
            .key_context("GitGraphSearchBar")
            .tab_index(1)
            .tab_group()
            .tab_stop(false)
            .w_full()
            .p_1p5()
            .gap_1p5()
            .border_b_1()
            .border_color(color.border_variant)
            .child(
                h_flex()
                    .h_8()
                    .flex_1()
                    .min_w_0()
                    .px_1p5()
                    .gap_1()
                    .track_focus(&query_focus_handle)
                    .border_1()
                    .border_color(color.border_variant)
                    .rounded_md()
                    .bg(color.toolbar_background)
                    .on_action(cx.listener(Self::confirm_search))
                    .child(self.search_state.editor.clone())
                    .child({
                        let focus_handle = query_focus_handle.clone();
                        IconButton::new("git-graph-search-case-sensitive", IconName::CaseSensitive)
                            .shape(ui::IconButtonShape::Square)
                            .toggle_state(self.search_state.case_sensitive)
                            .on_click({
                                let focus_handle = query_focus_handle.clone();
                                move |_, window, cx| {
                                    if !focus_handle.is_focused(window) {
                                        window.focus(&focus_handle, cx);
                                    }
                                    window.dispatch_action(ToggleCaseSensitive.boxed_clone(), cx);
                                }
                            })
                            .tooltip(move |_window, cx| {
                                Tooltip::for_action_in(
                                    "Match Case Sensitivity",
                                    &ToggleCaseSensitive,
                                    &focus_handle,
                                    cx,
                                )
                            })
                    }),
            )
            .child(
                h_flex()
                    .min_w_64()
                    .gap_1()
                    .child({
                        let focus_handle = self.focus_handle.clone();
                        IconButton::new("git-graph-search-prev", IconName::ChevronLeft)
                            .shape(ui::IconButtonShape::Square)
                            .icon_size(IconSize::Small)
                            .tooltip(move |_, cx| {
                                Tooltip::for_action_in(
                                    "Select Previous Match",
                                    &SelectPreviousMatch,
                                    &focus_handle,
                                    cx,
                                )
                            })
                            .map(|this| {
                                if self.search_state.matches.is_empty() {
                                    this.disabled(true)
                                } else {
                                    this.disabled(false).on_click(cx.listener(|this, _, _, cx| {
                                        this.select_previous_match(cx);
                                    }))
                                }
                            })
                    })
                    .child({
                        let focus_handle = self.focus_handle.clone();
                        IconButton::new("git-graph-search-next", IconName::ChevronRight)
                            .shape(ui::IconButtonShape::Square)
                            .icon_size(IconSize::Small)
                            .tooltip(move |_, cx| {
                                Tooltip::for_action_in(
                                    "Select Next Match",
                                    &SelectNextMatch,
                                    &focus_handle,
                                    cx,
                                )
                            })
                            .map(|this| {
                                if self.search_state.matches.is_empty() {
                                    this.disabled(true)
                                } else {
                                    this.disabled(false).on_click(cx.listener(|this, _, _, cx| {
                                        this.select_next_match(cx);
                                    }))
                                }
                            })
                    })
                    .child(
                        h_flex()
                            .gap_1p5()
                            .when(
                                matches!(self.search_state.state, QueryState::Confirmed(_)),
                                |this| {
                                    this.child(match self.search_state.selected_index {
                                        Some(index) => Label::new(format!(
                                            "{}/{}",
                                            index + 1,
                                            self.search_state.matches.len()
                                        ))
                                        .size(LabelSize::Small),
                                        None => Label::new("No results")
                                            .size(LabelSize::Small)
                                            .color(Color::Muted),
                                    })
                                },
                            )
                            .when(
                                matches!(
                                    &self.search_state.state,
                                    QueryState::Confirmed((_, task)) if !task.is_ready()
                                ),
                                |this| {
                                    this.child(
                                        Icon::new(IconName::ArrowCircle)
                                            .color(Color::Accent)
                                            .size(IconSize::Small)
                                            .with_rotate_animation(2)
                                            .into_any_element(),
                                    )
                                },
                            ),
                    ),
            )
            .child(
                IconButton::new("git-graph-search-close", IconName::Close)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Close Search"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
            )
    }

    fn render_loading_spinner(&self, cx: &App) -> AnyElement {
        let rems = TextSize::Large.rems(cx);
        Icon::new(IconName::LoadCircle)
            .size(IconSize::Custom(rems))
            .color(Color::Accent)
            .with_rotate_animation(3)
            .into_any_element()
    }

    fn render_graph_canvas(&self, window: &Window, cx: &mut Context<GitGraph>) -> impl IntoElement {
        let row_height = Self::row_height(window, cx);
        let visible_row_count = self.visible_row_count(window, cx);
        let table_state = self.table_interaction_state.read(cx);
        let viewport_height = table_state
            .scroll_handle
            .0
            .borrow()
            .last_item_size
            .map(|size| size.item.height)
            .unwrap_or(window.viewport_size().height);
        let loaded_commit_count = self.graph_data.commits.len();

        let content_height = row_height * loaded_commit_count;
        let max_scroll = (content_height - viewport_height).max(px(0.));
        let scroll_offset_y = (-table_state.scroll_offset().y).clamp(px(0.), max_scroll);

        let first_visible_row = (scroll_offset_y / row_height).floor() as usize;
        let vertical_scroll_offset = scroll_offset_y - (first_visible_row as f32 * row_height);

        let last_visible_row = first_visible_row + visible_row_count + 1;

        let viewport_range = first_visible_row.min(loaded_commit_count.saturating_sub(1))
            ..(last_visible_row).min(loaded_commit_count);
        let rows = self.graph_data.commits[viewport_range.clone()].to_vec();
        let commit_lines: Vec<_> = self
            .graph_data
            .lines
            .iter()
            .filter(|line| {
                line.full_interval.start <= viewport_range.end
                    && line.full_interval.end >= viewport_range.start
            })
            .cloned()
            .collect();

        let mut lines: BTreeMap<usize, Vec<_>> = BTreeMap::new();

        let hovered_entry_idx = self.hovered_entry_idx;
        let selected_entry_idx = self.selected_entry_idx;
        let context_menu_target_index = self
            .context_menu
            .as_ref()
            .and_then(|menu| menu.target_entry_index);
        let is_focused =
            self.focus_handle.is_focused(window) || table_state.focus_handle.is_focused(window);
        let graph_canvas_bounds = self.graph_canvas_bounds.clone();

        gpui::canvas(
            move |_bounds, _window, _cx| {},
            move |bounds: Bounds<Pixels>, _: (), window: &mut Window, cx: &mut App| {
                graph_canvas_bounds.set(Some(bounds));

                window.paint_layer(|window| {
                    let theme = cx.theme();
                    let accent_colors = theme.accents();
                    let background = theme.colors().editor_background;

                    let hover_bg = hovered_row_background(cx);
                    let selected_bg = selected_row_background(is_focused, cx);

                    for (row_idx, row) in rows.into_iter().enumerate() {
                        let absolute_row_idx = first_visible_row + row_idx;
                        let row_color = accent_colors.color_for_index(row.color_idx as u32);
                        let row_y_center =
                            bounds.origin.y + row_idx as f32 * row_height + row_height / 2.0
                                - vertical_scroll_offset;

                        let commit_x = lane_center_x(bounds, row.lane as f32);

                        let node_background = if selected_entry_idx == Some(absolute_row_idx)
                            || context_menu_target_index == Some(absolute_row_idx)
                        {
                            background.blend(selected_bg)
                        } else if hovered_entry_idx == Some(absolute_row_idx) {
                            background.blend(hover_bg)
                        } else {
                            background
                        };

                        draw_commit_circle(
                            commit_x,
                            row_y_center,
                            row_color,
                            node_background,
                            window,
                        );
                    }

                    for line in commit_lines {
                        let Some((start_segment_idx, start_column)) =
                            line.get_first_visible_segment_idx(first_visible_row)
                        else {
                            continue;
                        };

                        let line_x = lane_center_x(bounds, start_column as f32);

                        let start_row = line.full_interval.start as i32 - first_visible_row as i32;

                        let from_y =
                            bounds.origin.y + start_row as f32 * row_height + row_height / 2.0
                                - vertical_scroll_offset
                                + COMMIT_CIRCLE_RADIUS;

                        let mut current_row = from_y;
                        let mut current_column = line_x;

                        let mut builder = PathBuilder::stroke(LINE_WIDTH);
                        builder.move_to(point(line_x, from_y));

                        let segments = &line.segments[start_segment_idx..];
                        let desired_curve_height = row_height / 3.0;
                        let desired_curve_width = LANE_WIDTH / 3.0;

                        for (segment_idx, segment) in segments.iter().enumerate() {
                            let is_last = segment_idx + 1 == segments.len();

                            match segment {
                                CommitLineSegment::Straight { to_row } => {
                                    let mut dest_row = to_row_center(
                                        to_row - first_visible_row,
                                        row_height,
                                        vertical_scroll_offset,
                                        bounds,
                                    );
                                    if is_last {
                                        dest_row -= COMMIT_CIRCLE_RADIUS;
                                    }

                                    let dest_point = point(current_column, dest_row);

                                    current_row = dest_point.y;
                                    builder.line_to(dest_point);
                                    builder.move_to(dest_point);
                                }
                                CommitLineSegment::Curve {
                                    to_column,
                                    on_row,
                                    curve_kind,
                                } => {
                                    let mut to_column = lane_center_x(bounds, *to_column as f32);

                                    let mut to_row = to_row_center(
                                        *on_row - first_visible_row,
                                        row_height,
                                        vertical_scroll_offset,
                                        bounds,
                                    );

                                    let going_right = to_column > current_column;
                                    let column_shift = if going_right {
                                        COMMIT_CIRCLE_RADIUS + COMMIT_CIRCLE_STROKE_WIDTH
                                    } else {
                                        -COMMIT_CIRCLE_RADIUS - COMMIT_CIRCLE_STROKE_WIDTH
                                    };

                                    match curve_kind {
                                        CurveKind::Checkout => {
                                            if is_last {
                                                to_column -= column_shift;
                                            }

                                            let available_curve_width =
                                                (to_column - current_column).abs();
                                            let available_curve_height =
                                                (to_row - current_row).abs();
                                            let curve_width =
                                                desired_curve_width.min(available_curve_width);
                                            let curve_height =
                                                desired_curve_height.min(available_curve_height);
                                            let signed_curve_width = if going_right {
                                                curve_width
                                            } else {
                                                -curve_width
                                            };
                                            let curve_start =
                                                point(current_column, to_row - curve_height);
                                            let curve_end =
                                                point(current_column + signed_curve_width, to_row);
                                            let curve_control = point(current_column, to_row);

                                            builder.move_to(point(current_column, current_row));
                                            builder.line_to(curve_start);
                                            builder.move_to(curve_start);
                                            builder.curve_to(curve_end, curve_control);
                                            builder.move_to(curve_end);
                                            builder.line_to(point(to_column, to_row));
                                        }
                                        CurveKind::Merge => {
                                            if is_last {
                                                to_row -= COMMIT_CIRCLE_RADIUS;
                                            }

                                            let merge_start = point(
                                                current_column + column_shift,
                                                current_row - COMMIT_CIRCLE_RADIUS,
                                            );
                                            let available_curve_width =
                                                (to_column - merge_start.x).abs();
                                            let available_curve_height =
                                                (to_row - merge_start.y).abs();
                                            let curve_width =
                                                desired_curve_width.min(available_curve_width);
                                            let curve_height =
                                                desired_curve_height.min(available_curve_height);
                                            let signed_curve_width = if going_right {
                                                curve_width
                                            } else {
                                                -curve_width
                                            };
                                            let curve_start = point(
                                                to_column - signed_curve_width,
                                                merge_start.y,
                                            );
                                            let curve_end =
                                                point(to_column, merge_start.y + curve_height);
                                            let curve_control = point(to_column, merge_start.y);

                                            builder.move_to(merge_start);
                                            builder.line_to(curve_start);
                                            builder.move_to(curve_start);
                                            builder.curve_to(curve_end, curve_control);
                                            builder.move_to(curve_end);
                                            builder.line_to(point(to_column, to_row));
                                        }
                                    }
                                    current_row = to_row;
                                    current_column = to_column;
                                    builder.move_to(point(current_column, current_row));
                                }
                            }
                        }

                        builder.close();
                        lines.entry(line.color_idx).or_default().push(builder);
                    }

                    for (color_idx, builders) in lines {
                        let line_color = accent_colors.color_for_index(color_idx as u32);

                        for builder in builders {
                            if let Ok(path) = builder.build() {
                                window.paint_path(path, line_color);
                            }
                        }
                    }
                })
            },
        )
        .size_full()
    }

    fn handle_entry_click(
        &mut self,
        entry_idx: usize,
        event: &ClickEvent,
        scroll_strategy: ScrollStrategy,
        focus_handle: Option<&FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.is_right_click() {
            return;
        }

        if let Some(focus_handle) = focus_handle {
            focus_handle.focus(window, cx);
        }

        self.select_entry(entry_idx, scroll_strategy, cx);

        if event.click_count() >= 2 {
            self.open_commit_view(entry_idx, window, cx);
        }
    }

    fn handle_entry_secondary_mouse_down(
        &mut self,
        entry_idx: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deploy_entry_context_menu(event.position, entry_idx, None, window, cx);
        cx.stop_propagation();
    }

    fn commit_count_and_loading_state(&mut self, cx: &mut Context<Self>) -> (usize, bool) {
        match self.graph_data.max_commit_count {
            AllCommitCount::FullyLoaded(count) => (count, false),
            AllCommitCount::Loading(count) => {
                let is_loading = self
                    .get_repository(cx)
                    .map(|repository| {
                        repository.update(cx, |repository, cx| {
                            repository
                                .graph_data(self.log_source.clone(), self.log_order, 0..0, cx)
                                .is_loading
                        })
                    })
                    .unwrap_or(false);

                (count, is_loading)
            }
            AllCommitCount::NotLoaded => {
                let (commit_count, is_loading) = if let Some(repository) = self.get_repository(cx) {
                    repository.update(cx, |repository, cx| {
                        let GraphDataResponse {
                            commits,
                            is_loading,
                            error: _,
                        } = repository.graph_data(
                            self.log_source.clone(),
                            self.log_order,
                            0..usize::MAX,
                            cx,
                        );
                        self.graph_data.add_commits(commits);
                        (commits.len(), is_loading)
                    })
                } else {
                    (0, false)
                };

                (commit_count, is_loading)
            }
        }
    }

    fn render_details_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .relative()
            .w_full()
            .h(px(1.))
            .flex_none()
            .bg(cx.theme().colors().border)
            .child(
                div()
                    .id("commit-details-resize-handle")
                    .absolute()
                    .top(px(-RESIZE_HANDLE_WIDTH / 2.0))
                    .h(px(RESIZE_HANDLE_WIDTH))
                    .w_full()
                    .cursor_row_resize()
                    .block_mouse_except_scroll()
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() >= 2 {
                            this.details_fraction = DEFAULT_DETAILS_FRACTION;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                    .on_drag(DraggedDetailsHandle, |_, _, _, cx| cx.new(|_| gpui::Empty)),
            )
    }

    /// Renders the commits, with the graph over the descriptions.
    fn render_commit_list(
        &mut self,
        commit_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let fractions = self.column_fractions(window, cx);
        let is_graph_visible = !self.is_path_history() && self.is_column_visible(0);
        let row_height = Self::row_height(window, cx);
        let selected_entry_idx = self.selected_entry_idx;
        let hovered_entry_idx = self.hovered_entry_idx;
        let context_menu_target_index = self
            .context_menu
            .as_ref()
            .and_then(|menu| menu.target_entry_index);
        let weak_self = cx.weak_entity();
        let table_focus_handle = self.table_interaction_state.read(cx).focus_handle.clone();
        let is_focused =
            self.focus_handle.is_focused(window) || table_focus_handle.is_focused(window);

        let commits_table = Table::new(COLUMN_COUNT)
            .interactable(&self.table_interaction_state)
            .hide_row_borders()
            .hide_row_hover()
            .disable_base_style()
            .width_config(ColumnWidthConfig::explicit(
                fractions.map(DefiniteLength::Fraction).to_vec(),
            ))
            .column_filter(self.hidden_columns())
            .map_row(move |(index, row), _, cx| {
                let is_highlighted =
                    selected_entry_idx == Some(index) || context_menu_target_index == Some(index);
                let is_hovered = hovered_entry_idx == Some(index);
                let table_focus_handle = table_focus_handle.clone();
                let weak = weak_self.clone();
                let weak_for_hover = weak.clone();
                let weak_for_context_menu = weak.clone();

                row.h(row_height)
                    .rounded_md()
                    .cursor_pointer()
                    .when(is_highlighted, |row| {
                        row.bg(selected_row_background(is_focused, cx))
                    })
                    .when(is_hovered && !is_highlighted, |row| {
                        row.bg(hovered_row_background(cx))
                    })
                    .on_hover(move |&is_hovered, _, cx| {
                        weak_for_hover
                            .update(cx, |this, cx| {
                                let hovered = is_hovered.then_some(index);
                                if is_hovered || this.hovered_entry_idx == Some(index) {
                                    if this.hovered_entry_idx != hovered {
                                        this.hovered_entry_idx = hovered;
                                        cx.notify();
                                    }
                                }
                            })
                            .ok();
                    })
                    .on_click(move |event, window, cx| {
                        weak.update(cx, |this, cx| {
                            this.handle_entry_click(
                                index,
                                event,
                                ScrollStrategy::Nearest,
                                Some(&table_focus_handle),
                                window,
                                cx,
                            );
                        })
                        .ok();
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        move |event: &MouseDownEvent, window, cx| {
                            weak_for_context_menu
                                .update(cx, |this, cx| {
                                    this.handle_entry_secondary_mouse_down(
                                        index, event, window, cx,
                                    );
                                })
                                .ok();
                        },
                    )
                    .into_any_element()
            })
            .uniform_list(
                "git-graph-commits",
                commit_count,
                cx.processor(Self::render_table_rows),
            );

        let list = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(
                div()
                    .tab_index(2)
                    .tab_group()
                    .tab_stop(false)
                    .size_full()
                    .child(commits_table),
            )
            .when(is_graph_visible, |this| {
                this.child(
                    div()
                        .debug_selector(|| "git-graph-canvas".into())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(DefiniteLength::Fraction(fractions[0] * MAX_GRAPH_FRACTION))
                        .overflow_hidden()
                        .child(self.render_graph_canvas(window, cx)),
                )
            })
            .child(render_redistributable_columns_resize_handles(
                &self.column_widths,
                Some(&self.hidden_columns()),
                false,
                window,
                cx,
            ));
        bind_redistributable_columns(
            list,
            self.column_widths.clone(),
            Some(self.hidden_columns()),
        )
    }

    /// Renders the commits above the details of the selected one.
    fn render_all_commits(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (commit_count, is_loading) = self.commit_count_and_loading_state(cx);
        let error = self.get_repository(cx).and_then(|repo| {
            repo.read(cx)
                .get_graph_data(self.log_source.clone(), self.log_order)
                .and_then(|data| data.error.clone())
        });
        let list = if commit_count > 0 {
            self.render_commit_list(commit_count, window, cx)
                .into_any_element()
        } else {
            let message = if let Some(error) = &error {
                format!("Error loading: {error}")
            } else if is_loading {
                "Loading".to_string()
            } else {
                "No commits found".to_string()
            };
            h_flex()
                .size_full()
                .gap_1()
                .justify_center()
                .child(
                    Label::new(message)
                        .color(Color::Muted)
                        .size(LabelSize::Large),
                )
                .when(is_loading && error.is_none(), |this| {
                    this.child(self.render_loading_spinner(cx))
                })
                .into_any_element()
        };
        let details = self
            .details
            .clone()
            .filter(|_| self.is_details_open && self.selected_commit_sha.is_some());

        v_flex()
            .size_full()
            .on_drag_move::<DraggedDetailsHandle>(cx.listener(
                |this, event: &DragMoveEvent<DraggedDetailsHandle>, _, cx| {
                    let distance = event.bounds.bottom() - event.event.position.y;
                    let fraction = distance / event.bounds.size.height;
                    this.details_fraction = fraction.clamp(0.1, 0.9);
                    cx.notify();
                },
            ))
            .on_drop::<DraggedDetailsHandle>(|_, _, _| {})
            .when(self.is_search_open, |this| {
                this.child(self.render_search_bar(cx))
            })
            .child(div().flex_1().min_h_0().w_full().px_1().child(list))
            .when_some(details, |this, details| {
                this.child(self.render_details_resize_handle(cx)).child(
                    div()
                        .debug_selector(|| "git-graph-details".into())
                        .w_full()
                        .flex_none()
                        .h(DefiniteLength::Fraction(self.details_fraction))
                        .child(details),
                )
            })
    }
}

/// Whether git's `%D` decorations are those of the commit that is checked out.
fn is_checked_out(ref_names: &[SharedString]) -> bool {
    ref_names
        .iter()
        .any(|name| name == "HEAD" || name.starts_with("HEAD -> "))
}

fn selected_row_background(is_focused: bool, cx: &App) -> Hsla {
    let colors = cx.theme().colors();
    if is_focused {
        colors.element_selected
    } else {
        colors.element_hover
    }
}

fn hovered_row_background(cx: &App) -> Hsla {
    cx.theme().colors().element_hover.opacity(0.6)
}

impl Render for GitGraph {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let QueryState::Pending(query) = &mut self.search_state.state {
            let query = std::mem::take(query);
            self.search_state.state = QueryState::Empty;
            self.search(query, cx);
        }
        let shows_commits = self.page == Page::AllCommits;
        let content = match &self.local_changes {
            Some(local_changes) if !shows_commits => local_changes.clone().into_any_element(),
            _ => self.render_all_commits(window, cx).into_any_element(),
        };

        div()
            .key_context("GitGraph")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .bg(cx.theme().colors().editor_background)
            .child(self.track_width(cx))
            .on_action(cx.listener(Self::open_search))
            .on_action(cx.listener(|this, _: &ShowLocalChanges, window, cx| {
                this.show_page(Page::LocalChanges, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowAllCommits, window, cx| {
                this.show_page(Page::AllCommits, window, cx);
            }))
            .on_action(cx.listener(Self::focus_next_tab_stop))
            .on_action(cx.listener(Self::focus_previous_tab_stop))
            .when(shows_commits, |this| {
                this.on_action(cx.listener(|this, _: &OpenCommitView, window, cx| {
                    this.open_selected_commit_view(window, cx);
                }))
                .on_action(cx.listener(Self::copy_selected_commit_sha))
                .on_action(cx.listener(Self::copy_selected_commit_tag))
                .on_action(cx.listener(Self::cancel))
                .on_action(cx.listener(Self::select_first))
                .on_action(cx.listener(Self::select_prev))
                .on_action(cx.listener(Self::select_next))
                .on_action(cx.listener(Self::select_last))
                .on_action(cx.listener(Self::scroll_up))
                .on_action(cx.listener(Self::scroll_down))
                .on_action(cx.listener(Self::confirm))
                .on_action(cx.listener(Self::toggle_commit_details))
                .on_action(cx.listener(Self::toggle_lost_commits))
                .on_action(cx.listener(|this, _: &SelectNextMatch, _window, cx| {
                    this.select_next_match(cx);
                }))
                .on_action(cx.listener(|this, _: &SelectPreviousMatch, _window, cx| {
                    this.select_previous_match(cx);
                }))
                .on_action(cx.listener(
                    |this, _: &ToggleCaseSensitive, _window, cx| {
                        this.search_state.case_sensitive = !this.search_state.case_sensitive;
                        this.search_state.state.next_state();
                        cx.emit(ItemEvent::Edit);
                        cx.notify();
                    },
                ))
            })
            .child(
                v_flex()
                    .size_full()
                    .children(self.render_toolbar(cx))
                    .children((!self.is_path_history()).then_some(()).and_then(|_| {
                        let repository = self.get_repository(cx)?;
                        render_operation_in_progress(&repository, &self.workspace, cx)
                    }))
                    .child(div().flex_1().min_h_0().w_full().child(content)),
            )
            .children(self.context_menu.as_ref().map(|context_menu| {
                deferred(
                    anchored()
                        .position(context_menu.position)
                        .anchor(Anchor::TopLeft)
                        .child(context_menu.menu.clone()),
                )
                .with_priority(1)
            }))
            .on_action(cx.listener(|_, _: &buffer_search::Deploy, window, cx| {
                window.dispatch_action(Box::new(FocusSearch), cx);
                cx.stop_propagation();
            }))
    }
}

impl EventEmitter<ItemEvent> for GitGraph {}

impl Focusable for GitGraph {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.local_changes {
            Some(local_changes) if self.page == Page::LocalChanges => {
                local_changes.focus_handle(cx)
            }
            _ => self.focus_handle.clone(),
        }
    }
}

impl Item for GitGraph {
    type Event = ItemEvent;

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::GitGraph))
    }

    fn tab_tooltip_content(&self, cx: &App) -> Option<TabTooltipContent> {
        let repo_name = self.get_repository(cx).and_then(|repo| {
            repo.read(cx)
                .work_directory_abs_path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
        });
        let path_history_path = match &self.log_source {
            LogSource::Path(path) => Some(path.as_unix_str().to_string()),
            _ => None,
        };

        Some(TabTooltipContent::Custom(Box::new(Tooltip::element({
            move |_, _| {
                v_flex()
                    .child(Label::new(if path_history_path.is_some() {
                        "Path History"
                    } else {
                        "Git Graph"
                    }))
                    .when_some(path_history_path.clone(), |this, path| {
                        this.child(Label::new(path).color(Color::Muted).size(LabelSize::Small))
                    })
                    .when_some(repo_name.clone(), |this, name| {
                        this.child(Label::new(name).color(Color::Muted).size(LabelSize::Small))
                    })
                    .into_any_element()
            }
        }))))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        if let LogSource::Path(path) = &self.log_source {
            return path
                .as_ref()
                .file_name()
                .map(|name| SharedString::from(name.to_string()))
                .unwrap_or_else(|| SharedString::from(path.as_unix_str().to_string()));
        }

        self.get_repository(cx)
            .and_then(|repo| {
                repo.read(cx)
                    .work_directory_abs_path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .map_or_else(|| "Git Graph".into(), |name| SharedString::from(name))
    }

    fn show_toolbar(&self) -> bool {
        false
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(*event)
    }

    fn deactivated(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(nav_history) = self.nav_history.as_mut() {
            nav_history.push::<()>(None, None, cx);
        }
    }

    fn set_nav_history(
        &mut self,
        nav_history: ItemNavHistory,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.nav_history = Some(nav_history);
    }
}

impl workspace::SerializableItem for GitGraph {
    fn serialized_item_kind() -> &'static str {
        "GitGraph"
    }

    fn cleanup(
        workspace_id: workspace::WorkspaceId,
        alive_items: Vec<workspace::ItemId>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui::Result<()>> {
        workspace::delete_unloaded_items(
            alive_items,
            workspace_id,
            "git_graphs",
            &persistence::GitGraphsDb::global(cx),
            cx,
        )
    }

    fn deserialize(
        project: Entity<project::Project>,
        workspace: WeakEntity<Workspace>,
        workspace_id: workspace::WorkspaceId,
        item_id: workspace::ItemId,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<Self>>> {
        let db = persistence::GitGraphsDb::global(cx);
        let Some((
            repo_work_path,
            log_source_type,
            log_source_value,
            log_order,
            selected_sha,
            search_query,
            search_case_sensitive,
            hidden_columns,
        )) = db.get_git_graph(item_id, workspace_id).ok().flatten()
        else {
            return Task::ready(Err(anyhow::anyhow!("No git graph to deserialize")));
        };

        let state = persistence::SerializedGitGraphState {
            log_source_type,
            log_source_value,
            log_order,
            selected_sha,
            search_query,
            search_case_sensitive,
            hidden_columns,
        };

        let window_handle = window.window_handle();
        let project = project.read(cx);
        let git_store = project.git_store().clone();
        let wait = project.wait_for_initial_scan(cx);

        cx.spawn(async move |cx| {
            wait.await;

            cx.update_window(window_handle, |_, window, cx| {
                let path = repo_work_path.as_path();

                let repositories = git_store.read(cx).repositories();
                let repo_id = repositories.iter().find_map(|(&repo_id, repo)| {
                    if repo.read(cx).snapshot().work_directory_abs_path.as_ref() == path {
                        Some(repo_id)
                    } else {
                        None
                    }
                });

                let Some(repo_id) = repo_id else {
                    return Err(anyhow::anyhow!("Repository not found for path: {:?}", path));
                };

                let log_source = persistence::deserialize_log_source(&state);
                let log_order = persistence::deserialize_log_order(&state);

                let git_graph = cx.new(|cx| {
                    let mut graph =
                        GitGraph::new(repo_id, git_store, workspace, Some(log_source), window, cx);
                    graph.log_order = log_order;

                    if let Some(sha) = &state.selected_sha {
                        graph.select_commit_by_sha(sha.as_str(), cx);
                    }

                    graph
                });

                git_graph.update(cx, |graph, cx| {
                    if let Some(bits) = state.hidden_columns {
                        let cols = graph.column_visibility.cols();
                        let mask = persistence::deserialize_hidden_columns(
                            bits,
                            persistence::hidden_column_bits(&graph.log_source),
                        );
                        if mask.iter().any(|is_hidden| !is_hidden) {
                            graph.column_visibility = TableRow::from_vec(mask, cols);
                        }
                    }

                    graph.search_state.case_sensitive =
                        state.search_case_sensitive.unwrap_or(false);

                    if let Some(query) = &state.search_query
                        && !query.is_empty()
                    {
                        graph
                            .search_state
                            .editor
                            .update(cx, |editor, cx| editor.set_text(query.as_str(), window, cx));
                        graph.is_search_open = true;
                        graph.search(query.clone().into(), cx);
                    }
                });

                Ok(git_graph)
            })?
        })
    }

    fn serialize(
        &mut self,
        workspace: &mut Workspace,
        item_id: workspace::ItemId,
        _closing: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<gpui::Result<()>>> {
        let workspace_id = workspace.database_id()?;
        let repo = self.get_repository(cx)?;
        let repo_working_path = repo
            .read(cx)
            .snapshot()
            .work_directory_abs_path
            .to_string_lossy()
            .to_string();

        let selected_sha = self
            .selected_entry_idx
            .and_then(|idx| self.graph_data.commits.get(idx))
            .map(|commit| commit.data.sha.to_string());

        let search_query = self.search_state.editor.read(cx).text(cx);
        let search_query = if search_query.is_empty() {
            None
        } else {
            Some(search_query)
        };

        let log_source_type = Some(persistence::serialize_log_source_type(&self.log_source));
        let log_source_value = persistence::serialize_log_source_value(&self.log_source);
        let log_order = Some(persistence::serialize_log_order(&self.log_order));
        let search_case_sensitive = Some(self.search_state.case_sensitive);
        let hidden_columns = Some(persistence::serialize_hidden_columns(
            self.column_visibility.as_slice(),
            persistence::hidden_column_bits(&self.log_source),
        ));

        let db = persistence::GitGraphsDb::global(cx);
        Some(cx.background_spawn(async move {
            db.save_git_graph(
                item_id,
                workspace_id,
                repo_working_path,
                log_source_type,
                log_source_value,
                log_order,
                selected_sha,
                search_query,
                search_case_sensitive,
                hidden_columns,
            )
            .await
        }))
    }

    fn should_serialize(&self, event: &Self::Event) -> bool {
        match event {
            ItemEvent::UpdateTab | ItemEvent::Edit => true,
            _ => false,
        }
    }
}

mod persistence {
    use std::{path::PathBuf, str::FromStr};

    use db::{
        query,
        sqlez::{domain::Domain, thread_safe_connection::ThreadSafeConnection},
        sqlez_macros::sql,
    };
    use git::{
        Oid,
        repository::{LogOrder, LogSource, RepoPath},
    };
    use workspace::WorkspaceDb;

    pub struct GitGraphsDb(ThreadSafeConnection);

    impl Domain for GitGraphsDb {
        const NAME: &str = stringify!(GitGraphsDb);

        const MIGRATIONS: &[&str] = &[
            sql!(
                CREATE TABLE git_graphs (
                    workspace_id INTEGER,
                    item_id INTEGER UNIQUE,
                    is_open INTEGER DEFAULT FALSE,

                    PRIMARY KEY(workspace_id, item_id),
                    FOREIGN KEY(workspace_id) REFERENCES workspaces(workspace_id)
                    ON DELETE CASCADE
                ) STRICT;
            ),
            sql!(
                ALTER TABLE git_graphs ADD COLUMN repo_working_path TEXT;
            ),
            sql!(
                ALTER TABLE git_graphs ADD COLUMN log_source_type TEXT;
                ALTER TABLE git_graphs ADD COLUMN log_source_value TEXT;
                ALTER TABLE git_graphs ADD COLUMN log_order TEXT;
                ALTER TABLE git_graphs ADD COLUMN selected_sha TEXT;
                ALTER TABLE git_graphs ADD COLUMN search_query TEXT;
                ALTER TABLE git_graphs ADD COLUMN search_case_sensitive INTEGER;
            ),
            sql!(
                ALTER TABLE git_graphs ADD COLUMN hidden_columns INTEGER;
            ),
        ];
    }

    db::static_connection!(GitGraphsDb, [WorkspaceDb]);

    pub const LOG_SOURCE_ALL: i32 = 0;
    pub const LOG_SOURCE_BRANCH: i32 = 1;
    pub const LOG_SOURCE_SHA: i32 = 2;
    pub const LOG_SOURCE_PATH: i32 = 3;
    pub const LOG_SOURCE_ALL_WITH_LOST_COMMITS: i32 = 4;

    pub const LOG_ORDER_DATE: i32 = 0;
    pub const LOG_ORDER_TOPO: i32 = 1;
    pub const LOG_ORDER_AUTHOR_DATE: i32 = 2;
    pub const LOG_ORDER_REVERSE: i32 = 3;

    pub fn serialize_log_source_type(log_source: &LogSource) -> i32 {
        match log_source {
            LogSource::All => LOG_SOURCE_ALL,
            LogSource::AllWithLostCommits => LOG_SOURCE_ALL_WITH_LOST_COMMITS,
            LogSource::Branch(_) => LOG_SOURCE_BRANCH,
            LogSource::Sha(_) => LOG_SOURCE_SHA,
            LogSource::Path(_) => LOG_SOURCE_PATH,
        }
    }

    pub fn serialize_log_source_value(log_source: &LogSource) -> Option<String> {
        match log_source {
            LogSource::All | LogSource::AllWithLostCommits => None,
            LogSource::Branch(branch) => Some(branch.to_string()),
            LogSource::Sha(oid) => Some(oid.to_string()),
            LogSource::Path(path) => Some(path.as_unix_str().to_string()),
        }
    }

    pub fn serialize_log_order(log_order: &LogOrder) -> i32 {
        match log_order {
            LogOrder::DateOrder => LOG_ORDER_DATE,
            LogOrder::TopoOrder => LOG_ORDER_TOPO,
            LogOrder::AuthorDateOrder => LOG_ORDER_AUTHOR_DATE,
            LogOrder::ReverseChronological => LOG_ORDER_REVERSE,
        }
    }

    pub fn deserialize_log_source(state: &SerializedGitGraphState) -> LogSource {
        match state.log_source_type {
            Some(LOG_SOURCE_ALL) => LogSource::All,
            Some(LOG_SOURCE_ALL_WITH_LOST_COMMITS) => LogSource::AllWithLostCommits,
            Some(LOG_SOURCE_BRANCH) => state
                .log_source_value
                .as_ref()
                .map(|v| LogSource::Branch(v.clone().into()))
                .unwrap_or_default(),
            Some(LOG_SOURCE_SHA) => state
                .log_source_value
                .as_ref()
                .and_then(|v| Oid::from_str(v).ok())
                .map(LogSource::Sha)
                .unwrap_or_default(),
            Some(LOG_SOURCE_PATH) => state
                .log_source_value
                .as_ref()
                .and_then(|v| RepoPath::new(v).ok())
                .map(LogSource::Path)
                .unwrap_or_default(),
            None | Some(_) => LogSource::default(),
        }
    }

    pub fn deserialize_log_order(state: &SerializedGitGraphState) -> LogOrder {
        match state.log_order {
            Some(LOG_ORDER_DATE) => LogOrder::DateOrder,
            Some(LOG_ORDER_TOPO) => LogOrder::TopoOrder,
            Some(LOG_ORDER_AUTHOR_DATE) => LogOrder::AuthorDateOrder,
            Some(LOG_ORDER_REVERSE) => LogOrder::ReverseChronological,
            _ => LogOrder::default(),
        }
    }

    /// The bit in which the hidden flag of each column is stored. The bits are part of the
    /// saved state, so they do not follow the order in which the columns are shown.
    pub fn hidden_column_bits(log_source: &LogSource) -> &'static [usize] {
        match log_source {
            LogSource::Path(_) => &[0, 2, 3, 1],
            _ => &[1, 3, 4, 2],
        }
    }

    /// Packs the per-column visibility mask (in display order) into a bitmask using
    /// `column_bits` from [`hidden_column_bits`], so it fits in a single integer database
    /// column regardless of column count.
    pub fn serialize_hidden_columns(hidden: &[bool], column_bits: &[usize]) -> i32 {
        hidden.iter().zip(column_bits).fold(
            0,
            |bits, (&is_hidden, &bit)| {
                if is_hidden { bits | (1 << bit) } else { bits }
            },
        )
    }

    /// Inverse of [`serialize_hidden_columns`]. Bits not listed in `column_bits` are ignored,
    /// and unset bits default to visible, so a mask saved before a column existed shows it.
    pub fn deserialize_hidden_columns(bits: i32, column_bits: &[usize]) -> Vec<bool> {
        column_bits
            .iter()
            .map(|&bit| bits & (1 << bit) != 0)
            .collect()
    }

    #[derive(Debug, Default, Clone)]
    pub struct SerializedGitGraphState {
        pub log_source_type: Option<i32>,
        pub log_source_value: Option<String>,
        pub log_order: Option<i32>,
        pub selected_sha: Option<String>,
        pub search_query: Option<String>,
        pub search_case_sensitive: Option<bool>,
        pub hidden_columns: Option<i32>,
    }

    impl GitGraphsDb {
        query! {
            pub async fn save_git_graph(
                item_id: workspace::ItemId,
                workspace_id: workspace::WorkspaceId,
                repo_working_path: String,
                log_source_type: Option<i32>,
                log_source_value: Option<String>,
                log_order: Option<i32>,
                selected_sha: Option<String>,
                search_query: Option<String>,
                search_case_sensitive: Option<bool>,
                hidden_columns: Option<i32>
            ) -> Result<()> {
                INSERT OR REPLACE INTO git_graphs(
                    item_id, workspace_id, repo_working_path,
                    log_source_type, log_source_value, log_order,
                    selected_sha, search_query, search_case_sensitive,
                    hidden_columns
                )
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            }
        }

        query! {
            pub fn get_git_graph(
                item_id: workspace::ItemId,
                workspace_id: workspace::WorkspaceId
            ) -> Result<Option<(
                PathBuf,
                Option<i32>,
                Option<String>,
                Option<i32>,
                Option<String>,
                Option<String>,
                Option<bool>,
                Option<i32>
            )>> {
                SELECT
                    repo_working_path,
                    log_source_type,
                    log_source_value,
                    log_order,
                    selected_sha,
                    search_query,
                    search_case_sensitive,
                    hidden_columns
                FROM git_graphs
                WHERE item_id = ? AND workspace_id = ?
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl GitGraph {
    pub fn search_for_test(&mut self, query: SharedString, cx: &mut Context<Self>) {
        self.search(query, cx);
    }

    pub fn search_matches_for_test(&self) -> Vec<Oid> {
        self.search_state.matches.iter().copied().collect()
    }

    pub fn initial_commit_data_for_test(&self) -> Vec<Arc<InitialGraphCommitData>> {
        self.graph_data
            .commits
            .iter()
            .map(|commit| commit.data.clone())
            .collect()
    }

    pub fn commit_count_and_loading_state_for_test(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (usize, bool) {
        self.commit_count_and_loading_state(cx)
    }

    pub fn log_source_for_test(&self) -> &LogSource {
        &self.log_source
    }
}

/// Generates a random commit DAG suitable for testing git graph rendering.
///
/// The commits are ordered newest-first (like git log output), so:
/// - Index 0 = most recent commit (HEAD)
/// - Last index = oldest commit (root, has no parents)
/// - Parents of commit at index I must have index > I
///
/// When `adversarial` is true, generates complex topologies with many branches
/// and octopus merges. Otherwise generates more realistic linear histories
/// with occasional branches.
#[cfg(any(test, feature = "test-support"))]
pub fn generate_random_commit_dag(
    rng: &mut rand::rngs::StdRng,
    num_commits: usize,
    adversarial: bool,
) -> Vec<Arc<InitialGraphCommitData>> {
    use rand::Rng as _;

    if num_commits == 0 {
        return Vec::new();
    }

    let mut commits: Vec<Arc<InitialGraphCommitData>> = Vec::with_capacity(num_commits);
    let oids: Vec<Oid> = (0..num_commits).map(|_| Oid::random(rng)).collect();

    for i in 0..num_commits {
        let sha = oids[i];

        let parents = if i == num_commits - 1 {
            smallvec![]
        } else {
            generate_parents_from_oids(rng, &oids, i, num_commits, adversarial)
        };

        let ref_names = if i == 0 {
            vec!["HEAD".into(), "main".into()]
        } else if adversarial && rng.random_bool(0.1) {
            vec![format!("branch-{i}").into()]
        } else {
            Vec::new()
        };

        commits.push(Arc::new(InitialGraphCommitData {
            sha,
            parents,
            ref_names,
        }));
    }

    commits
}

#[cfg(any(test, feature = "test-support"))]
fn generate_parents_from_oids(
    rng: &mut rand::rngs::StdRng,
    oids: &[Oid],
    current_idx: usize,
    num_commits: usize,
    adversarial: bool,
) -> SmallVec<[Oid; 1]> {
    use rand::{Rng as _, seq::SliceRandom as _};

    let remaining = num_commits - current_idx - 1;
    if remaining == 0 {
        return smallvec![];
    }

    if adversarial {
        let merge_chance = 0.4;
        let octopus_chance = 0.15;

        if remaining >= 3 && rng.random_bool(octopus_chance) {
            let num_parents = rng.random_range(3..=remaining.min(5));
            let mut parent_indices: Vec<usize> = (current_idx + 1..num_commits).collect();
            parent_indices.shuffle(rng);
            parent_indices
                .into_iter()
                .take(num_parents)
                .map(|idx| oids[idx])
                .collect()
        } else if remaining >= 2 && rng.random_bool(merge_chance) {
            let mut parent_indices: Vec<usize> = (current_idx + 1..num_commits).collect();
            parent_indices.shuffle(rng);
            parent_indices
                .into_iter()
                .take(2)
                .map(|idx| oids[idx])
                .collect()
        } else {
            let parent_idx = rng.random_range(current_idx + 1..num_commits);
            smallvec![oids[parent_idx]]
        }
    } else {
        let merge_chance = 0.15;
        let skip_chance = 0.1;

        if remaining >= 2 && rng.random_bool(merge_chance) {
            let first_parent = current_idx + 1;
            let second_parent = rng.random_range(current_idx + 2..num_commits);
            smallvec![oids[first_parent], oids[second_parent]]
        } else if rng.random_bool(skip_chance) && remaining >= 2 {
            let skip = rng.random_range(1..remaining.min(3));
            smallvec![oids[current_idx + 1 + skip]]
        } else {
            smallvec![oids[current_idx + 1]]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result, bail};
    use collections::{HashMap, HashSet};
    use fs::FakeFs;
    use git::Oid;
    use git::repository::{CommitData, InitialGraphCommitData, RepoPath};
    use git::status::StatusCode;
    use gpui::{Empty, TestAppContext, UpdateGlobal};
    use project::git_store::{GitStoreEvent, RepositoryEvent};
    use project::{
        GIT_COMMAND_TASK_TAG, Project, TaskSourceKind, task_store::TaskSettingsLocation,
    };
    use rand::prelude::*;
    use serde_json::json;
    use settings::{SettingsStore, ThemeSettingsContent};
    use smallvec::{SmallVec, smallvec};
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn fit_widths(
        widths: &[Pixels],
        available_width: Pixels,
        gap: Pixels,
        mut badge_width: impl FnMut(usize) -> Pixels,
    ) -> usize {
        let device_pixels = |width: Pixels| DevicePixels(width.to_i32());
        fitting_ref_count(
            widths.len(),
            device_pixels(available_width),
            device_pixels(gap),
            |chip| {
                device_pixels(match chip {
                    RefChipMeasurement::Reference(index) => widths[index],
                    RefChipMeasurement::Overflow(hidden_count) => badge_width(hidden_count),
                })
            },
        )
    }

    #[test]
    fn test_ref_prefix_fitting() {
        let widths = [px(40.), px(50.), px(80.)];
        let fit = |width| fit_widths(&widths, px(width), px(4.), |_| px(20.));
        assert_eq!(fit(178.), 3);
        assert_eq!(fit(177.), 2);
        assert_eq!(fit(118.), 2);
        assert_eq!(fit(117.), 1);
        assert_eq!(fit(0.), 1);
        for ref_count in 0..=1 {
            assert_eq!(
                fitting_ref_count(ref_count, DevicePixels(0), DevicePixels(4), |_| {
                    panic!("measured a chip with only {ref_count} references")
                }),
                ref_count
            );
        }

        assert_eq!(fit_widths(&[px(10.); 3], px(38.), px(4.), |_| px(40.)), 3);
        assert_eq!(
            fit_widths(&[px(10.), px(1000.), px(10.)], px(100.), px(4.), |_| px(
                20.
            )),
            1
        );

        let mut measured_counts = Vec::new();
        assert_eq!(
            fit_widths(&[px(10.); 12], px(55.), px(4.), |hidden_count| {
                measured_counts.push(hidden_count);
                if hidden_count >= 10 { px(30.) } else { px(10.) }
            }),
            3
        );
        assert!(measured_counts.contains(&10));
        assert!(measured_counts.contains(&9));
    }

    #[test]
    fn test_ref_primary_preserves_remaining_order() {
        let mut refs = ["alpha", "tag: v1", "HEAD -> main", "beta"].map(SharedString::from);
        GitGraph::prioritize_head_ref(&mut refs, &Some("main".into()));
        assert_eq!(
            refs,
            ["HEAD -> main", "alpha", "tag: v1", "beta"].map(SharedString::from)
        );
        let original = refs.clone();
        GitGraph::prioritize_head_ref(&mut refs, &None);
        assert_eq!(refs, original);
        GitGraph::prioritize_head_ref(&mut [], &Some("main".into()));
    }

    struct RefLabelsTestView {
        graph: Entity<GitGraph>,
        width: Pixels,
    }

    impl Render for RefLabelsTestView {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .debug_selector(|| "ref-labels-test".into())
                .relative()
                .w(self.width)
                .h(px(100.))
                .child(self.graph.update(cx, |graph, cx| {
                    let refs = graph.graph_data.commits[0].data.ref_names.clone();
                    let groups = GitGraph::group_refs(&refs, &None, &HashMap::default());
                    graph.render_fitting_ref_chips(
                        groups,
                        &None,
                        gpui::Hsla::default(),
                        &HashMap::default(),
                        0,
                        self.width,
                        window,
                        cx,
                    )
                }))
        }
    }

    #[gpui::test]
    async fn test_ref_labels_resize_in_same_frame(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({".git": {}, "file.txt": "content"}),
        )
        .await;
        let refs = [
            "alpha",
            "beta",
            "feature/a-very-long-reference-name",
            "tag: v1",
        ]
        .map(SharedString::from);
        let mut rng = StdRng::seed_from_u64(42);
        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![Arc::new(InitialGraphCommitData {
                sha: Oid::random(&mut rng),
                parents: smallvec![],
                ref_names: refs.to_vec(),
            })],
        );
        let project = Project::test(fs, [Path::new("/project")], cx).await;
        cx.run_until_parked();
        let repository =
            project.read_with(cx, |project, cx| project.active_repository(cx).unwrap());
        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());
        let graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.graph_data.commits.len(), 1);
            assert_eq!(graph.graph_data.commits[0].data.ref_names, refs);
        });
        for (rem_size, scale_factor, gap) in [
            (16., 2., 4.),
            (14., 1., 3.),
            (14., 1.5, 10. / 3.),
            (15., 2., 3.5),
        ] {
            cx.update(|window, cx| {
                theme_settings::adjust_ui_font_size(cx, |_| px(rem_size));
                window.set_scale_factor(scale_factor);
                window.set_rem_size(px(rem_size));
            });
            let gap = px(gap);
            let mut measurements = None;
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(1000.), px(100.)),
                |window, cx| {
                    let space = gpui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                    let widths = refs
                        .iter()
                        .map(|name| {
                            GitGraph::ref_chip(
                                name,
                                gpui::Hsla::default(),
                                false,
                                gpui::Hsla::default(),
                                &HashMap::default(),
                            )
                            .into_any_element()
                            .layout_as_root(space, window, cx)
                            .width
                        })
                        .collect::<Vec<_>>();
                    let badge_width = ref_count_badge(2)
                        .into_any_element()
                        .layout_as_root(space, window, cx)
                        .width;
                    measurements = Some((widths, badge_width));
                    Empty
                },
            );
            let (widths, badge_width) = measurements.expect("chip measurements");
            let snap_sum = |width: Pixels| (width * scale_factor).round() / scale_factor;
            let all_width = snap_sum(widths.iter().copied().sum::<Pixels>() + gap * 3.);
            let partial_width = snap_sum(widths[0] + widths[1] + badge_width + gap * 2.);
            let labels = cx.update(|window, cx| {
                window.replace_root(cx, |_, _| RefLabelsTestView {
                    graph: graph.clone(),
                    width: all_width,
                })
            });
            let draw_at_width = |width, cx: &mut gpui::VisualTestContext| {
                labels.update(cx, |labels, cx| {
                    labels.width = width;
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
            };

            draw_at_width(all_width, cx);
            let row = cx.debug_bounds("ref-labels-test").expect("reference row");
            let mut previous_right = row.left();
            for (selector, natural_width) in [
                "git-graph-ref-chip-0-alpha",
                "git-graph-ref-chip-0-beta",
                "git-graph-ref-chip-0-feature/a-very-long-reference-name",
                "git-graph-ref-chip-0-tag: v1",
            ]
            .into_iter()
            .zip(&widths)
            {
                let chip = cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}: rem={rem_size}, scale={scale_factor}, width={all_width:?}, measured={widths:?}, row={row:?}"));
                assert!((chip.size.width - *natural_width).abs() < px(0.01));
                assert!(chip.left() >= previous_right);
                assert!(chip.right() <= row.right());
                previous_right = chip.right();
            }
            assert!(cx.debug_bounds("git-graph-ref-chip-0-tag: v1").is_some());
            assert!(cx.debug_bounds("git-graph-ref-count-chip-0-1").is_none());
            draw_at_width(partial_width, cx);
            assert!(cx.debug_bounds("git-graph-ref-chip-0-beta").is_some());
            assert!(
                cx.debug_bounds("git-graph-ref-chip-0-feature/a-very-long-reference-name")
                    .is_none()
            );
            let primary = cx
                .debug_bounds("git-graph-ref-chip-0-alpha")
                .expect("primary");
            let second = cx
                .debug_bounds("git-graph-ref-chip-0-beta")
                .expect("second reference");
            let badge = cx
                .debug_bounds("git-graph-ref-count-chip-0-2")
                .expect("overflow badge");
            let row = cx.debug_bounds("ref-labels-test").expect("reference row");
            assert!((primary.size.width - widths[0]).abs() < px(0.01));
            assert!((second.size.width - widths[1]).abs() < px(0.01));
            assert!((badge.size.width - badge_width).abs() < px(0.01));
            assert!(primary.right() <= second.left());
            assert!(second.right() <= badge.left());
            assert!(badge.right() <= row.right());
            draw_at_width(partial_width - px(1. / scale_factor), cx);
            assert!(
                cx.debug_bounds("git-graph-ref-chip-0-beta").is_none(),
                "rem={rem_size}, scale={scale_factor}, partial_width={partial_width:?}"
            );
            assert!(cx.debug_bounds("git-graph-ref-count-chip-0-3").is_some());
            draw_at_width(widths[0] + badge_width + gap - px(10.), cx);
            let primary = cx
                .debug_bounds("git-graph-ref-chip-0-alpha")
                .expect("primary stays visible");
            assert!(primary.size.width > px(0.));
            assert!(primary.size.width < widths[0]);
            let badge = cx
                .debug_bounds("git-graph-ref-count-chip-0-3")
                .expect("overflow badge");
            let row = cx.debug_bounds("ref-labels-test").expect("reference row");
            assert!(primary.right() <= badge.left());
            assert!(badge.right() <= row.right());
            draw_at_width(all_width, cx);
            assert!(cx.debug_bounds("git-graph-ref-chip-0-tag: v1").is_some());
            assert!(cx.debug_bounds("git-graph-ref-count-chip-0-3").is_none());
        }
    }

    #[gpui::test]
    fn test_graph_dates_use_date_format(cx: &mut App) {
        let store = SettingsStore::test(cx);
        cx.set_global(store);
        ProjectSettings::register(cx);
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |content| {
                content.git.get_or_insert_default().date_format = Some("%Y".into());
            });
        });
        let timestamp = time::macros::datetime!(2024-06-08 12:34 UTC).unix_timestamp();
        assert!(format_timestamp(timestamp, GitDateStyle::Relative, cx).ends_with(" ago"));
        assert_eq!(
            format_timestamp(timestamp, GitDateStyle::Absolute, cx),
            "2024"
        );
    }

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            crate::init(cx);
        });
    }

    fn build_oid_to_row_map(graph: &GraphData) -> HashMap<Oid, usize> {
        graph
            .commits
            .iter()
            .enumerate()
            .map(|(idx, entry)| (entry.data.sha, idx))
            .collect()
    }

    fn verify_commit_order(
        graph: &GraphData,
        commits: &[Arc<InitialGraphCommitData>],
    ) -> Result<()> {
        if graph.commits.len() != commits.len() {
            bail!(
                "Commit count mismatch: graph has {} commits, expected {}",
                graph.commits.len(),
                commits.len()
            );
        }

        for (idx, (graph_commit, expected_commit)) in
            graph.commits.iter().zip(commits.iter()).enumerate()
        {
            if graph_commit.data.sha != expected_commit.sha {
                bail!(
                    "Commit order mismatch at index {}: graph has {:?}, expected {:?}",
                    idx,
                    graph_commit.data.sha,
                    expected_commit.sha
                );
            }
        }

        Ok(())
    }

    fn verify_line_endpoints(graph: &GraphData, oid_to_row: &HashMap<Oid, usize>) -> Result<()> {
        for line in &graph.lines {
            let child_row = *oid_to_row
                .get(&line.child)
                .context("Line references non-existent child commit")?;

            let parent_row = *oid_to_row
                .get(&line.parent)
                .context("Line references non-existent parent commit")?;

            if child_row >= parent_row {
                bail!(
                    "child_row ({}) must be < parent_row ({})",
                    child_row,
                    parent_row
                );
            }

            if line.full_interval.start != child_row {
                bail!(
                    "full_interval.start ({}) != child_row ({})",
                    line.full_interval.start,
                    child_row
                );
            }

            if line.full_interval.end != parent_row {
                bail!(
                    "full_interval.end ({}) != parent_row ({})",
                    line.full_interval.end,
                    parent_row
                );
            }

            if let Some(last_segment) = line.segments.last() {
                let segment_end_row = match last_segment {
                    CommitLineSegment::Straight { to_row } => *to_row,
                    CommitLineSegment::Curve { on_row, .. } => *on_row,
                };

                if segment_end_row != line.full_interval.end {
                    bail!(
                        "last segment ends at row {} but full_interval.end is {}",
                        segment_end_row,
                        line.full_interval.end
                    );
                }
            }
        }

        Ok(())
    }

    fn verify_column_correctness(
        graph: &GraphData,
        oid_to_row: &HashMap<Oid, usize>,
    ) -> Result<()> {
        for line in &graph.lines {
            let child_row = *oid_to_row
                .get(&line.child)
                .context("Line references non-existent child commit")?;

            let parent_row = *oid_to_row
                .get(&line.parent)
                .context("Line references non-existent parent commit")?;

            let child_lane = graph.commits[child_row].lane;
            if line.child_column != child_lane {
                bail!(
                    "child_column ({}) != child's lane ({})",
                    line.child_column,
                    child_lane
                );
            }

            let mut current_column = line.child_column;
            for segment in &line.segments {
                if let CommitLineSegment::Curve { to_column, .. } = segment {
                    current_column = *to_column;
                }
            }

            let parent_lane = graph.commits[parent_row].lane;
            if current_column != parent_lane {
                bail!(
                    "ending column ({}) != parent's lane ({})",
                    current_column,
                    parent_lane
                );
            }
        }

        Ok(())
    }

    fn verify_segment_continuity(graph: &GraphData) -> Result<()> {
        for line in &graph.lines {
            if line.segments.is_empty() {
                bail!("Line has no segments");
            }

            let mut current_row = line.full_interval.start;

            for (idx, segment) in line.segments.iter().enumerate() {
                let segment_end_row = match segment {
                    CommitLineSegment::Straight { to_row } => *to_row,
                    CommitLineSegment::Curve { on_row, .. } => *on_row,
                };

                if segment_end_row < current_row {
                    bail!(
                        "segment {} ends at row {} which is before current row {}",
                        idx,
                        segment_end_row,
                        current_row
                    );
                }

                current_row = segment_end_row;
            }
        }

        Ok(())
    }

    fn verify_line_overlaps(graph: &GraphData) -> Result<()> {
        for line in &graph.lines {
            let child_row = line.full_interval.start;

            let mut current_column = line.child_column;
            let mut current_row = child_row;

            for segment in &line.segments {
                match segment {
                    CommitLineSegment::Straight { to_row } => {
                        for row in (current_row + 1)..*to_row {
                            if row < graph.commits.len() {
                                let commit_at_row = &graph.commits[row];
                                if commit_at_row.lane == current_column {
                                    bail!(
                                        "straight segment from row {} to {} in column {} passes through commit {:?} at row {}",
                                        current_row,
                                        to_row,
                                        current_column,
                                        commit_at_row.data.sha,
                                        row
                                    );
                                }
                            }
                        }
                        current_row = *to_row;
                    }
                    CommitLineSegment::Curve {
                        to_column, on_row, ..
                    } => {
                        current_column = *to_column;
                        current_row = *on_row;
                    }
                }
            }
        }

        Ok(())
    }

    fn verify_keep_shared_parents_on_leftmost_lane(graph: &GraphData) -> Result<()> {
        let mut active_lane_parents: Vec<Option<Oid>> = Vec::new();
        let mut parent_to_lanes: HashMap<Oid, SmallVec<[usize; 1]>> = HashMap::default();

        for (row, entry) in graph.commits.iter().enumerate() {
            let pending_lanes = parent_to_lanes.remove(&entry.data.sha).unwrap_or_default();

            if pending_lanes.len() > 1
                && let Some(expected_lane) = pending_lanes.iter().copied().min()
                && entry.lane != expected_lane
            {
                bail!(
                    "commit {:?} at row {} uses lane {}, but shared parent should use leftmost pending lane {} from {:?}",
                    entry.data.sha,
                    row,
                    entry.lane,
                    expected_lane,
                    pending_lanes
                );
            }

            for lane in pending_lanes {
                let Some(active_lane_parent) = active_lane_parents.get_mut(lane) else {
                    bail!(
                        "commit {:?} at row {} was pending on missing lane {}",
                        entry.data.sha,
                        row,
                        lane
                    );
                };

                if *active_lane_parent != Some(entry.data.sha) {
                    bail!(
                        "commit {:?} at row {} was pending on lane {}, but that lane points to {:?}",
                        entry.data.sha,
                        row,
                        lane,
                        active_lane_parent
                    );
                }

                *active_lane_parent = None;
            }

            for (parent_index, parent) in entry.data.parents.iter().enumerate() {
                let lane = if parent_index == 0 {
                    entry.lane
                } else if let Some(empty_lane) =
                    active_lane_parents.iter().position(Option::is_none)
                {
                    empty_lane
                } else {
                    active_lane_parents.push(None);
                    active_lane_parents.len() - 1
                };

                if lane >= active_lane_parents.len() {
                    active_lane_parents.resize(lane + 1, None);
                }

                active_lane_parents[lane] = Some(*parent);
                parent_to_lanes.entry(*parent).or_default().push(lane);
            }
        }

        Ok(())
    }

    fn verify_coverage(graph: &GraphData) -> Result<()> {
        let mut expected_edges: HashSet<(Oid, Oid)> = HashSet::default();
        for entry in &graph.commits {
            for parent in &entry.data.parents {
                expected_edges.insert((entry.data.sha, *parent));
            }
        }

        let mut found_edges: HashSet<(Oid, Oid)> = HashSet::default();
        for line in &graph.lines {
            let edge = (line.child, line.parent);

            if !found_edges.insert(edge) {
                bail!(
                    "Duplicate line found for edge {:?} -> {:?}",
                    line.child,
                    line.parent
                );
            }

            if !expected_edges.contains(&edge) {
                bail!(
                    "Orphan line found: {:?} -> {:?} is not in the commit graph",
                    line.child,
                    line.parent
                );
            }
        }

        for (child, parent) in &expected_edges {
            if !found_edges.contains(&(*child, *parent)) {
                bail!("Missing line for edge {:?} -> {:?}", child, parent);
            }
        }

        assert_eq!(
            expected_edges.symmetric_difference(&found_edges).count(),
            0,
            "The symmetric difference should be zero"
        );

        Ok(())
    }

    fn verify_merge_line_optimality(
        graph: &GraphData,
        oid_to_row: &HashMap<Oid, usize>,
    ) -> Result<()> {
        for line in &graph.lines {
            let first_segment = line.segments.first();
            let is_merge_line = matches!(
                first_segment,
                Some(CommitLineSegment::Curve {
                    curve_kind: CurveKind::Merge,
                    ..
                })
            );

            if !is_merge_line {
                continue;
            }

            let child_row = *oid_to_row
                .get(&line.child)
                .context("Line references non-existent child commit")?;

            let parent_row = *oid_to_row
                .get(&line.parent)
                .context("Line references non-existent parent commit")?;

            let parent_lane = graph.commits[parent_row].lane;

            let Some(CommitLineSegment::Curve { to_column, .. }) = first_segment else {
                continue;
            };

            let curves_directly_to_parent = *to_column == parent_lane;

            if !curves_directly_to_parent {
                continue;
            }

            let curve_row = child_row + 1;
            let has_commits_in_path = graph.commits[curve_row..parent_row]
                .iter()
                .any(|c| c.lane == parent_lane);

            if has_commits_in_path {
                bail!(
                    "Merge line from {:?} to {:?} curves directly to parent lane {} but there are commits in that lane between rows {} and {}",
                    line.child,
                    line.parent,
                    parent_lane,
                    curve_row,
                    parent_row
                );
            }

            let curve_ends_at_parent = curve_row == parent_row;

            if curve_ends_at_parent {
                if line.segments.len() != 1 {
                    bail!(
                        "Merge line from {:?} to {:?} curves directly to parent (curve_row == parent_row), but has {} segments instead of 1 [MergeCurve]",
                        line.child,
                        line.parent,
                        line.segments.len()
                    );
                }
            } else {
                if line.segments.len() != 2 {
                    bail!(
                        "Merge line from {:?} to {:?} curves directly to parent lane without overlap, but has {} segments instead of 2 [MergeCurve, Straight]",
                        line.child,
                        line.parent,
                        line.segments.len()
                    );
                }

                let is_straight_segment = matches!(
                    line.segments.get(1),
                    Some(CommitLineSegment::Straight { .. })
                );

                if !is_straight_segment {
                    bail!(
                        "Merge line from {:?} to {:?} curves directly to parent lane without overlap, but second segment is not a Straight segment",
                        line.child,
                        line.parent
                    );
                }
            }
        }

        Ok(())
    }

    fn verify_all_invariants(
        graph: &GraphData,
        commits: &[Arc<InitialGraphCommitData>],
    ) -> Result<()> {
        let oid_to_row = build_oid_to_row_map(graph);

        verify_commit_order(graph, commits).context("commit order")?;
        verify_line_endpoints(graph, &oid_to_row).context("line endpoints")?;
        verify_column_correctness(graph, &oid_to_row).context("column correctness")?;
        verify_segment_continuity(graph).context("segment continuity")?;
        verify_merge_line_optimality(graph, &oid_to_row).context("merge line optimality")?;
        verify_keep_shared_parents_on_leftmost_lane(graph)
            .context("keep shared parents on leftmost lane")?;
        verify_coverage(graph).context("coverage")?;
        verify_line_overlaps(graph).context("line overlaps")?;
        Ok(())
    }

    #[test]
    fn test_git_graph_merge_commits() {
        let mut rng = StdRng::seed_from_u64(42);

        let oid1 = Oid::random(&mut rng);
        let oid2 = Oid::random(&mut rng);
        let oid3 = Oid::random(&mut rng);
        let oid4 = Oid::random(&mut rng);

        let commits = vec![
            Arc::new(InitialGraphCommitData {
                sha: oid1,
                parents: smallvec![oid2, oid3],
                ref_names: vec!["HEAD".into()],
            }),
            Arc::new(InitialGraphCommitData {
                sha: oid2,
                parents: smallvec![oid4],
                ref_names: vec![],
            }),
            Arc::new(InitialGraphCommitData {
                sha: oid3,
                parents: smallvec![oid4],
                ref_names: vec![],
            }),
            Arc::new(InitialGraphCommitData {
                sha: oid4,
                parents: smallvec![],
                ref_names: vec![],
            }),
        ];

        let mut graph_data = GraphData::new(8);
        graph_data.add_commits(&commits);

        if let Err(error) = verify_all_invariants(&graph_data, &commits) {
            panic!("Graph invariant violation for merge commits:\n{}", error);
        }
    }

    #[test]
    fn test_git_graph_linear_commits() {
        let mut rng = StdRng::seed_from_u64(42);

        let oid1 = Oid::random(&mut rng);
        let oid2 = Oid::random(&mut rng);
        let oid3 = Oid::random(&mut rng);

        let commits = vec![
            Arc::new(InitialGraphCommitData {
                sha: oid1,
                parents: smallvec![oid2],
                ref_names: vec!["HEAD".into()],
            }),
            Arc::new(InitialGraphCommitData {
                sha: oid2,
                parents: smallvec![oid3],
                ref_names: vec![],
            }),
            Arc::new(InitialGraphCommitData {
                sha: oid3,
                parents: smallvec![],
                ref_names: vec![],
            }),
        ];

        let mut graph_data = GraphData::new(8);
        graph_data.add_commits(&commits);

        if let Err(error) = verify_all_invariants(&graph_data, &commits) {
            panic!("Graph invariant violation for linear commits:\n{}", error);
        }
    }

    #[test]
    fn test_git_graph_random_commits() {
        for seed in 0..100 {
            let mut rng = StdRng::seed_from_u64(seed);

            let adversarial = rng.random_bool(0.2);
            let num_commits = if adversarial {
                rng.random_range(10..100)
            } else {
                rng.random_range(5..50)
            };

            let commits = generate_random_commit_dag(&mut rng, num_commits, adversarial);

            assert_eq!(
                num_commits,
                commits.len(),
                "seed={}: Generate random commit dag didn't generate the correct amount of commits",
                seed
            );

            let mut graph_data = GraphData::new(8);
            graph_data.add_commits(&commits);

            if let Err(error) = verify_all_invariants(&graph_data, &commits) {
                panic!(
                    "Graph invariant violation (seed={}, adversarial={}, num_commits={}):\n{:#}",
                    seed, adversarial, num_commits, error
                );
            }
        }
    }

    #[gpui::test(iterations = 10)]
    async fn test_git_graph_random_integration(mut rng: StdRng, cx: &mut TestAppContext) {
        init_test(cx);

        let adversarial = rng.random_bool(0.2);
        let num_commits = if adversarial {
            rng.random_range(10..100)
        } else {
            rng.random_range(5..50)
        };

        let commits = generate_random_commit_dag(&mut rng, num_commits, adversarial);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        fs.set_graph_commits(Path::new("/project/.git"), commits.clone());

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        repository.update(cx, |repo, cx| {
            repo.graph_data(LogSource::default(), LogOrder::default(), 0..usize::MAX, cx);
        });
        cx.run_until_parked();

        let graph_commits: Vec<Arc<InitialGraphCommitData>> = repository.update(cx, |repo, cx| {
            repo.graph_data(LogSource::default(), LogOrder::default(), 0..usize::MAX, cx)
                .commits
                .to_vec()
        });

        let mut graph_data = GraphData::new(8);
        graph_data.add_commits(&graph_commits);

        if let Err(error) = verify_all_invariants(&graph_data, &commits) {
            panic!(
                "Graph invariant violation (adversarial={}, num_commits={}):\n{:#}",
                adversarial, num_commits, error
            );
        }
    }

    #[gpui::test]
    async fn test_empty_nested_repository_graph_stops_loading(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                "repo_a": {
                    ".git": {},
                    "file_a.txt": "content",
                },
                "repo_b": {
                    ".git": {},
                    "file_b.txt": "content",
                },
            }),
        )
        .await;

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        project
            .update(cx, |project, cx| project.git_scans_complete(cx))
            .await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            assert_eq!(project.repositories(cx).len(), 2);
            project
                .active_repository(cx)
                .expect("should have an active repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());
        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        let (commit_count, is_loading) = git_graph.update(cx, |graph, cx| {
            graph.commit_count_and_loading_state_for_test(cx)
        });

        assert_eq!(commit_count, 0);
        assert!(!is_loading, "empty graph data should stop loading");
    }

    #[gpui::test]
    async fn test_initial_graph_data_not_cleared_on_initial_loading(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let mut rng = StdRng::seed_from_u64(42);
        let commits = generate_random_commit_dag(&mut rng, 10, false);
        fs.set_graph_commits(Path::new("/project/.git"), commits.clone());

        let project = Project::test(fs.clone(), [], cx).await;
        let observed_repository_events = Arc::new(Mutex::new(Vec::new()));
        project.update(cx, |project, cx| {
            let observed_repository_events = observed_repository_events.clone();
            cx.subscribe(project.git_store(), move |_, _, event, _| {
                if let GitStoreEvent::RepositoryUpdated(_, repository_event, true) = event {
                    observed_repository_events
                        .lock()
                        .expect("repository event mutex should be available")
                        .push(repository_event.clone());
                }
            })
            .detach();
        });
        project
            .update(cx, |project, cx| {
                project.create_worktree("/project", true, cx)
            })
            .await
            .unwrap();
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        repository.update(cx, |repo, cx| {
            repo.graph_data(LogSource::default(), LogOrder::default(), 0..usize::MAX, cx);
        });

        project
            .update(cx, |project, cx| project.git_scans_complete(cx))
            .await;
        cx.run_until_parked();

        let observed_repository_events = observed_repository_events
            .lock()
            .expect("repository event mutex should be available");
        assert!(
            observed_repository_events
                .iter()
                .any(|event| matches!(event, RepositoryEvent::HeadChanged)),
            "initial repository scan should emit HeadChanged"
        );
        let commit_count_after = repository.read_with(cx, |repo, _| {
            repo.get_graph_data(LogSource::default(), LogOrder::default())
                .map(|data| data.commit_data.len())
                .unwrap()
        });
        assert_eq!(
            commits.len(),
            commit_count_after,
            "initial_graph_data should remain populated after events emitted by initial repository scan"
        );
    }

    fn test_oid(byte: u8) -> Oid {
        Oid::from_bytes(&[byte; 20]).expect("test oid should be valid")
    }

    fn set_linear_history(fs: &FakeFs, newest_first: &[Oid]) {
        let dot_git = Path::new("/project/.git");
        let parents_of = |index: usize| -> SmallVec<[Oid; 1]> {
            newest_first.get(index + 1).copied().into_iter().collect()
        };
        fs.set_graph_commits(
            dot_git,
            newest_first
                .iter()
                .enumerate()
                .map(|(index, sha)| {
                    Arc::new(InitialGraphCommitData {
                        sha: *sha,
                        parents: parents_of(index),
                        ref_names: if index == 0 {
                            vec!["HEAD".into(), "refs/heads/main".into()]
                        } else {
                            Vec::new()
                        },
                    })
                })
                .collect(),
        );
        fs.set_commit_data(
            dot_git,
            newest_first.iter().enumerate().map(|(index, sha)| {
                (
                    CommitData {
                        sha: *sha,
                        parents: parents_of(index),
                        author_name: "Author".into(),
                        author_email: "author@example.com".into(),
                        commit_timestamp: 0,
                        subject: "Subject".into(),
                        message: "Message".into(),
                    },
                    false,
                )
            }),
        );
        if let Some(head) = newest_first.first() {
            fs.with_git_state(dot_git, true, |state| {
                state.refs.insert("HEAD".into(), head.to_string());
            })
            .expect("fake repository should exist");
        }
    }

    async fn open_git_graph_with_history<'a>(
        fs: &Arc<FakeFs>,
        newest_first: &[Oid],
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<Project>,
        Entity<GitGraph>,
        &'a mut gpui::VisualTestContext,
    ) {
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;
        set_linear_history(fs, newest_first);

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have an active repository")
        });
        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());
        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        (project, git_graph, cx)
    }

    async fn reload_git_graph(
        project: &Entity<Project>,
        git_graph: &Entity<GitGraph>,
        cx: &mut gpui::VisualTestContext,
    ) {
        project
            .update(cx, |project, cx| project.git_scans_complete(cx))
            .await;
        cx.run_until_parked();
        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| git_graph.clone().into_any_element(),
        );
        cx.run_until_parked();
    }

    fn selected_row_sha(graph: &GitGraph) -> Option<Oid> {
        let index = graph.selected_entry_idx?;
        Some(graph.graph_data.commits.get(index)?.data.sha)
    }

    #[gpui::test]
    async fn test_selection_follows_commit_after_head_changes(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second, third, fourth] = [1, 2, 3, 4].map(test_oid);
        let (project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[third, second, first], cx).await;

        git_graph.update(cx, |graph, cx| {
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
            graph.hovered_entry_idx = Some(1);
        });
        cx.run_until_parked();

        set_linear_history(&fs, &[fourth, third, second, first]);
        reload_git_graph(&project, &git_graph, cx).await;

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(2));
            assert_eq!(selected_row_sha(graph), Some(second));
            assert_eq!(graph.hovered_entry_idx, None);
            assert_eq!(graph.selected_commit_sha, Some(second));
        });
    }

    #[gpui::test]
    async fn test_selection_is_kept_when_selected_commit_moves(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second, third, fourth] = [1, 2, 3, 4].map(test_oid);
        let (project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[third, second, first], cx).await;

        git_graph.update(cx, |graph, cx| {
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
        });
        cx.run_until_parked();

        set_linear_history(&fs, &[fourth, third, second, first]);
        reload_git_graph(&project, &git_graph, cx).await;

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(selected_row_sha(graph), Some(second));
            assert_eq!(graph.selected_commit_sha, Some(second));
        });
    }

    #[gpui::test]
    async fn test_selection_is_cleared_when_selected_commit_is_removed(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second, third, rewritten] = [1, 2, 3, 4].map(test_oid);
        let (project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[third, second, first], cx).await;

        git_graph.update(cx, |graph, cx| {
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
        });
        cx.run_until_parked();

        set_linear_history(&fs, &[rewritten, first]);
        reload_git_graph(&project, &git_graph, cx).await;

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.graph_data.commits.len(), 2);
            assert_eq!(graph.selected_entry_idx, None);
            assert_eq!(graph.selected_commit_sha, None);
            assert_eq!(graph.pending_select_sha, None);
        });
    }

    #[gpui::test]
    async fn test_selection_is_kept_when_tag_is_created(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second, third] = [1, 2, 3].map(test_oid);
        let (project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[third, second, first], cx).await;

        git_graph.update(cx, |graph, cx| {
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
        });
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have an active repository")
        });
        repository
            .update(cx, |repository, _| {
                repository.create_tag("v1.0.0".to_string(), third.to_string())
            })
            .await
            .expect("tag job should not be cancelled")
            .expect("tag should be created");
        reload_git_graph(&project, &git_graph, cx).await;

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.graph_data.commits.len(), 3);
            assert_eq!(selected_row_sha(graph), Some(second));
        });
    }

    #[gpui::test]
    async fn test_reload_selects_pending_commit_over_previous_selection(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second, third, fourth] = [1, 2, 3, 4].map(test_oid);
        let (project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[third, second, first], cx).await;

        git_graph.update(cx, |graph, cx| {
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
            graph.select_commit_by_sha(fourth, cx);
            assert_eq!(graph.pending_select_sha, Some(fourth));
        });
        cx.run_until_parked();

        set_linear_history(&fs, &[fourth, third, second, first]);
        reload_git_graph(&project, &git_graph, cx).await;

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(selected_row_sha(graph), Some(fourth));
            assert_eq!(graph.pending_select_sha, None);
        });
    }

    #[gpui::test]
    async fn test_selecting_or_cancelling_drops_pending_selection(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second, third] = [1, 2, 3].map(test_oid);
        let (_project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[third, second, first], cx).await;

        git_graph.update(cx, |graph, cx| {
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
            graph.pending_select_sha = Some(first);
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
            assert_eq!(graph.pending_select_sha, None);
        });

        git_graph.update_in(cx, |graph, window, cx| {
            graph.pending_select_sha = Some(first);
            graph.cancel(&Cancel, window, cx);
            assert_eq!(graph.pending_select_sha, None);
            assert_eq!(graph.selected_entry_idx, None);
        });
    }

    #[gpui::test]
    async fn test_initial_graph_data_propagates_error(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        fs.set_graph_error(
            Path::new("/project/.git"),
            Some("fatal: bad default revision 'HEAD'".to_string()),
        );

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        repository.update(cx, |repo, cx| {
            repo.graph_data(LogSource::default(), LogOrder::default(), 0..usize::MAX, cx);
        });

        cx.run_until_parked();

        let error = repository.read_with(cx, |repo, _| {
            repo.get_graph_data(LogSource::default(), LogOrder::default())
                .and_then(|data| data.error.clone())
        });

        assert!(
            error.is_some(),
            "graph data should contain an error after initial_graph_data fails"
        );
        let error_message = error.unwrap();
        assert!(
            error_message.contains("bad default revision"),
            "error should contain the git error message, got: {}",
            error_message
        );
    }

    #[gpui::test]
    async fn test_graph_data_repopulated_from_cache_after_repo_switch(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project_a"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;
        fs.insert_tree(
            Path::new("/project_b"),
            json!({
                ".git": {},
                "other.txt": "content",
            }),
        )
        .await;

        let mut rng = StdRng::seed_from_u64(42);
        let commits = generate_random_commit_dag(&mut rng, 10, false);
        fs.set_graph_commits(Path::new("/project_a/.git"), commits.clone());

        let project = Project::test(
            fs.clone(),
            [Path::new("/project_a"), Path::new("/project_b")],
            cx,
        )
        .await;
        cx.run_until_parked();

        let (first_repository, second_repository) = project.read_with(cx, |project, cx| {
            let mut first_repository = None;
            let mut second_repository = None;

            for repository in project.repositories(cx).values() {
                let work_directory_abs_path = &repository.read(cx).work_directory_abs_path;
                if work_directory_abs_path.as_ref() == Path::new("/project_a") {
                    first_repository = Some(repository.clone());
                } else if work_directory_abs_path.as_ref() == Path::new("/project_b") {
                    second_repository = Some(repository.clone());
                }
            }

            (
                first_repository.expect("should have repository for /project_a"),
                second_repository.expect("should have repository for /project_b"),
            )
        });
        first_repository.update(cx, |repository, cx| repository.set_as_active_repository(cx));
        cx.run_until_parked();

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });

        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());
        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                first_repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        let initial_commit_count =
            git_graph.read_with(&*cx, |graph, _| graph.graph_data.commits.len());
        assert!(
            initial_commit_count > 0,
            "graph data should have been loaded, got 0 commits"
        );

        git_graph.update_in(cx, |graph, window, cx| {
            graph.set_repo_id(second_repository.read(cx).id, window, cx)
        });
        cx.run_until_parked();

        let commit_count_after_clear =
            git_graph.read_with(&*cx, |graph, _| graph.graph_data.commits.len());
        assert_eq!(
            commit_count_after_clear, 0,
            "graph_data should be cleared after switching away"
        );

        git_graph.update_in(cx, |graph, window, cx| {
            graph.set_repo_id(first_repository.read(cx).id, window, cx)
        });
        cx.run_until_parked();

        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| git_graph.clone().into_any_element(),
        );
        cx.run_until_parked();

        let reloaded_commit_count =
            git_graph.read_with(&*cx, |graph, _| graph.graph_data.commits.len());
        assert_eq!(
            reloaded_commit_count,
            commits.len(),
            "graph data should be reloaded after switching back"
        );
    }

    #[gpui::test]
    async fn test_file_history_action_uses_git_panel_and_editor_sources(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new(util::path!("/project")),
            json!({
                ".git": {},
                "tracked1.txt": "tracked 1",
                "tracked2.txt": "tracked 2",
            }),
        )
        .await;
        fs.set_status_for_repo(
            Path::new(util::path!("/project/.git")),
            &[
                ("tracked1.txt", StatusCode::Modified.worktree()),
                ("tracked2.txt", StatusCode::Modified.worktree()),
            ],
        );

        let commits = vec![Arc::new(InitialGraphCommitData {
            sha: Oid::from_bytes(&[1; 20]).unwrap(),
            parents: smallvec![],
            ref_names: vec!["HEAD".into(), "refs/heads/main".into()],
        })];
        fs.set_graph_commits(Path::new(util::path!("/project/.git")), commits);

        let project = Project::test(fs.clone(), [Path::new(util::path!("/project"))], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have active repository")
        });
        let tracked1_repo_path = RepoPath::new(&"tracked1.txt").unwrap();
        let tracked2_repo_path = RepoPath::new(&"tracked2.txt").unwrap();
        let tracked1 = repository
            .read_with(cx, |repository, cx| {
                repository.repo_path_to_project_path(&tracked1_repo_path, cx)
            })
            .expect("tracked1 should resolve to project path");
        let tracked2 = repository
            .read_with(cx, |repository, cx| {
                repository.repo_path_to_project_path(&tracked2_repo_path, cx)
            })
            .expect("tracked2 should resolve to project path");

        let workspace_window = cx.add_window(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = workspace_window
            .read_with(cx, |multi, _| multi.workspace().clone())
            .expect("workspace should exist");

        let (weak_workspace, async_window_cx) = workspace_window
            .update(cx, |multi, window, cx| {
                (multi.workspace().downgrade(), window.to_async(cx))
            })
            .expect("window should be available");
        cx.background_executor.allow_parking();
        let git_panel = cx
            .foreground_executor()
            .clone()
            .block_test(crate::git_panel::GitPanel::load(
                weak_workspace,
                async_window_cx,
            ))
            .expect("git panel should load");
        cx.background_executor.forbid_parking();

        workspace_window
            .update(cx, |multi, window, cx| {
                let workspace = multi.workspace();
                workspace.update(cx, |workspace, cx| {
                    workspace.add_panel(git_panel.clone(), window, cx);
                });
            })
            .expect("workspace window should be available");
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();

        workspace_window
            .update(cx, |_, window, cx| {
                git_panel.update(cx, |panel, cx| {
                    panel.list_changes();
                    panel.select_entry_by_path(tracked1.clone(), window, cx);
                });
                git_panel.update(cx, |panel, cx| {
                    panel.focus_handle(cx).focus(window, cx);
                });
            })
            .expect("workspace window should be available");
        cx.run_until_parked();
        workspace_window
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(git::FileHistory), cx);
            })
            .expect("workspace window should be available");
        cx.run_until_parked();

        workspace.read_with(cx, |workspace, cx| {
            let graphs = workspace.items_of_type::<GitGraph>(cx).collect::<Vec<_>>();
            assert_eq!(graphs.len(), 1);
            assert_eq!(
                graphs[0].read(cx).log_source,
                LogSource::Path(tracked1_repo_path.clone())
            );
        });

        workspace_window
            .update(cx, |_, window, cx| {
                git_panel.update(cx, |panel, cx| {
                    panel.select_entry_by_path(tracked1.clone(), window, cx);
                });
                git_panel.update(cx, |panel, cx| {
                    panel.focus_handle(cx).focus(window, cx);
                });
            })
            .expect("workspace window should be available");
        cx.run_until_parked();
        workspace_window
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(git::FileHistory), cx);
            })
            .expect("workspace window should be available");
        cx.run_until_parked();

        workspace.read_with(cx, |workspace, cx| {
            let graphs = workspace.items_of_type::<GitGraph>(cx).collect::<Vec<_>>();
            assert_eq!(graphs.len(), 1);
            assert_eq!(
                graphs[0].read(cx).log_source,
                LogSource::Path(tracked1_repo_path.clone())
            );
        });

        let tracked1_buffer = project
            .update(cx, |project, cx| project.open_buffer(tracked1.clone(), cx))
            .await
            .expect("tracked1 buffer should open");
        let tracked2_buffer = project
            .update(cx, |project, cx| project.open_buffer(tracked2.clone(), cx))
            .await
            .expect("tracked2 buffer should open");
        workspace_window
            .update(cx, |multi, window, cx| {
                let workspace = multi.workspace();
                let multibuffer = cx.new(|cx| {
                    let mut multibuffer = editor::MultiBuffer::new(language::Capability::ReadWrite);
                    multibuffer.set_excerpts_for_buffer(
                        tracked1_buffer.clone(),
                        [Default::default()..tracked1_buffer.read(cx).max_point()],
                        0,
                        cx,
                    );
                    multibuffer.set_excerpts_for_buffer(
                        tracked2_buffer.clone(),
                        [Default::default()..tracked2_buffer.read(cx).max_point()],
                        0,
                        cx,
                    );
                    multibuffer
                });
                let editor = cx.new(|cx| {
                    Editor::for_multibuffer(multibuffer, Some(project.clone()), window, cx)
                });
                workspace.update(cx, |workspace, cx| {
                    workspace.add_item_to_active_pane(
                        Box::new(editor.clone()),
                        None,
                        true,
                        window,
                        cx,
                    );
                });
                editor.update(cx, |editor, cx| {
                    let snapshot = editor.buffer().read(cx).snapshot(cx);
                    let second_excerpt_point = snapshot
                        .range_for_buffer(tracked2_buffer.read(cx).remote_id())
                        .expect("tracked2 excerpt should exist")
                        .start;
                    let anchor = snapshot.anchor_before(second_excerpt_point);
                    editor.change_selections(
                        editor::SelectionEffects::no_scroll(),
                        window,
                        cx,
                        |selections| {
                            selections.select_anchor_ranges([anchor..anchor]);
                        },
                    );
                    window.focus(&editor.focus_handle(cx), cx);
                });
            })
            .expect("workspace window should be available");
        cx.run_until_parked();

        workspace_window
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(git::FileHistory), cx);
            })
            .expect("workspace window should be available");
        cx.run_until_parked();

        workspace.read_with(cx, |workspace, cx| {
            let graphs = workspace.items_of_type::<GitGraph>(cx).collect::<Vec<_>>();
            assert_eq!(graphs.len(), 2);
            let latest = graphs
                .into_iter()
                .max_by_key(|graph| graph.entity_id())
                .expect("expected a git graph");
            assert_eq!(
                latest.read(cx).log_source,
                LogSource::Path(tracked2_repo_path)
            );
        });
    }

    #[gpui::test]
    async fn test_file_history_action_resolves_through_project_diff(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new(util::path!("/project")),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;
        fs.set_head_and_index_for_repo(
            Path::new(util::path!("/project/.git")),
            &[("file.txt", "tracked".to_owned())],
        );

        let project = Project::test(fs.clone(), [Path::new(util::path!("/project"))], cx).await;
        cx.run_until_parked();

        let tracked_repo_path = RepoPath::new(&"file.txt").unwrap();

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(cx, |multi, _| multi.workspace().clone());

        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::project_diff::Diff), cx);
        });
        cx.run_until_parked();

        workspace.read_with(cx, |workspace, cx| {
            workspace
                .active_item_as::<crate::ProjectDiff>(cx)
                .expect("project diff should be the active item");
        });

        cx.update(|window, cx| {
            window.dispatch_action(Box::new(git::FileHistory), cx);
        });
        cx.run_until_parked();

        workspace.read_with(cx, |workspace, cx| {
            let graphs = workspace.items_of_type::<GitGraph>(cx).collect::<Vec<_>>();
            assert_eq!(
                graphs.len(),
                1,
                "dispatching FileHistory from a project diff should open a git graph"
            );
            assert_eq!(
                graphs[0].read(cx).log_source,
                LogSource::Path(tracked_repo_path)
            );
        });
    }

    #[gpui::test]
    fn test_serialized_state_roundtrip(_cx: &mut TestAppContext) {
        use persistence::SerializedGitGraphState;

        let path = RepoPath::new(&"src/main.rs").unwrap();
        let sha = Oid::from_bytes(&[0xab; 20]).unwrap();

        let state = SerializedGitGraphState {
            log_source_type: Some(persistence::LOG_SOURCE_PATH),
            log_source_value: Some("src/main.rs".to_string()),
            log_order: Some(persistence::LOG_ORDER_TOPO),
            selected_sha: Some(sha.to_string()),
            search_query: Some("fix bug".to_string()),
            search_case_sensitive: Some(true),
            hidden_columns: None,
        };

        assert_eq!(
            persistence::deserialize_log_source(&state),
            LogSource::Path(path)
        );
        assert!(matches!(
            persistence::deserialize_log_order(&state),
            LogOrder::TopoOrder
        ));
        assert_eq!(
            state.selected_sha.as_deref(),
            Some(sha.to_string()).as_deref()
        );
        assert_eq!(state.search_query.as_deref(), Some("fix bug"));
        assert_eq!(state.search_case_sensitive, Some(true));

        let all_state = SerializedGitGraphState {
            log_source_type: Some(persistence::LOG_SOURCE_ALL),
            log_source_value: None,
            log_order: Some(persistence::LOG_ORDER_DATE),
            selected_sha: None,
            search_query: None,
            search_case_sensitive: None,
            hidden_columns: None,
        };
        assert_eq!(
            persistence::deserialize_log_source(&all_state),
            LogSource::All
        );
        assert!(matches!(
            persistence::deserialize_log_order(&all_state),
            LogOrder::DateOrder
        ));

        let branch_state = SerializedGitGraphState {
            log_source_type: Some(persistence::LOG_SOURCE_BRANCH),
            log_source_value: Some("refs/heads/main".to_string()),
            ..Default::default()
        };
        assert_eq!(
            persistence::deserialize_log_source(&branch_state),
            LogSource::Branch("refs/heads/main".into())
        );

        let sha_state = SerializedGitGraphState {
            log_source_type: Some(persistence::LOG_SOURCE_SHA),
            log_source_value: Some(sha.to_string()),
            ..Default::default()
        };
        assert_eq!(
            persistence::deserialize_log_source(&sha_state),
            LogSource::Sha(sha)
        );

        let empty_state = SerializedGitGraphState::default();
        assert_eq!(
            persistence::deserialize_log_source(&empty_state),
            LogSource::All
        );
        assert!(matches!(
            persistence::deserialize_log_order(&empty_state),
            LogOrder::DateOrder
        ));
    }

    #[gpui::test]
    fn test_hidden_columns_bitmask_roundtrip(_cx: &mut TestAppContext) {
        let graph_bits = persistence::hidden_column_bits(&LogSource::All);
        let path_bits =
            persistence::hidden_column_bits(&LogSource::Path(RepoPath::new(&"file.txt").unwrap()));

        for bits_of_columns in [graph_bits, path_bits] {
            for mask in [[true, false, true, false], [false, true, false, true]] {
                let bits = persistence::serialize_hidden_columns(&mask, bits_of_columns);
                assert_eq!(
                    persistence::deserialize_hidden_columns(bits, bits_of_columns),
                    mask
                );
            }
        }
        assert_eq!(
            persistence::deserialize_hidden_columns(0, path_bits),
            [false; 4]
        );

        let hides_graph_date_and_refs = 0b100101;
        assert_eq!(
            persistence::deserialize_hidden_columns(hides_graph_date_and_refs, graph_bits),
            [false, false, false, true]
        );
        let hides_date = 0b0010;
        assert_eq!(
            persistence::deserialize_hidden_columns(hides_date, path_bits),
            [false, false, false, true]
        );
    }

    #[gpui::test]
    async fn test_git_graph_state_persists_across_serialization_roundtrip(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let mut rng = StdRng::seed_from_u64(99);
        let commits = generate_random_commit_dag(&mut rng, 20, false);
        fs.set_graph_commits(Path::new("/project/.git"), commits.clone());

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak.clone(),
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| git_graph.clone().into_any_element(),
        );
        cx.run_until_parked();

        let commit_count = git_graph.read_with(&*cx, |graph, _| graph.graph_data.commits.len());
        assert!(commit_count > 0, "graph should have loaded commits, got 0");

        git_graph.update_in(cx, |graph, window, cx| {
            graph.toggle_lost_commits(&ToggleLostCommits, window, cx);
            assert_eq!(graph.log_source, LogSource::AllWithLostCommits);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.graph_data.commits.len(), commit_count);
        });

        let target_sha = commits[5].sha;
        git_graph.update(cx, |graph, _| {
            graph.selected_entry_idx = Some(5);
        });

        let selected_sha = git_graph.read_with(&*cx, |graph, _| {
            graph
                .selected_entry_idx
                .and_then(|idx| graph.graph_data.commits.get(idx))
                .map(|c| c.data.sha.to_string())
        });
        assert_eq!(selected_sha, Some(target_sha.to_string()));

        let item_id = workspace::ItemId::from(999_u64);
        let workspace_db = cx.read(|cx| workspace::WorkspaceDb::global(cx));
        let workspace_id = workspace_db
            .next_id()
            .await
            .expect("should create workspace id");
        let db = cx.read(|cx| persistence::GitGraphsDb::global(cx));
        let hidden_columns = persistence::serialize_hidden_columns(
            &[false, true, false, true],
            persistence::hidden_column_bits(&LogSource::All),
        );
        db.save_git_graph(
            item_id,
            workspace_id,
            "/project".to_string(),
            Some(persistence::serialize_log_source_type(
                &LogSource::AllWithLostCommits,
            )),
            None,
            Some(persistence::LOG_ORDER_DATE),
            selected_sha.clone(),
            Some("some query".to_string()),
            Some(true),
            Some(hidden_columns),
        )
        .await
        .expect("save should succeed");

        let restored_graph = cx
            .update(|window, cx| {
                <GitGraph as workspace::SerializableItem>::deserialize(
                    project.clone(),
                    workspace_weak,
                    workspace_id,
                    item_id,
                    window,
                    cx,
                )
            })
            .await
            .expect("deserialization should succeed");
        cx.run_until_parked();

        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| restored_graph.clone().into_any_element(),
        );
        cx.run_until_parked();

        let restored_commit_count =
            restored_graph.read_with(&*cx, |graph, _| graph.graph_data.commits.len());
        assert_eq!(
            restored_commit_count, commit_count,
            "restored graph should have the same number of commits"
        );

        restored_graph.read_with(&*cx, |graph, _| {
            assert_eq!(
                graph.log_source,
                LogSource::AllWithLostCommits,
                "log_source should be restored"
            );

            let restored_selected_sha = graph
                .selected_entry_idx
                .and_then(|idx| graph.graph_data.commits.get(idx))
                .map(|c| c.data.sha.to_string());
            assert_eq!(
                restored_selected_sha, selected_sha,
                "selected commit should be restored via pending_select_sha"
            );

            assert_eq!(
                graph.search_state.case_sensitive, true,
                "search case sensitivity should be restored"
            );

            assert_eq!(
                graph.column_visibility.as_slice(),
                &[false, true, false, true],
                "hidden columns should be restored"
            );
        });

        restored_graph.read_with(&*cx, |graph, cx| {
            let editor_text = graph.search_state.editor.read(cx).text(cx);
            assert_eq!(
                editor_text, "some query",
                "search query text should be restored in editor"
            );
        });
    }

    #[gpui::test]
    async fn test_git_graph_search_matches_commit_hash_prefix(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let first_sha = Oid::from_bytes(&[1; 20]).unwrap();
        let target_sha = Oid::from_bytes(&[2; 20]).unwrap();
        let third_sha = Oid::from_bytes(&[3; 20]).unwrap();
        let commits = vec![
            Arc::new(InitialGraphCommitData {
                sha: first_sha,
                parents: smallvec![target_sha],
                ref_names: vec!["HEAD".into(), "refs/heads/main".into()],
            }),
            Arc::new(InitialGraphCommitData {
                sha: target_sha,
                parents: smallvec![third_sha],
                ref_names: vec![],
            }),
            Arc::new(InitialGraphCommitData {
                sha: third_sha,
                parents: smallvec![],
                ref_names: vec![],
            }),
        ];
        fs.set_graph_commits(Path::new("/project/.git"), commits);
        fs.set_commit_data(
            Path::new("/project/.git"),
            [
                (
                    CommitData {
                        sha: first_sha,
                        parents: smallvec![target_sha],
                        author_name: "Author".into(),
                        author_email: "author@example.com".into(),
                        commit_timestamp: 1,
                        subject: "Add feature".into(),
                        message: "Add feature".into(),
                    },
                    false,
                ),
                (
                    CommitData {
                        sha: target_sha,
                        parents: smallvec![third_sha],
                        author_name: "Author".into(),
                        author_email: "author@example.com".into(),
                        commit_timestamp: 2,
                        subject: "Fix branch loading".into(),
                        message: "Fix branch loading".into(),
                    },
                    false,
                ),
                (
                    CommitData {
                        sha: third_sha,
                        parents: smallvec![],
                        author_name: "Author".into(),
                        author_email: "author@example.com".into(),
                        commit_timestamp: 3,
                        subject: "Update docs".into(),
                        message: "Update docs".into(),
                    },
                    false,
                ),
            ],
        );

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });
        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());
        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        git_graph.update(cx, |graph, cx| {
            graph.search_for_test("0202020".into(), cx);
        });
        cx.run_until_parked();

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.search_matches_for_test(), vec![target_sha]);
            let selected_sha = graph
                .selected_entry_idx
                .and_then(|idx| graph.graph_data.commits.get(idx))
                .map(|commit| commit.data.sha);
            assert_eq!(selected_sha, Some(target_sha));
        });

        git_graph.update(cx, |graph, cx| {
            graph.search_for_test("docs".into(), cx);
        });
        cx.run_until_parked();

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.search_matches_for_test(), vec![third_sha]);
        });
    }

    #[gpui::test]
    async fn test_graph_data_reloaded_after_stash_change(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let initial_head = Oid::from_bytes(&[1; 20]).unwrap();
        let initial_stash = Oid::from_bytes(&[2; 20]).unwrap();
        let updated_head = Oid::from_bytes(&[3; 20]).unwrap();
        let updated_stash = Oid::from_bytes(&[4; 20]).unwrap();

        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![
                Arc::new(InitialGraphCommitData {
                    sha: initial_head,
                    parents: smallvec![initial_stash],
                    ref_names: vec!["HEAD".into(), "refs/heads/main".into()],
                }),
                Arc::new(InitialGraphCommitData {
                    sha: initial_stash,
                    parents: smallvec![],
                    ref_names: vec!["refs/stash".into()],
                }),
            ],
        );
        fs.with_git_state(Path::new("/project/.git"), true, |state| {
            state.stash_entries = git::stash::GitStash {
                entries: vec![git::stash::StashEntry {
                    index: 0,
                    oid: initial_stash,
                    message: "initial stash".to_string(),
                    branch: Some("main".to_string()),
                    timestamp: 1,
                }]
                .into(),
            };
        })
        .unwrap();

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());
        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        let initial_shas = git_graph.read_with(&*cx, |graph, _| {
            graph
                .graph_data
                .commits
                .iter()
                .map(|commit| commit.data.sha)
                .collect::<Vec<_>>()
        });
        assert_eq!(initial_shas, vec![initial_head, initial_stash]);

        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![
                Arc::new(InitialGraphCommitData {
                    sha: updated_head,
                    parents: smallvec![updated_stash],
                    ref_names: vec!["HEAD".into(), "refs/heads/main".into()],
                }),
                Arc::new(InitialGraphCommitData {
                    sha: updated_stash,
                    parents: smallvec![],
                    ref_names: vec!["refs/stash".into()],
                }),
            ],
        );
        fs.with_git_state(Path::new("/project/.git"), true, |state| {
            state.stash_entries = git::stash::GitStash {
                entries: vec![git::stash::StashEntry {
                    index: 0,
                    oid: updated_stash,
                    message: "updated stash".to_string(),
                    branch: Some("main".to_string()),
                    timestamp: 1,
                }]
                .into(),
            };
        })
        .unwrap();

        project
            .update(cx, |project, cx| project.git_scans_complete(cx))
            .await;
        cx.run_until_parked();

        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| git_graph.clone().into_any_element(),
        );
        cx.run_until_parked();

        let reloaded_shas = git_graph.read_with(&*cx, |graph, _| {
            graph
                .graph_data
                .commits
                .iter()
                .map(|commit| commit.data.sha)
                .collect::<Vec<_>>()
        });
        assert_eq!(reloaded_shas, vec![updated_head, updated_stash]);
    }

    #[gpui::test]
    async fn test_graph_data_reloaded_after_tag_created(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let head = Oid::from_bytes(&[1; 20]).unwrap();
        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![Arc::new(InitialGraphCommitData {
                sha: head,
                parents: smallvec![],
                ref_names: vec!["HEAD -> main".into()],
            })],
        );

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());
        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        let ref_names_of_head = |cx: &mut gpui::VisualTestContext| {
            git_graph.read_with(&*cx, |graph, _| {
                graph
                    .graph_data
                    .commits
                    .iter()
                    .map(|commit| commit.data.ref_names.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            ref_names_of_head(cx),
            vec![vec![SharedString::from("HEAD -> main")]]
        );

        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![Arc::new(InitialGraphCommitData {
                sha: head,
                parents: smallvec![],
                ref_names: vec!["HEAD -> main".into(), "tag: v1.0.0".into()],
            })],
        );
        repository
            .update(cx, |repository, _| {
                repository.create_tag("v1.0.0".to_string(), head.to_string())
            })
            .await
            .unwrap()
            .unwrap();
        cx.run_until_parked();

        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| git_graph.clone().into_any_element(),
        );
        cx.run_until_parked();

        assert_eq!(
            ref_names_of_head(cx),
            vec![vec![
                SharedString::from("HEAD -> main"),
                SharedString::from("tag: v1.0.0"),
            ]]
        );
    }

    #[gpui::test]
    async fn test_descriptions_start_after_the_graph(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [merge, side, base, first] = [1, 2, 3, 4].map(test_oid);
        let (_project, git_graph, cx) = open_git_graph_with_history(&fs, &[first], cx).await;

        git_graph.update(cx, |graph, _| {
            let commit = |sha, parents: &[Oid]| {
                Arc::new(InitialGraphCommitData {
                    sha,
                    parents: parents.iter().copied().collect(),
                    ref_names: Vec::new(),
                })
            };
            graph.graph_data.clear();
            graph.graph_data.add_commits(&[
                commit(merge, &[base, side]),
                commit(side, &[base]),
                commit(base, &[first]),
                commit(first, &[]),
            ]);
            assert_eq!(graph.rightmost_lanes(0..4), [1, 1, 1, 0]);
            assert_eq!(graph.rightmost_lanes(3..4), [0]);
        });
    }

    #[gpui::test]
    async fn test_search_bar_opens_and_closes(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second] = [1, 2].map(test_oid);
        let (_project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[second, first], cx).await;
        git_graph.update_in(cx, |graph, window, cx| {
            graph.focus_handle(cx).focus(window, cx);
            assert!(!graph.is_search_open);
            graph.open_search(&FocusSearch, window, cx);
            assert!(graph.is_search_open);
            let editor = graph.search_state.editor.focus_handle(cx);
            assert!(editor.is_focused(window));
            graph.search(first.to_string().into(), cx);
        });
        cx.run_until_parked();

        git_graph.update_in(cx, |graph, window, cx| {
            graph.cancel(&Cancel, window, cx);
            assert!(!graph.is_search_open);
            assert!(graph.search_state.matches.is_empty());
            assert!(graph.focus_handle.is_focused(window));
            assert_eq!(selected_row_sha(graph), Some(first));
        });
    }

    #[gpui::test]
    async fn test_pages(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second] = [1, 2].map(test_oid);
        let (_project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[second, first], cx).await;

        git_graph.update_in(cx, |graph, window, cx| {
            assert!(graph.local_changes.is_none());
            graph.show_page(Page::LocalChanges, window, cx);
            assert_eq!(graph.page, Page::LocalChanges);
            assert!(graph.local_changes.is_some());
        });
        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| git_graph.clone().into_any_element(),
        );
        git_graph.update(cx, |graph, cx| {
            graph.select_commit_by_sha(first, cx);
            assert_eq!(graph.page, Page::AllCommits);
            assert_eq!(selected_row_sha(graph), Some(first));
        });
    }

    #[gpui::test]
    async fn test_shortcuts(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second, third] = [1, 2, 3].map(test_oid);
        let (project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[third, second, first], cx).await;
        let workspace = git_graph
            .read_with(&*cx, |graph, _| graph.workspace.upgrade())
            .expect("the workspace should be open");
        let repo_id = git_graph.read_with(&*cx, |graph, _| graph.repo_id);
        cx.update(|_, cx| {
            let bindings = settings::KeymapFile::load_asset_allow_partial_failure(
                settings::DEFAULT_KEYMAP_PATH,
                cx,
            );
            cx.bind_keys(bindings.expect("the keymap should load"));
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, true, window, cx);
            let git_store = project.read(cx).git_store().clone();
            open_or_reuse_graph(
                workspace,
                repo_id,
                git_store,
                LogSource::All,
                Some(third.to_string()),
                window,
                cx,
            );
        });
        cx.run_until_parked();
        let selected = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            git_graph.read_with(&*cx, |graph, _| selected_row_sha(graph))
        };
        assert_eq!(selected(cx), Some(third));

        cx.simulate_keystrokes("down");
        assert_eq!(selected(cx), Some(second));
        cx.simulate_keystrokes("down down up");
        assert_eq!(selected(cx), Some(second));

        cx.simulate_keystrokes("secondary-1");
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.page, Page::LocalChanges);
            assert_eq!(selected_row_sha(graph), Some(second));
        });
        cx.simulate_keystrokes("secondary-2");
        cx.run_until_parked();
        cx.simulate_keystrokes("secondary-d");
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.page, Page::AllCommits);
            assert!(!graph.is_details_open);
        });

        cx.simulate_keystrokes("secondary-f");
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| assert!(graph.is_search_open));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| assert!(!graph.is_search_open));
        cx.simulate_keystrokes("up");
        assert_eq!(selected(cx), Some(third));
    }

    #[gpui::test]
    async fn test_resizing_with_mouse(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second] = [1, 2].map(test_oid);
        let (_project, git_graph, cx) =
            open_git_graph_with_history(&fs, &[second, first], cx).await;
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        let workspace = git_graph
            .read_with(&*cx, |graph, _| graph.workspace.upgrade())
            .expect("the workspace should be open");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, true, window, cx);
        });
        git_graph.update(cx, |graph, cx| {
            graph.select_entry(0, ScrollStrategy::Nearest, cx);
        });
        cx.run_until_parked();

        let drag = |from: Point<Pixels>, to: Point<Pixels>, cx: &mut gpui::VisualTestContext| {
            let button = MouseButton::Left;
            cx.simulate_mouse_move(from, None, gpui::Modifiers::default());
            cx.simulate_mouse_down(from, button, gpui::Modifiers::default());
            for position in [from + (to - from) * 0.5, to] {
                cx.simulate_mouse_move(position, button, gpui::Modifiers::default());
            }
            cx.simulate_mouse_up(to, button, gpui::Modifiers::default());
            cx.run_until_parked();
        };
        let assert_close = |actual: Pixels, expected: Pixels| {
            assert!(
                (actual - expected).abs() < px(3.),
                "expected about {expected:?}, got {actual:?}"
            );
        };

        let before = cx
            .debug_bounds("git-graph-details")
            .expect("the details should be open");
        let handle = point(before.center().x, before.top());
        drag(handle, handle - point(px(0.), px(80.)), cx);
        let after = cx.debug_bounds("git-graph-details").unwrap();
        assert_close(after.size.height, before.size.height + px(80.));

        let columns = |cx: &mut gpui::VisualTestContext| {
            let graph = cx
                .debug_bounds("git-graph-canvas")
                .expect("the graph should be visible");
            let fractions =
                git_graph.update_in(cx, |graph, window, cx| graph.column_fractions(window, cx));
            let width = graph.size.width / (fractions[0] * MAX_GRAPH_FRACTION);
            (graph.left() + width * fractions[0], graph.center().y)
        };
        let (right, y) = columns(cx);
        drag(point(right, y), point(right - px(100.), y), cx);
        assert_close(columns(cx).0, right - px(100.));
        cx.simulate_mouse_move(point(right, y), None, gpui::Modifiers::default());
        assert_close(columns(cx).0, right - px(100.));
    }

    #[gpui::test]
    async fn test_file_history_selects_latest_change(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        let [first, second] = [1, 2].map(test_oid);
        let (project, git_graph, cx) = open_git_graph_with_history(&fs, &[second, first], cx).await;
        let (workspace, repo_id) = git_graph.read_with(&*cx, |graph, _| {
            (graph.workspace.upgrade().unwrap(), graph.repo_id)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            let git_store = project.read(cx).git_store().clone();
            let path = RepoPath::new("file.txt").unwrap();
            open_or_reuse_graph(
                workspace,
                repo_id,
                git_store,
                LogSource::Path(path),
                None,
                window,
                cx,
            );
        });
        cx.run_until_parked();
        let history = workspace.read_with(&*cx, |workspace, cx| {
            workspace.active_item_as::<GitGraph>(cx).unwrap()
        });
        history.read_with(&*cx, |graph, _| {
            assert!(graph.is_path_history());
            assert!(!graph.graph_data.commits.is_empty());
            assert_eq!(graph.selected_entry_idx, Some(0));
        });
    }

    #[test]
    fn test_group_refs() {
        let icons = HashMap::from_iter([("origin".to_string(), IconName::Github)]);
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| SharedString::from(name.to_string()))
                .collect::<Vec<_>>()
        };
        let group = |name: &str, remote_branches: &[&str]| RefGroup {
            name: name.to_string().into(),
            remote_branches: names(remote_branches),
        };
        let refs = names(&[
            "origin/other",
            "feature/a",
            "origin/HEAD",
            "origin/main",
            "tag: main",
            "HEAD -> main",
        ]);
        assert_eq!(
            GitGraph::group_refs(&refs, &Some("main".into()), &icons),
            [
                group("HEAD -> main", &["origin/main"]),
                group("feature/a", &[]),
                group("tag: main", &[]),
                group("origin/other", &[]),
            ]
        );
    }

    #[test]
    fn test_absolute_dates() {
        let now = time::macros::datetime!(2026-12-01 09:30 UTC);
        let format = |datetime| format_absolute_timestamp(datetime, now);
        assert_eq!(
            format(time::macros::datetime!(2026-12-01 00:05 UTC)),
            "Today at 00:05"
        );
        assert_eq!(
            format(time::macros::datetime!(2026-11-30 23:59 UTC)),
            "Yesterday at 23:59"
        );
        assert_eq!(
            format(time::macros::datetime!(2026-11-05 07:08 UTC)),
            "5 Nov 2026 at 07:08"
        );
    }

    #[gpui::test]
    async fn test_selected_row_color_follows_focus(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/project", json!({ ".git": {} })).await;
        let mut rng = StdRng::seed_from_u64(42);
        let commits = generate_random_commit_dag(&mut rng, 10, false);
        fs.set_graph_commits(Path::new("/project/.git"), commits);
        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();
        let repository = project
            .read_with(cx, |project, cx| project.active_repository(cx))
            .expect("should have a repository");

        let (git_graph, cx) = cx.add_window_view(|window, cx| {
            let repository_id = repository.read(cx).id;
            let git_store = project.read(cx).git_store().clone();
            let workspace = WeakEntity::new_invalid();
            GitGraph::new(repository_id, git_store, workspace, None, window, cx)
        });
        cx.run_until_parked();

        let (table_handle, graph_handle, search_handle) = git_graph.update(cx, |graph, cx| {
            graph.select_entry(1, ScrollStrategy::Nearest, cx);
            graph.is_search_open = true;
            graph.is_details_open = false;
            (
                graph.table_interaction_state.read(cx).focus_handle.clone(),
                graph.focus_handle.clone(),
                graph.search_state.editor.focus_handle(cx),
            )
        });
        let colors = cx.update(|_, cx| cx.theme().colors().clone());
        let (focused, unfocused) = (colors.element_selected, colors.element_hover);

        for (handle, expected, other) in [
            (table_handle, focused, unfocused),
            (graph_handle, focused, unfocused),
            (search_handle, unfocused, focused),
        ] {
            cx.update(|window, cx| {
                window.focus(&handle, cx);
                window.draw(cx).clear(cx);
                let quads = window.painted_quads();
                let min_width = px(300.).scale(window.scale_factor());
                let count = |color| {
                    let mut bounds = quads
                        .iter()
                        .filter(|quad| quad.background.as_solid() == Some(color))
                        .map(|quad| quad.bounds)
                        .filter(|bounds| bounds.size.width > min_width)
                        .collect::<Vec<_>>();
                    bounds.dedup();
                    bounds.len()
                };
                assert_eq!(count(expected), 1, "one band should cover the row");
                assert_eq!(count(other), 0);
            });
        }
    }

    #[gpui::test]
    async fn test_row_height_matches_uniform_list_item_height(cx: &mut TestAppContext) {
        init_test(cx);

        cx.update(|cx| {
            SettingsStore::update_global(cx, |store, cx| {
                store.update_user_settings(cx, |settings| {
                    *settings.theme = ThemeSettingsContent {
                        ui_font_size: Some(12.7.into()),
                        ..Default::default()
                    }
                });
            })
        });

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            serde_json::json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let mut rng = StdRng::seed_from_u64(99);
        let commits = generate_random_commit_dag(&mut rng, 20, false);
        fs.set_graph_commits(Path::new("/project/.git"), commits);

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });

        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| git_graph.clone().into_any_element(),
        );
        cx.run_until_parked();

        git_graph.update_in(cx, |graph, window, cx| {
            let commit_count = graph.graph_data.commits.len();
            assert!(
                commit_count > 0,
                "need at least one commit to measure item height"
            );

            let table_state = graph.table_interaction_state.read(cx);
            let item_size = table_state.scroll_handle.0.borrow().last_item_size.expect(
                "uniform_list should have populated last_item_size after draw(); \
                     the table has not been laid out",
            );

            let measured_item_height = item_size.contents.height / commit_count as f32;
            let computed_row_height = GitGraph::row_height(window, cx);

            assert_eq!(
                computed_row_height, measured_item_height,
                "GitGraph::row_height ({}) must exactly match the height that \
                 uniform_list measured for each table row ({}). \
                 A mismatch means the canvas and table rows will drift when scrolling.",
                computed_row_height, measured_item_height,
            );
        });
    }

    #[gpui::test]
    async fn test_commits_make_space_for_details_in_same_frame(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            serde_json::json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let mut rng = StdRng::seed_from_u64(42);
        let commits = generate_random_commit_dag(&mut rng, 20, false);
        fs.set_graph_commits(Path::new("/project/.git"), commits);

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace_weak =
            multi_workspace.read_with(&*cx, |multi, _| multi.workspace().downgrade());

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        let draw_and_measure = |cx: &mut gpui::VisualTestContext| {
            cx.draw(
                point(px(0.), px(0.)),
                gpui::size(px(1200.), px(800.)),
                |_, _| git_graph.clone().into_any_element(),
            );
            git_graph.read_with(&*cx, |graph, _| {
                graph
                    .graph_canvas_bounds
                    .get()
                    .expect("graph canvas should have been painted")
                    .size
                    .height
            })
        };

        draw_and_measure(cx);
        let height_without_details = draw_and_measure(cx);

        git_graph.update(cx, |graph, cx| {
            graph.select_entry(0, ScrollStrategy::Nearest, cx);
        });
        cx.run_until_parked();
        let height_with_details = draw_and_measure(cx);
        assert!(
            height_with_details < height_without_details,
            "opening the details should shrink the list in the same frame \
             (without details: {height_without_details:?}, with details: {height_with_details:?})"
        );
        assert_eq!(height_with_details, draw_and_measure(cx));

        git_graph.update_in(cx, |graph, window, cx| {
            graph.cancel(&Cancel, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            draw_and_measure(cx),
            height_without_details,
            "closing the details should give the space back in the same frame"
        );
    }

    #[gpui::test]
    async fn test_copy_selected_commit_tag_with_one_tag_copies_to_clipboard(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            serde_json::json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let commit_sha = Oid::from_bytes(&[1; 20]).unwrap();
        let commits = vec![Arc::new(InitialGraphCommitData {
            sha: commit_sha,
            parents: smallvec![],
            ref_names: vec![
                SharedString::from("HEAD -> main"),
                SharedString::from("origin/main"),
                SharedString::from("tag: v1.0.0"),
            ],
        })];
        fs.set_graph_commits(Path::new("/project/.git"), commits);

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().clone());
        let workspace_weak = workspace.downgrade();

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        git_graph.update_in(cx, |graph, window, cx| {
            assert_eq!(graph.graph_data.commits.len(), 1);
            graph.selected_entry_idx = Some(0);
            graph.copy_selected_commit_tag(&CopyCommitTag, window, cx);
        });

        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("v1.0.0".to_string())
        );
    }

    #[gpui::test]
    async fn test_copy_selected_commit_tag_with_multiple_tags_opens_picker_and_copies_selected_tag(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            serde_json::json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let commit_sha = Oid::from_bytes(&[1; 20]).unwrap();
        let commits = vec![Arc::new(InitialGraphCommitData {
            sha: commit_sha,
            parents: smallvec![],
            ref_names: vec![
                SharedString::from("HEAD -> main"),
                SharedString::from("origin/main"),
                SharedString::from("tag: v1.0.0"),
                SharedString::from("tag: v1.1.0"),
            ],
        })];
        fs.set_graph_commits(Path::new("/project/.git"), commits);

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().clone());
        let workspace_weak = workspace.downgrade();

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        git_graph.update_in(cx, |graph, window, cx| {
            assert_eq!(graph.graph_data.commits.len(), 1);
            graph.selected_entry_idx = Some(0);
            graph.copy_selected_commit_tag(&CopyCommitTag, window, cx);
        });

        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), None);

        let picker = workspace.update(cx, |workspace, cx| {
            workspace
                .active_modal::<CommitTagPicker>(cx)
                .expect("commit tag picker is not open")
                .read(cx)
                .picker
                .clone()
        });

        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.delegate.selected_index, 0);
            assert_eq!(
                picker.delegate.tag_names,
                [SharedString::from("v1.0.0"), SharedString::from("v1.1.0")]
            );
        });

        cx.dispatch_action(menu::Confirm);
        cx.run_until_parked();

        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("v1.0.0".to_string())
        );
    }

    #[gpui::test]
    async fn test_open_at_commit_reuses_loaded_graph(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({ ".git": {}, "file.txt": "content" }),
        )
        .await;

        let first_sha = Oid::from_bytes(&[1; 20]).expect("valid commit SHA");
        let second_sha = Oid::from_bytes(&[2; 20]).expect("valid commit SHA");
        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![
                Arc::new(InitialGraphCommitData {
                    sha: second_sha,
                    parents: smallvec![first_sha],
                    ref_names: vec!["HEAD -> main".into()],
                }),
                Arc::new(InitialGraphCommitData {
                    sha: first_sha,
                    parents: smallvec![],
                    ref_names: Vec::new(),
                }),
            ],
        );
        fs.set_commit_data(
            Path::new("/project/.git"),
            [first_sha, second_sha].map(|sha| {
                (
                    CommitData {
                        sha,
                        parents: smallvec![],
                        author_name: "Author".into(),
                        author_email: "author@example.com".into(),
                        commit_timestamp: 1_700_000_000,
                        subject: "Commit subject".into(),
                        message: "Commit message".into(),
                    },
                    false,
                )
            }),
        );

        let project = Project::test(fs, [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });
        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().clone());
        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace.downgrade(),
                None,
                window,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, true, window, cx);
        });
        cx.run_until_parked();

        git_graph.update(cx, |graph, cx| {
            graph.select_commit_by_sha(first_sha, cx);
        });
        cx.run_until_parked();
        git_graph.update(cx, |graph, cx| {
            graph.select_commit_by_sha(second_sha, cx);
        });
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            open_or_reuse_graph(
                workspace,
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                LogSource::All,
                Some(first_sha.to_string()),
                window,
                cx,
            );
        });
        cx.run_until_parked();

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(1));
        });
    }

    #[gpui::test]
    async fn test_go_back_from_commit_view_returns_to_git_graph(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({ ".git": {}, "file.txt": "content" }),
        )
        .await;

        let first_sha = Oid::from_bytes(&[1; 20]).expect("valid commit SHA");
        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![Arc::new(InitialGraphCommitData {
                sha: first_sha,
                parents: smallvec![],
                ref_names: vec!["HEAD -> main".into()],
            })],
        );
        fs.set_commit_data(
            Path::new("/project/.git"),
            [(
                CommitData {
                    sha: first_sha,
                    parents: smallvec![],
                    author_name: "Author".into(),
                    author_email: "author@example.com".into(),
                    commit_timestamp: 1_700_000_000,
                    subject: "Commit subject".into(),
                    message: "Commit message".into(),
                },
                false,
            )],
        );

        let project = Project::test(fs, [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().clone());

        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer(Path::new("/project/file.txt"), cx)
            })
            .await
            .expect("file should open");
        let buffer_editor = cx.new_window_entity(|window, cx| {
            Editor::for_buffer(buffer, Some(project.clone()), window, cx)
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(
                Box::new(buffer_editor.clone()),
                None,
                true,
                window,
                cx,
            );
        });
        cx.run_until_parked();

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace.downgrade(),
                None,
                window,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, true, window, cx);
        });
        cx.run_until_parked();

        git_graph.update(cx, |graph, cx| {
            graph.select_commit_by_sha(first_sha, cx);
        });
        cx.run_until_parked();

        git_graph.update_in(cx, |graph, window, cx| {
            graph.open_selected_commit_view(window, cx);
        });
        cx.run_until_parked();

        let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());

        pane.read_with(cx, |pane, _cx| {
            assert!(
                pane.active_item()
                    .and_then(|item| item.downcast::<CommitView>())
                    .is_some(),
                "expected the commit diff view to be active after opening a commit"
            );
        });

        pane.update_in(cx, |pane, window, cx| {
            pane.navigate_backward(&Default::default(), window, cx);
        });
        cx.run_until_parked();

        pane.read_with(cx, |pane, _cx| {
            let active_git_graph = pane
                .active_item()
                .and_then(|item| item.downcast::<GitGraph>());
            assert_eq!(
                active_git_graph,
                Some(git_graph.clone()),
                "Go Back from the commit diff view should return to the Git Graph view"
            );
        });
    }

    #[gpui::test]
    async fn test_git_graph_navigation(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            serde_json::json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let mut rng = StdRng::seed_from_u64(42);
        let commits = generate_random_commit_dag(&mut rng, 10, false);
        fs.set_graph_commits(Path::new("/project/.git"), commits);

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("should have a repository")
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });

        let workspace = multi_workspace.read_with(&*cx, |multi, _| multi.workspace().clone());
        let workspace_weak = workspace.downgrade();

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, true, window, cx);
        });
        cx.run_until_parked();

        git_graph.update_in(cx, |graph, window, cx| {
            graph.focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        cx.draw(
            point(px(0.), px(0.)),
            gpui::size(px(1200.), px(800.)),
            |_, _| multi_workspace.clone().into_any_element(),
        );
        cx.run_until_parked();

        git_graph.update_in(cx, |graph, window, cx| {
            graph.focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();

        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.graph_data.commits.len(), 10);
        });
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, None);
        });

        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_first(&menu::SelectFirst, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(0));
        });

        let scroll_step = git_graph.update_in(cx, |graph, window, cx| {
            (graph.visible_row_count(window, cx) / 2).max(1)
        });

        cx.dispatch_action(ScrollDown);
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(scroll_step));
        });

        cx.dispatch_action(ScrollUp);
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(0));
        });

        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_next(&menu::SelectNext, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(1));
        });

        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_prev(&menu::SelectPrevious, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(0));
        });

        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_last(&menu::SelectLast, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(9));
        });

        cx.dispatch_action(ScrollDown);
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(9));
        });

        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_next(&menu::SelectNext, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(9));
        });

        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_prev(&menu::SelectPrevious, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(8));
        });

        git_graph.update(cx, |graph, cx| {
            graph.selected_entry_idx = None;
            cx.notify();
        });
        cx.run_until_parked();
        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_prev(&menu::SelectPrevious, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(0));
        });

        git_graph.update(cx, |graph, cx| {
            graph.selected_entry_idx = None;
            cx.notify();
        });
        cx.run_until_parked();
        git_graph.update_in(cx, |graph, window, cx| {
            graph.select_next(&menu::SelectNext, window, cx);
        });
        cx.run_until_parked();
        git_graph.read_with(&*cx, |graph, _| {
            assert_eq!(graph.selected_entry_idx, Some(0));
        });
    }

    #[gpui::test]
    async fn test_global_git_command_task_runs_from_context_menu(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let commit_sha = Oid::try_from("abcdef1234567890abcdef1234567890abcdef12")
            .expect("commit SHA should be valid");
        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![Arc::new(InitialGraphCommitData {
                sha: commit_sha,
                parents: SmallVec::new(),
                ref_names: Vec::new(),
            })],
        );

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("project should have an active repository")
        });
        let task_inventory = project.read_with(cx, |project, cx| {
            project
                .task_store()
                .read(cx)
                .task_inventory()
                .cloned()
                .expect("project should have a task inventory")
        });

        task_inventory.update(cx, |inventory, _| {
            inventory
                .update_file_based_tasks(
                    TaskSettingsLocation::Global(Path::new("/tasks.json")),
                    Some(
                        &serde_json::to_string(&json!([
                            {
                                "label": "Git Show $FLYCODE_GIT_SHA_SHORT",
                                "command": "git",
                                "args": ["show", "$FLYCODE_GIT_SHA"],
                                "cwd": "$FLYCODE_GIT_REPOSITORY_PATH",
                                "env": {
                                    "REPOSITORY": "$FLYCODE_GIT_REPOSITORY_NAME",
                                },
                                "tags": [GIT_COMMAND_TASK_TAG],
                            },
                            {
                                "label": "Git Status",
                                "command": "git",
                                "args": ["status"],
                            },
                            {
                                "label": "Print File $FLYCODE_FILE",
                                "command": "echo",
                                "args": ["$FLYCODE_FILE"],
                                "tags": [GIT_COMMAND_TASK_TAG],
                            },
                        ]))
                        .expect("tasks JSON should serialize"),
                    ),
                )
                .expect("tasks should parse");
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi_workspace, _| {
            multi_workspace.workspace().clone()
        });
        let workspace_weak = workspace.downgrade();

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, true, window, cx);
        });
        cx.run_until_parked();

        git_graph.update_in(cx, |git_graph, window, cx| {
            assert_eq!(git_graph.graph_data.commits.len(), 1);
            git_graph.deploy_entry_context_menu(point(px(20.), px(20.)), 0, None, window, cx);
        });
        cx.run_until_parked();

        let context_menu = git_graph.read_with(&*cx, |git_graph, _| {
            git_graph
                .context_menu
                .as_ref()
                .expect("context menu should be open")
                .menu
                .clone()
        });
        context_menu.update_in(cx, |context_menu, window, cx| {
            context_menu
                .select_last(window, cx)
                .expect("custom Git task should be selectable");
            context_menu.confirm(&menu::Confirm, window, cx);
        });
        cx.run_until_parked();

        let (task_source_kind, resolved_task) = task_inventory.read_with(&*cx, |inventory, _| {
            inventory
                .last_scheduled_task(None)
                .expect("custom Git task should be scheduled")
        });

        assert!(
            matches!(task_source_kind, TaskSourceKind::AbsPath { .. }),
            "scheduled task should come from global tasks"
        );
        assert_eq!(resolved_task.resolved_label, "Git Show abcdef1");
        assert_eq!(resolved_task.resolved.command, Some("git".to_string()));
        assert_eq!(
            resolved_task.resolved.args,
            vec![
                "show".to_string(),
                "abcdef1234567890abcdef1234567890abcdef12".to_string(),
            ]
        );
        assert_eq!(
            resolved_task.resolved.cwd,
            Some(Path::new("/project").to_path_buf())
        );
        assert_eq!(
            resolved_task.resolved.env.get("REPOSITORY"),
            Some(&"project".to_string())
        );
    }

    #[gpui::test]
    async fn test_global_git_command_task_runs_from_ref_context_menu(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            Path::new("/project"),
            json!({
                ".git": {},
                "file.txt": "content",
            }),
        )
        .await;

        let commit_sha = Oid::try_from("abcdef1234567890abcdef1234567890abcdef12")
            .expect("commit SHA should be valid");
        fs.set_graph_commits(
            Path::new("/project/.git"),
            vec![Arc::new(InitialGraphCommitData {
                sha: commit_sha,
                parents: SmallVec::new(),
                ref_names: vec!["HEAD -> feature-x".into()],
            })],
        );

        let project = Project::test(fs.clone(), [Path::new("/project")], cx).await;
        cx.run_until_parked();

        let repository = project.read_with(cx, |project, cx| {
            project
                .active_repository(cx)
                .expect("project should have an active repository")
        });
        let task_inventory = project.read_with(cx, |project, cx| {
            project
                .task_store()
                .read(cx)
                .task_inventory()
                .cloned()
                .expect("project should have a task inventory")
        });

        task_inventory.update(cx, |inventory, _| {
            inventory
                .update_file_based_tasks(
                    TaskSettingsLocation::Global(Path::new("/tasks.json")),
                    Some(
                        &serde_json::to_string(&json!([
                            {
                                "label": "Check out $FLYCODE_GIT_REF",
                                "command": "git",
                                "args": ["checkout", "$FLYCODE_GIT_REF"],
                                "cwd": "$FLYCODE_GIT_REPOSITORY_PATH",
                                "tags": [GIT_COMMAND_TASK_TAG],
                            },
                        ]))
                        .expect("tasks JSON should serialize"),
                    ),
                )
                .expect("tasks should parse");
        });

        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            workspace::MultiWorkspace::test_new(project.clone(), window, cx)
        });
        let workspace = multi_workspace.read_with(&*cx, |multi_workspace, _| {
            multi_workspace.workspace().clone()
        });
        let workspace_weak = workspace.downgrade();

        let git_graph = cx.new_window_entity(|window, cx| {
            GitGraph::new(
                repository.read(cx).id,
                project.read(cx).git_store().clone(),
                workspace_weak,
                None,
                window,
                cx,
            )
        });
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.add_item_to_active_pane(Box::new(git_graph.clone()), None, true, window, cx);
        });
        cx.run_until_parked();

        git_graph.update_in(cx, |git_graph, window, cx| {
            assert_eq!(git_graph.graph_data.commits.len(), 1);
            git_graph.deploy_entry_context_menu(
                point(px(20.), px(20.)),
                0,
                Some("feature-x".into()),
                window,
                cx,
            );
        });
        cx.run_until_parked();

        let context_menu = git_graph.read_with(&*cx, |git_graph, _| {
            git_graph
                .context_menu
                .as_ref()
                .expect("context menu should be open")
                .menu
                .clone()
        });
        context_menu.update_in(cx, |context_menu, window, cx| {
            context_menu
                .select_last(window, cx)
                .expect("custom Git task should be selectable");
            context_menu.confirm(&menu::Confirm, window, cx);
        });
        cx.run_until_parked();

        let (_task_source_kind, resolved_task) = task_inventory.read_with(&*cx, |inventory, _| {
            inventory
                .last_scheduled_task(None)
                .expect("custom Git task should be scheduled")
        });

        assert_eq!(resolved_task.resolved_label, "Check out feature-x");
        assert_eq!(
            resolved_task.resolved.args,
            vec!["checkout".to_string(), "feature-x".to_string()]
        );
    }

    #[test]
    fn test_ref_name_from_decoration() {
        assert_eq!(
            GitGraph::ref_name_from_decoration("HEAD -> main"),
            Some("main".into())
        );
        assert_eq!(
            GitGraph::ref_name_from_decoration("main"),
            Some("main".into())
        );
        assert_eq!(
            GitGraph::ref_name_from_decoration("origin/main"),
            Some("origin/main".into())
        );
        assert_eq!(
            GitGraph::ref_name_from_decoration("tag: v1.0"),
            Some("v1.0".into())
        );
        assert_eq!(GitGraph::ref_name_from_decoration("HEAD"), None);
    }
}
