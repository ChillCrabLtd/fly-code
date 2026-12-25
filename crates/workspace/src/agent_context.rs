//! Hands what is on the screen to the agent.
//!
//! The views that offer this do not know the agent panel, and the panel does not know them. They
//! meet here: the panel says who takes the items with [`set_context_receiver`], and every view
//! that handles `agent_panel::AddToAgent` hands its items over with [`add_to_agent`].

use crate::Workspace;
use gpui::{App, Context, Global, SharedString, WeakEntity, Window};
use std::{ops::RangeInclusive, path::PathBuf};

/// The most text that one snippet carries. More than that fills up what the agent can read.
const MAX_SNIPPET_BYTES: usize = 32 * 1024;

/// Something that another part of the app hands to the agent as context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextItem {
    /// A file or a folder, by its absolute path.
    Path(PathBuf),
    /// Some lines of a file. Lines count from 1.
    Lines {
        path: PathBuf,
        lines: RangeInclusive<u32>,
    },
    /// Text that is not in a file, such as the output of a command.
    Snippet { title: SharedString, text: String },
}

impl ContextItem {
    /// A snippet that keeps the start of a text that is too long, or nothing for an empty one.
    pub fn snippet(title: impl Into<SharedString>, text: &str) -> Option<Self> {
        let text = text.trim_matches('\n').trim_end();
        let end = text.floor_char_boundary(MAX_SNIPPET_BYTES);
        Self::shortened_snippet(title, &text[..end], end < text.len(), false)
    }

    /// A snippet that keeps the end of a text that is too long, as the end of a command's output
    /// says what went wrong.
    pub fn snippet_from_end(title: impl Into<SharedString>, text: &str) -> Option<Self> {
        let text = text.trim_matches('\n').trim_end();
        let start = text.ceil_char_boundary(text.len().saturating_sub(MAX_SNIPPET_BYTES));
        Self::shortened_snippet(title, &text[start..], start > 0, true)
    }

    fn shortened_snippet(
        title: impl Into<SharedString>,
        text: &str,
        is_shortened: bool,
        keeps_end: bool,
    ) -> Option<Self> {
        if text.trim().is_empty() {
            return None;
        }
        let text = match (is_shortened, keeps_end) {
            (false, _) => text.to_string(),
            (true, false) => format!("{text}\n[The rest is left out]"),
            (true, true) => format!("[The start is left out]\n{text}"),
        };
        Some(Self::Snippet {
            title: title.into(),
            text,
        })
    }
}

type Receiver = fn(&mut Workspace, Vec<ContextItem>, &mut Window, &mut Context<Workspace>);

struct ContextReceiver(Receiver);

impl Global for ContextReceiver {}

/// Sets what takes the items that [`add_to_agent`] hands over.
pub fn set_context_receiver(receiver: Receiver, cx: &mut App) {
    cx.set_global(ContextReceiver(receiver));
}

/// Adds the items to the message that the user writes to the agent. This happens after the
/// current update, so a view can call it while it handles an action.
pub fn add_to_agent(
    workspace: &WeakEntity<Workspace>,
    items: Vec<ContextItem>,
    window: &mut Window,
    cx: &mut App,
) {
    if items.is_empty() {
        return;
    }
    let Some(receiver) = cx
        .try_global::<ContextReceiver>()
        .map(|receiver| receiver.0)
    else {
        return;
    };
    let workspace = workspace.clone();
    window.defer(cx, move |window, cx| {
        workspace
            .update(cx, |workspace, cx| receiver(workspace, items, window, cx))
            .ok();
    });
}
