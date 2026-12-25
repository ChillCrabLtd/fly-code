//! The page with the instruction files of the project and of the user.

use crate::{AgentManager, InstructionFile, RowId, Scope, display_path, instructions::SHARED_FILE};
use gpui::{ClipboardItem, Context, Entity, Window};
use std::path::{Path, PathBuf};
use ui::{ContextMenu, Tooltip, prelude::*};

const PROJECT_TEMPLATE: &str = "# Instructions for agents\n\n\
     Describe what an agent must know to work here: how to build and test, the conventions to \
     follow, and what to leave alone.\n";
const GLOBAL_TEMPLATE: &str = "# Instructions for agents\n\n\
     Describe what holds in every project: how to answer, the tools to prefer, and what to never \
     do.\n";

impl AgentManager {
    pub(crate) fn visible_instructions<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a InstructionFile> {
        self.context
            .read(cx)
            .instructions()
            .iter()
            .filter(|file| self.matches(&[&file.name], cx))
    }

    pub(crate) fn render_instructions(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !self.context.read(cx).is_local() {
            return vec![
                self.render_remote_message("instructions")
                    .into_any_element(),
            ];
        }
        if !self.context.read(cx).has_scanned() {
            return Vec::new();
        }
        let files = self.visible_instructions(cx).cloned().collect::<Vec<_>>();
        let has_project = !self.context.read(cx).roots(cx).project.is_empty();
        Scope::ALL
            .into_iter()
            .filter(|scope| *scope == Scope::Global || has_project)
            .filter_map(|scope| {
                let mut rows = files
                    .iter()
                    .filter(|file| file.scope == scope)
                    .map(|file| self.render_instruction(file, window, cx))
                    .collect::<Vec<_>>();
                if rows.is_empty() {
                    if self.is_searching(cx) {
                        return None;
                    }
                    rows.push(self.render_empty_row(
                        "No agent keeps instructions in your home directory yet. An agent that \
                         supports them creates its folder there when it first runs.",
                        None,
                    ));
                }
                Some(
                    self.render_group(scope.label(), None, rows, cx)
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn render_instruction(
        &self,
        file: &InstructionFile,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row = RowId::Instruction(file.path.clone());
        let name = match file.scope {
            Scope::Project => file.name.clone(),
            Scope::Global => format!("~/{}", file.name).into(),
        };
        let subtitle: SharedString = match &file.contents {
            Some(contents) => match (&contents.link_target, &contents.summary) {
                (Some(target), _) => format!("Link to {}", target.display()).into(),
                (None, Some(summary)) => summary.clone(),
                (None, None) => "This file is empty.".into(),
            },
            None if file.name == SHARED_FILE => {
                "Not created yet. Tell agents how to build and test this project, and what to \
                 leave alone."
                    .into()
            }
            None => "Not created yet.".into(),
        };
        let exists = file.contents.is_some();
        let content = self.render_title(
            Icon::new(IconName::FileTextOutlined)
                .size(IconSize::Small)
                .color(if exists {
                    Color::Muted
                } else {
                    Color::Disabled
                }),
            self.render_name(
                &row,
                name,
                if exists { Color::Default } else { Color::Muted },
            ),
            Some(
                Label::new(subtitle)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .line_clamp(if exists { 1 } else { 2 })
                    .into_any_element(),
            ),
        );
        let controls = match &file.contents {
            Some(contents) => h_flex()
                .gap_1p5()
                .child(
                    Label::new(match contents.lines {
                        1 => "1 line".to_string(),
                        lines => format!("{lines} lines"),
                    })
                    .size(LabelSize::Small)
                    .color(Color::Muted),
                )
                .child(self.render_menu_button(&row, cx)),
            None => h_flex().child(
                Button::new(row.element_id("create"), "Create")
                    .style(ButtonStyle::Outlined)
                    .label_size(LabelSize::Small)
                    .tooltip(Tooltip::text("Create the File and Open It"))
                    .on_click(cx.listener({
                        let path = file.path.clone();
                        move |this, _, window, cx| {
                            this.open_or_create_instructions(path.clone(), window, cx)
                        }
                    })),
            ),
        };
        self.render_row(row, content, controls, None, window, cx)
    }

    pub(crate) fn instruction_menu(
        &self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        let row = RowId::Instruction(path.to_path_buf());
        let exists = self
            .context
            .read(cx)
            .instructions()
            .iter()
            .any(|file| file.path == path && file.contents.is_some());
        let open = self.menu_handler(&row, cx, {
            let path = path.to_path_buf();
            move |this, window, cx| this.open_or_create_instructions(path.clone(), window, cx)
        });
        let (revealed, copied) = (path.to_path_buf(), path.to_string_lossy().into_owned());
        let focus_handle = self.list_focus.clone();
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            menu.context(focus_handle)
                .entry(
                    if exists { "Open" } else { "Create" },
                    Some(Box::new(menu::Confirm)),
                    open,
                )
                .when(exists, |menu| {
                    menu.entry(
                        ui::utils::reveal_in_file_manager_label(false),
                        None,
                        move |_, cx| cx.reveal_path(&revealed),
                    )
                })
                .entry("Copy Path", None, move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                })
        }))
    }

    pub(crate) fn open_or_create_instructions(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fs = self.project.read(cx).fs().clone();
        let roots = self.context.read(cx).roots(cx);
        let is_in_project = roots.project.iter().any(|root| path.starts_with(root));
        let template = if is_in_project {
            PROJECT_TEMPLATE
        } else {
            GLOBAL_TEMPLATE
        };
        let created = cx.background_spawn({
            let path = path.clone();
            async move {
                if fs.is_file(&path).await {
                    return Ok(false);
                }
                if let Some(parent) = path.parent() {
                    fs.create_dir(parent).await?;
                }
                fs.write(&path, template.as_bytes()).await?;
                anyhow::Ok(true)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let created = created.await;
            this.update_in(cx, |this, window, cx| match created {
                Ok(is_new) => {
                    if is_new {
                        this.context.update(cx, |context, cx| context.rescan(cx));
                    }
                    this.open_file(path, window, cx);
                }
                Err(error) => {
                    let roots = this.context.read(cx).roots(cx);
                    let message = format!("Could not create {}", display_path(&path, &roots));
                    this.show_error(error.context(message), cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
