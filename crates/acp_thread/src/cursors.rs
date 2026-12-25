//! Positions in a session that the agent can go back to or fork the session at.

use crate::{AcpThread, AgentThreadEntry, AssistantMessageChunk, MessageIdentity, MessageKind};
use agent_client_protocol::{
    schema::MaybeUndefined,
    v1::schema::{self as v1, CursorAnchor, CursorAnchorPosition},
    v2::schema as v2,
};
use anyhow::{Context as _, Result, anyhow};
use collections::IndexMap;
use gpui::{Context, Task};

/// What the agent offers to do at a position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorUse {
    Fork,
    Rewind,
}

#[derive(Default)]
pub(crate) struct SessionCursors(IndexMap<v1::CursorId, SessionCursor>);

struct SessionCursor {
    anchor: CursorAnchor,
    can_fork: bool,
    can_rewind: bool,
}

impl AcpThread {
    pub(crate) fn update_cursor(&mut self, update: v1::CursorUpdate, cx: &mut Context<Self>) {
        if !self.cursors.0.contains_key(&update.cursor_id) {
            let Some(anchor) = update.anchor else {
                log::warn!("the agent announced a session cursor without an anchor");
                return;
            };
            self.cursors.0.insert(
                update.cursor_id.clone(),
                SessionCursor {
                    anchor,
                    can_fork: false,
                    can_rewind: false,
                },
            );
        }
        if let Some(cursor) = self.cursors.0.get_mut(&update.cursor_id) {
            match update.capabilities {
                MaybeUndefined::Value(capabilities) => {
                    cursor.can_fork = capabilities.fork.is_some();
                    cursor.can_rewind = capabilities.rewind.is_some();
                }
                MaybeUndefined::Null => {
                    cursor.can_fork = false;
                    cursor.can_rewind = false;
                }
                MaybeUndefined::Undefined => {}
            }
        }
        cx.notify();
    }

    /// Finds a position with exactly `entry_count` entries before it at which the agent offers
    /// `purpose`.
    pub fn cursor_at(&self, entry_count: usize, purpose: CursorUse) -> Option<v2::CursorId> {
        let (id, _) = self.cursors.0.iter().rev().find(|(_, cursor)| {
            let is_offered = match purpose {
                CursorUse::Fork => cursor.can_fork,
                CursorUse::Rewind => cursor.can_rewind,
            };
            is_offered && self.entries_before(&cursor.anchor) == Some(entry_count)
        })?;
        Some(v2::CursorId::new(id.0.clone()))
    }

    /// How many entries come before a cursor, unless its place is unknown or inside of an entry.
    fn entries_before(&self, anchor: &CursorAnchor) -> Option<usize> {
        let (index, is_first, is_last, position) = match anchor {
            CursorAnchor::UserMessage(anchor) => {
                let index = self.entries.iter().position(|entry| {
                    matches!(entry, AgentThreadEntry::UserMessage(message)
                        if is_message(&message.identity, &anchor.message_id))
                })?;
                (index, true, true, &anchor.position)
            }
            CursorAnchor::AgentMessage(anchor) => {
                let (index, is_first, is_last) =
                    self.chunk_position(MessageKind::Assistant, &anchor.message_id)?;
                (index, is_first, is_last, &anchor.position)
            }
            CursorAnchor::AgentThought(anchor) => {
                let (index, is_first, is_last) =
                    self.chunk_position(MessageKind::Thought, &anchor.message_id)?;
                (index, is_first, is_last, &anchor.position)
            }
            CursorAnchor::SessionMessage(anchor) => {
                let index = self.entries.iter().position(|entry| {
                    matches!(entry, AgentThreadEntry::SessionMessage(message)
                        if is_message(&message.identity, &anchor.message_id))
                })?;
                (index, true, true, &anchor.position)
            }
            CursorAnchor::ToolCall(anchor) => {
                let index = self.entries.iter().position(|entry| {
                    matches!(entry, AgentThreadEntry::ToolCall(call)
                        if call.id.0 == anchor.tool_call_id.0)
                })?;
                (index, true, true, &anchor.position)
            }
            CursorAnchor::Compaction(anchor) => {
                let index = self.entries.iter().position(|entry| {
                    matches!(entry, AgentThreadEntry::ContextCompaction(compaction)
                        if compaction.id.0 == anchor.compaction_id.0)
                })?;
                (index, true, true, &anchor.position)
            }
            _ => return None,
        };
        match position {
            CursorAnchorPosition::Before => is_first.then_some(index),
            CursorAnchorPosition::After => is_last.then_some(index + 1),
            _ => None,
        }
    }

    /// The entry with a part of the agent's answer, and whether that is its first and last part.
    fn chunk_position(&self, kind: MessageKind, id: &v1::MessageId) -> Option<(usize, bool, bool)> {
        self.entries.iter().enumerate().find_map(|(index, entry)| {
            let AgentThreadEntry::AssistantMessage(message) = entry else {
                return None;
            };
            let chunk = message
                .chunks
                .iter()
                .position(|chunk: &AssistantMessageChunk| {
                    chunk.kind() == kind && is_message(chunk.identity(), id)
                })?;
            Some((index, chunk == 0, chunk + 1 == message.chunks.len()))
        })
    }

    /// Removes what the agent has removed from the session.
    pub(crate) fn session_rewound(
        &mut self,
        update: v1::SessionRewound,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let cursor = self
            .cursors
            .0
            .get(&update.cursor_id)
            .context("the session was rewound to an unknown cursor")?;
        let index = self
            .entries_before(&cursor.anchor)
            .context("the session was rewound to an unknown position")?;
        self.flush_streaming_text(cx);
        self.cursors.0.shift_remove(&update.cursor_id);
        self.rewind_entries(index, cx);
        let removed = self
            .cursors
            .0
            .iter()
            .filter(|(_, cursor)| self.entries_before(&cursor.anchor).is_none())
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in removed {
            self.cursors.0.shift_remove(&id);
        }
        cx.notify();
        Ok(())
    }

    /// Asks the agent to forget everything after its first `entry_count` entries.
    pub fn rewind_to(&mut self, entry_count: usize, cx: &mut Context<Self>) -> Task<Result<()>> {
        let Some(cursor) = self.cursor_at(entry_count, CursorUse::Rewind) else {
            return Task::ready(Err(anyhow!("The agent cannot go back to this point")));
        };
        let rewind = self
            .connection
            .rewind_session(&self.session_id().clone(), cursor, cx);
        cx.spawn(async move |this, cx| {
            rewind.await?;
            this.read_with(cx, |this, _| {
                anyhow::ensure!(
                    this.entries.len() <= entry_count,
                    "The agent did not confirm that it went back"
                );
                Ok(())
            })?
        })
    }
}

fn is_message(identity: &MessageIdentity, id: &v1::MessageId) -> bool {
    match identity {
        MessageIdentity::Legacy(known) => known.as_ref() == Some(id),
        MessageIdentity::Keyed(known) => known.0 == id.0,
    }
}
