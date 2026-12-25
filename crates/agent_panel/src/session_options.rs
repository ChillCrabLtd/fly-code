//! The options of a session and the buttons that belong to the composer.

use crate::{
    SendMessage, StopGeneration, attachments::path_icon, composer::action_button,
    thread_view::ThreadView,
};
use acp_thread::TokenUsageRatio;
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{
    Anchor, AnyElement, App, Context, Focusable as _, PathPromptOptions, SharedString, Window, px,
};
use std::path::PathBuf;
use ui::{
    CircularProgress, ContextMenu, ContextMenuEntry, DocumentationSide, PopoverMenu, Tooltip,
    prelude::*,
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
            this.update(cx, |this, cx| {
                this.composer
                    .update(cx, |composer, cx| composer.add_paths(paths, cx))
            })
            .ok();
        })
        .detach();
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
                                            this.composer.focus_handle(cx).focus(window, cx);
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
                    .aria_label("Add Context"),
                Tooltip::text("Add Context"),
            )
            .menu(move |window, cx| {
                let view = this.upgrade()?;
                let current_file = view.read(cx).current_file(cx);
                let has_commands = !view.read(cx).composer.read(cx).commands.is_empty();
                let this = this.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, cx| {
                    let type_in = |text: &'static str| {
                        let this = this.clone();
                        move |window: &mut Window, cx: &mut App| {
                            this.update(cx, |this, cx| this.start_mention(text, window, cx))
                                .ok();
                        }
                    };
                    menu.when_some(current_file, |menu, path| {
                        let this = this.clone();
                        let icon = path_icon(&path, false, cx);
                        let name = crate::attachments::file_name(&path);
                        menu.custom_entry(
                            move |_, _| {
                                h_flex()
                                    .gap_1p5()
                                    .child(icon.clone().size(IconSize::Small))
                                    .child(Label::new(name.clone()))
                                    .child(Label::new("Current File").color(Color::Muted))
                                    .into_any_element()
                            },
                            move |window, cx| {
                                let path = path.clone();
                                this.update(cx, |this, cx| {
                                    this.composer.update(cx, |composer, cx| {
                                        composer.add_paths(vec![path], cx);
                                        composer.focus_handle(cx).focus(window, cx);
                                    })
                                })
                                .ok();
                            },
                        )
                    })
                    .item(
                        ContextMenuEntry::new("Project Files and Folders")
                            .icon(IconName::AtSign)
                            .icon_color(Color::Muted)
                            .handler(type_in("@")),
                    )
                    .item(
                        ContextMenuEntry::new("Other Files…")
                            .icon(IconName::Paperclip)
                            .icon_color(Color::Muted)
                            .handler({
                                let this = this.clone();
                                move |window, cx| {
                                    this.update(cx, |this, cx| this.choose_files(window, cx))
                                        .ok();
                                }
                            }),
                    )
                    .when(has_commands, |menu| {
                        menu.separator().item(
                            ContextMenuEntry::new("Commands")
                                .icon(IconName::Slash)
                                .icon_color(Color::Muted)
                                .handler(type_in("/")),
                        )
                    })
                }))
            })
    }

    /// Types the character that opens the list of files or commands.
    fn start_mention(&mut self, character: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.composer.read(cx).editor.clone();
        editor.focus_handle(cx).focus(window, cx);
        editor.update(cx, |editor, cx| {
            if character == "/" {
                editor.move_to_beginning(&Default::default(), window, cx);
            } else {
                editor.move_to_end(&Default::default(), window, cx);
                let text = editor.text(cx);
                if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                    editor.insert(" ", window, cx);
                }
            }
            editor.handle_input(character, window, cx);
        });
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
        let percent = (used as f64 / max as f64 * 100.).round() as u64;
        let title = format!("{percent}% of the context used");
        let mut detail = format!("{} of {} tokens", short_number(used), short_number(max));
        if let Some(cost) = thread.cost() {
            detail.push_str(&format!(
                ". This session cost {:.2} {}",
                cost.amount, cost.currency
            ));
        }
        Some(
            h_flex()
                .id("token-usage")
                .flex_none()
                .size_5()
                .justify_center()
                .tooltip(move |_, cx| Tooltip::with_meta(title.clone(), None, detail.clone(), cx))
                .child(
                    CircularProgress::new(used.min(max) as f32, max as f32, px(14.), cx)
                        .stroke_width(px(2.))
                        .progress_color(color),
                ),
        )
    }

    /// What the user can set for the next message, which goes to the left below the text.
    pub(crate) fn render_options(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let (selectors, switches) = self.session_options(cx);
        let mut options = vec![
            self.render_attach_menu(cx).into_any_element(),
            self.context_button.clone().into_any_element(),
        ];
        for (index, selector) in selectors.into_iter().enumerate() {
            options.push(self.render_selector(index, selector, cx).into_any_element());
        }
        for (index, (id, name, is_on)) in switches.into_iter().enumerate() {
            let tooltip = format!("{name}: {}", if is_on { "On" } else { "Off" });
            options.push(
                Button::new(("session-switch", index), name)
                    .label_size(LabelSize::Small)
                    .color(Color::Muted)
                    .selected_label_color(Color::Accent)
                    .toggle_state(is_on)
                    .disabled(self.is_disconnected())
                    .tooltip(Tooltip::text(tooltip))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_option(
                            id.clone(),
                            acp_v2::SessionConfigOptionValue::Boolean { value: !is_on },
                            cx,
                        );
                    }))
                    .into_any_element(),
            );
        }
        options
    }

    /// How full the context is, and the buttons to send and to stop.
    pub(crate) fn render_actions(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let focus = self.composer.focus_handle(cx);
        let is_empty = self.composer.read(cx).is_empty(cx);
        let is_running = self.is_running(cx);
        let mut actions = Vec::new();
        actions.extend(self.render_usage(cx).map(IntoElement::into_any_element));
        if is_running {
            actions.push(
                action_button("stop", IconName::Stop, "Stop", false, false, cx)
                    .tooltip(Tooltip::for_action_title_in(
                        "Stop",
                        &StopGeneration,
                        &focus,
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.stop(&StopGeneration, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        if !is_running || !is_empty {
            let is_disabled = is_empty || self.is_disconnected();
            let label = if is_running { "Add to Queue" } else { "Send" };
            actions.push(
                action_button("send", IconName::ArrowUp, label, is_disabled, true, cx)
                    .tooltip(Tooltip::for_action_title_in(label, &SendMessage, &focus))
                    .when(!is_disabled, |this| {
                        this.on_click(cx.listener(|this, _, window, cx| {
                            this.send_message(&SendMessage, window, cx);
                        }))
                    })
                    .into_any_element(),
            );
        }
        actions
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
