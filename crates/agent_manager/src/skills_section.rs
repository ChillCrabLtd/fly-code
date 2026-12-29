//! The page with the skills of the project and of the user.

use crate::{
    AgentManager, Problem, RowId, Scope, Skill, display_path,
    skills::{self, SKILLS_DIR},
};
use flycode_actions::agent_manager::Remove;
use fs::RemoveOptions;
use gpui::{ClipboardItem, Context, Entity, Window};
use std::path::{Path, PathBuf};
use ui::{ContextMenu, Tooltip, prelude::*};

impl AgentManager {
    pub(crate) fn visible_skills<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Skill> {
        self.context.read(cx).skills().iter().filter(|skill| {
            self.matches(
                &[
                    &skill.name,
                    skill.description.as_deref().unwrap_or_default(),
                    &skill.folder.to_string_lossy(),
                ],
                cx,
            )
        })
    }

    fn skill(&self, folder: &Path, cx: &App) -> Option<Skill> {
        self.context
            .read(cx)
            .skills()
            .iter()
            .find(|skill| skill.folder == folder)
            .cloned()
    }

    pub(crate) fn render_skills(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !self.context.read(cx).is_local() {
            return vec![self.render_remote_message("skills").into_any_element()];
        }
        if !self.context.read(cx).has_scanned() {
            return Vec::new();
        }
        let roots = self.context.read(cx).roots(cx);
        let skills = self.visible_skills(cx).cloned().collect::<Vec<_>>();
        Scope::ALL
            .into_iter()
            .filter(|scope| *scope == Scope::Global || !roots.project.is_empty())
            .filter_map(|scope| {
                let mut rows = skills
                    .iter()
                    .filter(|skill| skill.scope == scope)
                    .map(|skill| self.render_skill(skill, window, cx))
                    .collect::<Vec<_>>();
                if rows.is_empty() {
                    if self.is_searching(cx) {
                        return None;
                    }
                    let text = match scope {
                        Scope::Project => format!(
                            "No skills yet. A skill in {SKILLS_DIR} is shared with everyone who \
                             works on this project."
                        ),
                        Scope::Global => format!(
                            "No skills yet. A skill in ~/{SKILLS_DIR} works in every project, \
                             with agents that read this folder."
                        ),
                    };
                    rows.push(self.render_empty_row(text, None));
                }
                Some(
                    self.render_group(scope.label(), None, rows, cx)
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn render_skill(&self, skill: &Skill, window: &Window, cx: &Context<Self>) -> AnyElement {
        let row = RowId::Skill(skill.folder.clone());
        let roots = self.context.read(cx).roots(cx);
        let location = skill
            .source
            .clone()
            .or_else(|| Some(display_path(skill.locations.first()?, &roots)))
            .unwrap_or_default();
        let (icon, color) = if skill.is_usable() {
            (IconName::Book, Color::Muted)
        } else {
            (IconName::Warning, Color::Warning)
        };
        let mut notes = skill
            .problems
            .iter()
            .map(|problem| match problem {
                Problem::Error(text) => (text.clone(), Color::Warning),
                Problem::Warning(text) => (text.clone(), Color::Muted),
            })
            .collect::<Vec<_>>();
        if !skill.same_name.is_empty() {
            let folders = skill
                .same_name
                .iter()
                .map(|folder| display_path(folder, &roots).to_string())
                .collect::<Vec<_>>()
                .join(" and ");
            notes.push((
                format!("Same name as {folders}. The agent decides which one it uses.").into(),
                Color::Muted,
            ));
        }
        let subtitle = v_flex()
            .w_full()
            .min_w_0()
            .gap_0p5()
            .children(skill.description.clone().map(|description| {
                Label::new(description)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .line_clamp(2)
            }))
            .children(notes.into_iter().map(|(text, color)| {
                Label::new(text)
                    .size(LabelSize::Small)
                    .color(color)
                    .when(color == Color::Muted, |this| this.italic())
            }))
            .when(self.is_compact, |this| {
                this.child(
                    Label::new(location.clone())
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder)
                        .buffer_font(cx)
                        .truncate(),
                )
            });
        let other_locations = skill.locations.len().saturating_sub(1);
        let content = self.render_title(
            Icon::new(icon).size(IconSize::Small).color(color),
            self.render_name(&row, skill.name.clone(), Color::Default),
            Some(subtitle.into_any_element()),
        );
        let controls = h_flex()
            .gap_1p5()
            .when(!self.is_compact, |this| {
                let tooltip = skill
                    .locations
                    .iter()
                    .map(|location| display_path(location, &roots).to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                this.child(
                    h_flex()
                        .id(row.element_id("location"))
                        .gap_1()
                        .child(
                            Label::new(location)
                                .size(LabelSize::XSmall)
                                .color(Color::Muted)
                                .buffer_font(cx),
                        )
                        .when(other_locations > 0, |this| {
                            this.child(
                                Label::new(format!("+{other_locations}"))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            )
                        })
                        .when(other_locations > 0 || skill.source.is_some(), |this| {
                            this.tooltip(Tooltip::text(tooltip))
                        }),
                )
            })
            .child(self.render_menu_button(&row, cx));
        self.render_row(row, content, controls, None, window, cx)
    }

    pub(crate) fn skill_menu(
        &self,
        folder: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        let skill = self.skill(folder, cx)?;
        let row = RowId::Skill(folder.to_path_buf());
        let has_file = skill.problems.iter().all(
            |problem| !matches!(problem, Problem::Error(text) if text.contains("no SKILL.md")),
        );
        let file = skill.file();
        let open = self.menu_handler(&row, cx, move |this, window, cx| {
            this.open_file(file.clone(), window, cx)
        });
        let revealed = if has_file {
            skill.file()
        } else {
            skill.folder.clone()
        };
        let other_scope = skill.scope.other();
        let can_copy = self.context.read(cx).roots(cx).first(other_scope).is_some();
        let copy = self.menu_handler(&row, cx, {
            let skill = skill.clone();
            move |this, _, cx| this.copy_skill(skill.clone(), other_scope, cx)
        });
        let delete = self.menu_handler(&row, cx, |this, window, cx| {
            this.remove(&Remove, window, cx);
        });
        let can_delete = skill.source.is_none();
        let path = skill.folder.to_string_lossy().into_owned();
        let focus_handle = self.list_focus.clone();
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            menu.context(focus_handle)
                .when(has_file, |menu| {
                    menu.entry("Open", Some(Box::new(menu::Confirm)), open)
                })
                .entry(
                    ui::utils::reveal_in_file_manager_label(false),
                    None,
                    move |_, cx| cx.reveal_path(&revealed),
                )
                .entry("Copy Path", None, move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                })
                .when(can_copy && has_file, |menu| {
                    menu.separator().entry(
                        match other_scope {
                            Scope::Project => "Copy to This Project",
                            Scope::Global => "Copy to All Projects",
                        },
                        None,
                        copy,
                    )
                })
                .when(can_delete, |menu| {
                    menu.separator()
                        .entry("Move to Trash…", Some(Box::new(Remove)), delete)
                })
        }))
    }

    fn copy_skill(&mut self, skill: Skill, scope: Scope, cx: &mut Context<Self>) {
        let Some(root) = self
            .context
            .read(cx)
            .roots(cx)
            .first(scope)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let fs = self.project.read(cx).fs().clone();
        let name = skill.name.clone();
        let copied = cx.background_spawn(async move {
            skills::copy(fs.as_ref(), &skill, &root).await?;
            Ok(())
        });
        self.run(copied, cx, move |this, cx| {
            this.context.update(cx, |context, cx| context.rescan(cx));
            let place = match scope {
                Scope::Project => format!("{SKILLS_DIR} of this project"),
                Scope::Global => format!("~/{SKILLS_DIR}"),
            };
            this.show_message(format!("Copied “{name}” to {place}"), cx);
        });
    }

    pub(crate) fn delete_skill(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(skill) = self.skill(&folder, cx) else {
            return;
        };
        if skill.source.is_some() {
            return;
        }
        let roots = self.context.read(cx).roots(cx);
        let shown_folder = display_path(&folder, &roots);
        let (message, mut detail) = if skill.is_link {
            (
                format!("Move the link to the skill “{}” to the Trash?", skill.name),
                format!(
                    "Only the link {shown_folder} is moved. The skill itself stays in {}.",
                    display_path(&skill.real_folder, &roots)
                ),
            )
        } else {
            (
                format!("Move the skill “{}” to the Trash?", skill.name),
                format!("The folder {shown_folder} is moved with everything in it."),
            )
        };
        let other_locations = skill
            .locations
            .iter()
            .skip(1)
            .map(|location| display_path(location, &roots).to_string())
            .collect::<Vec<_>>();
        if !other_locations.is_empty() {
            detail.push_str(&format!(
                " It is linked from {}, and stops working there too.",
                other_locations.join(" and ")
            ));
        }
        self.confirm_removal(
            message,
            detail,
            "Move to Trash",
            window,
            cx,
            move |this, _, cx| {
                let fs = this.project.read(cx).fs().clone();
                let trashed = cx.background_spawn(async move {
                    let options = RemoveOptions {
                        recursive: true,
                        ignore_if_not_exists: true,
                    };
                    fs.trash(&folder, options).await?;
                    Ok(())
                });
                this.run(trashed, cx, |this, cx| {
                    this.selected = None;
                    this.context.update(cx, |context, cx| context.rescan(cx));
                });
            },
        );
    }
}
