//! Draws the entries of a session and the agent's plan.

use crate::thread_view::ThreadView;
use acp_thread::{
    AgentThreadEntry, AssistantMessage, AssistantMessageChunk, ContextCompaction, MessageContent,
    PlanContent, Terminal, ToolCall, ToolCallContent, ToolCallStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{AnyElement, App, ClipboardItem, Context, Entity, EntityId, SharedString, Window, img};
use markdown::{
    CodeBlockRenderer, CopyButtonVisibility, Markdown, MarkdownElement, MarkdownFont,
    MarkdownStyle, WrapButtonVisibility,
};
use std::path::{Path, PathBuf};
use ui::{Chip, CommonAnimationExt as _, Disclosure, Tooltip, prelude::*};

/// How many lines of a command's output are shown before the user asks for all of it.
const OUTPUT_PREVIEW_LINES: usize = 12;
/// How much of a command's output is drawn at most. The end is what matters.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// A part of the transcript that the user can open or close.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Fold {
    Thought { entry: usize, chunk: usize },
    ToolCall(acp_v2::ToolCallId),
    Output(EntityId),
    Compaction(usize),
}

/// The title of a tool call as one line of plain text.
pub(crate) fn tool_title(call: &ToolCall, cx: &App) -> SharedString {
    let source = call.label.read(cx).source();
    source
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .map(|line| line.trim_matches('`').replace("\\_", "_").into())
        .unwrap_or_else(|| "Tool call".into())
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

impl ThreadView {
    fn is_open(&self, fold: &Fold, default: bool) -> bool {
        self.folds.get(fold).copied().unwrap_or(default)
    }

    fn toggle_fold(&mut self, fold: Fold, was_open: bool, entry: usize, cx: &mut Context<Self>) {
        self.folds.insert(fold, !was_open);
        self.list.remeasure_items(entry..entry + 1);
        cx.notify();
    }

    pub(crate) fn render_entry(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let thread = self.thread.clone();
        let thread = thread.read(cx);
        let Some(entry) = thread.entries().get(index) else {
            return div().into_any_element();
        };
        let content = match entry {
            AgentThreadEntry::UserMessage(message) => v_flex()
                .w_full()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().colors().border_variant)
                .bg(cx.theme().colors().editor_background)
                .child(self.render_message(&message.content, false, window, cx))
                .into_any_element(),
            AgentThreadEntry::AssistantMessage(message) => {
                self.render_assistant_message(index, message, window, cx)
            }
            AgentThreadEntry::ToolCall(call) => self.render_tool_call(index, call, window, cx),
            AgentThreadEntry::ContextCompaction(compaction) => {
                self.render_compaction(index, compaction, window, cx)
            }
            AgentThreadEntry::SessionMessage(message) => v_flex()
                .w_full()
                .pl_2p5()
                .border_l_2()
                .border_color(cx.theme().colors().border)
                .child(self.render_message(&message.content, true, window, cx))
                .into_any_element(),
            AgentThreadEntry::Elicitation(id) => {
                let message = thread
                    .elicitation(id)
                    .map(|(_, elicitation)| elicitation.request.message.clone())
                    .unwrap_or_default();
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::Info)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        div().min_w_0().child(
                            Label::new(message)
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                    )
                    .into_any_element()
            }
        };
        div()
            .w_full()
            .px_3()
            .py_1()
            .when(entry.is_indented(), |this| this.pl_6())
            .child(content)
            .into_any_element()
    }

    fn render_markdown(
        &self,
        markdown: &Entity<Markdown>,
        is_muted: bool,
        window: &Window,
        cx: &App,
    ) -> MarkdownElement {
        let mut style = MarkdownStyle::themed(MarkdownFont::Editor, window, cx);
        let font_size = TextSize::Default.rems(cx);
        style.base_text_style.font_size = font_size.into();
        style.container_style.text.font_size = Some(font_size.into());
        style.base_text_style.line_height = relative(1.6);
        style.code_block.text.font_size = Some(font_size.into());
        style.inline_code.font_size = Some(font_size.into());
        if is_muted {
            style = style.with_muted_text(cx);
        }
        let workspace = self.workspace.clone();
        MarkdownElement::new(markdown.clone(), style)
            .code_block_renderer(CodeBlockRenderer::Default {
                copy_button_visibility: CopyButtonVisibility::VisibleOnHover,
                wrap_button_visibility: WrapButtonVisibility::Hidden,
                border: true,
            })
            .on_url_click(move |url, window, cx| {
                Self::open_link(&workspace, &url, window, cx);
            })
    }

    fn render_message(
        &self,
        content: &MessageContent,
        is_muted: bool,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .children(content.blocks().enumerate().map(|(index, block)| {
                if let Some(link) = block.resource_link() {
                    return self.render_resource_link(index, link).into_any_element();
                }
                if let Some((image, _)) = block.image() {
                    return img(image.clone())
                        .max_w_full()
                        .max_h(rems_from_px(320_f32))
                        .rounded_sm()
                        .into_any_element();
                }
                match block.markdown() {
                    Some(markdown) => self
                        .render_markdown(markdown, is_muted, window, cx)
                        .into_any_element(),
                    None => div().into_any_element(),
                }
            }))
            .into_any_element()
    }

    fn render_resource_link(
        &self,
        index: usize,
        link: &acp_v2::ResourceLink,
    ) -> impl IntoElement + use<> {
        let workspace = self.workspace.clone();
        let uri = SharedString::from(link.uri.clone());
        h_flex().child(
            Button::new(
                ElementId::NamedInteger(uri.clone(), index as u64),
                link.name.clone(),
            )
            .label_size(LabelSize::Small)
            .style(ButtonStyle::Outlined)
            .truncate(true)
            .start_icon(
                Icon::new(IconName::File)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .tooltip(Tooltip::text(uri.clone()))
            .on_click(move |_, window, cx| Self::open_link(&workspace, &uri, window, cx)),
        )
    }

    fn render_assistant_message(
        &self,
        index: usize,
        message: &AssistantMessage,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_last_entry = index + 1 == self.thread.read(cx).entries().len();
        let is_streaming = is_last_entry && self.is_running(cx);
        let last_chunk = message.chunks.len().saturating_sub(1);
        v_flex()
            .w_full()
            .gap_2()
            .children(message.chunks.iter().enumerate().filter_map(|(ix, chunk)| {
                match chunk {
                    AssistantMessageChunk::Message { block, .. } => block
                        .visible_content(cx)
                        .then(|| self.render_message(block, false, window, cx)),
                    AssistantMessageChunk::Thought { block, .. } => {
                        block.visible_content(cx).then(|| {
                            let is_thinking = is_streaming && ix == last_chunk;
                            self.render_thought(index, ix, block, is_thinking, window, cx)
                        })
                    }
                }
            }))
            .into_any_element()
    }

    fn render_thought(
        &self,
        entry: usize,
        chunk: usize,
        content: &MessageContent,
        is_thinking: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fold = Fold::Thought { entry, chunk };
        let is_open = self.is_open(&fold, false);
        let id = SharedString::from(format!("thought-{entry}-{chunk}"));
        v_flex()
            .w_full()
            .gap_1()
            .child(
                self.fold_header(id, fold, is_open, entry, cx)
                    .child(
                        Icon::new(IconName::ToolThink)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        Label::new(if is_thinking {
                            "Thinking…"
                        } else {
                            "Thoughts"
                        })
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    )
                    .child(div().flex_1())
                    .child(self.fold_chevron(is_open)),
            )
            .when(is_open, |this| {
                this.child(
                    div()
                        .w_full()
                        .ml_1p5()
                        .pl_3()
                        .border_l_1()
                        .border_color(cx.theme().colors().border_variant)
                        .child(self.render_message(content, true, window, cx)),
                )
            })
            .into_any_element()
    }

    /// A row that opens or closes the part below it.
    fn fold_header(
        &self,
        id: SharedString,
        fold: Fold,
        is_open: bool,
        entry: usize,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let colors = cx.theme().colors();
        let hover = colors.element_hover;
        let focused = colors.border_focused;
        h_flex()
            .id(id)
            .group("fold-header")
            .w_full()
            .min_w_0()
            .min_h(rems_from_px(26_f32))
            .px_1p5()
            .gap_1p5()
            .rounded_sm()
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |style| style.border_color(focused))
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_fold(fold.clone(), is_open, entry, cx);
            }))
    }

    fn fold_chevron(&self, is_open: bool) -> Icon {
        Icon::new(if is_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(IconSize::Small)
        .color(Color::Muted)
    }

    fn render_tool_call(
        &self,
        index: usize,
        call: &ToolCall,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let status = call.status();
        let has_changes = call.content().iter().any(|content| {
            matches!(
                content,
                ToolCallContent::Diff(_)
                    | ToolCallContent::LegacyDiff { .. }
                    | ToolCallContent::DiffPatch { .. }
            )
        });
        let has_terminal = call.terminals().next().is_some();
        let has_content = !call.content().is_empty()
            || !call.locations.is_empty()
            || call.raw_input_markdown.is_some();
        let fold = Fold::ToolCall(call.id.clone());
        let is_open = has_content
            && self.is_open(
                &fold,
                has_changes || has_terminal || status == ToolCallStatus::WaitingForConfirmation,
            );
        let is_command = *call.kind() == acp_v2::ToolKind::Execute;
        let title = tool_title(call, cx);
        let id = SharedString::from(format!("tool-call-{}", call.id));
        let border = cx.theme().colors().border_variant;

        let header = self
            .fold_header(id, fold, is_open, index, cx)
            .rounded_t_md()
            .when(!is_open, |this| this.rounded_b_md())
            .child(
                Icon::new(tool_icon(call.kind()))
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Label::new(title.clone())
                        .size(LabelSize::Small)
                        .when(is_command, |label| label.buffer_font(cx))
                        .truncate(),
                ),
            )
            .tooltip(Tooltip::text(title))
            .children(self.render_tool_status(status))
            .when(has_content, |this| this.child(self.fold_chevron(is_open)));

        v_flex()
            .w_full()
            .overflow_hidden()
            .rounded_md()
            .border_1()
            .border_color(border)
            .child(header)
            .when(is_open, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .border_t_1()
                        .border_color(border)
                        .when(!has_changes && !call.locations.is_empty(), |this| {
                            this.child(self.render_locations(call, cx))
                        })
                        .children(call.content().iter().enumerate().map(|(ix, content)| {
                            self.render_tool_content(index, ix, content, window, cx)
                        }))
                        .when(call.content().is_empty(), |this| {
                            this.children(call.raw_input_markdown.as_ref().map(|input| {
                                div()
                                    .w_full()
                                    .p_2()
                                    .child(self.render_markdown(input, true, window, cx))
                            }))
                        }),
                )
            })
            .into_any_element()
    }

    fn render_tool_status(&self, status: ToolCallStatus) -> Option<AnyElement> {
        let (icon, color, text) = match status {
            ToolCallStatus::Completed => return None,
            ToolCallStatus::InProgress => {
                return Some(
                    Icon::new(IconName::LoadCircle)
                        .size(IconSize::Small)
                        .color(Color::Muted)
                        .with_rotate_animation(2)
                        .into_any_element(),
                );
            }
            ToolCallStatus::Pending => (IconName::Clock, Color::Muted, None),
            ToolCallStatus::Paused => (IconName::DebugPause, Color::Muted, Some("Paused")),
            ToolCallStatus::WaitingForConfirmation => {
                (IconName::Warning, Color::Warning, Some("Needs approval"))
            }
            ToolCallStatus::Failed => (IconName::XCircle, Color::Error, Some("Failed")),
            ToolCallStatus::Rejected => (IconName::Close, Color::Muted, Some("Rejected")),
            ToolCallStatus::Canceled => (IconName::Close, Color::Muted, Some("Canceled")),
        };
        Some(
            h_flex()
                .flex_none()
                .gap_1()
                .children(text.map(|text| Label::new(text).size(LabelSize::XSmall).color(color)))
                .child(Icon::new(icon).size(IconSize::Small).color(color))
                .into_any_element(),
        )
    }

    fn relative_path(&self, path: &Path, cx: &App) -> SharedString {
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
        v_flex().w_full().px_1().py_0p5().items_start().children(
            call.locations.iter().enumerate().map(|(index, location)| {
                self.file_button(
                    ElementId::NamedInteger(format!("location-{}", call.id).into(), index as u64),
                    location.path.clone(),
                    location.line,
                    cx,
                )
            }),
        )
    }

    fn render_tool_content(
        &self,
        entry: usize,
        index: usize,
        content: &ToolCallContent,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = |name: &str| SharedString::from(format!("{name}-{entry}-{index}"));
        let border = cx.theme().colors().border_variant;
        let section = v_flex()
            .w_full()
            .min_w_0()
            .when(index > 0, |this| this.border_t_1().border_color(border));
        match content {
            ToolCallContent::Diff(diff) | ToolCallContent::LegacyDiff { diff, .. } => {
                let path = match content {
                    ToolCallContent::LegacyDiff { source, .. } => Some(source.path.clone()),
                    _ => diff.read(cx).file_path(cx).map(PathBuf::from),
                };
                section
                    .children(path.map(|path| {
                        h_flex()
                            .w_full()
                            .px_1()
                            .child(self.file_button(id("diff"), path, None, cx))
                    }))
                    .children(self.diff_editors.get(&diff.entity_id()).cloned())
                    .into_any_element()
            }
            ToolCallContent::DiffPatch { source, render } => section
                .children(render.files.iter().map(|file| {
                    let label = source
                        .changes
                        .get(file.change_index)
                        .map(acp_thread::diff_change_label)
                        .unwrap_or_default();
                    v_flex()
                        .w_full()
                        .child(
                            div().px_2().py_1().child(
                                Label::new(label)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            ),
                        )
                        .children(file.hunks.iter().filter_map(|hunk| {
                            self.diff_editors.get(&hunk.buffer.entity_id()).cloned()
                        }))
                }))
                .children(render.fallback.as_ref().map(|fallback| {
                    div()
                        .p_2()
                        .child(self.render_markdown(fallback, true, window, cx))
                }))
                .into_any_element(),
            ToolCallContent::Terminal { terminal, .. } => section
                .child(self.render_terminal(entry, terminal, cx))
                .into_any_element(),
            _ => {
                if let Some((image, _)) = content.image() {
                    return section
                        .p_2()
                        .child(
                            img(image.clone())
                                .max_w_full()
                                .max_h(rems_from_px(320_f32))
                                .rounded_sm(),
                        )
                        .into_any_element();
                }
                section
                    .children(content.markdown().map(|markdown| {
                        div()
                            .id(id("tool-text"))
                            .w_full()
                            .p_2()
                            .max_h(rems_from_px(320_f32))
                            .overflow_y_scroll()
                            .child(self.render_markdown(markdown, true, window, cx))
                    }))
                    .into_any_element()
            }
        }
    }

    fn render_terminal(
        &self,
        entry: usize,
        terminal: &Entity<Terminal>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fold = Fold::Output(terminal.entity_id());
        let shows_all = self.is_open(&fold, false);
        let id = terminal.entity_id().as_u64();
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
        let exit_code = output
            .exit_status
            .as_ref()
            .and_then(|status| status.exit_code)
            .filter(|code| *code != 0);
        let copied = SharedString::from(text.to_string());
        v_flex()
            .group("terminal-output")
            .relative()
            .w_full()
            .p_2()
            .gap_1()
            .bg(cx.theme().colors().editor_background)
            .when(hidden_lines > 0, |this| {
                this.child(
                    h_flex().child(
                        Button::new(
                            ("toggle-output", id),
                            if shows_all {
                                "Show less".to_string()
                            } else {
                                format!("Show {hidden_lines} more lines")
                            },
                        )
                        .label_size(LabelSize::XSmall)
                        .color(Color::Muted)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_fold(fold.clone(), shows_all, entry, cx);
                        })),
                    ),
                )
            })
            .when(!shown.is_empty(), |this| {
                this.child(
                    div()
                        .id(("terminal-text", id))
                        .w_full()
                        .max_h(rems_from_px(400_f32))
                        .overflow_y_scroll()
                        .font_buffer(cx)
                        .text_ui_sm(cx)
                        .text_color(cx.theme().colors().text)
                        .child(shown),
                )
            })
            .when(text.is_empty(), |this| {
                this.child(
                    Label::new(if is_running {
                        "No output yet"
                    } else {
                        "No output"
                    })
                    .size(LabelSize::Small)
                    .color(Color::Placeholder),
                )
            })
            .children(exit_code.map(|code| {
                Label::new(format!("Exit code {code}"))
                    .size(LabelSize::Small)
                    .color(Color::Error)
            }))
            .when(!copied.is_empty(), |this| {
                this.child(
                    div().absolute().top_1().right_1().child(
                        IconButton::new(("copy-output", id), IconName::Copy)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .visible_on_hover("terminal-output")
                            .aria_label("Copy Output")
                            .tooltip(Tooltip::text("Copy Output"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copied.to_string(),
                                ));
                            }),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_compaction(
        &self,
        index: usize,
        compaction: &ContextCompaction,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fold = Fold::Compaction(index);
        let is_open = self.is_open(&fold, false);
        let has_summary = compaction.summary.visible_content(cx) || compaction.error.is_some();
        let label = if compaction.is_in_progress() {
            "Summarizing the conversation…"
        } else if compaction.error.is_some() {
            "The conversation could not be summarized"
        } else {
            "The conversation was summarized"
        };
        v_flex()
            .w_full()
            .gap_1()
            .child(
                self.fold_header(
                    format!("compaction-{index}").into(),
                    fold,
                    is_open,
                    index,
                    cx,
                )
                .child(
                    Icon::new(IconName::Compact)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(label)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
                )
                .when(has_summary, |this| this.child(self.fold_chevron(is_open))),
            )
            .when(is_open && has_summary, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .pl_3()
                        .children(
                            compaction
                                .error
                                .as_ref()
                                .map(|error| self.render_markdown(error, true, window, cx)),
                        )
                        .child(self.render_message(&compaction.summary, true, window, cx)),
                )
            })
            .into_any_element()
    }

    /// The agent's plan, which stays in view above the composer.
    pub(crate) fn render_plan(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let plan = self.thread.read(cx).plan()?;
        if plan.is_empty(cx) {
            return None;
        }
        let stats = plan.stats();
        let total = plan.entries().len();
        let current = stats
            .in_progress_entry
            .map(|entry| SharedString::from(entry.source.content.clone()));
        let is_open = self.is_plan_expanded;
        let border = cx.theme().colors().border_variant;
        let hover = cx.theme().colors().element_hover;
        let header = h_flex()
            .id("plan-header")
            .w_full()
            .px_2()
            .py_1()
            .gap_1p5()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.is_plan_expanded = !this.is_plan_expanded;
                cx.notify();
            }))
            .child(
                Disclosure::new("plan-disclosure", is_open).on_click(cx.listener(
                    |this, _, _, cx| {
                        cx.stop_propagation();
                        this.is_plan_expanded = !this.is_plan_expanded;
                        cx.notify();
                    },
                )),
            )
            .child(Label::new("Plan").size(LabelSize::Small))
            .child(div().flex_1().min_w_0().when_some(
                current.filter(|_| !is_open),
                |this, current| {
                    this.child(
                        Label::new(current)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    )
                },
            ))
            .when(total > 0, |this| {
                this.child(
                    Chip::new(format!("{}/{total}", stats.completed)).label_color(Color::Muted),
                )
            });
        let body = match &plan.content {
            PlanContent::Markdown { markdown, .. } => div()
                .child(self.render_markdown(markdown, false, window, cx))
                .into_any_element(),
            PlanContent::Items(entries) => v_flex()
                .gap_1()
                .children(entries.iter().map(|entry| {
                    let (icon, color) = match entry.source.status {
                        acp_v2::PlanEntryStatus::Completed => {
                            (IconName::TodoComplete, Color::Success)
                        }
                        acp_v2::PlanEntryStatus::InProgress => {
                            (IconName::TodoProgress, Color::Accent)
                        }
                        acp_v2::PlanEntryStatus::Cancelled => (IconName::XCircle, Color::Muted),
                        _ => (IconName::TodoPending, Color::Muted),
                    };
                    let is_done = matches!(
                        entry.source.status,
                        acp_v2::PlanEntryStatus::Completed | acp_v2::PlanEntryStatus::Cancelled
                    );
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .items_start()
                        .child(
                            h_flex()
                                .h_5()
                                .flex_none()
                                .child(Icon::new(icon).size(IconSize::Small).color(color)),
                        )
                        .child(
                            div().flex_1().min_w_0().child(
                                Label::new(entry.source.content.clone())
                                    .size(LabelSize::Small)
                                    .when(is_done, |label| label.color(Color::Muted)),
                            ),
                        )
                }))
                .into_any_element(),
        };
        Some(
            v_flex()
                .w_full()
                .flex_none()
                .border_t_1()
                .border_color(border)
                .child(header)
                .when(is_open, |this| {
                    this.child(
                        div()
                            .id("plan-entries")
                            .w_full()
                            .max_h(rems_from_px(220_f32))
                            .overflow_y_scroll()
                            .px_3()
                            .pb_2()
                            .child(body),
                    )
                })
                .into_any_element(),
        )
    }
}

fn clip_start(text: &str) -> &str {
    if text.len() > MAX_OUTPUT_BYTES {
        &text[text.ceil_char_boundary(text.len() - MAX_OUTPUT_BYTES)..]
    } else {
        text
    }
}
