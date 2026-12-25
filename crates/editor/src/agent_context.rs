//! What an editor hands to the agent: the selected lines, or the current line with its problems.
//!
//! Search results, the list of problems and diffs are editors too, so all of them work the same.

use crate::Editor;
use flycode_actions::agent_panel::AddToAgent;
use gpui::{App, Context, Window};
use itertools::Itertools as _;
use language::{BufferSnapshot, DiagnosticSeverity, Point};
use multi_buffer::{Anchor, MultiBufferRow, MultiBufferSnapshot, ToPoint as _};
use project::{File, ProjectPath};
use std::{
    fmt::Write as _,
    ops::{Range, RangeInclusive},
    path::{Path, PathBuf},
};
use workspace::agent_context::{ContextItem, add_to_agent};

/// How many places are handed over one by one. More of them are put together into one list.
const MAX_PLACES: usize = 8;

/// Neighboring lines of one file.
struct Place {
    path: PathBuf,
    /// Lines count from 1.
    lines: RangeInclusive<u32>,
    is_whole_file: bool,
    text: String,
}

impl Editor {
    pub(super) fn add_to_agent(
        &mut self,
        _: &AddToAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = if self.mode.is_full() {
            self.agent_context(cx)
        } else {
            Vec::new()
        };
        match self.workspace() {
            Some(workspace) if !items.is_empty() => {
                add_to_agent(&workspace.downgrade(), items, window, cx)
            }
            _ => cx.propagate(),
        }
    }

    /// What is selected, as context for the agent. Without a selection it is the current line, or
    /// the problems on it.
    pub fn agent_context(&self, cx: &mut App) -> Vec<ContextItem> {
        let display_snapshot = self.display_snapshot(cx);
        let snapshot = display_snapshot.buffer_snapshot();
        let selections = self.selections.all::<Point>(&display_snapshot);
        if let [selection] = selections.as_slice()
            && selection.is_empty()
            && let Some(problems) = self.problems_on_line(selection.head(), snapshot, cx)
        {
            return vec![problems];
        }
        self.lines_as_context(
            selections
                .into_iter()
                .map(|selection| selection.start..selection.end),
            None,
            snapshot,
            cx,
        )
    }

    /// The lines of the given ranges as context for the agent. If there are too many of them, they
    /// become one list with the given title.
    pub fn agent_context_for_ranges(
        &self,
        ranges: &[Range<Anchor>],
        title: String,
        cx: &App,
    ) -> Vec<ContextItem> {
        let snapshot = self.buffer().read(cx).snapshot(cx);
        let ranges = ranges
            .iter()
            .map(|range| range.start.to_point(&snapshot)..range.end.to_point(&snapshot))
            .collect::<Vec<_>>();
        self.lines_as_context(ranges, Some(title), &snapshot, cx)
    }

    fn lines_as_context(
        &self,
        ranges: impl IntoIterator<Item = Range<Point>>,
        title: Option<String>,
        snapshot: &MultiBufferSnapshot,
        cx: &App,
    ) -> Vec<ContextItem> {
        let mut places: Vec<Place> = Vec::new();
        let mut items = Vec::new();
        for range in ranges {
            let range = full_lines(range, snapshot);
            let mut found = Vec::new();
            for (buffer, range, _) in snapshot.range_to_buffer_ranges(range.clone()) {
                let path = self.path_on_disk(buffer, cx);
                let Some(path) = path.filter(|_| !self.has_unsaved_changes(buffer, cx)) else {
                    found.clear();
                    break;
                };
                let start = buffer.offset_to_point(range.start.0);
                let end = buffer.offset_to_point(range.end.0);
                found.push(Place {
                    path,
                    lines: start.row + 1..=last_row(&(start..end)) + 1,
                    is_whole_file: range.start.0 == 0 && range.end.0 == buffer.len() && end.row > 0,
                    text: buffer.text_for_range(start..end).collect(),
                });
            }
            if found.is_empty() {
                items.extend(self.snippet_of(range, snapshot, cx));
            }
            for place in found {
                match places.last_mut() {
                    Some(last)
                        if last.path == place.path
                            && *place.lines.start() >= *last.lines.start()
                            && *place.lines.start() <= *last.lines.end() + 1 =>
                    {
                        if place.lines.end() > last.lines.end() {
                            last.lines = *last.lines.start()..=*place.lines.end();
                            last.text.push('\n');
                            last.text.push_str(&place.text);
                        }
                    }
                    _ => places.push(place),
                }
            }
        }

        if places.len() > MAX_PLACES {
            let files = places.iter().map(|place| &place.path).unique().count();
            let title =
                title.unwrap_or_else(|| format!("{} places in {files} files", places.len()));
            let mut text = String::new();
            for place in &places {
                writeln!(
                    text,
                    "{}\n{}\n",
                    location(&place.path, &place.lines),
                    place.text.trim_end()
                )
                .ok();
            }
            items.extend(ContextItem::snippet(title, &text));
        } else {
            items.extend(places.into_iter().map(|place| {
                if place.is_whole_file {
                    ContextItem::Path(place.path)
                } else {
                    ContextItem::Lines {
                        path: place.path,
                        lines: place.lines,
                    }
                }
            }));
        }
        items
    }

    /// The errors and warnings on a line, or only the ones at the cursor if it is on some.
    fn problems_on_line(
        &self,
        cursor: Point,
        snapshot: &MultiBufferSnapshot,
        cx: &App,
    ) -> Option<ContextItem> {
        let line = full_lines(cursor..cursor, snapshot);
        let mut problems = snapshot
            .diagnostics_in_range::<Point>(line.clone())
            .filter(|entry| {
                entry.diagnostic.is_primary
                    && matches!(
                        entry.diagnostic.severity,
                        DiagnosticSeverity::ERROR
                            | DiagnosticSeverity::WARNING
                            | DiagnosticSeverity::INFORMATION
                    )
            })
            .collect::<Vec<_>>();
        if problems
            .iter()
            .any(|entry| entry.range.start <= cursor && cursor <= entry.range.end)
        {
            problems.retain(|entry| entry.range.start <= cursor && cursor <= entry.range.end);
        }

        let mut text = String::new();
        let mut first_position = None;
        for entry in &problems {
            let (buffer, position) = snapshot.point_to_buffer_point(entry.range.start)?;
            let path = self.path_on_disk(buffer, cx)?;
            let kind = severity_name(entry.diagnostic.severity).to_lowercase();
            let message = entry.diagnostic.message.as_str().trim();
            write!(
                text,
                "{}:{}:{}: {kind}: {message}",
                path.display(),
                position.row + 1,
                position.column + 1,
            )
            .ok();
            if let Some(source) = &entry.diagnostic.source {
                write!(text, " [{source}]").ok();
            }
            text.push('\n');
            first_position.get_or_insert((path, position.row + 1));
        }
        let (path, line_number) = first_position?;
        let code = snapshot.text_for_range(line).collect::<String>();
        write!(text, "\nThe line:\n{code}").ok();

        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let title = match problems.as_slice() {
            [entry] => format!(
                "{} in {name}:{line_number}",
                severity_name(entry.diagnostic.severity)
            ),
            _ => format!("{} problems in {name}:{line_number}", problems.len()),
        };
        ContextItem::snippet(title, &text)
    }

    /// Lines that the agent cannot read from the disk, such as the old side of a diff or a file
    /// that was not saved. Lines that a diff adds or removes are marked.
    fn snippet_of(
        &self,
        range: Range<Point>,
        snapshot: &MultiBufferSnapshot,
        cx: &App,
    ) -> Option<ContextItem> {
        let name = snapshot
            .point_to_buffer_point(range.start)
            .and_then(|(buffer, _)| match buffer.file() {
                Some(file) => Some(file.file_name(cx).to_string()),
                None => {
                    let path = &snapshot.path_for_buffer(buffer.remote_id())?.path;
                    path.file_name().map(ToString::to_string)
                }
            })
            .unwrap_or_else(|| self.buffer().read(cx).title(cx).into_owned());
        let rows = range.start.row..range.end.row + 1;
        let statuses = snapshot
            .row_infos(MultiBufferRow(rows.start))
            .take(rows.len())
            .map(|row| row.diff_status)
            .collect::<Vec<_>>();
        let is_diff = statuses.iter().any(Option::is_some);
        let mut text = String::new();
        for (row, status) in rows.zip(statuses) {
            if is_diff {
                text.push(match status {
                    Some(status) if status.is_deleted() => '-',
                    Some(_) => '+',
                    None => ' ',
                });
            }
            let line = Point::new(row, 0)..Point::new(row, snapshot.line_len(MultiBufferRow(row)));
            text.extend(snapshot.text_for_range(line));
            text.push('\n');
        }
        let mut title = if is_diff {
            format!("Changes in {name}")
        } else {
            name
        };
        if let Some((buffer, start)) = snapshot.point_to_buffer_point(range.start)
            && let Some((_, end)) = snapshot.point_to_buffer_point(range.end)
            && let Some(path) = self.path_on_disk(buffer, cx)
        {
            let lines = start.row + 1..=end.row + 1;
            title = format!("{title}:{} (unsaved)", start.row + 1);
            text.insert_str(0, &format!("{} (unsaved)\n", location(&path, &lines)));
        }
        ContextItem::snippet(title, &text)
    }

    /// Whether the lines of the buffer differ from those that the agent finds on the disk.
    fn has_unsaved_changes(&self, buffer: &BufferSnapshot, cx: &App) -> bool {
        self.buffer()
            .read(cx)
            .buffer(buffer.remote_id())
            .is_some_and(|buffer| buffer.read(cx).is_dirty())
    }

    /// The absolute path of the file that the buffer shows, if the agent can read it there.
    fn path_on_disk(&self, buffer: &BufferSnapshot, cx: &App) -> Option<PathBuf> {
        let file = buffer.file()?;
        if !file.disk_state().exists() {
            return None;
        }
        if let Some(project) = self.project()
            && let Some(file) = File::from_dyn(Some(file))
        {
            let path = ProjectPath::from_file(file, cx);
            return project.read(cx).absolute_path(&path, cx);
        }
        Some(file.as_local()?.abs_path(cx))
    }
}

/// The last row that a range covers. A range that ends at the start of a line does not cover it.
fn last_row(range: &Range<Point>) -> u32 {
    if range.end.column == 0 && range.end.row > range.start.row {
        range.end.row - 1
    } else {
        range.end.row
    }
}

fn full_lines(range: Range<Point>, snapshot: &MultiBufferSnapshot) -> Range<Point> {
    let end_row = last_row(&range);
    Point::new(range.start.row, 0)..Point::new(end_row, snapshot.line_len(MultiBufferRow(end_row)))
}

fn location(path: &Path, lines: &RangeInclusive<u32>) -> String {
    if lines.start() == lines.end() {
        format!("{}:{}", path.display(), lines.start())
    } else {
        format!("{}:{}-{}", path.display(), lines.start(), lines.end())
    }
}

fn severity_name(severity: DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::ERROR => "Error",
        DiagnosticSeverity::WARNING => "Warning",
        _ => "Note",
    }
}
