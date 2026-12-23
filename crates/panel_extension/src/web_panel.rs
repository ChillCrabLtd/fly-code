use crate::{
    ContributedPanel, ExtensionPanelsSettings, Toggle,
    agent_bridge::{AgentBridge, BridgeEvent, BridgeResult},
    web_view::{WebView, WebViewEvent, WebViewOptions},
};
use anyhow::{Context as _, Result};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    Action, App, AsyncWindowContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    Pixels, Render, Rgba, SharedString, Subscription, Task, WeakEntity, Window, px,
};
use project::{AgentId, Project};
use serde::Deserialize;
use serde_json::{Value, json};
use settings::{Settings as _, SettingsStore};
use theme::ActiveTheme as _;
use theme_settings::ThemeSettings;
use ui::{IconName, prelude::*};
use util::ResultExt as _;
use workspace::{
    HideStatusItem, Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

/// A panel that shows a page of an extension.
pub(crate) struct WebPanel {
    contribution: ContributedPanel,
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    focus_handle: FocusHandle,
    bridge: Entity<AgentBridge>,
    page: Page,
    _bridge_subscription: Subscription,
    _theme_subscription: Subscription,
}

/// The page is only loaded once the panel is shown.
enum Page {
    NotLoaded,
    Loading,
    Loaded {
        web_view: WebView,
        _events: Task<()>,
    },
    Failed(SharedString),
}

/// What `page_api.js` posts for a call of `flycode.request`.
#[derive(Deserialize)]
struct PageRequest {
    id: String,
    method: String,
    #[serde(default)]
    params: Value,
}

impl WebPanel {
    pub(crate) fn new(
        contribution: ContributedPanel,
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (bridge, bridge_subscription) =
            Self::new_bridge(&contribution, &workspace, &project, window, cx);
        let theme_subscription = cx.observe_global::<SettingsStore>(|this, cx| {
            this.send_theme(cx);
            cx.notify();
        });
        Self {
            contribution,
            workspace,
            project,
            focus_handle: cx.focus_handle(),
            bridge,
            page: Page::NotLoaded,
            _bridge_subscription: bridge_subscription,
            _theme_subscription: theme_subscription,
        }
    }

    fn new_bridge(
        contribution: &ContributedPanel,
        workspace: &WeakEntity<Workspace>,
        project: &Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<AgentBridge>, Subscription) {
        let agents = contribution
            .panel
            .manifest
            .agents
            .iter()
            .map(|agent| AgentId::new(SharedString::from(agent.clone())))
            .collect();
        let bridge =
            cx.new(|cx| AgentBridge::new(workspace.clone(), project.clone(), agents, window, cx));
        let subscription = cx.subscribe(&bridge, |this, _, event: &BridgeEvent, _| {
            this.send(&json!({ "event": event.name, "payload": event.payload }));
        });
        (bridge, subscription)
    }

    /// Starts over with the page of a reloaded extension.
    pub(crate) fn set_contribution(
        &mut self,
        contribution: ContributedPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if contribution.revision == self.contribution.revision {
            return;
        }
        let (bridge, subscription) =
            Self::new_bridge(&contribution, &self.workspace, &self.project, window, cx);
        self.contribution = contribution;
        self.bridge = bridge;
        self._bridge_subscription = subscription;
        self.page = Page::NotLoaded;
        cx.notify();
    }

    fn load_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_focused = self.focus_handle.contains_focused(window, cx);
        self.page = match self.create_web_view(window, cx) {
            Ok((web_view, events)) => {
                if was_focused {
                    web_view.native_view().focus_handle(cx).focus(window, cx);
                }
                Page::Loaded {
                    web_view,
                    _events: events,
                }
            }
            Err(error) => {
                log::error!("panel `{}`: {error:#}", self.contribution.key);
                Page::Failed(format!("{error:#}").into())
            }
        };
        cx.notify();
    }

    fn create_web_view(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(WebView, Task<()>)> {
        let panel = &self.contribution.panel;
        let root = panel.manifest.root()?;
        let entry = panel
            .manifest
            .entry
            .file_name()
            .context("the panel's entry is not a file")?;
        let (events_tx, mut events) = mpsc::unbounded();
        let web_view = WebView::new(
            WebViewOptions {
                extension_id: panel.extension_id.to_string(),
                root: panel.extension_dir.join(root.as_std_path()),
                entry: entry.to_string(),
                init_script: format!(
                    "{}\n{}",
                    include_str!("page_api.js"),
                    receive_script(&json!({ "theme": theme_json(cx) })),
                ),
                events: events_tx,
            },
            window,
            cx,
        )?;
        let native_view = web_view.native_view();
        native_view.set_background(cx.theme().colors().panel_background, cx);
        native_view.reserve_action::<flycode_actions::command_palette::Toggle>();
        native_view.reserve_action::<Toggle>();
        native_view.reserve_action::<workspace::ToggleLeftDock>();
        native_view.reserve_action::<workspace::ToggleRightDock>();
        native_view.reserve_action::<workspace::ToggleBottomDock>();

        let events = cx.spawn_in(window, async move |this, cx: &mut AsyncWindowContext| {
            while let Some(event) = events.next().await {
                let handled = this.update_in(cx, |this, window, cx| {
                    this.handle_web_view_event(event, window, cx)
                });
                if handled.is_err() {
                    break;
                }
            }
        });
        Ok((web_view, events))
    }

    fn handle_web_view_event(
        &mut self,
        event: WebViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WebViewEvent::Message(message) => {
                let Some(request) = serde_json::from_str::<PageRequest>(&message)
                    .context("invalid message from a panel's page")
                    .log_err()
                else {
                    return;
                };
                let bridge = self.bridge.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(response) = bridge.update_in(cx, |bridge, window, cx| {
                        bridge.handle_request(&request.method, request.params, window, cx)
                    }) else {
                        return;
                    };
                    let response = response_json(&request.id, response.await);
                    this.update(cx, |this, _| this.send(&response)).ok();
                })
                .detach();
            }
            WebViewEvent::OpenUrl(url) => cx.open_url(&url),
            WebViewEvent::Crashed => {
                if let Page::Loaded { web_view, .. } = &self.page {
                    web_view.load();
                }
            }
        }
    }

    fn send(&self, message: &Value) {
        if let Page::Loaded { web_view, .. } = &self.page {
            web_view.evaluate(&receive_script(message));
        }
    }

    fn send_theme(&self, cx: &mut Context<Self>) {
        if let Page::Loaded { web_view, .. } = &self.page {
            web_view
                .native_view()
                .set_background(cx.theme().colors().panel_background, cx);
            self.send(&json!({ "theme": theme_json(cx) }));
        }
    }
}

fn response_json(id: &str, result: BridgeResult) -> Value {
    match result {
        Ok(result) => json!({ "id": id, "result": result }),
        Err(error) => json!({ "id": id, "error": error.to_json() }),
    }
}

/// JSON is also JavaScript, so the message needs no further quoting.
fn receive_script(message: &Value) -> String {
    format!("window.__flycodeReceive({message});")
}

/// The colors and fonts of the editor, which pages read as CSS variables.
fn theme_json(cx: &App) -> Value {
    let colors = cx.theme().colors();
    let status = cx.theme().status();
    let settings = ThemeSettings::get_global(cx);
    let color = |color: Hsla| {
        let Rgba { r, g, b, a } = color.to_rgb();
        let channel = |value: f32| (value * 255.).round() as u8;
        format!("rgba({}, {}, {}, {a})", channel(r), channel(g), channel(b))
    };
    json!({
        "appearance": if cx.theme().appearance().is_light() { "light" } else { "dark" },
        "variables": {
            "background": color(colors.panel_background),
            "editor-background": color(colors.editor_background),
            "element-background": color(colors.element_background),
            "element-hover": color(colors.element_hover),
            "border": color(colors.border),
            "border-focused": color(colors.border_focused),
            "text": color(colors.text),
            "text-muted": color(colors.text_muted),
            "text-accent": color(colors.text_accent),
            "error": color(status.error),
            "warning": color(status.warning),
            "success": color(status.success),
            "created": color(status.created),
            "deleted": color(status.deleted),
            "font-family": font_family(&settings.ui_font.family, "system-ui, sans-serif"),
            "font-size": format!("{}px", f32::from(settings.ui_font_size(cx))),
            "buffer-font-family": font_family(&settings.buffer_font.family, "ui-monospace, monospace"),
            "buffer-font-size": format!("{}px", f32::from(settings.buffer_font_size(cx))),
        },
    })
}

/// Pages cannot use the fonts that only exist inside of the app, and show the fallback instead.
fn font_family(family: &str, fallback: &str) -> String {
    if family.starts_with('.') {
        fallback.into()
    } else {
        format!("{}, {fallback}", json!(family))
    }
}

impl Focusable for WebPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for WebPanel {}

impl Panel for WebPanel {
    const HAS_INSTANCES: bool = true;

    fn persistent_name() -> &'static str {
        "Extension Panel"
    }

    fn panel_key() -> &'static str {
        "ExtensionPanel"
    }

    fn instance_persistent_name(&self) -> &'static str {
        self.contribution.key
    }

    fn instance_panel_key(&self) -> &'static str {
        self.contribution.key
    }

    fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.page {
            Page::Loaded { web_view, .. } => web_view.native_view().focus_handle(cx),
            _ => self.focus_handle.clone(),
        }
    }

    fn position(&self, _: &Window, _: &App) -> DockPosition {
        DockPosition::Right
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        position == DockPosition::Right
    }

    fn set_position(&mut self, _: DockPosition, _: &mut Window, _: &mut Context<Self>) {}

    fn default_size(&self, _: &Window, _: &App) -> Pixels {
        px(380.)
    }

    fn min_size(&self, _: &Window, _: &App) -> Option<Pixels> {
        Some(px(240.))
    }

    fn icon(&self, _: &Window, cx: &App) -> Option<IconName> {
        ExtensionPanelsSettings::panel(self.contribution.key, cx)
            .button
            .unwrap_or(true)
            .then_some(self.contribution.icon)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some(self.contribution.title)
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(Toggle {
            panel: Some(self.contribution.key.into()),
        })
    }

    fn activation_priority(&self) -> u32 {
        self.contribution.activation_priority
    }

    fn hide_button_setting(&self, _: &App) -> Option<HideStatusItem> {
        let key = self.contribution.key;
        Some(HideStatusItem::new(move |settings| {
            settings
                .extension_panels
                .get_or_insert_default()
                .entry(key.into())
                .or_default()
                .button = Some(false);
        }))
    }
}

impl Render for WebPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.page, Page::NotLoaded) {
            self.page = Page::Loading;
            cx.defer_in(window, Self::load_page);
        }
        v_flex()
            .id(self.contribution.key)
            .key_context("ExtensionPanel")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .map(|this| match &self.page {
                Page::NotLoaded | Page::Loading => this,
                Page::Loaded { web_view, .. } => this.child(web_view.native_view().clone()),
                Page::Failed(error) => this
                    .p_4()
                    .gap_1()
                    .child(Label::new(format!(
                        "{} could not be shown",
                        self.contribution.title
                    )))
                    .child(Label::new(error.clone()).color(Color::Muted)),
            })
    }
}
