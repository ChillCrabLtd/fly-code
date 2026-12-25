//! The form that adds or changes an MCP server.

use crate::{
    RowId, Scope,
    form::{self, Form, FormChrome, FormEvent, KeyValues, TAB_STEP, TextField, field},
    servers::{self, Server, ServerKey, SettingsTarget},
};
use context_server::ContextServerId;
use gpui::{Context, Entity, EventEmitter, FocusHandle, Focusable, Render, Task, Window};
use project::Project;
use settings::{ContextServerCommand, ContextServerSettingsContent, OAuthClientSettings};
use ui::{Switch, ToggleButtonSimple, ToggleState, prelude::*};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transport {
    Command,
    Url,
}

pub(crate) struct ServerForm {
    chrome: FormChrome,
    project: Entity<Project>,
    original: Option<Server>,
    transport: Transport,
    scope: Scope,
    /// Whether the command runs on the host of a remote project.
    runs_on_host: bool,
    name: TextField,
    command: TextField,
    env: KeyValues,
    url: TextField,
    headers: KeyValues,
    client_id: TextField,
    client_secret: TextField,
    timeout: TextField,
}

impl EventEmitter<FormEvent> for ServerForm {}

impl Focusable for ServerForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.editor.focus_handle(cx)
    }
}

impl ServerForm {
    pub fn new(
        project: Entity<Project>,
        original: Option<Server>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut transport = Transport::Command;
        let mut runs_on_host = project.read(cx).is_remote();
        let mut command_text = String::new();
        let mut env_values = Vec::new();
        let mut url_text = String::new();
        let mut header_values = Vec::new();
        let mut oauth_settings = None;
        let mut timeout_seconds = None;
        match original.as_ref().map(|server| &server.settings) {
            Some(ContextServerSettingsContent::Stdio {
                remote, command, ..
            }) => {
                runs_on_host = *remote;
                command_text =
                    servers::command_line(&command.path.to_string_lossy(), &command.args);
                env_values.extend(command.env.clone().into_iter().flatten());
                timeout_seconds = command.timeout;
            }
            Some(ContextServerSettingsContent::Http {
                url,
                headers,
                timeout,
                oauth,
                ..
            }) => {
                transport = Transport::Url;
                url_text = url.clone();
                header_values.extend(headers.clone());
                timeout_seconds = *timeout;
                oauth_settings = oauth.clone();
            }
            None => {}
        }
        let has_project = SettingsTarget::for_scope(Scope::Project, &project, cx).is_some();
        let scope = match &original {
            Some(server) => server.key.target.scope(),
            None if has_project => Scope::Project,
            None => Scope::Global,
        };
        let (title, save_label) = match &original {
            Some(server) => (format!("Edit “{}”", server.key.id), "Save"),
            None => ("Add MCP Server".to_string(), "Add Server"),
        };
        let name = original
            .as_ref()
            .map(|server| server.key.id.0.to_string())
            .unwrap_or_default();
        let timeout = timeout_seconds
            .map(|seconds| seconds.to_string())
            .unwrap_or_default();
        let (client_id, client_secret) = oauth_settings
            .map(|oauth| (oauth.client_id, oauth.client_secret.unwrap_or_default()))
            .unwrap_or_default();
        Self {
            chrome: FormChrome::new(
                title,
                "Agents get the server when their next session starts.",
                "MCP Servers",
                save_label,
                cx,
            ),
            project,
            original,
            transport,
            scope,
            runs_on_host,
            name: TextField::new("my-server", &name, window, cx),
            command: TextField::new("npx -y my-mcp-server --option", &command_text, window, cx),
            env: KeyValues::new("add-env", "Add Variable", "NAME", env_values, window, cx),
            url: TextField::new("https://example.com/mcp", &url_text, window, cx),
            headers: KeyValues::new(
                "add-header",
                "Add Header",
                "Authorization",
                header_values,
                window,
                cx,
            ),
            client_id: TextField::new("Client ID", &client_id, window, cx),
            client_secret: TextField::new("Client secret", &client_secret, window, cx)
                .secret(true, cx),
            timeout: TextField::new("60", &timeout, window, cx),
        }
    }

    fn read_settings(
        &mut self,
        is_valid: &mut bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ContextServerSettingsContent> {
        let enabled = self.original.as_ref().is_none_or(Server::is_enabled);
        match self.transport {
            Transport::Command => {
                let command = servers::parse_command_line(&self.command.text(cx));
                let command = self.command.accept(command, is_valid, window, cx);
                let env = self.env.values(is_valid, window, cx);
                let timeout = self.read_timeout(is_valid, window, cx);
                let (path, args) = command?;
                Some(ContextServerSettingsContent::Stdio {
                    enabled,
                    remote: self.runs_on_host,
                    command: ContextServerCommand {
                        path: path.into(),
                        args,
                        env: (!env.is_empty()).then_some(env),
                        timeout: timeout?,
                    },
                })
            }
            Transport::Url => {
                let url = parse_url(self.url.text(cx));
                let url = self.url.accept(url, is_valid, window, cx);
                let headers = self.headers.values(is_valid, window, cx);
                let client_id = self.client_id.text(cx);
                let client_secret = self.client_secret.text(cx);
                let has_client = !client_id.is_empty() || client_secret.is_empty();
                self.client_id.accept(
                    has_client
                        .then_some(())
                        .ok_or("Enter the client ID that the secret belongs to.".into()),
                    is_valid,
                    window,
                    cx,
                );
                let timeout = self.read_timeout(is_valid, window, cx);
                Some(ContextServerSettingsContent::Http {
                    enabled,
                    url: url?,
                    headers,
                    timeout: timeout?,
                    oauth: (!client_id.is_empty()).then_some(OAuthClientSettings {
                        client_id,
                        client_secret: (!client_secret.is_empty()).then_some(client_secret),
                    }),
                })
            }
        }
    }

    fn read_timeout(
        &mut self,
        is_valid: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Option<u64>> {
        let timeout = parse_timeout(&self.timeout.text(cx));
        self.timeout.accept(timeout, is_valid, window, cx)
    }

    fn check_name(&self, target: SettingsTarget, cx: &App) -> Result<String, SharedString> {
        let name = self.name.text(cx);
        if name.is_empty() {
            return Err("Enter a name.".into());
        }
        let key = ServerKey {
            target,
            id: ContextServerId(name.as_str().into()),
        };
        let is_unchanged = self
            .original
            .as_ref()
            .is_some_and(|server| server.key == key);
        let is_taken = servers::configured(&self.project, cx)
            .iter()
            .any(|server| server.key == key);
        if is_taken && !is_unchanged {
            return Err(format!("“{name}” already exists in the same place.").into());
        }
        Ok(name)
    }
}

fn parse_url(text: String) -> Result<String, SharedString> {
    if text.is_empty() {
        return Err("Enter the address of the server.".into());
    }
    match url::Url::parse(&text) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(text),
        Ok(_) => Err("The address must start with https:// or http://.".into()),
        Err(error) => Err(format!("This is not a valid address: {error}.").into()),
    }
}

fn parse_timeout(text: &str) -> Result<Option<u64>, SharedString> {
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<u64>() {
        Ok(seconds) if seconds > 0 => Ok(Some(seconds)),
        _ => Err("Enter a whole number of seconds.".into()),
    }
}

impl Form for ServerForm {
    fn chrome(&self) -> &FormChrome {
        &self.chrome
    }

    fn chrome_mut(&mut self) -> &mut FormChrome {
        &mut self.chrome
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = SettingsTarget::for_scope(self.scope, &self.project, cx) else {
            self.fail("Open a folder to save the server in its settings.", cx);
            return;
        };
        let mut is_valid = true;
        let name = self.check_name(target, cx);
        let name = self.name.accept(name, &mut is_valid, window, cx);
        let settings = self.read_settings(&mut is_valid, window, cx);
        let (Some(name), Some(settings), true) = (name, settings, is_valid) else {
            cx.notify();
            return;
        };
        let key = ServerKey {
            target,
            id: ContextServerId(name.as_str().into()),
        };
        let original = self
            .original
            .as_ref()
            .map(|server| server.key.clone())
            .filter(|original| *original != key);
        let renamed_from = original
            .as_ref()
            .filter(|original| original.target == target)
            .map(|original| original.id.0.clone());
        let saved = servers::update(
            target,
            &self.project,
            move |servers| {
                if let Some(old_name) = renamed_from {
                    servers.remove(&old_name);
                }
                servers.insert(name.into(), settings);
            },
            cx,
        );
        let moved_from = original.filter(|original| original.target != target);
        let project = self.project.clone();
        let saved: Task<anyhow::Result<()>> = cx.spawn(async move |_, cx| {
            saved.await?;
            if let Some(original) = moved_from {
                cx.update(|cx| servers::remove(&original, &project, cx))
                    .await?;
            }
            Ok(())
        });
        self.finish(saved, RowId::Server(key), cx);
    }
}

impl Render for ServerForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let transports =
            [(Transport::Command, "Command"), (Transport::Url, "URL")].map(|(transport, label)| {
                ToggleButtonSimple::new(
                    label,
                    cx.listener(move |this, _, _, cx| {
                        this.transport = transport;
                        cx.notify();
                    }),
                )
            });
        let has_project = SettingsTarget::for_scope(Scope::Project, &self.project, cx).is_some();
        let is_remote = self.project.read(cx).is_remote();
        let fields = v_flex()
            .w_full()
            .gap_4()
            .child(field(
                "Type",
                Some(match self.transport {
                    Transport::Command => "A program that Fly Code and the agent start.".into(),
                    Transport::Url => "A server that is reached over HTTP. The agent has to \
                                       support this type."
                        .into(),
                }),
                h_flex().child(form::segmented(
                    "server-transport",
                    0,
                    transports,
                    self.transport as usize,
                )),
            ))
            .child(field("Name", None, self.name.render(TAB_STEP, window, cx)))
            .map(|this| match self.transport {
                Transport::Command => this
                    .child(field(
                        "Command",
                        Some(
                            "The program and its arguments, as you type them in a terminal.".into(),
                        ),
                        self.command.render(2 * TAB_STEP, window, cx),
                    ))
                    .when(is_remote, |this| {
                        this.child(
                            Switch::new("runs-on-host", ToggleState::from(self.runs_on_host))
                                .label("Run on the remote host. Agents of this project need it.")
                                .label_size(LabelSize::Small)
                                .tab_index(2 * TAB_STEP + 1)
                                .on_click(cx.listener(|this, state, _, cx| {
                                    this.runs_on_host = *state == ToggleState::Selected;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(field(
                        "Environment Variables",
                        None,
                        self.env
                            .render(3 * TAB_STEP, |this: &mut Self| &mut this.env, window, cx),
                    )),
                Transport::Url => this
                    .child(field(
                        "URL",
                        None,
                        self.url.render(2 * TAB_STEP, window, cx),
                    ))
                    .child(field(
                        "Headers",
                        Some("Sent with every request, for example to authorize it.".into()),
                        self.headers.render(
                            3 * TAB_STEP,
                            |this: &mut Self| &mut this.headers,
                            window,
                            cx,
                        ),
                    ))
                    .child(field(
                        "OAuth Client",
                        Some(
                            "Only for servers that gave you a client of your own. Leave out the \
                             secret to keep it in the keychain instead of the settings."
                                .into(),
                        ),
                        v_flex()
                            .gap_2()
                            .child(self.client_id.render(4 * TAB_STEP, window, cx))
                            .child(self.client_secret.render(5 * TAB_STEP, window, cx)),
                    )),
            })
            .when(has_project, |this| {
                this.child(form::scope_field(
                    self.scope,
                    match self.scope {
                        Scope::Project => {
                            "Saved in .flycode/settings.json of this project, which others may see."
                        }
                        Scope::Global => "Saved in your own settings, for every project.",
                    },
                    |this: &mut Self, scope, _| this.scope = scope,
                    cx,
                ))
            })
            .child(field(
                "Timeout in Seconds",
                Some("How long Fly Code waits for the server when it checks it.".into()),
                self.timeout.render(101 * TAB_STEP, window, cx),
            ));
        self.chrome.render(fields, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_addresses_and_timeouts() {
        assert!(parse_url("https://example.com/mcp".into()).is_ok());
        for url in ["", "example.com", "file:///tmp"] {
            assert!(parse_url(url.into()).is_err(), "{url:?}");
        }
        assert_eq!(parse_timeout(""), Ok(None));
        assert_eq!(parse_timeout("90"), Ok(Some(90)));
        for timeout in ["0", "-5", "1.5", "soon"] {
            assert!(parse_timeout(timeout).is_err(), "{timeout:?}");
        }
    }
}
