//! The message box below a session, with the files to send along and the session's options.

use crate::{SendMessage, StopGeneration, thread_view::ThreadView};
use acp_thread::TokenUsageRatio;
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{
    Anchor, AnyElement, App, Context, Focusable as _, PathPromptOptions, SharedString, Window, px,
};
use std::path::PathBuf;
use ui::{
    CircularProgress, ContextMenu, ContextMenuEntry, DocumentationSide, PopoverMenu, TintColor,
    Tooltip, prelude::*,
};
use util::ResultExt as _;

/// A choice between several values that the session offers, such as its mode or its model.
struct Selector {
    id: SelectorId,
    name: SharedString,
    current: acp_v2::SessionConfigValueId,
    groups: Vec<(Option<SharedString>, Vec<acp_v2::SessionConfigSelectOption>)>,
}

#[derive(Clone)]
enum SelectorId {
    Mode,
    Option(acp_v2::SessionConfigId),
}

impl Selector {
    fn current_name(&self) -> SharedString {
        self.groups
            .iter()
            .flat_map(|(_, options)| options)
            .find(|option| option.value == self.current)
            .map(|option| option.name.clone().into())
            .unwrap_or_else(|| self.name.clone())
    }
}

impl ThreadView {
    pub(crate) fn add_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            if !self.files.contains(&path) {
                self.files.push(path);
            }
        }
        cx.notify();
    }

    fn current_file(&self, cx: &App) -> Option<PathBuf> {
        let workspace = self.workspace.upgrade()?;
        let workspace = workspace.read(cx);
        let path = workspace.active_item(cx)?.project_path(cx)?;
        workspace.project().read(cx).absolute_path(&path, cx)
    }

    fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            this.update(cx, |this, cx| this.add_files(paths, cx)).ok();
        })
        .detach();
    }

    fn insert_command(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            let text = editor.text(cx);
            editor.set_text(format!("/{name} {}", text.trim_start()), window, cx);
            editor.move_to_end(&Default::default(), window, cx);
        });
        self.editor.focus_handle(cx).focus(window, cx);
    }

    fn set_selector(
        &mut self,
        id: SelectorId,
        value: acp_v2::SessionConfigValueId,
        cx: &mut Context<Self>,
    ) {
        match id {
            SelectorId::Mode => {
                let session = self.session_id(cx);
                let connection = self.thread.read(cx).connection().clone();
                let Some(modes) = connection.session_modes(&session, cx) else {
                    return;
                };
                let change = modes.set_mode(value, cx);
                self.await_change(change, cx);
            }
            SelectorId::Option(option) => {
                self.set_option(option, acp_v2::SessionConfigOptionValue::Id { value }, cx)
            }
        }
    }

    fn set_option(
        &mut self,
        id: acp_v2::SessionConfigId,
        value: acp_v2::SessionConfigOptionValue,
        cx: &mut Context<Self>,
    ) {
        let session = self.session_id(cx);
        let connection = self.thread.read(cx).connection().clone();
        let Some(options) = connection.session_config_options(&session, cx) else {
            return;
        };
        let change = options.set_config_option(id, value, cx);
        self.await_change(change, cx);
    }

    fn await_change<T: 'static>(
        &mut self,
        change: gpui::Task<anyhow::Result<T>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = change.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.set_error(SharedString::from(format!("{error:#}")), cx);
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
        cx.notify();
    }

    /// The session's options. Its modes are only used when it has no options, which replace them.
    fn session_options(
        &self,
        cx: &App,
    ) -> (
        Vec<Selector>,
        Vec<(acp_v2::SessionConfigId, SharedString, bool)>,
    ) {
        let session = self.session_id(cx);
        let connection = self.thread.read(cx).connection();
        let options = connection
            .session_config_options(&session, cx)
            .map(|options| options.config_options())
            .unwrap_or_default();
        let mut selectors = Vec::new();
        let mut switches = Vec::new();
        for option in options {
            match option.kind {
                acp_v2::SessionConfigKind::Select(select) => {
                    let groups = match select.options {
                        acp_v2::SessionConfigSelectOptions::Ungrouped(options) => {
                            vec![(None, options)]
                        }
                        acp_v2::SessionConfigSelectOptions::Grouped(groups) => groups
                            .into_iter()
                            .map(|group| (Some(group.name.into()), group.options))
                            .collect(),
                        _ => continue,
                    };
                    selectors.push(Selector {
                        id: SelectorId::Option(option.config_id),
                        name: option.name.into(),
                        current: select.current_value,
                        groups,
                    });
                }
                acp_v2::SessionConfigKind::Boolean(boolean) => {
                    switches.push((option.config_id, option.name.into(), boolean.current_value));
                }
                _ => {}
            }
        }
        if selectors.is_empty()
            && switches.is_empty()
            && let Some(modes) = connection.session_modes(&session, cx)
        {
            let options = modes.all_modes();
            if options.len() > 1 {
                selectors.push(Selector {
                    id: SelectorId::Mode,
                    name: "Mode".into(),
                    current: modes.current_mode(),
                    groups: vec![(None, options)],
                });
            }
        }
        (selectors, switches)
    }

    fn render_selector(
        &self,
        index: usize,
        selector: Selector,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let label = selector.current_name();
        let name = selector.name.clone();
        let selector = std::rc::Rc::new(selector);
        PopoverMenu::new(("session-option", index))
            .anchor(Anchor::BottomLeft)
            .trigger_with_tooltip(
                Button::new(("session-option-trigger", index), label)
                    .label_size(LabelSize::Small)
                    .color(Color::Muted)
                    .truncate(true)
                    .disabled(self.is_disconnected())
                    .end_icon(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
                Tooltip::text(name),
            )
            .menu(move |window, cx| {
                let selector = selector.clone();
                let this = this.clone();
                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                    for (group, options) in &selector.groups {
                        menu = menu.header(group.clone().unwrap_or_else(|| selector.name.clone()));
                        for option in options {
                            let this = this.clone();
                            let id = selector.id.clone();
                            let value = option.value.clone();
                            menu = menu.item(
                                ContextMenuEntry::new(option.name.clone())
                                    .toggleable(IconPosition::End, option.value == selector.current)
                                    .when_some(option.description.clone(), with_description)
                                    .handler(move |window, cx| {
                                        this.update(cx, |this, cx| {
                                            this.set_selector(id.clone(), value.clone(), cx);
                                            this.editor.focus_handle(cx).focus(window, cx);
                                        })
                                        .ok();
                                    }),
                            );
                        }
                    }
                    menu
                }))
            })
    }

    fn render_attach_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        PopoverMenu::new("attach")
            .anchor(Anchor::BottomLeft)
            .trigger_with_tooltip(
                IconButton::new("attach-trigger", IconName::Plus)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .disabled(self.is_disconnected())
                    .aria_label("Attach Files and Commands"),
                Tooltip::text("Attach Files and Commands"),
            )
            .menu(move |window, cx| {
                let view = this.upgrade()?;
                let current_file = view.read(cx).current_file(cx);
                let commands = view
                    .read(cx)
                    .thread
                    .read(cx)
                    .available_commands()
                    .iter()
                    .map(|command| {
                        (
                            command.name().to_string(),
                            command.description().to_string(),
                        )
                    })
                    .collect::<Vec<_>>();
                let this = this.clone();
                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                    menu = menu
                        .item(
                            ContextMenuEntry::new("Current File")
                                .icon(IconName::File)
                                .icon_color(Color::Muted)
                                .disabled(current_file.is_none())
                                .handler({
                                    let this = this.clone();
                                    move |window, cx| {
                                        let paths = current_file.iter().cloned().collect();
                                        this.update(cx, |this, cx| {
                                            this.add_files(paths, cx);
                                            this.editor.focus_handle(cx).focus(window, cx);
                                        })
                                        .ok();
                                    }
                                }),
                        )
                        .item(
                            ContextMenuEntry::new("Choose Files…")
                                .icon(IconName::Paperclip)
                                .icon_color(Color::Muted)
                                .handler({
                                    let this = this.clone();
                                    move |window, cx| {
                                        this.update(cx, |this, cx| this.choose_files(window, cx))
                                            .ok();
                                    }
                                }),
                        );
                    if !commands.is_empty() {
                        menu = menu.separator().header("Commands");
                    }
                    for (name, description) in commands {
                        let this = this.clone();
                        menu = menu.item(
                            ContextMenuEntry::new(format!("/{name}"))
                                .when(!description.is_empty(), |entry| {
                                    with_description(entry, description)
                                })
                                .handler(move |window, cx| {
                                    this.update(cx, |this, cx| {
                                        this.insert_command(&name, window, cx)
                                    })
                                    .ok();
                                }),
                        );
                    }
                    menu
                }))
            })
    }

    fn render_files(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.files.is_empty() {
            return None;
        }
        let colors = cx.theme().colors();
        Some(
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_1()
                .children(self.files.iter().enumerate().map(|(index, path)| {
                    let name = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned();
                    h_flex()
                        .id(("attached-file", index))
                        .max_w_full()
                        .min_w_0()
                        .pl_1p5()
                        .gap_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(colors.border_variant)
                        .bg(colors.element_background)
                        .tooltip(Tooltip::text(path.to_string_lossy().into_owned()))
                        .child(
                            Icon::new(IconName::File)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .child(Label::new(name).size(LabelSize::Small).truncate()),
                        )
                        .child(
                            IconButton::new(("remove-file", index), IconName::Close)
                                .icon_size(IconSize::XSmall)
                                .icon_color(Color::Muted)
                                .aria_label("Remove")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if index < this.files.len() {
                                        this.files.remove(index);
                                    }
                                    cx.notify();
                                })),
                        )
                })),
        )
    }

    fn render_usage(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let thread = self.thread.read(cx);
        let usage = thread.token_usage()?;
        let used = usage.used_tokens?;
        let max = usage.max_tokens.filter(|max| *max > 0)?;
        let color = match usage.ratio() {
            TokenUsageRatio::Normal => cx.theme().colors().icon_muted,
            TokenUsageRatio::Warning => cx.theme().status().warning,
            TokenUsageRatio::Exceeded => cx.theme().status().error,
        };
        let mut text = format!(
            "Context: {} of {} tokens",
            short_number(used),
            short_number(max)
        );
        if let Some(cost) = thread.cost() {
            text.push_str(&format!(" · {:.2} {}", cost.amount, cost.currency));
        }
        Some(
            h_flex()
                .id("token-usage")
                .flex_none()
                .size_5()
                .justify_center()
                .tooltip(Tooltip::text(text))
                .child(
                    CircularProgress::new(used.min(max) as f32, max as f32, px(14.), cx)
                        .stroke_width(px(2.))
                        .progress_color(color),
                ),
        )
    }

    pub(crate) fn render_composer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.editor.focus_handle(cx);
        let colors = cx.theme().colors();
        let border = if focus.contains_focused(window, cx) {
            colors.border_focused
        } else {
            colors.border
        };
        let is_empty = self.files.is_empty() && self.editor.read(cx).text(cx).trim().is_empty();
        let (selectors, switches) = self.session_options(cx);
        let submit = if self.is_running(cx) {
            IconButton::new("stop", IconName::Stop)
                .icon_size(IconSize::Small)
                .icon_color(Color::Error)
                .style(ButtonStyle::Tinted(TintColor::Error))
                .aria_label("Stop")
                .tooltip(Tooltip::for_action_title_in(
                    "Stop",
                    &StopGeneration,
                    &focus,
                ))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.stop(&StopGeneration, window, cx);
                }))
        } else {
            let is_disabled = is_empty || self.is_disconnected();
            IconButton::new("send", IconName::Send)
                .icon_size(IconSize::Small)
                .icon_color(if is_disabled {
                    Color::Disabled
                } else {
                    Color::Accent
                })
                .style(ButtonStyle::Filled)
                .disabled(is_disabled)
                .aria_label("Send")
                .tooltip(Tooltip::for_action_title_in("Send", &SendMessage, &focus))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send_message(&SendMessage, window, cx);
                }))
        };
        div()
            .w_full()
            .flex_none()
            .p_2()
            .border_t_1()
            .border_color(colors.border_variant)
            .child(
                v_flex()
                    .key_context("AgentComposer")
                    .w_full()
                    .p_1p5()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(colors.editor_background)
                    .children(self.render_files(cx))
                    .child(
                        div()
                            .w_full()
                            .px_1()
                            .cursor_text()
                            .child(self.editor.clone()),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1()
                            .items_end()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_wrap()
                                    .gap_0p5()
                                    .child(self.render_attach_menu(cx))
                                    .children(selectors.into_iter().enumerate().map(
                                        |(index, selector)| {
                                            self.render_selector(index, selector, cx)
                                        },
                                    ))
                                    .children(switches.into_iter().enumerate().map(
                                        |(index, (id, name, is_on))| {
                                            Button::new(("session-switch", index), name)
                                                .label_size(LabelSize::Small)
                                                .color(Color::Muted)
                                                .selected_label_color(Color::Accent)
                                                .toggle_state(is_on)
                                                .disabled(self.is_disconnected())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.set_option(
                                                        id.clone(),
                                                        acp_v2::SessionConfigOptionValue::Boolean {
                                                            value: !is_on,
                                                        },
                                                        cx,
                                                    );
                                                }))
                                        },
                                    )),
                            )
                            .children(self.render_usage(cx))
                            .child(submit),
                    ),
            )
            .into_any_element()
    }
}

fn with_description(
    entry: ContextMenuEntry,
    description: impl Into<SharedString>,
) -> ContextMenuEntry {
    let description = description.into();
    entry.documentation_aside(DocumentationSide::Left, move |_| {
        Label::new(description.clone()).into_any_element()
    })
}

/// A count such as `950`, `12.5k` or `1.2M`.
fn short_number(number: u64) -> String {
    let (value, unit) = match number {
        0..1_000 => return number.to_string(),
        1_000..1_000_000 => (number as f64 / 1e3, "k"),
        _ => (number as f64 / 1e6, "M"),
    };
    let value = format!("{value:.1}");
    format!("{}{unit}", value.trim_end_matches(".0"))
}
