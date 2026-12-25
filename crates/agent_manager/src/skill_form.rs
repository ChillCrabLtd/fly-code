//! The form that creates a skill from a template.

use crate::{
    RowId, Scope,
    form::{self, Form, FormChrome, FormEvent, TAB_STEP, TextField, field},
    skills::{self, Roots, SKILLS_DIR},
};
use fs::Fs;
use gpui::{Context, EventEmitter, FocusHandle, Focusable, Render, Window};
use std::sync::Arc;
use ui::prelude::*;

pub(crate) struct SkillForm {
    chrome: FormChrome,
    fs: Arc<dyn Fs>,
    roots: Roots,
    scope: Scope,
    name: TextField,
    description: TextField,
}

impl EventEmitter<FormEvent> for SkillForm {}

impl Focusable for SkillForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.editor.focus_handle(cx)
    }
}

impl SkillForm {
    pub fn new(fs: Arc<dyn Fs>, roots: Roots, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            chrome: FormChrome::new(
                "New Skill",
                "A folder with a SKILL.md that tells an agent how to do a task.",
                "Skills",
                "Create Skill",
                cx,
            ),
            fs,
            scope: if roots.project.is_empty() {
                Scope::Global
            } else {
                Scope::Project
            },
            roots,
            name: TextField::new("release-notes", "", window, cx),
            description: TextField::new(
                "Writes release notes from the commits since the last tag.",
                "",
                window,
                cx,
            ),
        }
    }
}

impl Form for SkillForm {
    fn chrome(&self) -> &FormChrome {
        &self.chrome
    }

    fn chrome_mut(&mut self) -> &mut FormChrome {
        &mut self.chrome
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut is_valid = true;
        let name = self.name.text(cx);
        let checked = skills::check_name(&name);
        self.name.accept(checked, &mut is_valid, window, cx);
        let description = self.description.text(cx);
        let checked = if description.is_empty() {
            Err("Describe when an agent should use the skill.".into())
        } else {
            Ok(())
        };
        self.description.accept(checked, &mut is_valid, window, cx);
        let Some(root) = self.roots.first(self.scope).filter(|_| is_valid) else {
            cx.notify();
            return;
        };
        let (fs, root) = (self.fs.clone(), root.to_path_buf());
        let row = RowId::Skill(root.join(SKILLS_DIR).join(&name));
        let saved = cx.background_spawn(async move {
            skills::create(fs.as_ref(), &root, &name, &description).await?;
            Ok(())
        });
        self.finish(saved, row, cx);
    }
}

impl Render for SkillForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fields = v_flex()
            .w_full()
            .gap_4()
            .child(field(
                "Name",
                Some(
                    "Lowercase letters, digits and hyphens. It is also the name of the folder."
                        .into(),
                ),
                self.name.render(0, window, cx),
            ))
            .child(field(
                "Description",
                Some("Agents read only this to decide when to use the skill.".into()),
                self.description.render(TAB_STEP, window, cx),
            ))
            .when(!self.roots.project.is_empty(), |this| {
                this.child(form::scope_field(
                    self.scope,
                    match self.scope {
                        Scope::Project => format!("Created in {SKILLS_DIR} of this project."),
                        Scope::Global => format!("Created in ~/{SKILLS_DIR}, for every project."),
                    },
                    |this: &mut Self, scope, _| this.scope = scope,
                    cx,
                ))
            });
        self.chrome.render(fields, window, cx)
    }
}
