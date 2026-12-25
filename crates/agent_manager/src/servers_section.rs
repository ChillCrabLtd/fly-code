//! The page with the MCP servers of the project and of the user.

use crate::{
    AgentManager, RowId, Scope, Server, ServerKey, ServerState, SettingsTarget, ToolList, servers,
};
use editor::Editor;
use flycode_actions::agent_manager::{Edit, Remove, Restart, Section, ToggleEnabled};
use gpui::{Action as _, ClipboardItem, Context, Entity, Focusable as _, ReadGlobal as _, Window};
use settings::SettingsStore;
use ui::{
    Chip, CommonAnimationExt as _, ContextMenu, CopyButton, Disclosure, Switch, ToggleState,
    Tooltip, prelude::*,
};
use util::{ResultExt as _, paths::PathExt as _};
use workspace::ToggleWorktreeSecurity;

const DOT_SIZE: Pixels = px(7.);

impl AgentManager {
    pub(crate) fn visible_servers(&self, cx: &App) -> Vec<Server> {
        let context = self.context.read(cx);
        servers::configured(&self.project, cx)
            .into_iter()
            .filter(|server| {
                let transport = server.transport();
                let mut texts = vec![server.key.id.0.as_ref(), transport.as_ref()];
                if let Some(tools) = context.tools(&server.key.id) {
                    texts.extend(tools.tools.iter().map(|tool| tool.name.as_ref()));
                }
                self.matches(&texts, cx)
            })
            .collect()
    }

    fn server_state(&self, server: &Server, cx: &App) -> ServerState {
        server.state(self.context.read(cx), self.project.read(cx), cx)
    }

    pub(crate) fn render_servers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut elements = Vec::new();
        let is_untrusted = servers::has_untrusted_worktree(&self.project, cx);
        if is_untrusted {
            let review = Button::new("review-trust", "Review…")
                .label_size(LabelSize::Small)
                .style(ButtonStyle::Outlined)
                .tooltip(Tooltip::for_action_title(
                    "Review the Trust of This Project",
                    &ToggleWorktreeSecurity,
                ))
                .on_click(|_, window, cx| {
                    window.dispatch_action(ToggleWorktreeSecurity.boxed_clone(), cx);
                });
            elements.push(
                self.render_notice(
                    Icon::new(IconName::Warning).color(Color::Warning),
                    "This project is not trusted yet, so its servers do not run.",
                    [review.into_any_element()],
                    cx,
                )
                .into_any_element(),
            );
        }
        let servers = self.visible_servers(cx);
        let has_servers = !servers::configured(&self.project, cx).is_empty();
        for scope in Scope::ALL {
            let Some(target) = SettingsTarget::for_scope(scope, &self.project, cx) else {
                continue;
            };
            let mut rows = servers
                .iter()
                .filter(|server| server.key.target.scope() == scope)
                .map(|server| self.render_server(server, window, cx))
                .collect::<Vec<_>>();
            let error = SettingsStore::global(cx).error_for_file(target.file());
            if let Some(error) = error {
                rows.insert(0, self.render_settings_error(target, error, cx));
            }
            if rows.is_empty() {
                if self.is_searching(cx) {
                    continue;
                }
                let text = match (scope, has_servers) {
                    (Scope::Project, _) if is_untrusted => {
                        "The servers in the project settings appear here once you trust it."
                    }
                    (Scope::Project, _) => {
                        "No servers. Servers of the project are shared with everyone who works on \
                         it."
                    }
                    (Scope::Global, false) => {
                        "No servers. For example, a server can let agents query a database, read \
                         an issue tracker or control a browser."
                    }
                    (Scope::Global, true) => "No servers. These are available in every project.",
                };
                rows.push(self.render_empty_row(text, None));
            }
            let settings_link = self.render_settings_link(target, cx);
            elements.push(
                self.render_group(scope.label(), Some(settings_link), rows, cx)
                    .into_any_element(),
            );
        }
        elements
    }

    fn render_settings_link(&self, target: SettingsTarget, cx: &Context<Self>) -> AnyElement {
        let label = match target {
            SettingsTarget::User => "settings.json",
            SettingsTarget::Project(_) => ".flycode/settings.json",
        };
        Button::new(("open-settings", target.scope() as usize), label)
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .size(ButtonSize::Compact)
            .tooltip(Tooltip::text("Open the Settings File"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_settings(target, window, cx);
            }))
            .into_any_element()
    }

    fn render_settings_error(
        &self,
        target: SettingsTarget,
        error: String,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.render_empty_row(
            format!("The settings file has an error, so some servers may be missing: {error}"),
            Some(
                Button::new(("fix-settings", target.scope() as usize), "Open File")
                    .label_size(LabelSize::Small)
                    .style(ButtonStyle::Outlined)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_settings(target, window, cx);
                    })),
            ),
        )
    }

    fn render_server(
        &mut self,
        server: &Server,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = server.key.clone();
        let row = RowId::Server(key.clone());
        let state = self.server_state(server, cx);
        let is_expanded = self.expanded.contains(&key);
        let is_active = !matches!(
            state,
            ServerState::Off | ServerState::Overridden | ServerState::NotTrusted
        );
        let can_toggle = !matches!(state, ServerState::Overridden | ServerState::NotTrusted);
        let transport = server.transport();
        let content = self.render_title(
            Disclosure::new(row.element_id("disclosure"), is_expanded).on_click(cx.listener({
                let row = row.clone();
                move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.select(row.clone(), window, cx);
                    this.activate(row.clone(), window, cx);
                }
            })),
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(status_dot(&state, cx))
                .child(self.render_name(
                    &row,
                    key.id.0.to_string().into(),
                    if is_active {
                        Color::Default
                    } else {
                        Color::Muted
                    },
                ))
                .when(!server.reaches_agents(self.project.read(cx)), |this| {
                    this.child(
                        Chip::new("Not passed to agents")
                            .label_color(Color::Muted)
                            .tooltip(Tooltip::text(
                                "It runs on this computer, but the agents of this \
                                         project run on the remote host. Edit it to run it there.",
                            )),
                    )
                }),
            Some(
                Label::new(transport)
                    .size(LabelSize::XSmall)
                    .color(Color::Muted)
                    .buffer_font(cx)
                    .truncate()
                    .into_any_element(),
            ),
        );
        let controls = h_flex()
            .gap_1p5()
            .children(self.render_server_state(&state))
            .when(state == ServerState::NeedsSignIn, |this| {
                this.child(self.render_sign_in_button(&key, cx))
            })
            .child(
                div()
                    .id(row.element_id("enabled-tooltip"))
                    .when(can_toggle, |this| {
                        this.tooltip(Tooltip::for_action_title_in(
                            if server.is_enabled() {
                                "Turn Off"
                            } else {
                                "Turn On"
                            },
                            &ToggleEnabled,
                            &self.list_focus,
                        ))
                    })
                    .child(
                        Switch::new(
                            row.element_id("enabled"),
                            ToggleState::from(server.is_enabled()),
                        )
                        .disabled(!can_toggle)
                        .tab_index(0isize)
                        .aria_label(format!("Enable {}", key.id))
                        .on_click(cx.listener({
                            let key = key.clone();
                            move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_server(&key, cx);
                            }
                        })),
                    ),
            )
            .child(self.render_menu_button(&row, cx));
        let details = is_expanded.then(|| self.render_server_details(server, &state, window, cx));
        self.render_row(row, content, controls, details, window, cx)
    }

    /// What the server is doing. A narrow tab has no room for what other controls show.
    fn render_server_state(&self, state: &ServerState) -> Option<AnyElement> {
        if self.is_compact && matches!(state, ServerState::Off | ServerState::NeedsSignIn) {
            return None;
        }
        let (text, color) = state_label(state);
        Some(
            Label::new(text)
                .size(LabelSize::Small)
                .color(color)
                .single_line()
                .into_any_element(),
        )
    }

    fn render_sign_in_button(&self, key: &ServerKey, cx: &Context<Self>) -> Button {
        let id = key.id.clone();
        Button::new(RowId::Server(key.clone()).element_id("sign-in"), "Sign In")
            .label_size(LabelSize::Small)
            .style(ButtonStyle::Outlined)
            .tooltip(Tooltip::text("Sign In with the Browser"))
            .on_click(cx.listener(move |this, _, _, cx| {
                let store = this.project.read(cx).context_server_store();
                servers::sign_in(&id, &store, cx);
            }))
    }

    fn render_server_details(
        &mut self,
        server: &Server,
        state: &ServerState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = |text: &'static str| {
            Label::new(text)
                .size(LabelSize::Small)
                .color(Color::Muted)
                .into_any_element()
        };
        let mut parts = Vec::new();
        match state {
            ServerState::Off => parts.push(text("It is off, so agents do not get it.")),
            ServerState::Overridden => parts.push(text(
                "This project defines a server with the same name, and that one is used here.",
            )),
            ServerState::NotTrusted => parts.push(text("Trust this project to start it.")),
            ServerState::Waiting => parts.push(text("It is not running.")),
            ServerState::Starting => parts.push(text("Waiting for the server to answer…")),
            ServerState::Running(None) => parts.push(text("Asking the server for its tools…")),
            ServerState::Running(Some(tools)) => {
                parts.push(self.render_tools(server, tools, cx));
            }
            ServerState::Failed(error) => {
                parts.push(render_error(server, error, cx));
                parts.push(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("retry-server", "Restart")
                                .label_size(LabelSize::Small)
                                .style(ButtonStyle::Outlined)
                                .tooltip(Tooltip::for_action_title_in(
                                    "Restart the Server",
                                    &Restart,
                                    &self.list_focus,
                                ))
                                .on_click(cx.listener({
                                    let key = server.key.clone();
                                    move |this, _, _, cx| this.restart_server(&key, cx)
                                })),
                        )
                        .child(
                            Button::new("edit-server", "Edit…")
                                .label_size(LabelSize::Small)
                                .style(ButtonStyle::Outlined)
                                .tooltip(Tooltip::for_action_title_in(
                                    "Edit the Server",
                                    &Edit,
                                    &self.list_focus,
                                ))
                                .on_click(cx.listener({
                                    let row = RowId::Server(server.key.clone());
                                    move |this, _, window, cx| {
                                        this.selected = Some(row.clone());
                                        this.edit(&Edit, window, cx);
                                    }
                                })),
                        )
                        .into_any_element(),
                );
            }
            ServerState::NeedsClientSecret(error) => {
                if let Some(error) = error {
                    parts.push(render_error(server, error, cx));
                }
                parts.push(self.render_client_secret(server, window, cx));
            }
            ServerState::NeedsSignIn | ServerState::SigningIn => {}
        }
        if matches!(
            state,
            ServerState::NeedsSignIn | ServerState::NeedsClientSecret(_) | ServerState::SigningIn
        ) {
            parts.push(text(
                "The sign-in lets Fly Code check the server and list its tools. An agent connects \
                 by itself and may ask you to sign in too.",
            ));
        }
        v_flex()
            .id(RowId::Server(server.key.clone()).element_id("details"))
            .w_full()
            .min_w_0()
            .pl(rems_from_px(36_f32))
            .pr_2()
            .pb_2()
            .pt_1()
            .gap_2()
            .children(parts)
            .into_any_element()
    }

    fn render_tools(&self, server: &Server, tools: &ToolList, cx: &App) -> AnyElement {
        if let Some(error) = &tools.error {
            return render_error(server, error, cx);
        }
        if tools.tools.is_empty() {
            return Label::new("The server runs, but it offers no tools.")
                .size(LabelSize::Small)
                .color(Color::Muted)
                .into_any_element();
        }
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .children(tools.tools.iter().map(|tool| {
                v_flex()
                    .w_full()
                    .min_w_0()
                    .child(
                        Label::new(tool.name.clone())
                            .size(LabelSize::Small)
                            .buffer_font(cx)
                            .truncate(),
                    )
                    .children(tool.description.clone().map(|description| {
                        Label::new(description)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .line_clamp(2)
                    }))
            }))
            .when(tools.has_more, |this| {
                this.child(
                    Label::new("The server has more tools than are listed here.")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
            })
            .into_any_element()
    }

    fn render_client_secret(
        &mut self,
        server: &Server,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = server.key.clone();
        let editor = self
            .client_secrets
            .entry(key.clone())
            .or_insert_with(|| {
                cx.new(|cx| {
                    let mut editor = Editor::single_line(window, cx);
                    editor.set_placeholder_text("Client secret", window, cx);
                    editor.set_masked(true, cx);
                    editor
                })
            })
            .clone();
        let focus_handle = editor.focus_handle(cx);
        let colors = cx.theme().colors();
        let border = if focus_handle.is_focused(window) {
            colors.border_focused
        } else {
            colors.border
        };
        h_flex()
            .w_full()
            .gap_2()
            .on_action(cx.listener({
                let key = key.clone();
                move |this, _: &menu::Confirm, window, cx| {
                    this.submit_client_secret(&key, window, cx);
                }
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_7()
                    .px_2()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(colors.editor_background)
                    .child(div().flex_1().min_w_0().child(editor)),
            )
            .child(
                Button::new("submit-client-secret", "Sign In")
                    .label_size(LabelSize::Small)
                    .style(ButtonStyle::Outlined)
                    .size(ButtonSize::Medium)
                    .tooltip(Tooltip::text("Keep the Secret in the Keychain and Sign In"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.submit_client_secret(&key, window, cx);
                    })),
            )
            .into_any_element()
    }

    fn submit_client_secret(
        &mut self,
        key: &ServerKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.client_secrets.remove(key) else {
            return;
        };
        let secret = editor.read(cx).text(cx).trim().to_string();
        self.project
            .read(cx)
            .context_server_store()
            .update(cx, |store, cx| {
                store.submit_client_secret(&key.id, secret, cx).log_err();
            });
        self.list_focus.focus(window, cx);
    }

    pub(crate) fn server_menu(
        &self,
        key: &ServerKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ContextMenu>> {
        let server = servers::configured(&self.project, cx)
            .into_iter()
            .find(|server| server.key == *key)?;
        let state = self.server_state(&server, cx);
        let row = RowId::Server(key.clone());
        let can_restart = !matches!(
            state,
            ServerState::Off | ServerState::Overridden | ServerState::NotTrusted
        );
        let can_sign_out = server.can_sign_in()
            && matches!(state, ServerState::Running(_) | ServerState::Failed(_));
        let can_toggle = !matches!(state, ServerState::Overridden | ServerState::NotTrusted);
        let target = key.target;
        let edit = self.menu_handler(&row, cx, |this, window, cx| this.edit(&Edit, window, cx));
        let remove = self.menu_handler(&row, cx, |this, window, cx| {
            this.remove(&Remove, window, cx)
        });
        let restart = self.menu_handler(&row, cx, {
            let key = key.clone();
            move |this, _, cx| this.restart_server(&key, cx)
        });
        let toggle = self.menu_handler(&row, cx, {
            let key = key.clone();
            move |this, _, cx| this.toggle_server(&key, cx)
        });
        let sign_out = self.menu_handler(&row, cx, {
            let id = key.id.clone();
            move |this, _, cx| {
                let store = this.project.read(cx).context_server_store();
                servers::sign_out(&id, &store, cx);
            }
        });
        let open_settings = self.menu_handler(&row, cx, move |this, window, cx| {
            this.open_settings(target, window, cx)
        });
        let error = match state {
            ServerState::Failed(error) => Some(error.to_string()),
            _ => None,
        };
        let is_enabled = server.is_enabled();
        let focus_handle = self.list_focus.clone();
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            menu.context(focus_handle)
                .entry("Edit…", Some(Box::new(Edit)), edit)
                .when(can_restart, |menu| {
                    menu.entry("Restart", Some(Box::new(Restart)), restart)
                })
                .when(can_toggle, |menu| {
                    menu.entry(
                        if is_enabled { "Turn Off" } else { "Turn On" },
                        Some(Box::new(ToggleEnabled)),
                        toggle,
                    )
                })
                .when(can_sign_out, |menu| menu.entry("Sign Out", None, sign_out))
                .when_some(error, |menu, error| {
                    menu.entry("Copy Error", None, move |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(error.clone()));
                    })
                })
                .entry("Open Settings File", None, open_settings)
                .separator()
                .entry("Remove…", Some(Box::new(Remove)), remove)
        }))
    }

    pub(crate) fn toggle_server(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = servers::configured(&self.project, cx)
            .into_iter()
            .find(|server| server.key == *key)
        else {
            return;
        };
        if matches!(
            self.server_state(&server, cx),
            ServerState::Overridden | ServerState::NotTrusted
        ) {
            return;
        }
        let saved = servers::set_enabled(key, !server.is_enabled(), &self.project, cx);
        self.run(saved, cx, |this, cx| {
            this.needs_new_session.insert(Section::McpServers);
            cx.notify();
        });
    }

    pub(crate) fn restart_server(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        let store = self.project.read(cx).context_server_store();
        servers::restart(&key.id, &store, cx);
    }

    pub(crate) fn remove_server(
        &mut self,
        key: ServerKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = key
            .target
            .path(&self.project, cx)
            .map(|path| path.compact().to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut detail = match key.target {
            SettingsTarget::User => {
                format!("It is removed from your settings in {file}, for every project.")
            }
            SettingsTarget::Project(_) => {
                format!("It is removed from {file}, for everyone who works on this project.")
            }
        };
        let replaces_another = servers::configured(&self.project, cx)
            .iter()
            .any(|server| server.key.id == key.id && server.is_overridden && server.key != key);
        if replaces_another {
            detail.push_str(" The server with the same name in your own settings stays.");
        }
        self.confirm_removal(
            format!("Remove the MCP server “{}”?", key.id),
            detail,
            "Remove",
            window,
            cx,
            move |this, _, cx| {
                let removed = servers::remove(&key, &this.project, cx);
                this.run(removed, cx, move |this, cx| {
                    this.expanded.remove(&key);
                    this.selected = None;
                    this.needs_new_session.insert(Section::McpServers);
                    cx.notify();
                });
            },
        );
    }
}

/// Says in one or two words what a server is doing.
pub fn state_label(state: &ServerState) -> (SharedString, Color) {
    match state {
        ServerState::Off => ("Off".into(), Color::Muted),
        ServerState::Overridden => ("Replaced".into(), Color::Muted),
        ServerState::NotTrusted => ("Not trusted".into(), Color::Muted),
        ServerState::Waiting => ("Stopped".into(), Color::Muted),
        ServerState::Starting => ("Starting…".into(), Color::Muted),
        ServerState::Running(None) => ("Running".into(), Color::Muted),
        ServerState::Running(Some(tools)) => match &tools.error {
            Some(_) => ("Tools unavailable".into(), Color::Warning),
            None => (tools.label(), Color::Muted),
        },
        ServerState::Failed(_) => ("Failed".into(), Color::Error),
        ServerState::NeedsSignIn => ("Sign-in needed".into(), Color::Warning),
        ServerState::NeedsClientSecret(_) => ("Secret needed".into(), Color::Warning),
        ServerState::SigningIn => ("Signing in…".into(), Color::Muted),
    }
}

/// Returns a sign that shows at a glance whether the server works.
pub fn status_dot(state: &ServerState, cx: &App) -> AnyElement {
    let status = cx.theme().status();
    let color = match state {
        ServerState::Starting | ServerState::SigningIn => {
            return h_flex()
                .flex_none()
                .size(DOT_SIZE)
                .justify_center()
                .child(
                    Icon::new(IconName::LoadCircle)
                        .size(IconSize::XSmall)
                        .color(Color::Muted)
                        .with_rotate_animation(2),
                )
                .into_any_element();
        }
        ServerState::Running(Some(tools)) if tools.error.is_some() => status.warning,
        ServerState::Running(_) => status.success,
        ServerState::Failed(_) => status.error,
        ServerState::NeedsSignIn | ServerState::NeedsClientSecret(_) => status.warning,
        ServerState::Off
        | ServerState::Overridden
        | ServerState::NotTrusted
        | ServerState::Waiting => {
            return dot()
                .border_1()
                .border_color(cx.theme().colors().icon_muted)
                .into_any_element();
        }
    };
    dot().bg(color).into_any_element()
}

fn dot() -> Div {
    div().flex_none().size(DOT_SIZE).rounded_full()
}

fn render_error(server: &Server, error: &SharedString, cx: &App) -> AnyElement {
    let colors = cx.theme().colors();
    let row = RowId::Server(server.key.clone());
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .p_2()
        .rounded_md()
        .bg(colors.editor_background)
        .border_1()
        .border_color(colors.border_variant)
        .child(
            div()
                .id(row.element_id("error"))
                .flex_1()
                .min_w_0()
                .max_h_40()
                .overflow_y_scroll()
                .child(
                    Label::new(error.clone())
                        .size(LabelSize::Small)
                        .buffer_font(cx),
                ),
        )
        .child(
            CopyButton::new(row.element_id("copy-error"), error.clone())
                .tooltip_label("Copy Error"),
        )
        .into_any_element()
}
