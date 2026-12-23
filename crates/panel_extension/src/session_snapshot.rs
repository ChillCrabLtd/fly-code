//! Turns an ACP session into the JSON that a panel's page renders.

use acp_thread::{
    AcpThread, AgentThreadEntry, AssistantMessageChunk, MessageContent, PermissionOptions,
    PermissionRequest, ThreadStatus, ToolCall, ToolCallContent, ToolCallStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::App;
use serde_json::{Value, json};

/// Long output is cut so that streaming it does not resend megabytes with every update.
const MAX_TEXT_BYTES: usize = 64 * 1024;

/// Everything about a session except its entries.
pub(crate) fn session_state(thread: &AcpThread, cx: &App) -> Value {
    let usage = thread.token_usage().map(|usage| {
        json!({
            "usedTokens": usage.used_tokens,
            "maxTokens": usage.max_tokens,
        })
    });
    let plan = thread
        .plan()
        .map(|plan| {
            plan.entries()
                .iter()
                .map(|entry| {
                    json!({
                        "text": entry.source.content,
                        "status": entry.source.status,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let commands = thread
        .available_commands()
        .iter()
        .map(|command| {
            json!({
                "name": command.name(),
                "description": command.description(),
            })
        })
        .collect::<Vec<_>>();
    let config_options = thread
        .connection()
        .session_config_options(thread.session_id(), cx)
        .map(|options| options.config_options())
        .unwrap_or_default();

    json!({
        "id": thread.session_id(),
        "title": thread.title(),
        "status": match thread.status() {
            ThreadStatus::Generating => "running",
            ThreadStatus::Idle | ThreadStatus::Unconfirmed => "idle",
        },
        "entryCount": thread.entries().len(),
        "permissions": thread
            .pending_permission_requests()
            .map(|request| permission_request(thread, request, cx))
            .collect::<Vec<_>>(),
        "plan": plan,
        "usage": usage,
        "commands": commands,
        "configOptions": config_options,
    })
}

pub(crate) fn entry(thread: &AcpThread, index: usize, cx: &App) -> Option<Value> {
    let mut value = match thread.entries().get(index)? {
        AgentThreadEntry::UserMessage(message) => json!({
            "type": "user",
            "text": clip(message.content.to_markdown(cx)),
        }),
        AgentThreadEntry::AssistantMessage(message) => json!({
            "type": "assistant",
            "chunks": message
                .chunks
                .iter()
                .map(|chunk| {
                    let (kind, block) = match chunk {
                        AssistantMessageChunk::Message { block, .. } => ("message", block),
                        AssistantMessageChunk::Thought { block, .. } => ("thought", block),
                    };
                    json!({ "type": kind, "text": message_text(block) })
                })
                .collect::<Vec<_>>(),
        }),
        AgentThreadEntry::ToolCall(call) => tool_call(call, cx),
        AgentThreadEntry::SessionMessage(_)
        | AgentThreadEntry::Elicitation(_)
        | AgentThreadEntry::ContextCompaction(_) => json!({
            "type": "notice",
            "text": clip(thread.entries()[index].to_markdown(cx)),
        }),
    };
    value["index"] = index.into();
    Some(value)
}

/// The whole text of an agent's message. The rendered text cannot be used, as the thread reveals it
/// a little at a time and does not report when it does.
fn message_text(content: &MessageContent) -> String {
    let mut text = String::new();
    for block in content.source_blocks() {
        match block {
            acp_v2::ContentBlock::Text(block) => text.push_str(&block.text),
            acp_v2::ContentBlock::ResourceLink(link) => {
                text.push_str(&format!("[{}]({})", link.name, link.uri))
            }
            _ => text.push_str("\n\n`Attachment`\n\n"),
        }
    }
    text
}

/// Whether the entry shows a command that is still printing. Its output changes without the
/// session reporting it.
pub(crate) fn has_running_terminal(entry: &AgentThreadEntry, cx: &App) -> bool {
    entry
        .terminals()
        .any(|terminal| terminal.read(cx).output().is_none())
}

fn tool_call(call: &ToolCall, cx: &App) -> Value {
    json!({
        "type": "tool",
        "id": call.id,
        "title": call.label.read(cx).source(),
        "kind": call.kind(),
        "status": match call.status() {
            ToolCallStatus::Pending => "pending",
            ToolCallStatus::WaitingForConfirmation => "waiting",
            ToolCallStatus::InProgress => "running",
            ToolCallStatus::Paused => "paused",
            ToolCallStatus::Completed => "completed",
            ToolCallStatus::Failed => "failed",
            ToolCallStatus::Rejected => "rejected",
            ToolCallStatus::Canceled => "canceled",
        },
        "locations": call
            .locations
            .iter()
            .map(|location| json!({ "path": location.path, "line": location.line }))
            .collect::<Vec<_>>(),
        "content": call
            .content()
            .iter()
            .map(|content| tool_call_content(content, cx))
            .collect::<Vec<_>>(),
    })
}

fn tool_call_content(content: &ToolCallContent, cx: &App) -> Value {
    match content {
        ToolCallContent::LegacyDiff { source, .. } => json!({
            "type": "diff",
            "path": source.path,
            "text": clip(language::unified_diff(
                source.old_text.as_deref().unwrap_or_default(),
                &source.new_text,
            )),
        }),
        ToolCallContent::Terminal { terminal, .. } => {
            let terminal = terminal.read(cx);
            let output = terminal.current_output(cx);
            json!({
                "type": "terminal",
                "command": terminal.command().read(cx).source(),
                "text": clip_start(output.output),
                "running": terminal.output().is_none(),
            })
        }
        _ => json!({
            "type": "text",
            "text": clip(content.to_markdown(cx)),
        }),
    }
}

fn permission_request(thread: &AcpThread, request: &PermissionRequest, cx: &App) -> Value {
    let (title, description, tool_call_id, options) =
        if let Some(generic) = request.generic_request() {
            let tool_call_id = match &generic.subject {
                Some(acp_v2::RequestPermissionSubject::ToolCall(subject)) => {
                    Some(subject.tool_call.tool_call_id.clone())
                }
                _ => None,
            };
            (
                generic.title.clone(),
                generic.description.clone(),
                tool_call_id,
                generic.options.iter().collect::<Vec<_>>(),
            )
        } else {
            let tool_call_id = request.legacy_tool_call_id().cloned();
            let title = tool_call_id
                .as_ref()
                .and_then(|id| thread.tool_call(id))
                .map(|(_, call)| call.label.read(cx).source().to_string())
                .unwrap_or_default();
            let options = match request.legacy_options() {
                Some(PermissionOptions::Flat(options)) => options.iter().collect(),
                Some(
                    PermissionOptions::Dropdown(choices)
                    | PermissionOptions::DropdownWithPatterns { choices, .. },
                ) => choices
                    .iter()
                    .flat_map(|choice| [&choice.allow, &choice.deny])
                    .collect(),
                None => Vec::new(),
            };
            (title, None, tool_call_id, options)
        };

    json!({
        "id": request.id,
        "title": title,
        "description": description,
        "toolCallId": tool_call_id,
        "options": options
            .into_iter()
            .map(|option| json!({
                "id": option.option_id,
                "name": option.name,
                "kind": option.kind,
            }))
            .collect::<Vec<_>>(),
    })
}

fn clip(mut text: String) -> String {
    if text.len() > MAX_TEXT_BYTES {
        text.truncate(text.floor_char_boundary(MAX_TEXT_BYTES));
        text.push_str("\n…");
    }
    text
}

/// Like [`clip`], but keeps the end, which is the part of a command's output that matters.
fn clip_start(text: String) -> String {
    if text.len() > MAX_TEXT_BYTES {
        let start = text.ceil_char_boundary(text.len() - MAX_TEXT_BYTES);
        format!("…\n{}", &text[start..])
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_keeps_characters_whole() {
        let text = "ế".repeat(MAX_TEXT_BYTES);
        let clipped = clip(text.clone());
        assert!(clipped.len() <= MAX_TEXT_BYTES + "\n…".len());
        assert!(clipped.ends_with("ế\n…"));

        let clipped = clip_start(text);
        assert!(clipped.len() <= MAX_TEXT_BYTES + "…\n".len());
        assert!(clipped.starts_with("…\nế"));

        assert_eq!(clip("short".into()), "short");
        assert_eq!(clip_start("short".into()), "short");
    }
}
