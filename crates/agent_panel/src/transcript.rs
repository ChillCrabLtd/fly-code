//! Draws the entries of a session: messages, answers, thoughts and what ends a turn.

use crate::{
    attachments::AttachmentChip,
    prose::{MAX_CONTENT_WIDTH, Tone},
    rows::{EntryKind, Group},
    thread_view::{Fold, ThreadView, ThreadViewEvent, TurnOutcome},
    tool_call::{has_changes, short_duration, summarize, tool_summary},
};
use acp_thread::{
    AgentThreadEntry, AssistantMessage, AssistantMessageChunk, ContextCompaction, CursorUse,
    ElicitationStatus, MentionUri, MessageContent, MessageContentVersion, ToolCallStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Context, Entity, Image, SharedString, Size,
    Window, img, linear_color_stop, linear_gradient, pulsating_between,
};
use markdown::Markdown;
use std::{ops::RangeInclusive, path::PathBuf, sync::Arc, time::Duration};
use ui::{CopyButton, Tooltip, prelude::*};

/// How much of a long message is shown before the user asks for all of it.
const MESSAGE_PREVIEW_LINES: usize = 8;
const MESSAGE_PREVIEW_CHARS: usize = 640;
/// The hover group of the entry that ends a turn, which shows the line below it.
const TURN_END_GROUP: &str = "turn-end";
const MAX_SENT_IMAGE: Size<Pixels> = Size {
    width: px(260.),
    height: px(180.),
};
/// The height of the line below a turn, which also shows that the agent works.
const TURN_FOOTER_HEIGHT: Rems = Rems(1.75);

/// A message of the user, split into its text and what was sent along.
pub(crate) struct SentMessage {
    version: MessageContentVersion,
    pub text: String,
    markdown: Option<Entity<Markdown>>,
    parts: Vec<SentPart>,
}

enum SentPart {
    Path {
        path: PathBuf,
        lines: Option<RangeInclusive<u32>>,
        is_folder: bool,
    },
    Snippet {
        title: SharedString,
        text: String,
    },
    Link {
        name: SharedString,
        url: SharedString,
    },
    Image {
        image: Arc<Image>,
        /// The size that the image is drawn at, if its real size is known.
        size: Option<Size<Pixels>>,
    },
}

/// What a message of the user says, without what was sent along.
pub(crate) fn message_text(content: &MessageContent) -> String {
    let texts = content
        .source_blocks()
        .iter()
        .filter_map(|block| match block {
            acp_v2::ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        });
    texts.collect::<String>().trim().to_string()
}

fn sent_link(name: &str, uri: &str, text: Option<&str>, path_style: path::PathStyle) -> SentPart {
    match (MentionUri::parse(uri, path_style), text) {
        (Ok(MentionUri::File { abs_path }), _) => SentPart::Path {
            path: abs_path,
            lines: None,
            is_folder: false,
        },
        (Ok(MentionUri::Directory { abs_path }), _) => SentPart::Path {
            path: abs_path,
            lines: None,
            is_folder: true,
        },
        (
            Ok(MentionUri::Selection {
                abs_path: Some(path),
                line_range,
                ..
            }),
            _,
        ) => SentPart::Path {
            path,
            lines: Some(line_range.start() + 1..=line_range.end() + 1),
            is_folder: false,
        },
        (_, Some(text)) => {
            let title = url::Url::parse(uri).ok().and_then(|url| {
                url.query_pairs()
                    .find(|(key, _)| key == "title")
                    .map(|(_, title)| title.into_owned())
            });
            SentPart::Snippet {
                title: title.unwrap_or_else(|| name.to_string()).into(),
                text: text.to_string(),
            }
        }
        _ => SentPart::Link {
            name: name.to_string().into(),
            url: uri.to_string().into(),
        },
    }
}

impl ThreadView {
    pub(crate) fn is_open(&self, fold: &Fold, default: bool) -> bool {
        self.folds.get(fold).copied().unwrap_or(default)
    }

    pub(crate) fn toggle_fold(
        &mut self,
        fold: Fold,
        was_open: bool,
        entry: usize,
        cx: &mut Context<Self>,
    ) {
        let end = match self.rows.get(entry).map(|row| row.group) {
            Some(Group::Start { end }) if fold == Fold::Group(entry) => end,
            _ => entry + 1,
        };
        self.folds.insert(fold, !was_open);
        self.list.remeasure_items(entry..end);
        cx.notify();
    }

    /// What an entry means for how its neighbors are drawn.
    pub(crate) fn entry_kind(&self, entry: &AgentThreadEntry, cx: &App) -> EntryKind {
        match entry {
            AgentThreadEntry::UserMessage(_) => EntryKind::Message,
            AgentThreadEntry::AssistantMessage(message) => {
                let mut kind = EntryKind::Empty;
                for chunk in &message.chunks {
                    match chunk {
                        AssistantMessageChunk::Message { block, .. } => {
                            if block.visible_content(cx) {
                                return EntryKind::Answer;
                            }
                        }
                        AssistantMessageChunk::Thought { block, .. } => {
                            if block.visible_content(cx) {
                                kind = EntryKind::Thought;
                            }
                        }
                    }
                }
                kind
            }
            AgentThreadEntry::ToolCall(call) => {
                let failed_command = call.terminals().any(|terminal| {
                    terminal
                        .read(cx)
                        .output()
                        .and_then(|output| output.exit_status.exit_code)
                        .is_some_and(|code| code != 0)
                });
                if call.status() == ToolCallStatus::Completed
                    && !has_changes(call)
                    && !failed_command
                {
                    EntryKind::FinishedTool
                } else {
                    EntryKind::Tool
                }
            }
            _ => EntryKind::Other,
        }
    }

    /// Prepares the message at `index` for drawing, if it is one of the user.
    pub(crate) fn sync_message(&mut self, index: usize, cx: &mut Context<Self>) {
        let thread = self.thread.read(cx);
        let Some(AgentThreadEntry::UserMessage(message)) = thread.entries().get(index) else {
            self.messages.remove(&index);
            return;
        };
        let version = message.content.source_version();
        if self
            .messages
            .get(&index)
            .is_some_and(|message| message.version == version)
        {
            return;
        }
        let path_style = self.project.read(cx).path_style(cx);
        let mut parts = Vec::new();
        for block in message.content.source_blocks() {
            match block {
                acp_v2::ContentBlock::ResourceLink(link) => {
                    parts.push(sent_link(&link.name, &link.uri, None, path_style));
                }
                acp_v2::ContentBlock::Resource(resource) => {
                    if let acp_v2::EmbeddedResourceResource::TextResourceContents(resource) =
                        &resource.resource
                    {
                        parts.push(sent_link(
                            "Attached text",
                            &resource.uri,
                            Some(&resource.text),
                            path_style,
                        ));
                    }
                }
                _ => {}
            }
        }
        parts.extend(message.content.blocks().filter_map(|block| {
            let (image, size) = block.image()?;
            Some(SentPart::Image {
                image: image.clone(),
                size: size.map(fit_image),
            })
        }));
        let text = message_text(&message.content);
        let languages = self.project.read(cx).languages().clone();
        let markdown = (!text.is_empty()).then(|| {
            let source = SharedString::from(text.clone());
            cx.new(|cx| Markdown::new(source, Some(languages), None, cx))
        });
        self.messages.insert(
            index,
            SentMessage {
                version,
                text,
                markdown,
                parts,
            },
        );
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
            return content_column(self.render_tail(cx)).into_any_element();
        };
        let row = self.rows.get(index).copied().unwrap_or_default();
        let group_start = match row.group {
            Group::Start { .. } => Some(index),
            Group::Member { start } => Some(start),
            Group::None => None,
        };
        let is_group_open =
            group_start.is_none_or(|start| self.is_open(&Fold::Group(start), false));
        if !is_group_open && matches!(row.group, Group::Member { .. }) {
            return div().into_any_element();
        }

        let summary = match row.group {
            Group::Start { end } => Some(self.render_group(index, end, is_group_open, cx)),
            _ => None,
        };
        let content = is_group_open.then(|| match entry {
            AgentThreadEntry::UserMessage(_) => self.render_user_message(index, window, cx),
            AgentThreadEntry::AssistantMessage(message) => {
                self.render_assistant_message(index, message, window, cx)
            }
            AgentThreadEntry::ToolCall(call) => self.render_tool_call(index, call, window, cx),
            AgentThreadEntry::ContextCompaction(compaction) => {
                self.render_compaction(index, compaction, window, cx)
            }
            AgentThreadEntry::SessionMessage(message) => v_flex()
                .w_full()
                .pl_3()
                .border_l_2()
                .border_color(cx.theme().colors().border)
                .child(self.render_message(&message.content, Tone::Quiet, false, window, cx))
                .into_any_element(),
            AgentThreadEntry::Elicitation(id) => {
                let (message, answer) = thread
                    .elicitation(id)
                    .map(|(_, question)| {
                        let answer = match question.status {
                            ElicitationStatus::Pending { .. } => None,
                            ElicitationStatus::Accepted | ElicitationStatus::Completed => {
                                Some("Answered")
                            }
                            ElicitationStatus::Declined => Some("Declined"),
                            ElicitationStatus::Canceled => Some("Not answered"),
                        };
                        (question.request.message.clone(), answer)
                    })
                    .unwrap_or_default();
                h_flex()
                    .w_full()
                    .min_h(rems_from_px(26_f32))
                    .gap_1p5()
                    .items_start()
                    .py_0p5()
                    .child(
                        h_flex().h_5().flex_none().child(
                            Icon::new(IconName::Chat)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        ),
                    )
                    .child(
                        div().min_w_0().child(
                            Label::new(message)
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                    )
                    .children(answer.map(|answer| {
                        div().flex_none().child(
                            Label::new(answer)
                                .size(LabelSize::Small)
                                .color(Color::Placeholder),
                        )
                    }))
                    .into_any_element()
            }
        });
        let is_nested = entry.is_indented() || group_start.is_some();
        content_column(
            v_flex()
                .w_full()
                .pt(rems_from_px(row.gap as f32))
                .children(summary)
                .children(content.map(|content| {
                    div()
                        .w_full()
                        .when(is_nested, |this| this.pl_4())
                        .child(content)
                }))
                .when(row.ends_turn, |this| {
                    this.group(TURN_END_GROUP)
                        .child(self.render_turn_footer(index, false, cx))
                }),
        )
        .into_any_element()
    }

    fn render_group(
        &self,
        start: usize,
        end: usize,
        is_open: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let entries = self.thread.read(cx).entries();
        let kinds = entries[start..end.min(entries.len())]
            .iter()
            .filter_map(|entry| match entry {
                AgentThreadEntry::ToolCall(call) => Some(call.kind()),
                _ => None,
            });
        let summary = summarize(kinds);
        self.fold_row(
            format!("group-{start}").into(),
            Fold::Group(start),
            is_open,
            true,
            start,
            cx,
        )
        .child(
            Icon::new(IconName::Check)
                .size(IconSize::Small)
                .color(Color::Muted),
        )
        .child(
            div().min_w_0().child(
                Label::new(summary)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .truncate(),
            ),
        )
        .child(self.fold_chevron(is_open))
    }

    fn render_message(
        &self,
        content: &MessageContent,
        tone: Tone,
        is_streaming: bool,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .children(content.blocks().filter_map(|block| {
                if let Some(link) = block.resource_link() {
                    let path_style = self.project.read(cx).path_style(cx);
                    let part = sent_link(&link.name, &link.uri, None, path_style);
                    return Some(
                        h_flex()
                            .child(self.render_part("answer-link".into(), &part, cx))
                            .into_any_element(),
                    );
                }
                if let Some((image, _)) = block.image() {
                    return Some(
                        img(image.clone())
                            .max_w_full()
                            .max_h(rems_from_px(320_f32))
                            .rounded_md()
                            .into_any_element(),
                    );
                }
                let markdown = block.markdown()?;
                Some(
                    self.render_markdown(markdown, tone, window, cx)
                        .streaming(is_streaming)
                        .into_any_element(),
                )
            }))
            .into_any_element()
    }

    fn render_part(&self, id: ElementId, part: &SentPart, cx: &App) -> AnyElement {
        let workspace = self.workspace.clone();
        match part {
            SentPart::Path {
                path,
                lines,
                is_folder,
            } => {
                let chip = AttachmentChip::path(id, path, lines.clone(), *is_folder, cx).render(cx);
                if *is_folder {
                    return chip.into_any_element();
                }
                let path = path.clone();
                let line = lines.as_ref().map(|lines| *lines.start());
                clickable(chip, cx)
                    .on_click(move |_, window, cx| {
                        Self::open_file(&workspace, path.clone(), line, window, cx)
                    })
                    .into_any_element()
            }
            SentPart::Snippet { title, text } => {
                let preview = text.chars().take(300).collect();
                AttachmentChip::snippet(id, title.clone(), text.lines().count(), preview)
                    .render(cx)
                    .into_any_element()
            }
            SentPart::Link { name, url } => {
                let link = url.clone();
                Button::new(id, name.clone())
                    .label_size(LabelSize::Small)
                    .style(ButtonStyle::Outlined)
                    .truncate(true)
                    .start_icon(
                        Icon::new(IconName::Link)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .tooltip(Tooltip::text(url.clone()))
                    .on_click(move |_, window, cx| Self::open_link(&workspace, &link, window, cx))
                    .into_any_element()
            }
            SentPart::Image { image, size } => img(image.clone())
                .map(|this| match size {
                    Some(size) => this.w(size.width).h(size.height),
                    None => this.max_h(MAX_SENT_IMAGE.height),
                })
                .max_w_full()
                .rounded_md()
                .into_any_element(),
        }
    }

    fn render_user_message(&self, index: usize, window: &Window, cx: &Context<Self>) -> AnyElement {
        let Some(message) = self.messages.get(&index) else {
            return div().into_any_element();
        };
        let colors = cx.theme().colors();
        let background = colors
            .panel_background
            .blend(colors.element_selected.opacity(0.75));
        let is_long = message.text.lines().count() > MESSAGE_PREVIEW_LINES + 2
            || message.text.chars().count() > MESSAGE_PREVIEW_CHARS;
        let fold = Fold::Message(index);
        let is_open = !is_long || self.is_open(&fold, false);
        let sent_at = self.turns.get(&index).map(|turn| turn.sent_at.clone());

        let bubble = message.markdown.as_ref().map(|markdown| {
            v_flex()
                .max_w_full()
                .min_w_0()
                .px_3()
                .py_2()
                .rounded_lg()
                .bg(background)
                .child(
                    div()
                        .relative()
                        .max_w_full()
                        .min_w_0()
                        .when(!is_open, |this| {
                            this.max_h(rems_from_px(MESSAGE_PREVIEW_LINES as f32 * 22.))
                                .overflow_hidden()
                        })
                        .child(self.render_markdown(markdown, Tone::Message, window, cx))
                        .when(!is_open, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .left_0()
                                    .right_0()
                                    .h(rems_from_px(44_f32))
                                    .bg(linear_gradient(
                                        0.,
                                        linear_color_stop(background, 0.),
                                        linear_color_stop(background.opacity(0.), 1.),
                                    )),
                            )
                        }),
                )
                .when(is_long, |this| {
                    this.child(
                        h_flex().pt_1().child(
                            Button::new(
                                ("toggle-message", index),
                                if is_open { "Show less" } else { "Show more" },
                            )
                            .label_size(LabelSize::Small)
                            .size(ButtonSize::None)
                            .style(ButtonStyle::Transparent)
                            .color(Color::Accent)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle_fold(fold.clone(), is_open, index, cx);
                                },
                            )),
                        ),
                    )
                })
        });
        let group = SharedString::from(format!("message-{index}"));
        h_flex()
            .group(group.clone())
            .w_full()
            .justify_end()
            .items_end()
            .gap_1p5()
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .visible_on_hover(group)
                    .children(sent_at.map(|sent_at| {
                        Label::new(sent_at)
                            .size(LabelSize::Small)
                            .color(Color::Placeholder)
                    }))
                    .children(self.render_restore_button(index, cx))
                    .when(!message.text.is_empty(), |this| {
                        this.child(
                            CopyButton::new(("copy-message", index), message.text.clone())
                                .tooltip_label("Copy Message"),
                        )
                    }),
            )
            .child(
                v_flex()
                    .max_w(relative(0.82))
                    .min_w_0()
                    .items_end()
                    .gap_1p5()
                    .when(!message.parts.is_empty(), |this| {
                        this.child(
                            h_flex()
                                .max_w_full()
                                .flex_wrap()
                                .justify_end()
                                .gap_1()
                                .children(message.parts.iter().enumerate().map(|(ix, part)| {
                                    let id = format!("sent-{index}-{ix}");
                                    self.render_part(SharedString::from(id).into(), part, cx)
                                })),
                        )
                    })
                    .children(bubble),
            )
            .into_any_element()
    }

    fn render_assistant_message(
        &self,
        index: usize,
        message: &AssistantMessage,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_streaming = self.is_running(cx) && index + 1 == self.thread.read(cx).entries().len();
        v_flex()
            .w_full()
            .gap_2p5()
            .children(message.chunks.iter().enumerate().filter_map(|(ix, chunk)| {
                match chunk {
                    AssistantMessageChunk::Message { block, .. } => {
                        block.visible_content(cx).then(|| {
                            let is_last = ix + 1 == message.chunks.len();
                            let is_streaming = is_streaming && is_last;
                            self.render_message(block, Tone::Answer, is_streaming, window, cx)
                        })
                    }
                    AssistantMessageChunk::Thought { block, .. } => block
                        .visible_content(cx)
                        .then(|| self.render_thought(index, ix, block, window, cx)),
                }
            }))
            .into_any_element()
    }

    fn render_thought(
        &self,
        entry: usize,
        chunk: usize,
        content: &MessageContent,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fold = Fold::Thought { entry, chunk };
        let is_open = self.is_open(&fold, false);
        let time = self.thoughts.get(&(entry, chunk));
        let label = match time.map(|time| time.duration) {
            Some(None) => "Thinking".to_string(),
            Some(Some(duration)) if duration >= Duration::from_secs(1) => {
                format!("Thought for {}", short_duration(duration))
            }
            _ => "Thought".to_string(),
        };
        v_flex()
            .w_full()
            .child(
                self.fold_row(
                    format!("thought-{entry}-{chunk}").into(),
                    fold,
                    is_open,
                    true,
                    entry,
                    cx,
                )
                .child(
                    Icon::new(IconName::ToolThink)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
                .child(self.fold_chevron(is_open)),
            )
            .when(is_open, |this| {
                this.child(
                    div()
                        .w_full()
                        .pt_1()
                        .pb_1p5()
                        .pl(rems_from_px(7_f32))
                        .child(
                            div()
                                .w_full()
                                .pl(rems_from_px(14_f32))
                                .border_l_1()
                                .border_color(cx.theme().colors().border)
                                .child(self.render_message(
                                    content,
                                    Tone::Quiet,
                                    false,
                                    window,
                                    cx,
                                )),
                        ),
                )
            })
            .into_any_element()
    }

    /// A line that opens or closes the part below it.
    pub(crate) fn fold_row(
        &self,
        id: SharedString,
        fold: Fold,
        is_open: bool,
        can_open: bool,
        entry: usize,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let colors = cx.theme().colors();
        let hover = colors.ghost_element_hover;
        let focused = colors.border_focused;
        h_flex()
            .id(id)
            .group("fold-row")
            .w_full()
            .min_w_0()
            .h(rems_from_px(26_f32))
            .gap_1p5()
            .rounded_md()
            .border_1()
            .border_color(gpui::transparent_black())
            .when(can_open, |this| {
                this.cursor_pointer()
                    .tab_index(0)
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                        window.prevent_default()
                    })
                    .focus_visible(move |style| style.border_color(focused))
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_fold(fold.clone(), is_open, entry, cx);
                    }))
            })
    }

    pub(crate) fn fold_chevron(&self, is_open: bool) -> Icon {
        Icon::new(if is_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(IconSize::XSmall)
        .color(Color::Placeholder)
    }

    fn render_compaction(
        &self,
        index: usize,
        compaction: &ContextCompaction,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fold = Fold::Compaction(index);
        let has_summary = compaction.summary.visible_content(cx) || compaction.error.is_some();
        let is_open = has_summary && self.is_open(&fold, false);
        let label = if compaction.is_in_progress() {
            "Summarizing the conversation…"
        } else if compaction.error.is_some() {
            "The conversation could not be summarized"
        } else {
            "The conversation was summarized"
        };
        v_flex()
            .w_full()
            .child(
                self.fold_row(
                    format!("compaction-{index}").into(),
                    fold,
                    is_open,
                    has_summary,
                    index,
                    cx,
                )
                .child(
                    Icon::new(IconName::Compact)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(
                    div().min_w_0().child(
                        Label::new(label)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
                )
                .when(has_summary, |this| this.child(self.fold_chevron(is_open))),
            )
            .when(is_open, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .pl(rems_from_px(22_f32))
                        .py_1()
                        .gap_2()
                        .children(
                            compaction
                                .error
                                .as_ref()
                                .map(|error| self.render_markdown(error, Tone::Quiet, window, cx)),
                        )
                        .child(self.render_message(
                            &compaction.summary,
                            Tone::Quiet,
                            false,
                            window,
                            cx,
                        )),
                )
            })
            .into_any_element()
    }

    /// The line below the last entry: what the agent does, or what ends the turn. It always has
    /// the same height, so the text above does not move when the agent finishes.
    fn render_tail(&self, cx: &Context<Self>) -> AnyElement {
        let entries = self.thread.read(cx).entries();
        let line = if self.waits_for_user(cx) {
            div().h(TURN_FOOTER_HEIGHT).into_any_element()
        } else if self.is_running(cx) {
            self.render_activity(cx)
        } else if matches!(
            entries.last(),
            Some(AgentThreadEntry::UserMessage(_)) | None
        ) {
            div().h(TURN_FOOTER_HEIGHT).into_any_element()
        } else {
            self.render_turn_footer(entries.len() - 1, true, cx)
                .into_any_element()
        };
        div().w_full().pb_3().child(line).into_any_element()
    }

    fn render_activity(&self, cx: &Context<Self>) -> AnyElement {
        let thread = self.thread.read(cx);
        let elapsed = thread
            .activity_started_at()
            .map(|started_at| started_at.elapsed())
            .filter(|elapsed| *elapsed >= Duration::from_secs(1))
            .map(short_duration);
        h_flex()
            .w_full()
            .h(TURN_FOOTER_HEIGHT)
            .mt_1()
            .gap_2()
            .child(
                h_flex()
                    .size(rems_from_px(14_f32))
                    .flex_none()
                    .justify_center()
                    .child(
                        div()
                            .size(rems_from_px(7_f32))
                            .rounded_full()
                            .bg(cx.theme().colors().text_accent)
                            .with_animation(
                                "working",
                                Animation::new(Duration::from_millis(1800))
                                    .repeat()
                                    .with_easing(pulsating_between(0.35, 1.)),
                                |dot, delta| dot.opacity(delta),
                            ),
                    ),
            )
            .child(
                Label::new(self.activity(cx))
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .children(elapsed.map(|elapsed| {
                Label::new(elapsed)
                    .size(LabelSize::Small)
                    .color(Color::Placeholder)
            }))
            .child(div().flex_1())
            .child(self.render_follow_switch(cx))
            .into_any_element()
    }

    fn activity(&self, cx: &App) -> &'static str {
        match self.thread.read(cx).entries().last() {
            Some(AgentThreadEntry::ToolCall(call))
                if call.status() == ToolCallStatus::InProgress =>
            {
                match tool_summary(call, cx).verb {
                    Some("Reading") => "Reading files",
                    Some("Editing") => "Editing files",
                    Some("Searching") => "Searching",
                    Some("Running") => "Running a command",
                    Some("Fetching") => "Fetching a page",
                    _ => "Working",
                }
            }
            Some(AgentThreadEntry::AssistantMessage(message)) => match message.chunks.last() {
                Some(AssistantMessageChunk::Message { .. }) => "Writing",
                _ => "Working",
            },
            _ => "Working",
        }
    }

    /// The text that the agent wrote in the turn that `entry` belongs to.
    fn answer_text(&self, entry: usize, cx: &App) -> String {
        let entries = self.thread.read(cx).entries();
        let mut answer = Vec::new();
        for entry in entries[..=entry.min(entries.len().saturating_sub(1))]
            .iter()
            .rev()
        {
            match entry {
                AgentThreadEntry::UserMessage(_) => break,
                AgentThreadEntry::AssistantMessage(message) => {
                    for chunk in message.chunks.iter().rev() {
                        if let AssistantMessageChunk::Message { block, .. } = chunk {
                            answer.push(block.to_markdown(cx).trim().to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        answer.reverse();
        answer.retain(|text| !text.is_empty());
        answer.join("\n\n")
    }

    /// Copies the answer and tells when it was given. Only the last turn shows this at all times.
    fn render_turn_footer(
        &self,
        last_entry: usize,
        is_last_turn: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let turn = self
            .turns
            .range(..=last_entry)
            .next_back()
            .and_then(|(_, turn)| turn.outcome.as_ref());
        let detail = turn.map(|outcome| {
            let TurnOutcome {
                ended_at,
                duration,
                was_stopped,
            } = outcome;
            let mut parts = Vec::new();
            if *was_stopped {
                parts.push("Stopped".to_string());
            }
            parts.push(ended_at.to_string());
            if let Some(duration) = duration.filter(|duration| *duration >= Duration::from_secs(1))
            {
                parts.push(short_duration(duration));
            }
            parts.join("  ·  ")
        });
        let has_answer = self.has_answer(last_entry, cx);
        let this = cx.weak_entity();
        div().w_full().h(TURN_FOOTER_HEIGHT).mt_1().child(
            h_flex()
                .size_full()
                .gap_2()
                .when(!is_last_turn, |this| this.visible_on_hover(TURN_END_GROUP))
                .when(has_answer, |row| {
                    row.child(
                        div().ml(px(-4.)).child(
                            CopyButton::new(("copy-answer", last_entry), "")
                                .tooltip_label("Copy Answer")
                                .custom_on_click(move |_, cx| {
                                    let Ok(text) = this
                                        .read_with(cx, |this, cx| this.answer_text(last_entry, cx))
                                    else {
                                        return;
                                    };
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                }),
                        ),
                    )
                })
                .children(self.render_fork_button(last_entry, is_last_turn, cx))
                .children(detail.map(|detail| {
                    Label::new(detail)
                        .size(LabelSize::Small)
                        .color(Color::Placeholder)
                })),
        )
    }

    /// The button that continues in a copy of the session from the end of a turn, if the agent
    /// can do that. Most agents can only copy the whole session.
    fn render_fork_button(
        &self,
        last_entry: usize,
        is_last_turn: bool,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.is_running(cx) || self.is_disconnected() {
            return None;
        }
        let thread = self.thread.read(cx);
        let entry_count = last_entry + 1;
        let entry_count = if thread.cursor_at(entry_count, CursorUse::Fork).is_some() {
            Some(entry_count)
        } else if is_last_turn && thread.connection().supports_fork_session() {
            None
        } else {
            return None;
        };
        Some(
            div().ml(px(-4.)).child(
                IconButton::new(("fork", last_entry), IconName::SplitAlt)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .aria_label("Fork Session")
                    .tooltip(Tooltip::text("Fork the Session From Here"))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ThreadViewEvent::Fork { entry_count })
                    })),
            ),
        )
    }

    fn has_answer(&self, last_entry: usize, cx: &App) -> bool {
        let entries = self.thread.read(cx).entries();
        entries[..=last_entry.min(entries.len().saturating_sub(1))]
            .iter()
            .rev()
            .take_while(|entry| !matches!(entry, AgentThreadEntry::UserMessage(_)))
            .any(|entry| self.entry_kind(entry, cx) == EntryKind::Answer)
    }
}

/// Scales an image down until it fits next to the text of a message.
fn fit_image(real: Size<u32>) -> Size<Pixels> {
    let (width, height) = (real.width.max(1) as f32, real.height.max(1) as f32);
    let scale = (f32::from(MAX_SENT_IMAGE.width) / width)
        .min(f32::from(MAX_SENT_IMAGE.height) / height)
        .min(1.);
    gpui::size(px(width * scale), px(height * scale))
}

/// Keeps the conversation in a centered column with even margins.
fn content_column(content: impl IntoElement) -> impl IntoElement {
    h_flex().w_full().px_4().justify_center().child(
        div()
            .w_full()
            .max_w(MAX_CONTENT_WIDTH)
            .min_w_0()
            .child(content),
    )
}

fn clickable(chip: gpui::Stateful<Div>, cx: &App) -> gpui::Stateful<Div> {
    let hover = cx.theme().colors().element_hover;
    chip.cursor_pointer().hover(move |style| style.bg(hover))
}
