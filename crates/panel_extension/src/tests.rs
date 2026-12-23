use crate::{
    Toggle,
    agent_bridge::{AgentBridge, BridgeEvent},
};
use acp_thread::{AgentConnection, PermissionOptions, StubAgentConnection};
use agent_client_protocol::{v1::schema as acp_v1, v2::schema as acp_v2};
use agent_servers::{AgentServer, AgentServerDelegate};
use collections::HashMap;
use extension::{ExtensionHostProxy, ExtensionPanel, ExtensionPanelProxy as _, PanelManifestEntry};
use gpui::{App, Entity, Task, TestAppContext, VisualTestContext};
use project::{AgentId, FakeFs, Project};
use serde_json::{Value, json};
use std::{any::Any, cell::RefCell, path::Path, rc::Rc, sync::Arc, time::Duration};
use util::path;
use workspace::{AppState, MultiWorkspace, Workspace, dock::DockPosition};

struct StubAgentServer(StubAgentConnection);

impl AgentServer for StubAgentServer {
    fn logo(&self) -> ui::IconName {
        ui::IconName::Terminal
    }

    fn agent_id(&self) -> AgentId {
        AgentId::new("stub")
    }

    fn connect(
        &self,
        _: AgentServerDelegate,
        _: Entity<Project>,
        _: &mut App,
    ) -> Task<anyhow::Result<Rc<dyn AgentConnection>>> {
        Task::ready(Ok(Rc::new(self.0.clone())))
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

fn init_test(cx: &mut TestAppContext) -> Arc<ExtensionHostProxy> {
    cx.update(|cx| {
        let app_state = AppState::test(cx);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        editor::init(cx);
        workspace::init(app_state, cx);
        let proxy = Arc::new(ExtensionHostProxy::new());
        crate::init(proxy.clone(), cx);
        proxy
    })
}

async fn open_workspace<'a>(
    roots: &[&str],
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/project"), json!({ "main.rs": "one\ntwo\nthree\n" }))
        .await;
    fs.insert_tree(path!("/other"), json!({ "secret.txt": "" }))
        .await;
    let project = Project::test(fs, roots.iter().map(Path::new), cx).await;
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = window
        .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
        .unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.run_until_parked();
    (workspace, cx)
}

fn new_bridge(
    workspace: &Entity<Workspace>,
    connection: StubAgentConnection,
    cx: &mut VisualTestContext,
) -> (Entity<AgentBridge>, Rc<RefCell<Vec<Value>>>) {
    let bridge = workspace.update_in(cx, |workspace, window, cx| {
        let project = workspace.project().clone();
        let workspace = cx.weak_entity();
        gpui::AppContext::new(cx, |cx| {
            let agents = vec![AgentId::new("stub"), AgentId::new("missing")];
            let mut bridge = AgentBridge::new(workspace, project, agents, window, cx);
            bridge.set_agent_server_factory(Rc::new(move |agent, _, _| {
                (agent.as_ref() == "stub")
                    .then(|| Rc::new(StubAgentServer(connection.clone())) as Rc<dyn AgentServer>)
            }));
            bridge
        })
    });
    let events = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(&bridge, move |_, event: &BridgeEvent, _| {
            if event.name == "session.updated" {
                events.borrow_mut().push(event.payload.clone());
            }
        })
        .detach();
    });
    (bridge, events)
}

async fn request(
    bridge: &Entity<AgentBridge>,
    method: &str,
    params: Value,
    cx: &mut VisualTestContext,
) -> Result<Value, &'static str> {
    start_request(bridge, method, params, cx)
        .await
        .map_err(|error| error.code)
}

fn start_request(
    bridge: &Entity<AgentBridge>,
    method: &str,
    params: Value,
    cx: &mut VisualTestContext,
) -> Task<crate::agent_bridge::BridgeResult> {
    bridge.update_in(cx, |bridge, window, cx| {
        bridge.handle_request(method, params, window, cx)
    })
}

#[gpui::test]
async fn test_only_available_agents_can_run(cx: &mut TestAppContext) {
    init_test(cx);
    let (workspace, cx) = open_workspace(&[path!("/project")], cx).await;
    let (bridge, _) = new_bridge(&workspace, StubAgentConnection::new(), cx);

    let agents = request(&bridge, "agents.list", json!({}), cx).await;
    assert_eq!(
        agents,
        Ok(json!({ "agents": [{ "id": "stub", "name": "stub" }] }))
    );
    for (agent, code) in [("undeclared", "notAllowed"), ("missing", "notConfigured")] {
        let params = json!({ "agent": agent });
        assert_eq!(
            request(&bridge, "session.create", params, cx).await,
            Err(code)
        );
    }
    assert_eq!(
        request(&bridge, "session.create", json!({}), cx).await,
        Err("invalidParams")
    );
    assert_eq!(
        request(&bridge, "no.such.method", json!({}), cx).await,
        Err("unknownMethod")
    );
}

#[gpui::test]
async fn test_sessions_need_a_folder(cx: &mut TestAppContext) {
    init_test(cx);
    let (workspace, cx) = open_workspace(&[], cx).await;
    let (bridge, _) = new_bridge(&workspace, StubAgentConnection::new(), cx);
    assert_eq!(
        request(&bridge, "session.create", json!({ "agent": "stub" }), cx).await,
        Err("noProject")
    );
}

#[gpui::test]
async fn test_prompt_and_permission(cx: &mut TestAppContext) {
    init_test(cx);
    let (workspace, cx) = open_workspace(&[path!("/project")], cx).await;
    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        acp_v2::ToolCallId::new("edit"),
        PermissionOptions::Flat(vec![
            acp_v2::PermissionOption::new(
                "allow",
                "Allow",
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            acp_v2::PermissionOption::new(
                "reject",
                "Reject",
                acp_v2::PermissionOptionKind::RejectOnce,
            ),
        ]),
    )]));
    connection.set_next_prompt_updates(vec![
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new("Working".into())),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(" on it".into())),
        acp_v1::SessionUpdate::ToolCall(
            acp_v1::ToolCall::new("edit", "Edit main.rs")
                .kind(acp_v1::ToolKind::Edit)
                .content(vec![acp_v1::ToolCallContent::Diff(
                    acp_v1::Diff::new(path!("/project/main.rs"), "one\n2\nthree\n")
                        .old_text("one\ntwo\nthree\n".to_string()),
                )]),
        ),
    ]);
    let (bridge, events) = new_bridge(&workspace, connection, cx);

    let session = request(&bridge, "session.create", json!({ "agent": "stub" }), cx)
        .await
        .unwrap();
    assert_eq!(session["status"], "idle");
    assert_eq!(session["entries"], json!([]));
    let id = session["id"].clone();

    let prompt = start_request(
        &bridge,
        "session.prompt",
        json!({ "session": id, "text": "Change two", "files": [path!("/project/main.rs")] }),
        cx,
    );
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();

    let state = events.borrow().last().cloned().unwrap();
    assert_eq!(state["id"], id);
    assert_eq!(state["status"], "running");
    let streamed = events.borrow().iter().rev().find_map(|state| {
        let entries = state["entries"].as_array()?;
        let message = entries.iter().find(|entry| entry["type"] == "assistant")?;
        message["chunks"][0]["text"].as_str().map(str::to_owned)
    });
    assert_eq!(streamed.as_deref(), Some("Working on it"));
    let permission = state["permissions"][0].clone();
    assert_eq!(permission["title"], "Edit main.rs");
    assert_eq!(permission["toolCallId"], "edit");
    assert_eq!(
        permission["options"],
        json!([
            { "id": "allow", "name": "Allow", "kind": "allow_once" },
            { "id": "reject", "name": "Reject", "kind": "reject_once" },
        ])
    );

    let answer = json!({ "session": id, "permission": permission["id"], "option": "other" });
    assert_eq!(
        request(&bridge, "session.respondToPermission", answer, cx).await,
        Err("failed")
    );
    let answer = json!({ "session": id, "permission": permission["id"], "option": "allow" });
    request(&bridge, "session.respondToPermission", answer, cx)
        .await
        .unwrap();
    assert_eq!(prompt.await.unwrap()["stopReason"], "end_turn");
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    let state = events.borrow().last().cloned().unwrap();
    assert_eq!(state["status"], "idle");
    assert_eq!(state["permissions"], json!([]));

    let sessions = request(&bridge, "session.list", json!({}), cx)
        .await
        .unwrap();
    let entries = sessions["sessions"][0]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["type"], "user");
    let text = entries[0]["text"].as_str().unwrap();
    assert!(text.contains("Change two") && text.contains("main.rs"));
    assert_eq!(entries[1]["type"], "assistant");
    assert_eq!(
        entries[1]["chunks"],
        json!([{ "type": "message", "text": "Working on it" }])
    );
    assert_eq!(entries[2]["type"], "tool");
    let diff = &entries[2]["content"][0];
    assert_eq!(diff["type"], "diff");
    assert_eq!(diff["path"], path!("/project/main.rs"));
    assert!(diff["text"].as_str().unwrap().contains("-two\n+2\n"));

    request(&bridge, "session.close", json!({ "session": id }), cx)
        .await
        .unwrap();
    assert_eq!(
        request(&bridge, "session.cancel", json!({ "session": id }), cx).await,
        Err("unknownSession")
    );
}

#[gpui::test]
async fn test_files_outside_of_the_project_are_refused(cx: &mut TestAppContext) {
    init_test(cx);
    let (workspace, cx) = open_workspace(&[path!("/project")], cx).await;
    let (bridge, _) = new_bridge(&workspace, StubAgentConnection::new(), cx);
    let session = request(&bridge, "session.create", json!({ "agent": "stub" }), cx)
        .await
        .unwrap();

    let secret = path!("/other/secret.txt");
    let params = json!({ "session": session["id"], "text": "Read", "files": [secret] });
    assert_eq!(
        request(&bridge, "session.prompt", params, cx).await,
        Err("failed")
    );
    assert_eq!(
        request(&bridge, "workspace.openFile", json!({ "path": secret }), cx).await,
        Err("failed")
    );

    let params = json!({ "path": path!("/project/main.rs"), "line": 2 });
    request(&bridge, "workspace.openFile", params, cx)
        .await
        .unwrap();
    assert_eq!(
        request(&bridge, "workspace.activeFile", json!({}), cx).await,
        Ok(json!({ "path": path!("/project/main.rs") }))
    );
}

fn panel(id: &str) -> ExtensionPanel {
    ExtensionPanel {
        extension_id: "test".into(),
        panel_id: id.into(),
        manifest: PanelManifestEntry {
            title: format!("Panel {id}"),
            icon: Some("sparkle".into()),
            entry: util::rel_path::rel_path_buf("panel/index.html"),
            agents: Vec::new(),
        },
        extension_dir: path!("/extensions/test").into(),
    }
}

#[gpui::test]
async fn test_workspaces_follow_the_loaded_extensions(cx: &mut TestAppContext) {
    let proxy = init_test(cx);
    cx.update(|cx| proxy.register_panel(panel("a"), cx));
    let (workspace, cx) = open_workspace(&[path!("/project")], cx).await;
    cx.update(|_, cx| proxy.register_panel(panel("b"), cx));
    cx.run_until_parked();

    let names = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            let dock = workspace.right_dock().read(cx);
            ["test/a", "test/b"].map(|name| dock.panel_index_for_persistent_name(name, cx))
        })
    };
    assert_eq!(names(cx), [Some(0), Some(1)]);

    cx.dispatch_action(Toggle {
        panel: Some("test/b".into()),
    });
    let active_panel = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            let dock = workspace.dock_at_position(DockPosition::Right).read(cx);
            dock.visible_panel()
                .map(|panel| panel.persistent_name(cx).to_string())
        })
    };
    assert_eq!(active_panel(cx).as_deref(), Some("test/b"));
    cx.dispatch_action(Toggle { panel: None });
    assert_eq!(active_panel(cx).as_deref(), Some("test/a"));

    cx.update(|_, cx| {
        proxy.unregister_panel(&"test".into(), &"a".into(), cx);
        proxy.register_panel(panel("a"), cx);
    });
    cx.run_until_parked();
    assert_eq!(names(cx), [Some(0), Some(1)]);
    assert_eq!(active_panel(cx).as_deref(), Some("test/a"));

    cx.update(|_, cx| proxy.unregister_panel(&"test".into(), &"a".into(), cx));
    cx.run_until_parked();
    assert_eq!(names(cx), [None, Some(0)]);
    assert_eq!(active_panel(cx), None);
}
