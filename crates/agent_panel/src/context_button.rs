//! The button that sums up what the agent has to work with: MCP servers, skills and instructions.

use crate::NewSession;
use acp_thread::AcpThread;
use agent_manager::{AgentContext, Scope, Server, ServerState, state_label, status_dot};
use agent_servers::AcpConnection;
use collections::HashSet;
use flycode_actions::agent_manager::{Open, Section};
use gpui::{Anchor, Context, Entity, SharedString, WeakEntity, Window, px};
use project::{AgentId, Project};
use std::{path::PathBuf, rc::Rc};
use ui::{ButtonLike, ContextMenu, ContextMenuEntry, PopoverMenu, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{OpenOptions, OpenVisible, Workspace};

/// How many skills the menu lists. The agent manager has all of them.
const MAX_SKILLS: usize = 8;
const MENU_WIDTH: Pixels = px(280.);

pub(crate) struct ContextButton {
    context: Entity<AgentContext>,
    agent: AgentId,
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    /// Whether the agent accepts servers that are reached by URL.
    supports_http: bool,
    /// The servers when the session started, which are the ones it keeps.
    servers_at_start: Vec<Server>,
}

/// Something in the menu that opens a file.
struct FileEntry {
    name: SharedString,
    path: PathBuf,
}

impl ContextButton {
    pub(crate) fn new(
        thread: &Entity<AcpThread>,
        project: &Entity<Project>,
        workspace: &WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let context = AgentContext::for_project(project, cx);
        cx.observe(&context, |_, _, cx| cx.notify()).detach();
        let connection = thread.read(cx).connection().clone();
        let agent = connection.agent_id();
        let supports_http = connection
            .downcast::<AcpConnection>()
            .is_none_or(|connection| connection.supports_http_mcp_servers());
        Self {
            servers_at_start: context.read(cx).passed_servers(cx),
            context,
            agent,
            project: project.clone(),
            workspace: workspace.clone(),
            supports_http,
        }
    }

    fn reaches_agent(&self, server: &Server) -> bool {
        self.supports_http || !server.is_http()
    }

    /// The skills that the agent of the session can use, where the ones of the project come first.
    fn skills(&self, cx: &App) -> Vec<FileEntry> {
        let mut names = HashSet::default();
        self.context
            .read(cx)
            .skills()
            .iter()
            .filter(|skill| {
                skill.is_usable() && skill.is_for(&self.agent) && names.insert(skill.name.clone())
            })
            .map(|skill| FileEntry {
                name: skill.name.clone(),
                path: skill.file(),
            })
            .collect()
    }

    fn instructions(&self, cx: &App) -> Vec<FileEntry> {
        self.context
            .read(cx)
            .instructions()
            .iter()
            .filter(|file| file.contents.is_some() && file.is_for(&self.agent))
            .map(|file| FileEntry {
                name: match file.scope {
                    Scope::Project => file.name.clone(),
                    Scope::Global => format!("~/{}", file.name).into(),
                },
                path: file.path.clone(),
            })
            .collect()
    }

    fn state(&self, server: &Server, cx: &App) -> ServerState {
        server.state(self.context.read(cx), self.project.read(cx), cx)
    }

    fn build_menu(&self, mut menu: ContextMenu, cx: &App) -> ContextMenu {
        let servers = self.context.read(cx).passed_servers(cx);
        if servers != self.servers_at_start {
            menu = menu
                .item(
                    ContextMenuEntry::new("Start New Session to Apply Changes")
                        .icon(IconName::Info)
                        .icon_color(Color::Info)
                        .action(Box::new(NewSession)),
                )
                .separator();
        }
        menu = menu.header("MCP Servers");
        if servers.is_empty() {
            menu = menu.item(open_section("Add a Server…", Section::McpServers));
        }
        for server in servers {
            let name = server.key.id.0.to_string();
            let (state, (label, color)) = if self.reaches_agent(&server) {
                let state = self.state(&server, cx);
                let label = state_label(&state);
                (state, label)
            } else {
                let label = ("Not supported by the agent".into(), Color::Muted);
                (ServerState::Off, label)
            };
            menu = menu.custom_entry(
                move |_, cx| {
                    h_flex()
                        .w(MENU_WIDTH)
                        .gap_2()
                        .child(
                            h_flex()
                                .flex_none()
                                .w(IconSize::Small.rems())
                                .justify_center()
                                .child(status_dot(&state, cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Label::new(name.clone()).truncate()),
                        )
                        .child(
                            Label::new(label.clone())
                                .size(LabelSize::Small)
                                .color(color)
                                .single_line(),
                        )
                        .into_any_element()
                },
                |window, cx| open(Section::McpServers, window, cx),
            );
        }
        if self.context.read(cx).is_local() {
            menu = menu.separator().header("Skills");
            let skills = self.skills(cx);
            if skills.is_empty() {
                menu = menu.item(open_section("Add a Skill…", Section::Skills));
            }
            let hidden = skills.len().saturating_sub(MAX_SKILLS);
            for skill in skills.into_iter().take(MAX_SKILLS) {
                menu = self.with_file(menu, skill, IconName::Book);
            }
            if hidden > 0 {
                menu = menu.item(open_section(format!("{hidden} More…"), Section::Skills));
            }
            menu = menu.separator().header("Instructions");
            let instructions = self.instructions(cx);
            if instructions.is_empty() {
                menu = menu.item(open_section("Add Instructions…", Section::Instructions));
            }
            for file in instructions {
                menu = self.with_file(menu, file, IconName::FileTextOutlined);
            }
        }
        menu.separator()
            .action("Manage…", Box::new(Open::default()))
    }

    fn with_file(&self, menu: ContextMenu, entry: FileEntry, icon: IconName) -> ContextMenu {
        let workspace = self.workspace.clone();
        let FileEntry { name, path } = entry;
        menu.custom_entry(
            move |_, _| {
                h_flex()
                    .w(MENU_WIDTH)
                    .gap_2()
                    .child(Icon::new(icon).size(IconSize::Small).color(Color::Muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(name.clone()).truncate()),
                    )
                    .into_any_element()
            },
            move |window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        let options = OpenOptions {
                            visible: Some(OpenVisible::None),
                            ..Default::default()
                        };
                        workspace
                            .open_abs_path(path.clone(), options, window, cx)
                            .detach();
                    })
                    .log_err();
            },
        )
    }
}

fn open(section: Section, window: &mut Window, cx: &mut App) {
    let action = Open {
        section: Some(section),
    };
    window.dispatch_action(Box::new(action), cx);
}

fn open_section(label: impl Into<SharedString>, section: Section) -> ContextMenuEntry {
    ContextMenuEntry::new(label).handler(move |window, cx| open(section, window, cx))
}

fn summary(servers: usize, skills: usize) -> Option<SharedString> {
    let mut parts = Vec::new();
    if servers > 0 {
        parts.push(format!("{servers} MCP"));
    }
    match skills {
        0 => {}
        1 => parts.push("1 skill".to_string()),
        _ => parts.push(format!("{skills} skills")),
    }
    (!parts.is_empty()).then(|| parts.join(" · ").into())
}

impl Render for ContextButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let servers = self
            .context
            .read(cx)
            .passed_servers(cx)
            .into_iter()
            .filter(|server| self.reaches_agent(server))
            .collect::<Vec<_>>();
        let needs_attention = servers
            .iter()
            .any(|server| self.state(server, cx).needs_attention());
        let label = summary(servers.len(), self.skills(cx).len());
        let (icon, color, tooltip) = if needs_attention {
            (
                IconName::Warning,
                Color::Warning,
                "An MCP Server Needs Your Attention",
            )
        } else if label.is_some() {
            (
                IconName::ToolHammer,
                Color::Muted,
                "What the Agent Has to Work With",
            )
        } else {
            (
                IconName::ToolHammer,
                Color::Muted,
                "Add MCP Servers and Skills",
            )
        };
        let this = cx.weak_entity();
        let context = self.context.clone();
        PopoverMenu::new("agent-context")
            .anchor(Anchor::BottomLeft)
            .on_open(Rc::new(move |_, cx| {
                context.update(cx, |context, cx| context.rescan(cx));
            }))
            .trigger_with_tooltip(
                ButtonLike::new("agent-context-trigger")
                    .aria_label("Tools and Skills")
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Icon::new(icon)
                                    .size(if label.is_some() {
                                        IconSize::XSmall
                                    } else {
                                        IconSize::Small
                                    })
                                    .color(color),
                            )
                            .children(label.map(|label| {
                                Label::new(label).size(LabelSize::Small).color(Color::Muted)
                            })),
                    ),
                Tooltip::text(tooltip),
            )
            .menu(move |window, cx| {
                let this = this.upgrade()?;
                Some(ContextMenu::build(window, cx, |menu, _, cx| {
                    this.read(cx).build_menu(menu, cx)
                }))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_up_only_what_there_is() {
        assert_eq!(summary(2, 5).as_deref(), Some("2 MCP · 5 skills"));
        assert_eq!(summary(0, 1).as_deref(), Some("1 skill"));
        assert_eq!(summary(1, 0).as_deref(), Some("1 MCP"));
        assert_eq!(summary(0, 0), None);
    }
}
