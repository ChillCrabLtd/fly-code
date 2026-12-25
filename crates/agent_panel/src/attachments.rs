//! What the user sends along with a message: files, parts of files, pieces of text and images.

use acp_thread::MentionUri;
use agent_client_protocol::v2::schema as acp_v2;
use base64::Engine as _;
use file_icons::FileIcons;
use gpui::{AnyElement, App, Image, ImageFormat, SharedString, img};
use std::{ops::RangeInclusive, path::Path, sync::Arc};
use ui::{Tooltip, prelude::*};
pub(crate) use workspace::agent_context::ContextItem;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AttachmentKind {
    Context(ContextItem),
    Image {
        name: SharedString,
        image: Arc<Image>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attachment {
    pub kind: AttachmentKind,
    /// The text in the message that added this. Deleting the text removes the attachment.
    pub mention: Option<String>,
    is_folder: bool,
}

impl From<ContextItem> for Attachment {
    fn from(item: ContextItem) -> Self {
        Self {
            is_folder: matches!(&item, ContextItem::Path(path) if path.is_dir()),
            kind: AttachmentKind::Context(item),
            mention: None,
        }
    }
}

impl Attachment {
    pub(crate) fn image(name: impl Into<SharedString>, image: Image) -> Self {
        Self {
            kind: AttachmentKind::Image {
                name: name.into(),
                image: Arc::new(image),
            },
            mention: None,
            is_folder: false,
        }
    }

    /// Lets a file point to the same file in another checkout, if it exists there.
    pub(crate) fn move_file(&mut self, old_root: &Path, new_root: &Path) {
        let (AttachmentKind::Context(ContextItem::Path(path))
        | AttachmentKind::Context(ContextItem::Lines { path, .. })) = &mut self.kind
        else {
            return;
        };
        if let Ok(relative) = path.strip_prefix(old_root) {
            let moved = new_root.join(relative);
            if moved.exists() {
                *path = moved;
            }
        }
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        match &self.kind {
            AttachmentKind::Context(ContextItem::Path(path) | ContextItem::Lines { path, .. }) => {
                Some(path)
            }
            _ => None,
        }
    }

    pub(crate) fn is_image(&self) -> bool {
        matches!(self.kind, AttachmentKind::Image { .. })
    }

    /// The part of the prompt that carries this attachment.
    pub(crate) fn to_block(&self, embeds_text: bool) -> acp_v2::ContentBlock {
        match &self.kind {
            AttachmentKind::Context(ContextItem::Path(path)) => {
                let uri = if self.is_folder {
                    MentionUri::Directory {
                        abs_path: path.clone(),
                    }
                } else {
                    MentionUri::File {
                        abs_path: path.clone(),
                    }
                };
                link(&uri)
            }
            AttachmentKind::Context(ContextItem::Lines { path, lines }) => {
                link(&MentionUri::Selection {
                    abs_path: Some(path.clone()),
                    line_range: lines.start().saturating_sub(1)..=lines.end().saturating_sub(1),
                    column: None,
                })
            }
            AttachmentKind::Context(ContextItem::Snippet { title, text }) if embeds_text => {
                let mut uri = url::Url::parse("flycode:///agent/snippet")
                    .expect("the address of snippets is valid");
                uri.query_pairs_mut().append_pair("title", title);
                acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                    acp_v2::EmbeddedResourceResource::TextResourceContents(
                        acp_v2::TextResourceContents::new(text.clone(), uri.to_string()),
                    ),
                ))
            }
            AttachmentKind::Context(ContextItem::Snippet { title, text }) => {
                let fence = if text.contains("```") { "````" } else { "```" };
                acp_v2::ContentBlock::from(format!("{title}:\n{fence}\n{text}\n{fence}\n"))
            }
            AttachmentKind::Image { image, .. } => {
                acp_v2::ContentBlock::Image(acp_v2::ImageContent::new(
                    base64::engine::general_purpose::STANDARD.encode(image.bytes()),
                    image.format().mime_type().to_string(),
                ))
            }
        }
    }
}

fn link(uri: &MentionUri) -> acp_v2::ContentBlock {
    acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new(
        uri.name(),
        uri.to_uri().to_string(),
    ))
}

pub(crate) fn file_name(path: &Path) -> SharedString {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
        .into()
}

/// The icon that the project panel shows for the file or folder.
pub(crate) fn path_icon(path: &Path, is_folder: bool, cx: &App) -> Icon {
    let icon = if is_folder {
        FileIcons::get_folder_icon(false, path, cx)
    } else {
        FileIcons::get_icon(path, cx)
    };
    match icon {
        Some(icon) => icon.into(),
        None if is_folder => Icon::new(IconName::Folder).color(Color::Muted),
        None => Icon::new(IconName::File).color(Color::Muted),
    }
}

/// The format of an image file that agents can read, by its extension.
pub(crate) fn image_format(path: &Path) -> Option<ImageFormat> {
    match path.extension()?.to_str()?.to_lowercase().as_str() {
        "png" => Some(ImageFormat::PNG),
        "jpg" | "jpeg" => Some(ImageFormat::JPEG),
        "gif" => Some(ImageFormat::GIF),
        "webp" => Some(ImageFormat::WEBP),
        _ => None,
    }
}

/// How an attachment looks in the composer and in the messages that were sent.
pub(crate) struct AttachmentChip {
    id: ElementId,
    icon: AnyElement,
    label: SharedString,
    detail: Option<SharedString>,
    tooltip: SharedString,
}

impl AttachmentChip {
    pub(crate) fn new(id: impl Into<ElementId>, attachment: &Attachment, cx: &App) -> Self {
        let id = id.into();
        match &attachment.kind {
            AttachmentKind::Context(ContextItem::Path(path)) => {
                Self::path(id, path, None, attachment.is_folder, cx)
            }
            AttachmentKind::Context(ContextItem::Lines { path, lines }) => {
                Self::path(id, path, Some(lines.clone()), false, cx)
            }
            AttachmentKind::Context(ContextItem::Snippet { title, text }) => {
                let mut preview = text.chars().take(300).collect::<String>();
                if preview.len() < text.len() {
                    preview.push('…');
                }
                Self::snippet(id, title.clone(), text.lines().count(), preview)
            }
            AttachmentKind::Image { name, image } => Self {
                id,
                icon: thumbnail(image.clone()),
                label: name.clone(),
                detail: None,
                tooltip: name.clone(),
            },
        }
    }

    pub(crate) fn path(
        id: impl Into<ElementId>,
        path: &Path,
        lines: Option<RangeInclusive<u32>>,
        is_folder: bool,
        cx: &App,
    ) -> Self {
        Self {
            id: id.into(),
            icon: path_icon(path, is_folder, cx)
                .size(IconSize::XSmall)
                .into_any_element(),
            label: file_name(path),
            detail: lines.map(|lines| {
                if lines.start() == lines.end() {
                    format!(":{}", lines.start()).into()
                } else {
                    format!(":{}-{}", lines.start(), lines.end()).into()
                }
            }),
            tooltip: path.to_string_lossy().into_owned().into(),
        }
    }

    pub(crate) fn snippet(
        id: impl Into<ElementId>,
        title: SharedString,
        line_count: usize,
        preview: String,
    ) -> Self {
        Self {
            id: id.into(),
            icon: Icon::new(IconName::Quote)
                .size(IconSize::XSmall)
                .color(Color::Muted)
                .into_any_element(),
            label: title,
            detail: Some(match line_count {
                1 => " 1 line".into(),
                count => format!(" {count} lines").into(),
            }),
            tooltip: preview.into(),
        }
    }

    pub(crate) fn render(self, cx: &App) -> gpui::Stateful<Div> {
        let colors = cx.theme().colors();
        h_flex()
            .id(self.id)
            .h(rems_from_px(24_f32))
            .max_w(rems_from_px(240_f32))
            .min_w_0()
            .px_1p5()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(colors.border_variant)
            .bg(colors.element_background)
            .tooltip(Tooltip::text(self.tooltip))
            .child(self.icon)
            .child(
                div()
                    .min_w_0()
                    .child(Label::new(self.label).size(LabelSize::Small).truncate()),
            )
            .children(self.detail.map(|detail| {
                div().flex_none().child(
                    Label::new(detail)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            }))
    }
}

fn thumbnail(image: Arc<Image>) -> AnyElement {
    img(image)
        .size_4()
        .flex_none()
        .rounded_xs()
        .object_fit(gpui::ObjectFit::Cover)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_sent_as_a_link_that_can_be_opened_again() {
        let attachment = Attachment::from(ContextItem::Lines {
            path: "/project/main.rs".into(),
            lines: 3..=5,
        });
        let acp_v2::ContentBlock::ResourceLink(link) = attachment.to_block(true) else {
            panic!("lines are sent as a link");
        };
        let uri = MentionUri::parse(&link.uri, path::PathStyle::Unix).expect("the link is valid");
        assert_eq!(
            uri,
            MentionUri::Selection {
                abs_path: Some("/project/main.rs".into()),
                line_range: 2..=4,
                column: None,
            }
        );
    }

    #[test]
    fn snippets_are_embedded_only_if_the_agent_supports_it() {
        let attachment = Attachment::from(ContextItem::Snippet {
            title: "Build Output".into(),
            text: "error: no".into(),
        });
        assert!(matches!(
            attachment.to_block(true),
            acp_v2::ContentBlock::Resource(_)
        ));
        let acp_v2::ContentBlock::Text(text) = attachment.to_block(false) else {
            panic!("snippets are sent as text");
        };
        assert_eq!(text.text, "Build Output:\n```\nerror: no\n```\n");
    }
}
