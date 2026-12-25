//! The message box: the text being written and what is sent along with it.
//!
//! A composer does not need a session. The panel shows one while the agent still starts and hands
//! it to the session afterwards, so nothing that was typed gets lost.

use crate::{
    attachments::{Attachment, AttachmentChip, ContextItem, file_name, image_format},
    context::DROP_GROUP,
    mentions::MentionProvider,
    prose::MAX_CONTENT_WIDTH,
};
use editor::{Editor, EditorEvent, HighlightKey, actions::Paste};
use gpui::{
    AnyElement, App, ClipboardEntry, Context, Entity, ExternalPaths, FocusHandle, Focusable,
    HighlightStyle, Image, SharedString, Subscription, WeakEntity, Window,
};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};
use ui::{Tooltip, prelude::*};
use workspace::{DraggedSelection, DraggedTab, Workspace};

/// The largest image that is sent. Agents refuse bigger ones.
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// The height of the list of files and commands. It is more than fits below the box, so that the
/// list opens above it.
const MENTION_MENU_LINES: usize = 10;

/// A message that was written but not sent yet.
#[derive(Clone, Debug, Default)]
pub(crate) struct Draft {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl Draft {
    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty()
    }
}

/// A command that the agent offers, such as `/review`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentCommand {
    pub name: SharedString,
    pub description: SharedString,
}

pub(crate) struct Composer {
    pub(crate) editor: Entity<Editor>,
    pub(crate) attachments: Vec<Attachment>,
    pub(crate) commands: Vec<AgentCommand>,
    agent_name: SharedString,
    /// Whether the agent reads images, once it is known.
    accepts_images: Option<bool>,
    notice: Option<SharedString>,
    placeholder: SharedString,
    /// The earlier message that was brought back, counted from the latest one, and its text.
    recalled: Option<(usize, String)>,
    _subscriptions: Vec<Subscription>,
}

impl Composer {
    pub(crate) fn new(
        agent_name: SharedString,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let editor = cx.new(|cx| {
            let mut editor = Editor::auto_height(1, 12, window, cx);
            editor.set_soft_wrap();
            editor.set_show_indent_guides(false, cx);
            editor.set_show_completions_on_input(Some(true));
            editor.set_context_menu_entry_range(MENTION_MENU_LINES..=MENTION_MENU_LINES);
            editor.set_completion_provider(Some(Rc::new(MentionProvider::new(this, workspace))));
            editor
        });
        let subscriptions = vec![
            cx.observe(&editor, |_, _, cx| cx.notify()),
            cx.subscribe(&editor, |this, _, event, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.text_changed(cx);
                }
            }),
        ];
        Self {
            editor,
            attachments: Vec::new(),
            commands: Vec::new(),
            agent_name,
            accepts_images: None,
            notice: None,
            placeholder: SharedString::default(),
            recalled: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text(cx)
    }

    pub(crate) fn is_empty(&self, cx: &App) -> bool {
        self.attachments.is_empty() && self.text(cx).trim().is_empty()
    }

    pub(crate) fn is_choosing_mention(&self, cx: &App) -> bool {
        self.editor.read(cx).has_visible_completions_menu()
    }

    pub(crate) fn set_agent_name(&mut self, agent_name: SharedString) {
        self.agent_name = agent_name;
    }

    pub(crate) fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder != placeholder {
            self.editor.update(cx, |editor, cx| {
                editor.set_placeholder_text(&placeholder, window, cx)
            });
            self.placeholder = placeholder;
        }
    }

    pub(crate) fn set_accepts_images(&mut self, accepts_images: bool, cx: &mut Context<Self>) {
        self.accepts_images = Some(accepts_images);
        if !accepts_images && self.attachments.iter().any(Attachment::is_image) {
            self.attachments.retain(|attachment| !attachment.is_image());
            self.refuse_images();
        }
        cx.notify();
    }

    fn refuse_images(&mut self) {
        self.notice = Some(
            format!(
                "{} does not read images. Save the image and attach the file instead.",
                self.agent_name
            )
            .into(),
        );
    }

    /// Takes everything out of the box, to send it.
    /// What is in the box now.
    pub(crate) fn draft(&self, cx: &App) -> Draft {
        Draft {
            text: self.text(cx).trim().to_string(),
            attachments: self.attachments.clone(),
        }
    }

    pub(crate) fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Draft {
        let text = self.text(cx).trim().to_string();
        let attachments = std::mem::take(&mut self.attachments);
        self.notice = None;
        self.recalled = None;
        self.editor
            .update(cx, |editor, cx| editor.clear(window, cx));
        cx.notify();
        Draft { text, attachments }
    }

    /// Puts a message in the box, replacing what is there.
    pub(crate) fn set_draft(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.attachments = draft.attachments;
        self.set_text(draft.text, window, cx);
    }

    pub(crate) fn set_text(
        &mut self,
        text: impl Into<std::sync::Arc<str>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            editor.move_to_end(&Default::default(), window, cx);
        });
        cx.notify();
    }

    /// Brings back an earlier message, or the one after it. Returns whether that was possible,
    /// which it is only while the box is empty or still holds an earlier message unchanged.
    pub(crate) fn recall(
        &mut self,
        earlier: bool,
        messages: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = self.text(cx);
        let current = self
            .recalled
            .take()
            .filter(|(_, recalled)| *recalled == text)
            .map(|(index, _)| index);
        if current.is_none() && (!earlier || !self.is_empty(cx)) {
            return false;
        }
        let next = match (current, earlier) {
            (None, _) => Some(0),
            (Some(index), true) => Some(index + 1).filter(|index| *index < messages.len()),
            (Some(0), false) => {
                self.set_text("", window, cx);
                return true;
            }
            (Some(index), false) => Some(index - 1),
        };
        let next = next.or(current);
        let Some((index, message)) =
            next.and_then(|index| Some((index, messages.iter().rev().nth(index)?.clone())))
        else {
            return false;
        };
        if current != Some(index) {
            self.set_text(message.as_str(), window, cx);
        }
        self.recalled = Some((index, message));
        true
    }

    pub(crate) fn add_context(
        &mut self,
        items: impl IntoIterator<Item = ContextItem>,
        cx: &mut Context<Self>,
    ) {
        for item in items {
            match item {
                ContextItem::Path(path) => self.add_paths(vec![path], cx),
                item => self.attach(item.into()),
            }
        }
        cx.notify();
    }

    /// Whether another file or folder of that name is attached, so the name alone is not enough.
    pub(crate) fn has_other_path_named(&self, name: &str, path: &Path) -> bool {
        self.attachments.iter().any(|attachment| {
            attachment
                .path()
                .is_some_and(|other| other != path && file_name(other) == name)
        })
    }

    /// Adds a file that the user picked by its name inside the message.
    pub(crate) fn add_mention(&mut self, path: PathBuf, text: String, cx: &mut Context<Self>) {
        let mut attachment = Attachment::from(ContextItem::Path(path));
        attachment.mention = Some(text);
        self.attach(attachment);
        cx.notify();
    }

    fn attach(&mut self, attachment: Attachment) {
        self.notice = None;
        if !self
            .attachments
            .iter()
            .any(|existing| existing.kind == attachment.kind)
        {
            self.attachments.push(attachment);
        }
    }

    /// Adds files. Images are sent as pictures if the agent can read them, and as files if not.
    pub(crate) fn add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            let format = image_format(&path).filter(|_| self.accepts_images != Some(false));
            let Some(format) = format else {
                self.attach(ContextItem::Path(path).into());
                continue;
            };
            let bytes = cx.background_spawn({
                let path = path.clone();
                async move {
                    if std::fs::metadata(&path)?.len() > MAX_IMAGE_BYTES {
                        anyhow::bail!("the image is too large");
                    }
                    Ok(std::fs::read(&path)?)
                }
            });
            cx.spawn(async move |this, cx| {
                let bytes = bytes.await;
                this.update(cx, |this, cx| {
                    match bytes {
                        Ok(bytes) => this.attach(Attachment::image(
                            file_name(&path),
                            Image::from_bytes(format, bytes),
                        )),
                        Err(_) => this.attach(ContextItem::Path(path).into()),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Attaches files and images from the clipboard. Returns whether there were any.
    fn paste(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
                    self.add_paths(paths.paths().to_vec(), cx);
                    return true;
                }
                ClipboardEntry::Image(image) if !image.bytes.is_empty() => {
                    if self.accepts_images == Some(false) {
                        self.refuse_images();
                    } else if image.bytes.len() as u64 > MAX_IMAGE_BYTES {
                        self.notice = Some("The image is larger than 10 MB.".into());
                    } else {
                        let count = self
                            .attachments
                            .iter()
                            .filter(|attachment| attachment.is_image())
                            .count();
                        self.attach(Attachment::image(
                            format!("Image {}", count + 1),
                            image.clone(),
                        ));
                    }
                    cx.notify();
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn text_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        self.attachments.retain(|attachment| {
            attachment
                .mention
                .as_ref()
                .is_none_or(|mention| text.contains(mention.as_str()))
        });

        let mut ranges = Vec::new();
        for attachment in &self.attachments {
            if let Some(mention) = &attachment.mention {
                ranges.extend(
                    text.match_indices(mention.as_str())
                        .map(|(start, mention)| start..start + mention.len()),
                );
            }
        }
        if let Some(command) = text.strip_prefix('/') {
            let name = command.split_whitespace().next().unwrap_or_default();
            if self.commands.iter().any(|command| command.name == name) {
                ranges.push(0..name.len() + 1);
            }
        }
        ranges.sort_by_key(|range| range.start);
        let accent = cx.theme().colors().text_accent;
        self.editor.update(cx, |editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let ranges = ranges
                .into_iter()
                .map(|range| {
                    let start = multi_buffer::MultiBufferOffset(range.start);
                    let end = multi_buffer::MultiBufferOffset(range.end);
                    snapshot.anchor_after(start)..snapshot.anchor_before(end)
                })
                .collect();
            editor.highlight_text(
                HighlightKey::Editor,
                ranges,
                HighlightStyle {
                    color: Some(accent),
                    ..Default::default()
                },
                cx,
            );
        });
        cx.notify();
    }

    fn render_attachments(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.attachments.is_empty() {
            return None;
        }
        Some(
            h_flex().w_full().flex_wrap().gap_1().px_1().children(
                self.attachments
                    .iter()
                    .enumerate()
                    .map(|(index, attachment)| {
                        AttachmentChip::new(("attachment", index), attachment, cx)
                            .render(cx)
                            .pr_0p5()
                            .child(
                                IconButton::new(("remove-attachment", index), IconName::Close)
                                    .icon_size(IconSize::XSmall)
                                    .size(ButtonSize::None)
                                    .icon_color(Color::Muted)
                                    .aria_label("Remove")
                                    .tooltip(Tooltip::text("Remove"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if index < this.attachments.len() {
                                            this.attachments.remove(index);
                                        }
                                        cx.notify();
                                    })),
                            )
                    }),
            ),
        )
    }

    fn render_notice(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let notice = self.notice.clone()?;
        Some(
            h_flex()
                .w_full()
                .px_1()
                .gap_1p5()
                .items_start()
                .child(
                    h_flex().h_5().flex_none().child(
                        Icon::new(IconName::Info)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(notice)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
                )
                .child(
                    IconButton::new("dismiss-composer-notice", IconName::Close)
                        .icon_size(IconSize::XSmall)
                        .icon_color(Color::Muted)
                        .aria_label("Dismiss")
                        .tooltip(Tooltip::text("Dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                ),
        )
    }
}

impl Focusable for Composer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

/// Draws the box. `options` go to the left of its lower row, and `actions` to the right.
pub(crate) fn render_composer(
    composer: &Entity<Composer>,
    options: impl IntoIterator<Item = AnyElement>,
    actions: impl IntoIterator<Item = AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let focus = composer.focus_handle(cx);
    let colors = cx.theme().colors();
    let border = if focus.contains_focused(window, cx) {
        colors.border_focused.opacity(0.7)
    } else {
        colors.border
    };
    let background = colors.editor_background;
    let drop_target = colors.drop_target_background;
    let editor = composer.read(cx).editor.clone();
    let (attachments, notice) = composer.update(cx, |composer, cx| {
        (
            composer
                .render_attachments(cx)
                .map(IntoElement::into_any_element),
            composer
                .render_notice(cx)
                .map(IntoElement::into_any_element),
        )
    });
    h_flex()
        .w_full()
        .flex_none()
        .justify_center()
        .px_2p5()
        .pb_2p5()
        .child(
            v_flex()
                .key_context("AgentComposer")
                .group("agent-composer")
                .w_full()
                .max_w(MAX_CONTENT_WIDTH)
                .min_w_0()
                .p_2()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(background)
                .capture_action({
                    let composer = composer.clone();
                    move |_: &Paste, _, cx| {
                        if composer.update(cx, |composer, cx| composer.paste(cx)) {
                            cx.stop_propagation();
                        }
                    }
                })
                .group_drag_over::<ExternalPaths>(DROP_GROUP, move |style| style.bg(drop_target))
                .group_drag_over::<DraggedSelection>(DROP_GROUP, move |style| style.bg(drop_target))
                .group_drag_over::<DraggedTab>(DROP_GROUP, move |style| style.bg(drop_target))
                .children(attachments)
                .children(notice)
                .child(
                    div()
                        .w_full()
                        .px_1()
                        .pt_0p5()
                        .cursor_text()
                        .child(editor)
                        .on_mouse_down(gpui::MouseButton::Left, {
                            let focus = focus.clone();
                            move |_, window, cx| focus.focus(window, cx)
                        }),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .items_end()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .flex_wrap()
                                .gap_0p5()
                                .children(options),
                        )
                        .child(h_flex().flex_none().gap_1().children(actions)),
                ),
        )
}

/// The square button at the lower right of the box.
pub(crate) fn action_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    is_disabled: bool,
    is_prominent: bool,
    cx: &App,
) -> gpui::Stateful<Div> {
    let colors = cx.theme().colors();
    let status = cx.theme().status();
    let (background, icon_color) = match (is_disabled, is_prominent) {
        (true, _) => (colors.element_background, Color::Disabled),
        (false, true) => (colors.text_accent, Color::Custom(colors.editor_background)),
        (false, false) => (colors.element_selected, Color::Default),
    };
    let focused = status.info;
    h_flex()
        .id(id)
        .size(rems_from_px(24_f32))
        .flex_none()
        .justify_center()
        .rounded_md()
        .bg(background)
        .role(gpui::Role::Button)
        .aria_label(label)
        .when(!is_disabled, |this| {
            this.cursor_pointer()
                .tab_index(0)
                .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                    window.prevent_default()
                })
                .focus_visible(move |style| style.border_1().border_color(focused))
                .hover(move |style| style.bg(background.opacity(0.85)))
                .active(move |style| style.bg(background.opacity(0.7)))
        })
        .child(Icon::new(icon).size(IconSize::Small).color(icon_color))
}
