//! Asks the user whether the agent may do something.

use crate::{
    prose::{code_font, visible},
    thread_view::ThreadView,
    tool_call::{diff_body, tool_summary, tool_title},
    tray::tray_card,
};
use acp_thread::{
    PermissionOptions, PermissionRequest, PermissionRequestId, SelectedPermissionOutcome, ToolCall,
};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{AnyElement, Context, Focusable as _, SharedString, Window};
use std::path::Path;
use ui::{KeyBinding, TintColor, prelude::*};

impl ThreadView {
    pub(crate) fn answer_permission(
        &mut self,
        id: PermissionRequestId,
        option: acp_v2::PermissionOptionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.thread.update(cx, |thread, cx| {
            let Some(request) = thread.permission_request(id) else {
                return;
            };
            let Some(options) = request.legacy_options() else {
                thread.select_permission_option(id, option, cx);
                return;
            };
            if let Some(kind) = options
                .option_for_id(&option)
                .map(|option| option.kind.clone())
            {
                thread.authorize_permission_request(
                    id,
                    SelectedPermissionOutcome::new(option, kind),
                    cx,
                );
            }
        });
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Answers the oldest permission request with its first option that allows or rejects.
    pub(crate) fn answer_first_permission(
        &mut self,
        allow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choice = self
            .thread
            .read(cx)
            .pending_permission_requests()
            .next()
            .and_then(|request| {
                permission_options(request)
                    .into_iter()
                    .find(|option| is_allowed(&option.kind) == Some(allow))
                    .map(|option| (request.id, option.option_id))
            });
        match choice {
            Some((id, option)) => self.answer_permission(id, option, window, cx),
            None => cx.propagate(),
        }
    }

    pub(crate) fn render_permission(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let thread = self.thread.read(cx);
        let request = thread.pending_permission_requests().next()?;
        let count = self.pending_permissions(cx);
        let call = request
            .legacy_tool_call_id()
            .and_then(|id| thread.tool_call(id));
        let (title, description) = match (request.generic_request(), call) {
            (Some(generic), _) => (
                visible(&generic.title),
                generic.description.as_deref().map(visible),
            ),
            (None, Some((_, call))) => (self.permission_question(call, cx), None),
            (None, None) => (
                format!("Allow {} to continue?", self.agent_name).into(),
                None,
            ),
        };
        let subject = call.and_then(|(index, call)| self.render_subject(index, call, window, cx));
        let colors = cx.theme().colors();
        let warning = cx.theme().status().warning;
        Some(
            tray_card(cx)
                .border_color(warning.opacity(0.55))
                .child(
                    h_flex()
                        .w_full()
                        .px_2p5()
                        .pt_2()
                        .gap_2()
                        .items_start()
                        .child(
                            h_flex().h_5().flex_none().child(
                                Icon::new(IconName::Warning)
                                    .size(IconSize::Small)
                                    .color(Color::Warning),
                            ),
                        )
                        .child(
                            v_flex()
                                .id("permission-text")
                                .flex_1()
                                .min_w_0()
                                .max_h(rems_from_px(120_f32))
                                .overflow_y_scroll()
                                .child(Label::new(title).weight(gpui::FontWeight::SEMIBOLD))
                                .children(description.map(|description| {
                                    Label::new(description)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted)
                                })),
                        )
                        .when(count > 1, |this| {
                            this.child(
                                Label::new(format!("1 of {count}"))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                        }),
                )
                .children(subject.map(|subject| {
                    div().w_full().px_2p5().pt_2().child(
                        div()
                            .id("permission-subject")
                            .w_full()
                            .max_h(rems_from_px(220_f32))
                            .overflow_y_scroll()
                            .rounded_md()
                            .border_1()
                            .border_color(colors.border_variant)
                            .bg(colors.editor_background)
                            .child(subject),
                    )
                }))
                .child(self.render_permission_buttons(request, cx))
                .into_any_element(),
        )
    }

    fn permission_question(&self, call: &ToolCall, cx: &Context<Self>) -> SharedString {
        let summary = tool_summary(call, cx);
        let target = match self.changed_paths(call, cx).as_slice() {
            [] => summary.target,
            [path] => crate::attachments::file_name(Path::new(path)),
            paths => format!("{} files", paths.len()).into(),
        };
        let name = &self.agent_name;
        match summary.verb {
            Some(_) if summary.is_command => format!("Allow {name} to run this command?").into(),
            Some(verb) => format!(
                "Allow {name} to {} {}?",
                verb.to_lowercase(),
                visible(&target)
            )
            .into(),
            None => format!("Allow {name} to do this?").into(),
        }
    }

    /// What the request is about, as far as the question does not say it.
    fn render_subject(
        &self,
        index: usize,
        call: &ToolCall,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let editors = self.diff_editors_of(call).cloned().collect::<Vec<_>>();
        if !editors.is_empty() {
            let paths = self.changed_paths(call, cx);
            let path = match paths.is_empty() {
                true => visible(&tool_title(call, cx)),
                false => visible(&paths.join(", ")),
            };
            return Some(
                v_flex()
                    .w_full()
                    .child(
                        h_flex()
                            .w_full()
                            .min_h(rems_from_px(26_f32))
                            .px_2p5()
                            .gap_2()
                            .border_b_1()
                            .border_color(cx.theme().colors().border_variant)
                            .child(
                                div().min_w_0().child(
                                    Label::new(path).size(LabelSize::Small).color(Color::Muted),
                                ),
                            )
                            .children(self.render_diff_stat(
                                format!("permission-stat-{index}").into(),
                                call,
                                cx,
                            )),
                    )
                    .children(editors.iter().map(|editor| diff_body(editor, window, cx)))
                    .into_any_element(),
            );
        }
        let title = call.label.read(cx).source();
        let title = title.trim().trim_matches('`').trim();
        let mut lines = vec![title.to_string()];
        lines.extend(
            call.locations
                .iter()
                .map(|location| self.full_path(&location.path, cx))
                .filter(|path| !title.contains(path.as_str())),
        );
        let command = call.raw_input.as_ref().and_then(raw_command);
        lines.extend(command.filter(|command| !title.contains(command.as_str())));
        Some(
            code_font(div(), cx)
                .w_full()
                .px_2p5()
                .py_1p5()
                .text_color(cx.theme().colors().text)
                .child(visible(&lines.join("\n")))
                .into_any_element(),
        )
    }

    /// The files that the shown changes are for. The agent can name others in the rest of the call.
    fn changed_paths(&self, call: &ToolCall, cx: &Context<Self>) -> Vec<String> {
        let mut paths = call
            .diffs()
            .filter_map(|diff| diff.read(cx).file_path(cx))
            .map(|path| self.full_path(Path::new(&path), cx))
            .collect::<Vec<_>>();
        paths.dedup();
        paths
    }

    /// A path as it is in the project, or all of it if it is outside.
    fn full_path(&self, path: &Path, cx: &Context<Self>) -> String {
        let normalized = util::paths::normalize_lexically(path);
        let path = normalized.as_deref().unwrap_or(path);
        self.relative_path(path, cx).to_string()
    }

    fn render_permission_buttons(
        &self,
        request: &PermissionRequest,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = request.id;
        let mut has_allow_key = false;
        let mut has_reject_key = false;
        let focus = self.composer.focus_handle(cx);
        h_flex().w_full().flex_wrap().p_2p5().gap_1p5().children(
            permission_options(request)
                .into_iter()
                .enumerate()
                .map(|(index, option)| {
                    let allowed = is_allowed(&option.kind);
                    let key: Option<Box<dyn gpui::Action>> = match allowed {
                        Some(true) if !std::mem::replace(&mut has_allow_key, true) => {
                            Some(Box::new(crate::AllowPermission))
                        }
                        Some(false) if !std::mem::replace(&mut has_reject_key, true) => {
                            Some(Box::new(crate::RejectPermission))
                        }
                        _ => None,
                    };
                    let is_primary = allowed == Some(true) && key.is_some();
                    let option_id = option.option_id.clone();
                    Button::new(("permission-option", index), visible(&option.name))
                        .label_size(LabelSize::Small)
                        .size(ButtonSize::Medium)
                        .style(if is_primary {
                            ButtonStyle::Tinted(TintColor::Accent)
                        } else {
                            ButtonStyle::Outlined
                        })
                        .key_binding(key.map(|action| {
                            KeyBinding::for_action_in(action.as_ref(), &focus, cx)
                                .size(rems_from_px(11_f32))
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.answer_permission(id, option_id.clone(), window, cx);
                        }))
                })
                .collect::<Vec<_>>(),
        )
    }
}

/// The command in what the agent passes to its tool. It can differ from the title that the agent
/// gives to the call.
fn raw_command(input: &serde_json::Value) -> Option<String> {
    let command = match input.get("command").or_else(|| input.get("cmd"))? {
        serde_json::Value::String(command) => command.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .map(|part| part.as_str())
            .collect::<Option<Vec<_>>>()?
            .join(" "),
        _ => return None,
    };
    Some(command.trim().to_string()).filter(|command| !command.is_empty())
}

/// The options of a request, in the order in which the agent offers them.
fn permission_options(request: &PermissionRequest) -> Vec<acp_v2::PermissionOption> {
    if let Some(generic) = request.generic_request() {
        return generic.options.clone();
    }
    match request.legacy_options() {
        Some(PermissionOptions::Flat(options)) => options.clone(),
        Some(
            PermissionOptions::Dropdown(choices)
            | PermissionOptions::DropdownWithPatterns { choices, .. },
        ) => choices
            .iter()
            .flat_map(|choice| [choice.allow.clone(), choice.deny.clone()])
            .collect(),
        None => Vec::new(),
    }
}

fn is_allowed(kind: &acp_v2::PermissionOptionKind) -> Option<bool> {
    match kind {
        acp_v2::PermissionOptionKind::AllowOnce | acp_v2::PermissionOptionKind::AllowAlways => {
            Some(true)
        }
        acp_v2::PermissionOptionKind::RejectOnce | acp_v2::PermissionOptionKind::RejectAlways => {
            Some(false)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_command_of_the_input() {
        let command = |input| raw_command(&input);
        assert_eq!(command(json!({"command": " ls -l "})).unwrap(), "ls -l");
        assert_eq!(
            command(json!({"cmd": ["rm", "-rf", "a"]})).unwrap(),
            "rm -rf a"
        );
        for input in [
            json!({"command": ""}),
            json!({"command": 1}),
            json!({}),
            json!(null),
        ] {
            assert_eq!(command(input), None);
        }
    }
}
