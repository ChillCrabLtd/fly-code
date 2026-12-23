//! Shows the versions of an image side by side.

use crate::git_operations::GitContext;
use anyhow::{Result, ensure};
use git::{Oid, repository::RepoPath};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Image, ObjectFit, SharedString,
    Subscription, Task, Window, img,
};
use project::{
    Fs, ImageItem,
    git_store::{Repository, RepositoryEvent},
    image_store::image_from_bytes,
};
use std::sync::Arc;
use ui::prelude::*;
use util::{ResultExt as _, size::format_file_size};
use workspace::{Item, item::TabTooltipContent};

const IMAGE_EXTENSIONS: &[&str] = &[
    "bmp", "gif", "ico", "jpeg", "jpg", "png", "pnm", "tif", "tiff", "webp",
];

/// Whether a file is shown as an image. An SVG is not, since its text can be compared.
pub(crate) fn is_image_path(path: &RepoPath) -> bool {
    path.extension().is_some_and(|extension| {
        IMAGE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImageVersion {
    Commit(Oid),
    ParentOf(Oid),
    Head,
    Index,
    WorkingCopy,
}

impl ImageVersion {
    fn label(&self) -> String {
        match self {
            Self::Commit(commit) => format!("Commit {}", commit.display_short()),
            Self::ParentOf(commit) => format!("Before {}", commit.display_short()),
            Self::Head => "Last Commit".into(),
            Self::Index => "Staged".into(),
            Self::WorkingCopy => "Working Copy".into(),
        }
    }

    /// How git calls the version. The working copy is not known to git.
    fn revision(&self) -> Option<String> {
        match self {
            Self::Commit(commit) => Some(commit.to_string()),
            Self::ParentOf(commit) => Some(format!("{commit}^")),
            Self::Head => Some("HEAD".into()),
            Self::Index => Some(String::new()),
            Self::WorkingCopy => None,
        }
    }

    fn can_change(&self) -> bool {
        matches!(self, Self::Head | Self::Index | Self::WorkingCopy)
    }

    fn load(
        &self,
        path: &RepoPath,
        repository: &Entity<Repository>,
        fs: &Arc<dyn Fs>,
        cx: &mut App,
    ) -> Task<Result<ImageContent>> {
        let bytes = if let Some(revision) = self.revision() {
            let receiver = repository.update(cx, |repository, _| {
                repository.load_file_at(revision, path.clone())
            });
            cx.background_spawn(async move { receiver.await? })
        } else {
            let abs_path = repository.read(cx).repo_path_to_abs_path(path);
            let fs = fs.clone();
            cx.background_spawn(async move {
                if !fs.is_file(&abs_path).await {
                    return Ok(None);
                }
                Ok(Some(fs.load_bytes(&abs_path).await?))
            })
        };
        cx.background_spawn(async move {
            match bytes.await? {
                Some(bytes) => ImageContent::decode(bytes),
                None => Ok(ImageContent::Missing),
            }
        })
    }
}

enum ImageContent {
    Loading,
    /// This version does not have the file.
    Missing,
    Loaded {
        image: Arc<Image>,
        description: SharedString,
    },
    Failed(SharedString),
}

impl ImageContent {
    fn decode(bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            !bytes.starts_with(b"version https://git-lfs.github.com/spec/"),
            "the image is stored with Git LFS"
        );
        let metadata = ImageItem::compute_metadata_from_bytes(&bytes)?;
        let size = format_file_size(metadata.file_size, true);
        Ok(Self::Loaded {
            image: image_from_bytes(bytes)?,
            description: format!("{} × {}, {size}", metadata.width, metadata.height).into(),
        })
    }
}

struct Side {
    version: ImageVersion,
    content: ImageContent,
}

pub(crate) struct ImageDiffView {
    path: RepoPath,
    /// From old to new. There is only one if nothing is compared.
    sides: Vec<Side>,
    git: GitContext,
    fs: Arc<dyn Fs>,
    focus_handle: FocusHandle,
    load_task: Task<()>,
    _repository_subscription: Option<Subscription>,
}

impl ImageDiffView {
    /// Shows versions of an image, from old to new.
    pub(crate) fn open(
        path: RepoPath,
        versions: Vec<ImageVersion>,
        git: &GitContext,
        window: &mut Window,
        cx: &mut App,
    ) {
        git.workspace
            .update(cx, |workspace, cx| {
                let existing = workspace.items_of_type::<Self>(cx).find(|view| {
                    let view = view.read(cx);
                    view.path == path
                        && view.git.repository == git.repository
                        && view.sides.iter().map(|side| &side.version).eq(&versions)
                });
                if let Some(existing) = existing {
                    existing.update(cx, |view, cx| view.load(cx));
                    workspace.activate_item(&existing, true, true, window, cx);
                    return;
                }
                let fs = workspace.project().read(cx).fs().clone();
                let view = cx.new(|cx| Self::new(path, versions, git.clone(), fs, cx));
                workspace.add_item_to_active_pane(Box::new(view), None, true, window, cx);
            })
            .log_err();
    }

    pub(crate) fn new(
        path: RepoPath,
        versions: Vec<ImageVersion>,
        git: GitContext,
        fs: Arc<dyn Fs>,
        cx: &mut Context<Self>,
    ) -> Self {
        let repository = git
            .repository
            .upgrade()
            .filter(|_| versions.iter().any(ImageVersion::can_change));
        let subscription = repository.map(|repository| {
            cx.subscribe(&repository, |this, _, event: &RepositoryEvent, cx| {
                if matches!(
                    event,
                    RepositoryEvent::StatusesChanged | RepositoryEvent::HeadChanged
                ) {
                    this.load(cx);
                }
            })
        });
        let sides = versions.into_iter().map(|version| Side {
            version,
            content: ImageContent::Loading,
        });
        let mut this = Self {
            path,
            sides: sides.collect(),
            git,
            fs,
            focus_handle: cx.focus_handle(),
            load_task: Task::ready(()),
            _repository_subscription: subscription,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(repository) = self.git.repository.upgrade() else {
            return;
        };
        let tasks = self
            .sides
            .iter()
            .map(|side| side.version.load(&self.path, &repository, &self.fs, cx))
            .collect::<Vec<_>>();
        self.load_task = cx.spawn(async move |this, cx| {
            let contents = futures::future::join_all(tasks).await;
            this.update(cx, |this, cx| {
                for (side, content) in this.sides.iter_mut().zip(contents) {
                    side.content = content
                        .unwrap_or_else(|error| ImageContent::Failed(error.to_string().into()));
                }
                cx.notify();
            })
            .log_err();
        });
    }

    fn render_side(&self, side: &Side, cx: &App) -> impl IntoElement + use<> {
        let message = |message: SharedString| {
            Label::new(message)
                .size(LabelSize::Small)
                .color(Color::Muted)
                .into_any_element()
        };
        let mut description = None;
        let content = match &side.content {
            ImageContent::Loading => message("Loading…".into()),
            ImageContent::Missing => message("There is no such file in this version".into()),
            ImageContent::Failed(error) => message(format!("Cannot be shown: {error}").into()),
            ImageContent::Loaded {
                image,
                description: text,
            } => {
                description = Some(text.clone());
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::ScaleDown)
                    .into_any_element()
            }
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(Label::new(side.version.label()).size(LabelSize::Small))
                    .children(description.map(|text| {
                        Label::new(text)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate()
                    })),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .justify_center()
                    .child(content),
            )
    }

    #[cfg(test)]
    pub(crate) fn outline(&self) -> Vec<String> {
        let describe = |side: &Side| {
            let content = match &side.content {
                ImageContent::Loading => "loading",
                ImageContent::Missing => "missing",
                ImageContent::Loaded { description, .. } => description,
                ImageContent::Failed(error) => error,
            };
            format!("{}: {content}", side.version.label())
        };
        self.sides.iter().map(describe).collect()
    }
}

impl EventEmitter<()> for ImageDiffView {}

impl Focusable for ImageDiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for ImageDiffView {
    type Event = ();

    fn tab_icon(&self, _: &Window, _: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Image).color(Color::Muted))
    }

    fn tab_content_text(&self, _: usize, _: &App) -> SharedString {
        let name = self.path.file_name().unwrap_or_default();
        match self.sides.as_slice() {
            [side] => format!("{name} ({})", side.version.label()).into(),
            _ => format!("{name} (Changes)").into(),
        }
    }

    fn tab_tooltip_content(&self, _: &App) -> Option<TabTooltipContent> {
        let path = self.path.as_unix_str().to_string();
        Some(TabTooltipContent::Text(path.into()))
    }
}

impl Render for ImageDiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border_color = cx.theme().colors().border_variant;
        let sides = self.sides.iter().enumerate().map(|(index, side)| {
            h_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .when(index > 0, |this| {
                    this.border_l_1().border_color(border_color)
                })
                .child(self.render_side(side, cx))
        });
        h_flex()
            .key_context("GitImageDiff")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .children(sides)
    }
}
