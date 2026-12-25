//! Finds out which files an agent has changed, and undoes that.
//!
//! What the agent writes through the editor is known already. It may also write files by itself or
//! with a command, so while it works, the files on disk are compared with what they were before
//! its turn. Both end up in the session's [`ActionLog`], which knows which part of a file was
//! changed by the agent and which by the user. Files that are not text are kept apart.

use crate::{
    replace::{self, Copies},
    snapshots::{Blob, FileChange, SettledFile, Snapshot, Snapshots},
};
use action_log::{ActionLog, ChangeKind, DiffStats, ReviewState};
use anyhow::{Context as _, Result, anyhow, ensure};
use buffer_diff::BufferDiff;
use collections::{BTreeMap, HashMap, HashSet};
use futures::{FutureExt as _, StreamExt as _, future::Shared, lock::Mutex};
use gpui::{App, Context, Entity, SharedString, Subscription, Task};
use language::{Buffer, LineEnding, Rope};
use project::{Project, ProjectItem as _, buffer_store::BufferStoreEvent};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};
use util::ResultExt as _;

/// How long to wait for more changes on disk before the files are compared.
const COMPARE_DELAY: Duration = Duration::from_millis(400);
/// How often to look whether a comparison has become urgent while it is put off.
const URGENCY_INTERVAL: Duration = Duration::from_millis(100);
/// How long after a turn changes on disk still count as the agent's. Editors notice them late.
const GRACE_PERIOD: Duration = Duration::from_millis(1500);
/// How many errors of one undo are shown.
const MAX_SHOWN_ERRORS: usize = 3;
/// How many files are opened to show what changed in them. Others can only be kept or undone.
const MAX_OPENED_FILES: usize = 300;

/// The state of the files and of the review before a turn.
pub(crate) struct Checkpoint {
    files: Snapshot,
    review: SavedReview,
}

/// What was not reviewed yet at some point.
#[derive(Clone)]
struct SavedReview {
    text: ReviewState,
    others: BTreeMap<PathBuf, FileChange>,
    conflicts: BTreeMap<PathBuf, Entity<Buffer>>,
    origins: HashMap<PathBuf, Origin>,
}

/// What a file was before the changes that were not reviewed yet.
#[derive(Clone)]
struct Origin {
    turn: usize,
    blob: Option<Blob>,
    checkpoint: Rc<Checkpoint>,
}

/// A file that the agent has changed and the user has not reviewed.
pub(crate) struct ChangedFile {
    pub path: PathBuf,
    pub kind: ChangeKind,
    pub stats: DiffStats,
    pub content: ChangedContent,
}

#[derive(Clone)]
pub(crate) enum ChangedContent {
    Text {
        buffer: Entity<Buffer>,
        diff: Entity<BufferDiff>,
    },
    /// The file cannot be shown, for example because it is an image.
    Other,
    /// The file has changed on disk, but the user has unsaved edits in it, so the editor still
    /// shows those.
    Conflict,
}

/// What [`ChangeTracker::undo`] could not do.
#[derive(Default)]
pub(crate) struct UndoProblems {
    /// Files with changes that were kept because they were edited since.
    pub kept: Vec<PathBuf>,
    /// Files that were left alone because of unsaved edits, which would have been saved too.
    pub unsaved: Vec<PathBuf>,
    pub error: Option<SharedString>,
}

/// What is known about the files in a turn.
#[derive(Default)]
struct TurnFiles {
    before: Option<Rc<Checkpoint>>,
    /// Why `before` is missing.
    unavailable: Option<SharedString>,
    after: Option<Snapshot>,
    edited_by_user: HashSet<PathBuf>,
}

pub(crate) struct ChangeTracker {
    project: Entity<Project>,
    snapshots: Rc<Snapshots>,
    action_log: Entity<ActionLog>,
    /// The turns of the session, by a number that only grows.
    turns: BTreeMap<usize, TurnFiles>,
    /// The turn that runs or has just ended.
    current_turn: usize,
    next_turn: usize,
    is_working: bool,
    /// The changes that were looked at in this turn.
    seen: HashMap<PathBuf, FileChange>,
    origins: HashMap<PathBuf, Origin>,
    others: BTreeMap<PathBuf, FileChange>,
    /// Files with unsaved edits that have changed on disk.
    conflicts: BTreeMap<PathBuf, Entity<Buffer>>,
    /// The files of `others` that were undone last.
    undone: BTreeMap<PathBuf, FileChange>,
    /// What brings back the files that were replaced by the last restore.
    restored: Option<UndoRestore>,
    compare_task: Option<Shared<Task<()>>>,
    compares_again: bool,
    /// Whether the next comparison may not be put off any longer.
    is_urgent: bool,
    grace_task: Option<Task<()>>,
    /// Is locked while files are replaced, which happens one after the other.
    replacing: Rc<Mutex<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ChangeTracker {
    /// Looks at the files once in advance, since the first time takes longest.
    pub(crate) fn new(
        project: Entity<Project>,
        snapshots: Rc<Snapshots>,
        action_log: Entity<ActionLog>,
        cx: &mut Context<Self>,
    ) -> Self {
        let ready = snapshots.ready(cx);
        cx.spawn(async move |this, cx| {
            ready.await;
            if let Ok(files) = this.read_with(cx, |this, cx| this.snapshots.take(cx)) {
                files.await.log_err();
            }
        })
        .detach();
        let buffer_store = project.read(cx).buffer_store().clone();
        let subscriptions = vec![
            cx.observe(&action_log, |_, _, cx| cx.notify()),
            cx.subscribe(&project, |this, _, event, cx| {
                if this.is_working && matches!(event, project::Event::WorktreeUpdatedEntries(..)) {
                    this.compare_soon(cx);
                }
            }),
            cx.subscribe(&buffer_store, |this, _, event, cx| {
                if this.is_working
                    && let BufferStoreEvent::BufferAdded(buffer) = event
                {
                    this.track(buffer.clone(), false, cx).detach();
                }
            }),
        ];
        Self {
            project,
            snapshots,
            action_log,
            turns: BTreeMap::new(),
            current_turn: 0,
            next_turn: 0,
            is_working: false,
            seen: HashMap::default(),
            origins: HashMap::default(),
            others: BTreeMap::new(),
            conflicts: BTreeMap::new(),
            undone: BTreeMap::new(),
            restored: None,
            compare_task: None,
            compares_again: false,
            is_urgent: false,
            grace_task: None,
            replacing: Default::default(),
            _subscriptions: subscriptions,
        }
    }

    fn checkpoint(&self) -> Option<&Rc<Checkpoint>> {
        self.turns.get(&self.current_turn)?.before.as_ref()
    }

    /// Whether the files can be brought back to what they were before a turn, or why not.
    pub(crate) fn can_restore(&self, turn: usize) -> Result<(), SharedString> {
        match self.turns.get(&turn) {
            Some(TurnFiles {
                before: Some(_), ..
            }) => Ok(()),
            Some(TurnFiles {
                unavailable: Some(reason),
                ..
            }) => Err(reason.clone()),
            _ => Err("they are not remembered yet".into()),
        }
    }

    /// Prepares for a turn of the agent, which may start once the task has finished. Returns the
    /// number of the turn.
    pub(crate) fn start_turn(&mut self, cx: &mut Context<Self>) -> (usize, Task<()>) {
        self.grace_task = None;
        self.is_working = true;
        let turn = self.next_turn;
        self.next_turn += 1;
        let earlier_comparison = self.compare_task.clone();
        self.forget_undone(cx);
        self.restored = None;
        let replacing = self.replacing.clone();
        let ready = cx.spawn(async move |this, cx| {
            drop(replacing.lock().await);
            if let Some(comparison) = earlier_comparison {
                comparison.await;
            }
            let Ok(scan) = this.read_with(cx, |this, cx| this.snapshots.ready(cx)) else {
                return;
            };
            scan.await;
            let Ok(files) = this.update(cx, |this, cx| {
                this.current_turn = turn;
                this.turns.insert(turn, TurnFiles::default());
                this.follow_open_files(cx);
                this.snapshots.take(cx)
            }) else {
                return;
            };
            let files = files.await;
            this.update(cx, |this, cx| {
                this.seen.clear();
                let changed = this
                    .changed_files(cx)
                    .into_iter()
                    .map(|file| file.path)
                    .collect::<HashSet<_>>();
                this.origins.retain(|path, _| changed.contains(path));
                let review = this.review(cx);
                let Some(turn) = this.turns.get_mut(&turn) else {
                    return;
                };
                match files {
                    Ok(files) => turn.before = Some(Rc::new(Checkpoint { files, review })),
                    Err(error) => {
                        log::warn!("the files are not remembered: {error:#}");
                        turn.unavailable = Some(format!("{error:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        });
        (turn, ready)
    }

    /// Makes the review follow every open file, so that edits of the user are told apart from
    /// those of the agent, even if they are not saved.
    fn follow_open_files(&self, cx: &mut Context<Self>) {
        let buffers = self.project.read(cx).opened_buffers(cx);
        self.action_log.update(cx, |log, cx| {
            log.take_edited_by_user();
            log.set_follows_disk(true);
            for buffer in buffers {
                if buffer.read(cx).project_path(cx).is_some() {
                    log.buffer_read(buffer, cx);
                }
            }
        });
    }

    /// Finds the last changes of a turn that has ended.
    pub(crate) fn end_turn(&mut self, cx: &mut Context<Self>) {
        if !self.is_working {
            return;
        }
        self.start_comparing(Duration::ZERO, cx);
        self.grace_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GRACE_PERIOD).await;
            let Ok(comparison) = this.read_with(cx, |this, _| this.compare_task.clone()) else {
                return;
            };
            if let Some(comparison) = comparison {
                comparison.await;
            }
            this.update(cx, |this, cx| {
                this.is_working = false;
                this.action_log
                    .update(cx, |log, _| log.set_follows_disk(false));
            })
            .ok();
        }));
    }

    fn compare_soon(&mut self, cx: &mut Context<Self>) {
        self.start_comparing(COMPARE_DELAY, cx);
    }

    fn start_comparing(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.compare_task.is_some() {
            self.compares_again = true;
            self.is_urgent |= delay.is_zero();
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let mut delay = delay;
            loop {
                let wait_until = Instant::now() + delay;
                while Instant::now() < wait_until
                    && this
                        .read_with(cx, |this, _| !this.is_urgent)
                        .unwrap_or(false)
                {
                    let rest = wait_until.saturating_duration_since(Instant::now());
                    cx.background_executor()
                        .timer(rest.min(URGENCY_INTERVAL))
                        .await;
                }
                this.update(cx, |this, _| {
                    this.compares_again = false;
                    this.is_urgent = false;
                })
                .ok();
                let start = Instant::now();
                Self::compare(&this, cx).await.log_err();
                delay = COMPARE_DELAY.max(start.elapsed() * 3);
                let is_done = this.update(cx, |this, _| {
                    if !this.compares_again {
                        this.compare_task = None;
                    }
                    !this.compares_again
                });
                if is_done.unwrap_or(true) {
                    return;
                }
            }
        });
        self.compare_task = Some(task.shared());
    }

    /// Looks for files that changed since the turn started.
    async fn compare(this: &gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp) -> Result<()> {
        let Some((turn, checkpoint, files)) = this.read_with(cx, |this, cx| {
            let checkpoint = this.checkpoint()?.clone();
            Some((this.current_turn, checkpoint, this.snapshots.take(cx)))
        })?
        else {
            return Ok(());
        };
        let files = files.await?;
        let changes = this
            .read_with(cx, |this, cx| {
                this.snapshots.changes(&checkpoint.files, &files, cx)
            })?
            .await?;
        let tasks = this.update(cx, |this, cx| {
            let edited = this
                .action_log
                .update(cx, |log, _| log.take_edited_by_user());
            if let Some(turn) = this.turns.get_mut(&turn) {
                turn.after = Some(files);
                turn.edited_by_user
                    .extend(edited.iter().filter_map(|buffer| absolute_path(buffer, cx)));
            }
            let changed = changes
                .iter()
                .map(|change| change.path.clone())
                .collect::<HashSet<_>>();
            for (path, change) in this.seen.extract_if(|path, _| !changed.contains(path)) {
                if let Some(other) = this.others.get_mut(&path) {
                    other.new = change.old;
                }
            }
            this.others.retain(|_, change| change.old != change.new);
            let links = changes
                .iter()
                .filter(|change| change.becomes_link())
                .map(|change| change.path.clone())
                .collect::<HashSet<_>>();
            changes
                .into_iter()
                .filter_map(|change| {
                    let is_in_link = change.path.ancestors().any(|path| links.contains(path));
                    this.look_at(change, is_in_link, cx)
                })
                .collect::<Vec<_>>()
        })?;
        futures::future::join_all(tasks).await;
        this.update(cx, |_, cx| cx.notify())
    }

    /// Starts to follow a file that has changed on disk, unless that is the case already.
    /// `is_in_link` tells that the path leads somewhere else now.
    fn look_at(
        &mut self,
        change: FileChange,
        is_in_link: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        if self.seen.get(&change.path) == Some(&change) {
            return None;
        }
        self.seen.insert(change.path.clone(), change.clone());
        if let Some(checkpoint) = self.checkpoint().cloned() {
            let turn = self.current_turn;
            self.origins
                .entry(change.path.clone())
                .or_insert_with(|| Origin {
                    turn,
                    blob: change.old.clone(),
                    checkpoint,
                });
        }
        let is_file = [&change.old, &change.new]
            .into_iter()
            .flatten()
            .all(Blob::is_file);
        let project_path = self
            .project
            .read(cx)
            .project_path_for_absolute_path(&change.path, cx);
        let Some(project_path) = project_path
            .filter(|_| is_file && !is_in_link && !self.others.contains_key(&change.path))
        else {
            self.add_other(change);
            return None;
        };
        let open_buffer = self.project.read(cx).get_open_buffer(&project_path, cx);
        if let Some(buffer) = open_buffer {
            if buffer.read(cx).is_dirty() {
                self.action_log
                    .update(cx, |log, _| log.expect_reload(&buffer));
                self.conflicts.insert(change.path.clone(), buffer.clone());
            }
            let is_new = change.old.is_none();
            let is_tracked = self.action_log.read(cx).is_tracked(&buffer);
            if is_tracked && !is_new {
                return None;
            }
            let tracking = self.track(buffer.clone(), is_new, cx);
            return Some(cx.spawn(async move |this, cx| {
                tracking.await;
                this.update(cx, |this, cx| {
                    if !this.action_log.read(cx).is_tracked(&buffer) {
                        this.add_other(change);
                    }
                })
                .ok();
            }));
        }
        if self.seen.len() > MAX_OPENED_FILES {
            self.add_other(change);
            return None;
        }
        let old_content = self.checkpoint().map(|checkpoint| {
            self.snapshots
                .read_file(&checkpoint.files, &change.path, cx)
        })?;
        Some(cx.spawn(async move |this, cx| {
            let is_text = match old_content.await {
                Ok(Some(content)) => is_text(&content),
                Ok(None) => true,
                Err(error) => {
                    log::error!("cannot read what a file contained: {error:#}");
                    false
                }
            };
            let buffer = if is_text {
                let open = this.update(cx, |this, cx| {
                    this.project
                        .update(cx, |project, cx| project.open_buffer(project_path, cx))
                });
                match open {
                    Ok(open) => open.await.ok(),
                    Err(_) => return,
                }
            } else {
                None
            };
            let tracking = this.update(cx, |this, cx| {
                buffer.map(|buffer| {
                    let tracking = this.track(buffer.clone(), change.old.is_none(), cx);
                    (buffer, tracking)
                })
            });
            let Ok(tracking) = tracking else {
                return;
            };
            let buffer = match tracking {
                Some((buffer, tracking)) => {
                    tracking.await;
                    Some(buffer)
                }
                None => None,
            };
            this.update(cx, |this, cx| {
                let is_tracked =
                    buffer.is_some_and(|buffer| this.action_log.read(cx).is_tracked(&buffer));
                if !is_tracked {
                    this.add_other(change);
                }
            })
            .ok();
        }))
    }

    fn add_other(&mut self, change: FileChange) {
        match self.others.get_mut(&change.path) {
            Some(known) => {
                known.new = change.new;
                if known.new == known.old {
                    self.others.remove(&change.path);
                }
            }
            None => {
                self.others.insert(change.path.clone(), change);
            }
        }
    }

    /// Tells the review what a file contained before the turn. The file has just been opened.
    /// `is_new` tells that it did not exist, and not just that nothing is known about it.
    fn track(&self, buffer: Entity<Buffer>, is_new: bool, cx: &mut Context<Self>) -> Task<()> {
        let Some(checkpoint) = self.checkpoint().cloned() else {
            return Task::ready(());
        };
        let Some(path) = absolute_path(&buffer, cx) else {
            return Task::ready(());
        };
        let opened_as = buffer.read(cx).text_snapshot();
        let content = self.snapshots.read_file(&checkpoint.files, &path, cx);
        cx.spawn(async move |this, cx| {
            let content = match content.await {
                Ok(content) => content,
                Err(error) => {
                    log::debug!("not in the last snapshot: {error:#}");
                    return;
                }
            };
            this.update(cx, |this, cx| {
                let exists = buffer
                    .read(cx)
                    .file()
                    .is_some_and(|file| file.disk_state().exists());
                let base = match content {
                    Some(content) => {
                        let Some((text, line_ending)) = decode(content) else {
                            return;
                        };
                        Some((Rope::from(text.as_str()), line_ending))
                    }
                    None if is_new && exists => None,
                    None => {
                        if exists {
                            this.action_log
                                .update(cx, |log, cx| log.follow_from(buffer, opened_as, cx));
                        }
                        return;
                    }
                };
                this.action_log.update(cx, |log, cx| {
                    log.changed_on_disk(buffer, base, opened_as, cx)
                });
            })
            .ok();
        })
    }

    /// Whether a file is handled by its bytes, because it cannot be shown or because a link has
    /// taken its place, so that a buffer would write to another file.
    fn is_other(&self, path: &Path) -> bool {
        self.others.contains_key(path)
            || path.ancestors().skip(1).any(|folder| {
                self.others
                    .get(folder)
                    .is_some_and(FileChange::becomes_link)
            })
    }

    /// The files that were not reviewed yet, ordered by path.
    pub(crate) fn changed_files(&self, cx: &App) -> Vec<ChangedFile> {
        let log = self.action_log.read(cx);
        let mut files = log
            .changed_buffers(cx)
            .filter_map(|(buffer, diff)| {
                let path = absolute_path(&buffer, cx)?;
                if self.is_other(&path) {
                    return None;
                }
                Some(ChangedFile {
                    path,
                    kind: log.change_kind(&buffer)?,
                    stats: DiffStats::single_file(diff.read(cx)),
                    content: ChangedContent::Text { buffer, diff },
                })
            })
            .collect::<Vec<_>>();
        files.extend(self.others.values().map(|change| ChangedFile {
            path: change.path.clone(),
            kind: match (&change.old, &change.new) {
                (None, _) => ChangeKind::Created,
                (_, None) => ChangeKind::Deleted,
                _ => ChangeKind::Modified,
            },
            stats: DiffStats::default(),
            content: ChangedContent::Other,
        }));
        for (path, buffer) in &self.conflicts {
            let buffer = buffer.read(cx);
            let is_deleted = buffer
                .file()
                .is_some_and(|file| file.disk_state().is_deleted());
            if !buffer.has_conflict() && !(is_deleted && buffer.is_dirty()) {
                continue;
            }
            files.retain(|file| file.path != *path);
            files.push(ChangedFile {
                path: path.clone(),
                kind: if is_deleted {
                    ChangeKind::Deleted
                } else {
                    ChangeKind::Modified
                },
                stats: DiffStats::default(),
                content: ChangedContent::Conflict,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files
    }

    pub(crate) fn keep(&mut self, files: &[ChangedFile], cx: &mut Context<Self>) {
        self.forget_undone(cx);
        for file in files {
            self.origins.remove(&file.path);
            match &file.content {
                ChangedContent::Text { buffer, .. } => {
                    let range =
                        language::Anchor::min_max_range_for_buffer(buffer.read(cx).remote_id());
                    self.keep_range(buffer.clone(), range, cx);
                }
                ChangedContent::Other => {
                    self.others.remove(&file.path);
                }
                ChangedContent::Conflict => {}
            }
        }
        cx.notify();
    }

    pub(crate) fn keep_range(
        &mut self,
        buffer: Entity<Buffer>,
        range: Range<language::Anchor>,
        cx: &mut Context<Self>,
    ) {
        self.action_log
            .update(cx, |log, cx| log.keep_edits_in_range(buffer, range, cx));
    }

    /// Undoes what the agent has done to some files.
    pub(crate) fn undo(
        &mut self,
        files: &[ChangedFile],
        cx: &mut Context<Self>,
    ) -> Task<UndoProblems> {
        let mut edits = Vec::new();
        let mut others = BTreeMap::new();
        let mut kept = Vec::new();
        for file in files {
            match &file.content {
                ChangedContent::Text { buffer, .. } => {
                    let range =
                        language::Anchor::min_max_range_for_buffer(buffer.read(cx).remote_id());
                    edits.push((buffer.clone(), vec![range]));
                }
                ChangedContent::Other => {
                    if self.has_edited(&file.path) {
                        kept.push(file.path.clone());
                    } else if let Some((path, change)) = self.others.remove_entry(&file.path) {
                        others.insert(path, change);
                    }
                }
                ChangedContent::Conflict => {}
            }
        }
        self.undo_edits(edits, others, kept, cx)
    }

    /// Whether the user has edited a file in the editor since the agent has changed it.
    fn has_edited(&self, path: &Path) -> bool {
        let first_turn = self.origins.get(path).map_or(0, |origin| origin.turn);
        self.turns
            .range(first_turn..)
            .any(|(_, turn)| turn.edited_by_user.contains(path))
    }

    /// Undoes what the agent has done to some lines.
    pub(crate) fn undo_ranges(
        &mut self,
        ranges: Vec<(Entity<Buffer>, Vec<Range<language::Anchor>>)>,
        cx: &mut Context<Self>,
    ) -> Task<UndoProblems> {
        self.undo_edits(ranges, BTreeMap::new(), Vec::new(), cx)
    }

    /// Undoes changes in files that are on disk what the editor shows. Copies of them are kept.
    fn undo_edits(
        &mut self,
        edits: Vec<(Entity<Buffer>, Vec<Range<language::Anchor>>)>,
        others: BTreeMap<PathBuf, FileChange>,
        kept: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Task<UndoProblems> {
        self.forget_undone(cx);
        let replacing = self.replacing.clone();
        cx.spawn(async move |this, cx| {
            let _replacing = replacing.lock().await;
            let mut problems = UndoProblems {
                kept,
                ..Default::default()
            };
            let mut errors = Vec::new();
            let result = Self::undo_text(&this, edits, &mut problems, &mut errors, cx).await;
            errors.extend(result.err());
            let result = Self::undo_others(&this, others, &mut errors, cx).await;
            errors.extend(result.err());
            problems.error = (!errors.is_empty()).then(|| {
                let shown = errors.iter().take(MAX_SHOWN_ERRORS);
                shown
                    .map(|error| format!("{error:#}"))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into()
            });
            problems
        })
    }

    async fn undo_text(
        this: &gpui::WeakEntity<Self>,
        edits: Vec<(Entity<Buffer>, Vec<Range<language::Anchor>>)>,
        problems: &mut UndoProblems,
        errors: &mut Vec<anyhow::Error>,
        cx: &mut gpui::AsyncApp,
    ) -> Result<()> {
        let checks = this.update(cx, |this, cx| {
            let mut checks = Vec::new();
            for (buffer, ranges) in edits {
                let Some(kind) = this.action_log.read(cx).change_kind(&buffer) else {
                    continue;
                };
                let Some(file) = this.open_file(&buffer, kind, cx) else {
                    continue;
                };
                if this.is_other(&file.path) {
                    errors.push(anyhow!("{} is a link now", file.path.display()));
                } else if buffer.read(cx).is_dirty() {
                    problems.unsaved.push(file.path);
                } else {
                    checks.push((buffer, ranges, file));
                }
            }
            checks
        })?;
        if checks.is_empty() {
            return Ok(());
        }
        let files = checks
            .iter()
            .map(|(_, _, file)| file.clone())
            .collect::<Vec<_>>();
        let results = cx
            .background_executor()
            .spawn(async move { check_and_copy(&files) })
            .await?;

        let (outcome, settled) = this.update(cx, |this, cx| {
            let mut edits = Vec::new();
            let mut settled = Vec::new();
            for ((buffer, ranges, file), result) in checks.into_iter().zip(results) {
                if let Err(error) = result {
                    errors.push(error);
                    continue;
                }
                if buffer.read(cx).version() != file.version {
                    problems.unsaved.push(file.path);
                    continue;
                }
                if let Some(origin) = this.origins.get(&file.path) {
                    settled.push(SettledFile {
                        path: file.path,
                        blob: origin.blob.clone(),
                        before: origin.checkpoint.files.clone(),
                        was_missing: file.is_missing,
                    });
                }
                edits.push((buffer, ranges));
            }
            let outcome = this
                .action_log
                .update(cx, |log, cx| log.reject_edits(edits, cx));
            (outcome, settled)
        })?;
        let outcome = outcome.await;
        errors.extend(outcome.errors);
        this.update(cx, |this, cx| {
            cx.notify();
            problems.kept.extend(
                outcome
                    .kept
                    .iter()
                    .filter_map(|buffer| absolute_path(buffer, cx)),
            );
            this.snapshots.settle(settled, is_same_text, cx)
        })?
        .await
    }

    /// What the editor knows about a file that it has open.
    fn open_file(&self, buffer: &Entity<Buffer>, kind: ChangeKind, cx: &App) -> Option<OpenFile> {
        let path = absolute_path(buffer, cx)?;
        let project_path = buffer.read(cx).project_path(cx)?;
        let root = self
            .project
            .read(cx)
            .worktree_for_id(project_path.worktree_id, cx)?
            .read(cx)
            .abs_path()
            .to_path_buf();
        let buffer = buffer.read(cx);
        Some(OpenFile {
            path,
            root,
            is_missing: kind == ChangeKind::Deleted,
            text: buffer.as_rope().clone(),
            line_ending: buffer.line_ending(),
            modified: buffer.saved_mtime().map(|time| time.timestamp_for_user()),
            version: buffer.version(),
        })
    }

    /// Brings back files that cannot be shown, by their bytes. If that is not possible for one of
    /// them, the others are still brought back.
    async fn undo_others(
        this: &gpui::WeakEntity<Self>,
        others: BTreeMap<PathBuf, FileChange>,
        errors: &mut Vec<anyhow::Error>,
        cx: &mut gpui::AsyncApp,
    ) -> Result<()> {
        let settled = this.read_with(cx, |this, _| {
            others
                .iter()
                .filter(|(_, change)| change.old.is_none())
                .filter_map(|(path, _)| {
                    Some(SettledFile {
                        path: path.clone(),
                        blob: None,
                        before: this.origins.get(path)?.checkpoint.files.clone(),
                        was_missing: false,
                    })
                })
                .collect()
        })?;
        let mut groups = vec![others.into_iter().collect::<Vec<_>>()];
        while let Some(mut group) = groups.pop() {
            if group.is_empty() {
                continue;
            }
            let changes = group.iter().map(|(_, change)| change.reversed()).collect();
            let result = Self::change_files(this, changes, None, cx).await;
            if result.is_err() && group.len() > 1 {
                let second_half = group.split_off(group.len() / 2);
                groups.push(second_half);
                groups.push(group);
                continue;
            }
            this.update(cx, |this, cx| {
                cx.notify();
                match result {
                    Ok(()) => this.undone.extend(group),
                    Err(error) => {
                        errors.push(error);
                        this.others.extend(group);
                    }
                }
            })?;
        }
        this.read_with(cx, |this, cx| {
            this.snapshots.settle(settled, is_same_text, cx)
        })?
        .await
    }

    /// Changes files on disk by their bytes. Fails if one of them is not what its change starts
    /// from, or has unsaved edits. `target` tells which folders existed.
    async fn change_files(
        this: &gpui::WeakEntity<Self>,
        changes: Vec<FileChange>,
        target: Option<Snapshot>,
        cx: &mut gpui::AsyncApp,
    ) -> Result<()> {
        this.read_with(cx, |this, cx| {
            let unsaved = this.unsaved_files(cx);
            for change in &changes {
                ensure!(
                    !unsaved.contains_key(&change.path),
                    "{} has unsaved edits",
                    change.path.display()
                );
            }
            Ok(this.snapshots.replace(changes, Vec::new(), target, cx))
        })??
        .await
    }

    /// The number of files that [`Self::undo_last_undo`] changes again.
    pub(crate) fn undone_count(&self, cx: &App) -> usize {
        self.action_log.read(cx).pending_undo().count() + self.undone.len()
    }

    pub(crate) fn forget_undone(&mut self, cx: &mut Context<Self>) {
        self.undone.clear();
        self.action_log
            .update(cx, |log, cx| log.clear_last_reject_undo(cx));
        cx.notify();
    }

    /// Brings back the changes that were undone last.
    pub(crate) fn undo_last_undo(&mut self, cx: &mut Context<Self>) -> Task<Result<()>> {
        let replacing = self.replacing.clone();
        cx.spawn(async move |this, cx| {
            let _replacing = replacing.lock().await;
            let files = this.read_with(cx, |this, cx| {
                this.action_log
                    .read(cx)
                    .pending_undo()
                    .filter_map(|(buffer, kind)| {
                        ensure_saved(buffer, cx)
                            .map(|()| this.open_file(buffer, kind, cx))
                            .transpose()
                    })
                    .collect::<Result<Vec<_>>>()
            })??;
            let results = cx
                .background_executor()
                .spawn(async move { check_and_copy(&files) })
                .await?;
            results.into_iter().collect::<Result<()>>()?;
            let (edits, undone) = this.update(cx, |this, cx| {
                let edits = this
                    .action_log
                    .update(cx, |log, cx| log.undo_last_reject(cx));
                cx.notify();
                (edits, std::mem::take(&mut this.undone))
            })?;
            let edits = edits.await;
            if !undone.is_empty() {
                let changes = undone.values().cloned().collect();
                let result = Self::change_files(&this, changes, None, cx).await;
                this.update(cx, |this, cx| {
                    match &result {
                        Ok(()) => this.others.extend(undone),
                        Err(_) => this.undone = undone,
                    }
                    cx.notify();
                })?;
                result?;
            }
            edits
        })
    }

    /// Finds out what it means to go back to the state before a turn.
    pub(crate) fn plan_restore(
        &self,
        turn: usize,
        cx: &mut Context<Self>,
    ) -> Task<Result<RestorePlan>> {
        let Some(checkpoint) = self.turns.get(&turn).and_then(|turn| turn.before.clone()) else {
            return Task::ready(Err(anyhow!("the files are not remembered")));
        };
        let earlier_comparison = self.compare_task.clone();
        cx.spawn(async move |this, cx| {
            if let Some(comparison) = earlier_comparison {
                comparison.await;
            }
            let now = this
                .read_with(cx, |this, cx| this.snapshots.take(cx))?
                .await?;
            let changes = this
                .read_with(cx, |this, cx| {
                    this.snapshots.changes(&now, &checkpoint.files, cx)
                })?
                .await?;

            let (mut edited, pauses) = this.read_with(cx, |this, cx| {
                let mut edited = HashSet::default();
                let mut pauses = Vec::new();
                let mut turns = this.turns.range(turn..).map(|(_, turn)| turn).peekable();
                while let Some(turn) = turns.next() {
                    edited.extend(turn.edited_by_user.iter().cloned());
                    let next = match turns.peek() {
                        Some(next) => next.before.as_ref().map(|next| &next.files),
                        None => Some(&now),
                    };
                    if let (Some(after), Some(next)) = (&turn.after, next) {
                        pauses.push(this.snapshots.changes(after, next, cx));
                    }
                }
                (edited, pauses)
            })?;
            for changes in futures::future::join_all(pauses).await {
                edited.extend(changes?.into_iter().map(|change| change.path));
            }

            this.read_with(cx, |this, cx| {
                let unsaved = this.unsaved_files(cx);
                let mut files = changes
                    .into_iter()
                    .map(|change| RestoredFile {
                        owner_edits: if unsaved.contains_key(&change.path) {
                            OwnerEdits::Unsaved
                        } else if edited.contains(&change.path) {
                            OwnerEdits::Saved
                        } else {
                            OwnerEdits::None
                        },
                        change,
                    })
                    .collect::<Vec<_>>();
                files.sort_by_key(|file| {
                    (
                        file.owner_edits == OwnerEdits::None,
                        file.change.path.clone(),
                    )
                });
                RestorePlan {
                    files,
                    now,
                    checkpoint,
                }
            })
        })
    }

    fn unsaved_files(&self, cx: &App) -> HashMap<PathBuf, Entity<Buffer>> {
        self.project
            .read(cx)
            .opened_buffers(cx)
            .into_iter()
            .filter(|buffer| buffer.read(cx).is_dirty())
            .filter_map(|buffer| Some((absolute_path(&buffer, cx)?, buffer)))
            .collect()
    }

    /// Goes back to the state before a turn. Fails without changing anything if a file was
    /// changed after the plan was made.
    pub(crate) fn restore(
        &mut self,
        plan: RestorePlan,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let unsaved = self.unsaved_files(cx);
        let is_planned = plan.files.iter().all(|file| {
            file.owner_edits == OwnerEdits::Unsaved || !unsaved.contains_key(&file.change.path)
        });
        if !is_planned {
            return Task::ready(Err(anyhow!("files were edited in the meantime")));
        }
        let unsaved = plan
            .files
            .iter()
            .filter_map(|file| {
                let buffer = unsaved.get(&file.change.path)?.clone();
                let text = buffer.read(cx).text();
                let had_conflict = buffer.read(cx).has_conflict();
                Some(UnsavedText {
                    buffer,
                    text,
                    had_conflict,
                })
            })
            .collect::<Vec<_>>();
        let review = self.review(cx);
        self.is_working = false;
        self.grace_task = None;
        self.action_log
            .update(cx, |log, _| log.set_follows_disk(false));
        let unsaved_texts = unsaved
            .iter()
            .filter_map(|unsaved| Some((absolute_path(&unsaved.buffer, cx)?, unsaved.text.clone())))
            .collect();
        let replacing = self.replacing.clone();
        cx.spawn(async move |this, cx| {
            let _replacing = replacing.lock().await;
            let changes = plan
                .files
                .iter()
                .map(|file| file.change.clone())
                .collect::<Vec<_>>();
            this.read_with(cx, |this, cx| {
                let target = plan.checkpoint.files.clone();
                this.snapshots
                    .replace(changes.clone(), unsaved_texts, Some(target), cx)
            })?
            .await?;
            Self::reload(&this, &changes, cx).await?;
            let files = this
                .read_with(cx, |this, cx| this.snapshots.take(cx))?
                .await?;
            this.update(cx, |this, cx| {
                this.return_to(plan.checkpoint.review.clone(), cx);
                let after = this
                    .turns
                    .last_entry()
                    .and_then(|mut last| last.get_mut().after.replace(files));
                this.restored = (!changes.is_empty()).then(|| UndoRestore {
                    changes,
                    unsaved,
                    review,
                    before: plan.now,
                    after,
                });
                cx.notify();
            })
        })
    }

    /// Makes open files show what is on disk now.
    async fn reload(
        this: &gpui::WeakEntity<Self>,
        changes: &[FileChange],
        cx: &mut gpui::AsyncApp,
    ) -> Result<()> {
        let refreshes = this.read_with(cx, |this, cx| {
            let project = this.project.read(cx);
            let mut paths = HashMap::<_, Vec<_>>::default();
            for change in changes {
                if let Some(path) = project.project_path_for_absolute_path(&change.path, cx) {
                    paths.entry(path.worktree_id).or_default().push(path.path);
                }
            }
            paths
                .into_iter()
                .filter_map(|(worktree, paths)| {
                    let worktree = project.worktree_for_id(worktree, cx)?;
                    Some(
                        worktree
                            .read(cx)
                            .as_local()?
                            .refresh_entries_for_paths(paths),
                    )
                })
                .collect::<Vec<_>>()
        })?;
        for mut refresh in refreshes {
            refresh.next().await;
        }
        let reload = this.update(cx, |this, cx| {
            this.project.update(cx, |project, cx| {
                let buffers = changes
                    .iter()
                    .filter(|change| change.new.is_some())
                    .filter_map(|change| {
                        let path = project.project_path_for_absolute_path(&change.path, cx)?;
                        project.get_open_buffer(&path, cx)
                    })
                    .collect();
                project.reload_buffers(buffers, true, cx)
            })
        })?;
        reload.await?;
        Ok(())
    }

    /// Whether the files that the last restore has replaced can be brought back.
    pub(crate) fn has_restored(&self) -> bool {
        self.restored.is_some()
    }

    pub(crate) fn forget_restored(&mut self, cx: &mut Context<Self>) {
        self.restored = None;
        cx.notify();
    }

    /// Brings back the files that the last restore has replaced, also those that were not saved.
    pub(crate) fn undo_restore(&mut self, cx: &mut Context<Self>) -> Task<Result<()>> {
        let Some(restored) = self.restored.take() else {
            return Task::ready(Ok(()));
        };
        cx.notify();
        let replacing = self.replacing.clone();
        cx.spawn(async move |this, cx| {
            let _replacing = replacing.lock().await;
            let changes = restored
                .changes
                .iter()
                .map(FileChange::reversed)
                .collect::<Vec<_>>();
            let before = Some(restored.before.clone());
            if let Err(error) = Self::change_files(&this, changes.clone(), before, cx).await {
                this.update(cx, |this, cx| {
                    this.restored = Some(restored);
                    cx.notify();
                })?;
                return Err(error);
            }
            Self::reload(&this, &changes, cx).await?;
            this.update(cx, |this, cx| {
                for unsaved in restored.unsaved {
                    unsaved.buffer.update(cx, |buffer, cx| {
                        buffer.set_text(unsaved.text, cx);
                        if unsaved.had_conflict {
                            buffer.set_conflict();
                        }
                    });
                }
                this.return_to(restored.review, cx);
                if let Some(mut last) = this.turns.last_entry() {
                    last.get_mut().after = restored.after;
                }
            })
        })
    }

    fn review(&self, cx: &App) -> SavedReview {
        SavedReview {
            text: self.action_log.read(cx).review_state(),
            others: self.others.clone(),
            conflicts: self.conflicts.clone(),
            origins: self.origins.clone(),
        }
    }

    fn return_to(&mut self, review: SavedReview, cx: &mut Context<Self>) {
        self.others = review.others;
        self.conflicts = review.conflicts;
        self.origins = review.origins;
        self.undone.clear();
        self.seen.clear();
        self.action_log
            .update(cx, |log, cx| log.set_review_state(review.text, cx));
        cx.notify();
    }
}

/// What the user did to a file since the point to go back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnerEdits {
    None,
    Saved,
    Unsaved,
}

pub(crate) struct RestoredFile {
    /// From what the file is now to what it was.
    pub change: FileChange,
    pub owner_edits: OwnerEdits,
}

/// What changes if the user goes back to the state before a turn.
pub(crate) struct RestorePlan {
    pub files: Vec<RestoredFile>,
    now: Snapshot,
    checkpoint: Rc<Checkpoint>,
}

struct UnsavedText {
    buffer: Entity<Buffer>,
    text: String,
    /// Whether the file has changed on disk since the edits were started.
    had_conflict: bool,
}

struct UndoRestore {
    changes: Vec<FileChange>,
    unsaved: Vec<UnsavedText>,
    review: SavedReview,
    /// The files before the restore.
    before: Snapshot,
    /// The files after the last turn, which tell what the user has edited since.
    after: Option<Snapshot>,
}

/// What the editor knows about a file, to compare it with the file on disk.
#[derive(Clone)]
struct OpenFile {
    path: PathBuf,
    root: PathBuf,
    /// Whether there should be no such file.
    is_missing: bool,
    text: Rope,
    line_ending: LineEnding,
    modified: Option<SystemTime>,
    version: clock::Global,
}

impl OpenFile {
    /// Fails if the file on disk is not what the editor shows. That is noticed late if another
    /// program has just written it.
    fn check(&self) -> Result<()> {
        let changed = || format!("{} has just changed on disk", self.path.display());
        if self.is_missing {
            ensure!(replace::metadata(&self.path)?.is_none(), changed());
            return Ok(());
        }
        let bytes = std::fs::read(&self.path).with_context(changed)?;
        let is_same = match decode(bytes) {
            Some((text, line_ending)) => {
                line_ending == self.line_ending && self.text.chars().eq(text.chars())
            }
            None => self.modified == Some(std::fs::metadata(&self.path)?.modified()?),
        };
        ensure!(is_same, changed());
        Ok(())
    }
}

/// Finds out which files are what the editor shows, and copies those before they are changed.
fn check_and_copy(files: &[OpenFile]) -> Result<Vec<Result<()>>> {
    let mut copies = None;
    let mut results = Vec::new();
    for file in files {
        let result = file.check();
        if result.is_ok() && !file.is_missing {
            let copies = match &copies {
                Some(copies) => copies,
                None => copies.insert(Copies::new()?),
            };
            copies.add(&file.root, &file.path)?;
        }
        results.push(result);
    }
    Ok(results)
}

fn ensure_saved(buffer: &Entity<Buffer>, cx: &App) -> Result<()> {
    if buffer.read(cx).is_dirty() {
        let path = absolute_path(buffer, cx).unwrap_or_default();
        return Err(anyhow!("{} has unsaved edits", path.display()));
    }
    Ok(())
}

pub(crate) fn absolute_path(buffer: &Entity<Buffer>, cx: &App) -> Option<PathBuf> {
    let file = buffer.read(cx).file()?;
    Some(file.as_local()?.abs_path(cx))
}

fn is_text(content: &[u8]) -> bool {
    !content.contains(&0) && std::str::from_utf8(content).is_ok()
}

/// Whether an editor shows the same for two files, although their bytes may differ.
fn is_same_text(one: &[u8], other: &[u8]) -> bool {
    match (decode(one.to_vec()), decode(other.to_vec())) {
        (Some((one, _)), Some((other, _))) => one == other,
        _ => false,
    }
}

/// The text of a file as a buffer has it.
fn decode(content: Vec<u8>) -> Option<(String, LineEnding)> {
    if !is_text(&content) {
        return None;
    }
    let mut text = String::from_utf8(content).ok()?;
    if let Some(rest) = text.strip_prefix('\u{feff}') {
        text = rest.to_string();
    }
    let line_ending = LineEnding::detect(&text);
    LineEnding::normalize(&mut text);
    Some((text, line_ending))
}
