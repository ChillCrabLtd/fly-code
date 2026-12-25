//! The form that adds a custom agent, or changes how an agent starts.

use crate::{
    RowId,
    form::{Form, FormChrome, FormEvent, KeyValues, TAB_STEP, TextField, field},
    servers,
};
use anyhow::Context as _;
use collections::HashMap;
use fs::Fs;
use gpui::{Context, EventEmitter, FocusHandle, Focusable, Render, Window};
use project::{AgentId, agent_server_store::AllAgentServersSettings};
use settings::{CustomAgentServerSettings, Settings as _};
use ui::prelude::*;

pub(crate) struct AgentForm {
    chrome: FormChrome,
    original: Option<(AgentId, CustomAgentServerSettings)>,
    /// The name and the command, which only custom agents have.
    custom: Option<(TextField, TextField)>,
    env: KeyValues,
    focus_handle: FocusHandle,
}

impl EventEmitter<FormEvent> for AgentForm {}

impl Focusable for AgentForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.custom {
            Some((name, _)) => name.editor.focus_handle(cx),
            None => self.focus_handle.clone(),
        }
    }
}

impl AgentForm {
    pub fn new(
        original: Option<(AgentId, CustomAgentServerSettings)>,
        display_name: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut custom_text = Some((String::new(), String::new()));
        let mut env_values = HashMap::default();
        if let Some((id, settings)) = &original {
            match settings {
                CustomAgentServerSettings::Custom {
                    path, args, env, ..
                } => {
                    let command = servers::command_line(&path.to_string_lossy(), args);
                    custom_text = Some((id.to_string(), command));
                    env_values = env.clone();
                }
                CustomAgentServerSettings::Registry { env, .. } => {
                    custom_text = None;
                    env_values = env.clone();
                }
            }
        }
        let description = match &original {
            Some(_) => "Changes apply when the agent starts the next time.",
            None => "Saved in your own settings. It appears in the agent panel of every project.",
        };
        let (title, save_label) = match (&original, display_name) {
            (Some((id, _)), name) => (
                format!("Edit “{}”", name.unwrap_or_else(|| id.0.clone())),
                "Save",
            ),
            (None, _) => ("Add Custom Agent".to_string(), "Add Agent"),
        };
        Self {
            chrome: FormChrome::new(title, description, "Agents", save_label, cx),
            original,
            custom: custom_text.map(|(name, command)| {
                (
                    TextField::new("My Agent", &name, window, cx),
                    TextField::new("my-agent --acp", &command, window, cx),
                )
            }),
            env: KeyValues::new("add-env", "Add Variable", "NAME", env_values, window, cx),
            focus_handle: cx.focus_handle(),
        }
    }
}

/// Changes the name, the command and the environment, and keeps every other setting.
fn apply(
    settings: Option<CustomAgentServerSettings>,
    command: Option<(String, Vec<String>)>,
    new_env: HashMap<String, String>,
) -> Option<CustomAgentServerSettings> {
    match (settings, command) {
        (Some(mut settings), command) => {
            match &mut settings {
                CustomAgentServerSettings::Custom {
                    path, args, env, ..
                } => {
                    if let Some((new_path, new_args)) = command {
                        *path = new_path.into();
                        *args = new_args;
                    }
                    *env = new_env;
                }
                CustomAgentServerSettings::Registry { env, .. } => *env = new_env,
            }
            Some(settings)
        }
        (None, Some((path, args))) => Some(CustomAgentServerSettings::Custom {
            path: path.into(),
            args,
            env: new_env,
            default_mode: None,
            default_config_options: HashMap::default(),
            favorite_config_option_values: HashMap::default(),
        }),
        (None, None) => None,
    }
}

impl Form for AgentForm {
    fn chrome(&self) -> &FormChrome {
        &self.chrome
    }

    fn chrome_mut(&mut self) -> &mut FormChrome {
        &mut self.chrome
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut is_valid = true;
        let original = self.original.as_ref().map(|(id, _)| id.clone());
        let mut id = original.clone();
        let mut command = None;
        if let Some((name_field, command_field)) = &mut self.custom {
            let name = name_field.text(cx);
            let is_unchanged = original.as_ref().is_some_and(|id| id.as_ref() == name);
            let checked = if name.is_empty() {
                Err("Enter a name.".into())
            } else if !is_unchanged && AllAgentServersSettings::get_global(cx).contains_key(&name) {
                Err(format!("An agent named “{name}” already exists.").into())
            } else {
                Ok(name)
            };
            id = name_field
                .accept(checked, &mut is_valid, window, cx)
                .map(AgentId::new);
            let parsed = servers::parse_command_line(&command_field.text(cx));
            command = command_field.accept(parsed, &mut is_valid, window, cx);
        }
        let env = self.env.values(&mut is_valid, window, cx);
        let Some(id) = id.filter(|_| is_valid) else {
            cx.notify();
            return;
        };
        let row = RowId::Agent(id.clone());
        let saved = settings::update_settings_file_with_completion(
            <dyn Fs>::global(cx),
            cx,
            move |settings, _| {
                let agents = settings.agent_servers.get_or_insert_default();
                let old_name = original.as_ref().unwrap_or(&id);
                let old_settings = agents.remove(old_name.as_ref());
                if let Some(settings) = apply(old_settings, command, env) {
                    agents.insert(id.to_string(), settings);
                }
            },
        );
        let saved =
            cx.background_spawn(async move { saved.await.context("The settings were not saved")? });
        self.finish(saved, row, cx);
    }
}

impl Render for AgentForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fields = v_flex()
            .w_full()
            .gap_4()
            .track_focus(&self.focus_handle)
            .when_some(self.custom.as_ref(), |this, (name, command)| {
                this.child(field("Name", None, name.render(0, window, cx)))
                    .child(field(
                    "Command",
                    Some(
                        "The program that speaks the Agent Client Protocol, with its arguments."
                            .into(),
                    ),
                    command.render(TAB_STEP, window, cx),
                ))
            })
            .child(field(
                "Environment Variables",
                Some("For example an API key that the agent needs.".into()),
                self.env
                    .render(2 * TAB_STEP, |this: &mut Self| &mut this.env, window, cx),
            ));
        self.chrome.render(fields, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_settings_that_the_form_does_not_show() {
        let original = CustomAgentServerSettings::Custom {
            path: "old".into(),
            args: vec!["a".into()],
            env: HashMap::default(),
            default_mode: Some("ask".into()),
            default_config_options: HashMap::default(),
            favorite_config_option_values: HashMap::default(),
        };
        let command = Some(("new".to_string(), vec!["b".to_string()]));
        let changed = apply(Some(original), command, HashMap::default());
        let Some(CustomAgentServerSettings::Custom {
            path,
            args,
            default_mode,
            ..
        }) = changed
        else {
            panic!("a custom agent stays one");
        };
        assert_eq!(path, std::path::Path::new("new"));
        assert_eq!(args, ["b"]);
        assert_eq!(default_mode.as_deref(), Some("ask"));
    }
}
