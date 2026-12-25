//! Draws tool calls: one quiet line each, with the details below it when it is open.

use crate::{
    prose::{self, Tone, code_font},
    thread_view::{Fold, ThreadView},
};
use acp_thread::{Terminal, ToolCall, ToolCallContent, ToolCallStatus};
use agent_client_protocol::v2::schema as acp_v2;
use editor::Editor;
use gpui::{AnyElement, App, Context, Entity, SharedString, Window, img};
use settings::Settings as _;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use theme_settings::ThemeSettings;
use ui::{CommonAnimationExt as _, CopyButton, Tooltip, prelude::*};

/// How many lines of a command's output are shown before the user asks for all of it.
const OUTPUT_PREVIEW_LINES: usize = 12;
/// How much of a command's output is drawn at most. The end is what matters.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// How many lines of a diff are shown before the user asks for all of it.
const DIFF_PREVIEW_LINES: u32 = 18;
/// Targets that are longer than this may be cut off, so a tooltip has all of it.
const LONG_TARGET_CHARS: usize = 28;
const DIFF_PADDING: Rems = Rems(0.25);

/// The title of a tool call as one line of plain text.
pub(crate) fn tool_title(call: &ToolCall, cx: &App) -> SharedString {
    plain_title(call.label.read(cx).source())
}

fn plain_title(source: &str) -> SharedString {
    source
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .map(|line| prose::visible(&line.trim_matches('`').replace("\\_", "_")))
        .unwrap_or_else(|| "Tool call".into())
}

/// The words for a kind of tool call: before it ran, while it runs, and after it ran.
struct Verb {
    base: &'static str,
    running: &'static str,
    done: &'static str,
}

const CREATE: Verb = Verb {
    base: "Create",
    running: "Creating",
    done: "Created",
};

fn verb(kind: &acp_v2::ToolKind) -> Option<Verb> {
    let (base, running, done) = match kind {
        acp_v2::ToolKind::Read => ("Read", "Reading", "Read"),
        acp_v2::ToolKind::Edit => ("Edit", "Editing", "Edited"),
        acp_v2::ToolKind::Delete => ("Delete", "Deleting", "Deleted"),
        acp_v2::ToolKind::Move => ("Move", "Moving", "Moved"),
        acp_v2::ToolKind::Search => ("Search", "Searching", "Searched"),
        acp_v2::ToolKind::Execute => ("Run", "Running", "Ran"),
        acp_v2::ToolKind::Fetch => ("Fetch", "Fetching", "Fetched"),
        _ => return None,
    };
    Some(Verb {
        base,
        running,
        done,
    })
}

fn tool_icon(kind: &acp_v2::ToolKind) -> IconName {
    match kind {
        acp_v2::ToolKind::Read => IconName::FileTextOutlined,
        acp_v2::ToolKind::Edit => IconName::ToolPencil,
        acp_v2::ToolKind::Delete => IconName::ToolDeleteFile,
        acp_v2::ToolKind::Move | acp_v2::ToolKind::SwitchMode => IconName::ArrowRightLeft,
        acp_v2::ToolKind::Search => IconName::ToolSearch,
        acp_v2::ToolKind::Execute => IconName::ToolTerminal,
        acp_v2::ToolKind::Think => IconName::ToolThink,
        acp_v2::ToolKind::Fetch => IconName::ToolWeb,
        _ => IconName::ToolHammer,
    }
}

/// Removes the verb that a title starts with, as the line has its own.
fn without_verb<'a>(title: &'a str, verb: &Verb) -> &'a str {
    let Some((first, rest)) = title.split_once(' ') else {
        return title;
    };
    let first = first.trim_end_matches(':');
    let is_verb = [
        verb.base,
        verb.running,
        verb.done,
        "Write",
        "Find",
        "Execute",
    ]
    .iter()
    .any(|word| first == *word);
    if is_verb && !rest.trim().is_empty() {
        rest.trim().trim_matches('`')
    } else {
        title
    }
}

/// What a tool call does, as a verb and what the verb is about.
pub(crate) struct ToolSummary {
    pub verb: Option<&'static str>,
    pub target: SharedString,
    pub is_command: bool,
}

pub(crate) fn tool_summary(call: &ToolCall, cx: &App) -> ToolSummary {
    let title = tool_title(call, cx);
    let creates_file = call.diffs().next().is_some()
        && call
            .diffs()
            .all(|diff| diff.read(cx).base_text().is_empty());
    let verb = if creates_file {
        Some(CREATE)
    } else {
        verb(call.kind())
    };
    let Some(verb) = verb else {
        return ToolSummary {
            verb: None,
            target: title,
            is_command: false,
        };
    };
    let is_command = *call.kind() == acp_v2::ToolKind::Execute;
    let names_files = matches!(
        call.kind(),
        acp_v2::ToolKind::Read | acp_v2::ToolKind::Edit | acp_v2::ToolKind::Delete
    );
    let target = match call.locations.as_slice() {
        [location] if names_files => crate::attachments::file_name(&location.path),
        [_, ..] if names_files => format!("{} files", call.locations.len()).into(),
        _ => without_verb(&title, &verb).to_string().into(),
    };
    let has_run = call
        .terminals()
        .any(|terminal| terminal.read(cx).output().is_some());
    ToolSummary {
        verb: Some(match call.status() {
            ToolCallStatus::Completed => verb.done,
            ToolCallStatus::Failed if has_run => verb.done,
            ToolCallStatus::InProgress => verb.running,
            _ => verb.base,
        }),
        target,
        is_command,
    }
}

/// Sums up finished tool calls, such as "Read 3 files, ran 2 commands".
pub(crate) fn summarize<'a>(kinds: impl Iterator<Item = &'a acp_v2::ToolKind>) -> SharedString {
    let (mut read, mut searched, mut ran, mut fetched, mut other) = (0, 0, 0, 0, 0);
    for kind in kinds {
        match kind {
            acp_v2::ToolKind::Read => read += 1,
            acp_v2::ToolKind::Search => searched += 1,
            acp_v2::ToolKind::Execute => ran += 1,
            acp_v2::ToolKind::Fetch => fetched += 1,
            _ => other += 1,
        }
    }
    let part = |count: usize, verb: &str, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("{verb} {one}")),
        _ => Some(format!("{verb} {count} {many}")),
    };
    let parts = [
        part(read, "read", "a file", "files"),
        part(searched, "searched", "once", "times"),
        part(ran, "ran", "a command", "commands"),
        part(fetched, "fetched", "a page", "pages"),
        part(other, "used", "a tool", "tools"),
    ];
    let mut text = parts.into_iter().flatten().collect::<Vec<_>>().join(", ");
    if let Some(first) = text.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    text.into()
}

/// A duration such as `4s`, `2m 5s` or `1h 3m`.
pub(crate) fn short_duration(duration: Duration) -> String {
    match duration.as_secs() {
        seconds @ 0..60 => format!("{}s", seconds.max(1)),
        seconds @ 60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        seconds => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
    }
}

pub(crate) fn has_changes(call: &ToolCall) -> bool {
    call.content().iter().any(|content| {
        matches!(
            content,
            ToolCallContent::Diff(_)
                | ToolCallContent::LegacyDiff { .. }
                | ToolCallContent::DiffPatch { .. }
        )
    })
}

impl ThreadView {
    /// The lines that the diffs of a tool call add and remove.
    fn changed_lines(&self, call: &ToolCall, cx: &App) -> (u32, u32) {
        self.diff_editors_of(call)
            .map(|editor| {
                let buffer = editor.read(cx).buffer().read(cx);
                buffer.snapshot(cx).total_changed_lines()
            })
            .fold((0, 0), |total, lines| {
                (total.0 + lines.0, total.1 + lines.1)
            })
    }

    pub(crate) fn render_diff_stat(
        &self,
        id: SharedString,
        call: &ToolCall,
        cx: &App,
    ) -> Option<AnyElement> {
        let (added, removed) = self.changed_lines(call, cx);
        (added + removed > 0).then(|| line_counts(id, added, removed))
    }

    pub(crate) fn render_tool_call(
        &self,
        index: usize,
        call: &ToolCall,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let status = call.status();
        let waits = status == ToolCallStatus::WaitingForConfirmation;
        let has_changes = has_changes(call);
        let terminal = call.terminals().next();
        let is_running = terminal.is_some_and(|terminal| terminal.read(cx).output().is_none())
            && status == ToolCallStatus::InProgress;
        let exit_code = terminal.and_then(|terminal| exit_code(terminal.read(cx)));
        let has_content = !waits
            && (!call.content().is_empty()
                || call.locations.len() > 1
                || call.raw_input_markdown.is_some());
        let was_dropped = matches!(status, ToolCallStatus::Rejected | ToolCallStatus::Canceled);
        let fold = Fold::ToolCall(call.id.clone());
        let is_open = has_content
            && self.is_open(
                &fold,
                (has_changes && !was_dropped)
                    || is_running
                    || exit_code.is_some_and(|code| code != 0),
            );
        let summary = tool_summary(call, cx);
        let id = SharedString::from(format!("tool-call-{}", call.id));
        let is_quiet = matches!(
            status,
            ToolCallStatus::Completed | ToolCallStatus::Rejected | ToolCallStatus::Canceled
        );
        let duration = terminal.and_then(|terminal| {
            let terminal = terminal.read(cx);
            let duration = terminal.output()?.ended_at - terminal.started_at();
            (duration >= Duration::from_secs(1)).then(|| short_duration(duration))
        });
        let tooltip = match call.locations.as_slice() {
            [location] if !summary.is_command => self.relative_path(&location.path, cx),
            _ => tool_title(call, cx),
        };

        let has_more_to_say =
            tooltip != summary.target || tooltip.chars().count() > LONG_TARGET_CHARS;

        let target = if summary.is_command {
            code_font(div(), cx)
                .min_w_0()
                .truncate()
                .text_color(cx.theme().colors().text)
                .child(summary.target.clone())
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .child(
                    Label::new(summary.target.clone())
                        .size(LabelSize::Small)
                        .color(if is_quiet && summary.verb.is_none() {
                            Color::Muted
                        } else {
                            Color::Default
                        })
                        .truncate(),
                )
                .into_any_element()
        };
        let exit_note = exit_code
            .filter(|code| *code != 0)
            .map(|code| format!("Exit code {code}"));
        let note = match status {
            ToolCallStatus::Failed => Some(exit_note.unwrap_or_else(|| "Failed".to_string())),
            ToolCallStatus::Rejected => Some("Rejected".to_string()),
            ToolCallStatus::Canceled => Some("Stopped".to_string()),
            ToolCallStatus::Paused => Some("Paused".to_string()),
            ToolCallStatus::WaitingForConfirmation => Some("Needs approval".to_string()),
            _ => exit_note.or(duration),
        };
        let open_file = match call.locations.as_slice() {
            [location] => Some((location.path.clone(), location.line)),
            _ => None,
        };

        let row = self
            .fold_row(id.clone(), fold, is_open, has_content, index, cx)
            .when(has_more_to_say, |this| this.tooltip(Tooltip::text(tooltip)))
            .child(self.render_marker(call, exit_code))
            .children(summary.verb.map(|verb| {
                div()
                    .flex_none()
                    .child(Label::new(verb).size(LabelSize::Small).color(Color::Muted))
            }))
            .child(target)
            .children(
                has_changes
                    .then(|| self.render_diff_stat(format!("{id}-stat").into(), call, cx))
                    .flatten(),
            )
            .children(note.map(|note| {
                div().flex_none().child(
                    Label::new(note)
                        .size(LabelSize::Small)
                        .color(Color::Placeholder),
                )
            }))
            .when(has_content, |this| this.child(self.fold_chevron(is_open)))
            .child(div().flex_1())
            .children(open_file.map(|(path, line)| {
                let workspace = self.workspace.clone();
                IconButton::new(
                    SharedString::from(format!("{id}-open")),
                    IconName::ArrowUpRight,
                )
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .size(ButtonSize::Compact)
                .visible_on_hover("fold-row")
                .aria_label("Open File")
                .tooltip(Tooltip::text("Open File"))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    Self::open_file(&workspace, path.clone(), line, window, cx);
                })
            }));

        v_flex()
            .w_full()
            .child(row)
            .when(is_open, |this| {
                this.child(self.render_details(index, call, window, cx))
            })
            .into_any_element()
    }

    fn render_marker(&self, call: &ToolCall, exit_code: Option<i64>) -> AnyElement {
        let icon = match call.status() {
            ToolCallStatus::InProgress => {
                return Icon::new(IconName::LoadCircle)
                    .size(IconSize::Small)
                    .color(Color::Accent)
                    .with_rotate_animation(2)
                    .into_any_element();
            }
            ToolCallStatus::WaitingForConfirmation => (IconName::Warning, Color::Warning),
            ToolCallStatus::Failed => (IconName::XCircle, Color::Error),
            ToolCallStatus::Completed if exit_code.is_some_and(|code| code != 0) => {
                (IconName::XCircle, Color::Error)
            }
            _ => (tool_icon(call.kind()), Color::Muted),
        };
        Icon::new(icon.0)
            .size(IconSize::Small)
            .color(icon.1)
            .into_any_element()
    }

    fn render_details(
        &self,
        index: usize,
        call: &ToolCall,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let several_diffs = self.diff_editors_of(call).count() > 1;
        let input = call
            .raw_input_markdown
            .as_ref()
            .filter(|_| call.content().is_empty());
        v_flex()
            .w_full()
            .pl(rems_from_px(22_f32))
            .pt_1()
            .pb_1p5()
            .gap_1p5()
            .when(call.locations.len() > 1 && !has_changes(call), |this| {
                this.child(self.render_locations(call, cx))
            })
            .children(call.content().iter().enumerate().map(|(ix, content)| {
                self.render_tool_content(index, ix, call, content, several_diffs, window, cx)
            }))
            .children(input.map(|input| {
                detail_box(cx)
                    .p_2()
                    .child(self.render_markdown(input, Tone::Quiet, window, cx))
            }))
    }

    pub(crate) fn relative_path(&self, path: &Path, cx: &App) -> SharedString {
        let project = self.project.read(cx);
        project
            .visible_worktrees(cx)
            .find_map(|worktree| {
                path.strip_prefix(worktree.read(cx).abs_path().as_ref())
                    .ok()
                    .filter(|path| !path.as_os_str().is_empty())
            })
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
            .into()
    }

    fn file_button(
        &self,
        id: impl Into<ElementId>,
        path: PathBuf,
        line: Option<u32>,
        cx: &App,
    ) -> Button {
        let mut label = self.relative_path(&path, cx).to_string();
        if let Some(line) = line {
            label.push_str(&format!(":{line}"));
        }
        let workspace = self.workspace.clone();
        Button::new(id, label)
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .truncate(true)
            .tooltip(Tooltip::text("Open File"))
            .on_click(move |_, window, cx| {
                Self::open_file(&workspace, path.clone(), line, window, cx);
            })
    }

    fn render_locations(&self, call: &ToolCall, cx: &App) -> impl IntoElement + use<> {
        v_flex()
            .w_full()
            .items_start()
            .children(call.locations.iter().enumerate().map(|(index, location)| {
                self.file_button(
                    ElementId::NamedInteger(format!("location-{}", call.id).into(), index as u64),
                    location.path.clone(),
                    location.line,
                    cx,
                )
            }))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tool_content(
        &self,
        entry: usize,
        index: usize,
        call: &ToolCall,
        content: &ToolCallContent,
        several_diffs: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = |name: &str| SharedString::from(format!("{name}-{entry}-{index}"));
        match content {
            ToolCallContent::Diff(diff) | ToolCallContent::LegacyDiff { diff, .. } => {
                let path = match content {
                    ToolCallContent::LegacyDiff { source, .. } => Some(source.path.clone()),
                    _ => diff.read(cx).file_path(cx).map(PathBuf::from),
                };
                let caption = path.filter(|_| several_diffs).map(|path| {
                    self.file_button(id("diff"), path, None, cx)
                        .into_any_element()
                });
                self.render_diff(entry, diff.entity_id(), caption, window, cx)
            }
            ToolCallContent::DiffPatch { source, render } => v_flex()
                .w_full()
                .gap_1p5()
                .children(render.files.iter().map(|file| {
                    let label = source
                        .changes
                        .get(file.change_index)
                        .map(acp_thread::diff_change_label)
                        .unwrap_or_default();
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(
                            Label::new(label)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        )
                        .children(file.hunks.iter().map(|hunk| {
                            self.render_diff(entry, hunk.buffer.entity_id(), None, window, cx)
                        }))
                }))
                .children(render.fallback.as_ref().map(|fallback| {
                    detail_box(cx).p_2().child(self.render_markdown(
                        fallback,
                        Tone::Quiet,
                        window,
                        cx,
                    ))
                }))
                .into_any_element(),
            ToolCallContent::Terminal { terminal, .. } => {
                self.render_terminal(entry, call, terminal, cx)
            }
            _ => {
                if let Some((image, _)) = content.image() {
                    return detail_box(cx)
                        .p_2()
                        .child(
                            img(image.clone())
                                .max_w_full()
                                .max_h(rems_from_px(320_f32))
                                .rounded_sm(),
                        )
                        .into_any_element();
                }
                let Some(markdown) = content.markdown() else {
                    return div().into_any_element();
                };
                let is_code_block = {
                    let source = markdown.read(cx).source().trim();
                    source.starts_with("```") && source.ends_with("```")
                };
                let text = self.render_markdown(markdown, Tone::Quiet, window, cx);
                if is_code_block {
                    div()
                        .id(id("tool-text"))
                        .w_full()
                        .max_h(rems_from_px(280_f32))
                        .overflow_y_scroll()
                        .child(text)
                        .into_any_element()
                } else {
                    detail_box(cx)
                        .child(
                            div()
                                .id(id("tool-text"))
                                .w_full()
                                .px_2p5()
                                .py_2()
                                .max_h(rems_from_px(280_f32))
                                .overflow_y_scroll()
                                .child(text),
                        )
                        .into_any_element()
                }
            }
        }
    }

    /// A diff, cut off after some lines until the user asks for the rest.
    pub(crate) fn render_diff(
        &self,
        entry: usize,
        diff: gpui::EntityId,
        caption: Option<AnyElement>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(editor) = self.diff_editors.get(&diff).cloned() else {
            return div().into_any_element();
        };
        let fold = Fold::Output(diff);
        let shows_all = self.is_open(&fold, false);
        let lines = {
            let snapshot = editor.read(cx).buffer().read(cx).snapshot(cx);
            let (_, removed) = snapshot.total_changed_lines();
            snapshot.max_point().row + 1 + removed
        };
        let is_long = lines > DIFF_PREVIEW_LINES + 4;
        v_flex()
            .w_full()
            .gap_0p5()
            .children(caption)
            .child(
                detail_box(cx)
                    .child(
                        div()
                            .w_full()
                            .when(is_long && !shows_all, |this| {
                                this.max_h(
                                    diff_line_height(window, cx) * DIFF_PREVIEW_LINES as f32
                                        + DIFF_PADDING.to_pixels(window.rem_size()),
                                )
                                .overflow_hidden()
                            })
                            .child(diff_body(&editor, window, cx)),
                    )
                    .when(is_long, |this| {
                        let label = if shows_all {
                            "Show less".to_string()
                        } else {
                            format!("Show all {lines} lines")
                        };
                        this.child(self.more_button(
                            ("toggle-diff", diff.as_u64()).into(),
                            label,
                            fold,
                            shows_all,
                            entry,
                            cx,
                        ))
                    }),
            )
            .into_any_element()
    }

    fn more_button(
        &self,
        id: ElementId,
        label: String,
        fold: Fold,
        is_open: bool,
        entry: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let hover = colors.ghost_element_hover;
        h_flex()
            .id(id)
            .w_full()
            .h(rems_from_px(24_f32))
            .px_2p5()
            .gap_1()
            .border_t_1()
            .border_color(colors.border_variant)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_fold(fold.clone(), is_open, entry, cx);
            }))
            .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
    }

    fn render_terminal(
        &self,
        entry: usize,
        call: &ToolCall,
        terminal: &Entity<Terminal>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let fold = Fold::Output(terminal.entity_id());
        let shows_all = self.is_open(&fold, false);
        let id = terminal.entity_id().as_u64();
        let group = SharedString::from(format!("terminal-{id}"));
        let terminal = terminal.read(cx);
        let output = terminal.current_output(cx);
        let text = clip_start(output.output.trim_end());
        let lines = text.lines().collect::<Vec<_>>();
        let hidden_lines = lines.len().saturating_sub(OUTPUT_PREVIEW_LINES);
        let shown = if shows_all {
            text.to_string()
        } else {
            lines[hidden_lines..].join("\n")
        };
        let is_running = terminal.output().is_none();
        let command = call.label.read(cx).source();
        let command = command.trim().trim_matches('`').trim().to_string();
        let is_long_command = command.lines().count() > 1 || command.chars().count() > 60;

        detail_box(cx)
            .group(group.clone())
            .relative()
            .when(is_long_command, |this| {
                this.child(
                    code_font(div(), cx)
                        .id(("terminal-command", id))
                        .w_full()
                        .max_h(rems_from_px(120_f32))
                        .overflow_y_scroll()
                        .pl_2p5()
                        .pr_8()
                        .py_1p5()
                        .border_b_1()
                        .border_color(colors.border_variant)
                        .text_color(colors.text)
                        .child(command),
                )
            })
            .when(hidden_lines > 0, |this| {
                let label = if shows_all {
                    "Show less".to_string()
                } else {
                    format!("Show {hidden_lines} earlier lines")
                };
                this.child(
                    div().w_full().px_2p5().pt_1p5().child(
                        Button::new(("toggle-output", id), label)
                            .label_size(LabelSize::Small)
                            .size(ButtonSize::None)
                            .style(ButtonStyle::Transparent)
                            .color(Color::Muted)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_fold(fold.clone(), shows_all, entry, cx);
                            })),
                    ),
                )
            })
            .child(if shown.is_empty() {
                div()
                    .px_2p5()
                    .py_1p5()
                    .child(
                        Label::new(if is_running {
                            "No output yet"
                        } else {
                            "No output"
                        })
                        .size(LabelSize::Small)
                        .color(Color::Placeholder),
                    )
                    .into_any_element()
            } else {
                code_font(div(), cx)
                    .id(("terminal-text", id))
                    .w_full()
                    .max_h(rems_from_px(360_f32))
                    .overflow_y_scroll()
                    .px_2p5()
                    .py_1p5()
                    .text_color(colors.text_muted)
                    .child(shown)
                    .into_any_element()
            })
            .when(!text.is_empty(), |this| {
                this.child(
                    div().absolute().top_1().right_1().child(
                        CopyButton::new(("copy-output", id), text.to_string())
                            .tooltip_label("Copy Output")
                            .visible_on_hover(group),
                    ),
                )
            })
            .into_any_element()
    }
}

fn exit_code(terminal: &Terminal) -> Option<i64> {
    terminal.output()?.exit_status.exit_code
}

/// The height of a line in a diff, which is drawn on whole pixels of the screen.
fn diff_line_height(window: &Window, cx: &App) -> Pixels {
    let size = TextSize::Small.rems(cx).to_pixels(window.rem_size());
    let height = size * ThemeSettings::get_global(cx).buffer_line_height.value();
    let scale = window.scale_factor();
    px((f32::from(height) * scale).round() / scale)
}

/// The lines of a diff with even margins, without the empty line that ends most files.
pub(crate) fn diff_body(editor: &Entity<Editor>, window: &Window, cx: &App) -> Div {
    let snapshot = editor.read(cx).buffer().read(cx).snapshot(cx);
    let end = snapshot.max_point();
    let ends_with_empty_line = end.row > 0 && end.column == 0;
    div().w_full().px_1p5().py_1().overflow_hidden().child(
        div()
            .w_full()
            .when(ends_with_empty_line, |this| {
                this.mb(-diff_line_height(window, cx))
            })
            .child(editor.clone()),
    )
}

/// The frame around the details of a tool call.
pub(crate) fn detail_box(cx: &App) -> Div {
    let colors = cx.theme().colors();
    v_flex()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded_md()
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.editor_background)
}

fn clip_start(text: &str) -> &str {
    if text.len() > MAX_OUTPUT_BYTES {
        &text[text.ceil_char_boundary(text.len() - MAX_OUTPUT_BYTES)..]
    } else {
        text
    }
}

impl ThreadView {
    pub(crate) fn render_markdown(
        &self,
        markdown: &Entity<markdown::Markdown>,
        tone: Tone,
        window: &Window,
        cx: &App,
    ) -> markdown::MarkdownElement {
        prose::markdown(markdown, tone, self.workspace.clone(), window, cx)
    }
}

/// How many lines were added and removed.
pub(crate) fn line_counts(id: impl Into<ElementId>, added: u32, removed: u32) -> AnyElement {
    let count = |sign: &str, count: u32, color: Color| {
        (count > 0).then(|| {
            Label::new(format!("{sign}{count}"))
                .size(LabelSize::Small)
                .color(color)
        })
    };
    h_flex()
        .id(id)
        .flex_none()
        .gap_1()
        .tooltip(Tooltip::text(format!(
            "{added} lines added, {removed} removed"
        )))
        .children(count("+", added, Color::VersionControlAdded))
        .children(count("−", removed, Color::VersionControlDeleted))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use acp_v2::ToolKind;

    #[test]
    fn titles_become_one_plain_line() {
        assert_eq!(plain_title("`cargo test`"), "cargo test");
        assert_eq!(plain_title("```\nls -la\n```"), "ls -la");
        assert_eq!(plain_title("Read snake\\_case.rs"), "Read snake_case.rs");
        assert_eq!(plain_title(""), "Tool call");
    }

    #[test]
    fn verbs_are_not_repeated() {
        let search = verb(&ToolKind::Search).expect("searching has a verb");
        assert_eq!(without_verb("Search for \"x\"", &search), "for \"x\"");
        assert_eq!(without_verb("Find `**/*.rs`", &search), "**/*.rs");
        assert_eq!(without_verb("grep x", &search), "grep x");
        assert_eq!(without_verb("Search", &search), "Search");
    }

    #[test]
    fn tool_calls_are_summed_up() {
        let kinds = [
            ToolKind::Read,
            ToolKind::Execute,
            ToolKind::Read,
            ToolKind::Search,
        ];
        assert_eq!(
            summarize(kinds.iter()),
            "Read 2 files, searched once, ran a command"
        );
    }

    #[test]
    fn durations_are_short() {
        assert_eq!(short_duration(Duration::from_millis(200)), "1s");
        assert_eq!(short_duration(Duration::from_secs(125)), "2m 5s");
        assert_eq!(short_duration(Duration::from_secs(3780)), "1h 3m");
    }
}
