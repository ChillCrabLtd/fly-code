//! Decides how the entries of a session follow each other: which belong together and how far
//! apart they are.

/// What matters about an entry for the entries around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    /// A message of the user, which starts a turn.
    Message,
    /// Text for the user.
    Answer,
    Thought,
    /// Something that has no size, such as an answer without text yet.
    Empty,
    /// A finished tool call that only gathered information.
    FinishedTool,
    /// A tool call that should stay in view, as it runs, failed or changed files.
    Tool,
    Other,
}

/// How an entry is drawn because of its neighbors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Row {
    /// The space above the entry, in pixels at the default font size.
    pub gap: u16,
    pub group: Group,
    /// Whether the next entry starts a new turn.
    pub ends_turn: bool,
}

/// Several finished tool calls that are summed up in one line until the user opens it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Group {
    #[default]
    None,
    /// The first entry of a group, which also draws its summary, and the entry after the group.
    Start { end: usize },
    /// A later entry of the group that starts at `start`.
    Member { start: usize },
}

/// How many finished tool calls in a row are summed up.
const MIN_GROUPED_TOOLS: usize = 3;

fn is_groupable(kind: EntryKind) -> bool {
    matches!(
        kind,
        EntryKind::FinishedTool | EntryKind::Thought | EntryKind::Empty
    )
}

fn is_line(kind: EntryKind) -> bool {
    matches!(
        kind,
        EntryKind::FinishedTool | EntryKind::Tool | EntryKind::Thought
    )
}

fn gap_between(previous: Option<EntryKind>, kind: EntryKind) -> u16 {
    match (previous, kind) {
        (_, EntryKind::Empty) => 0,
        (None, _) => 14,
        (_, EntryKind::Message) => 2,
        (Some(EntryKind::Message), _) => 14,
        (Some(previous), kind) if is_line(previous) && is_line(kind) => 2,
        (Some(previous), kind) if is_line(previous) || is_line(kind) => 10,
        _ => 12,
    }
}

/// Lays out the entries. While the agent works, the last entries are not grouped yet.
pub(crate) fn lay_out(kinds: &[EntryKind], is_running: bool) -> Vec<Row> {
    let mut rows = Vec::with_capacity(kinds.len());
    let mut previous = None;
    for (index, kind) in kinds.iter().enumerate() {
        rows.push(Row {
            gap: gap_between(previous, *kind),
            group: Group::None,
            ends_turn: kinds.get(index + 1) == Some(&EntryKind::Message),
        });
        if *kind != EntryKind::Empty {
            previous = Some(*kind);
        }
    }

    let mut start = 0;
    while start < kinds.len() {
        let length = kinds[start..]
            .iter()
            .take_while(|kind| is_groupable(**kind))
            .count();
        let end = start + length;
        let tools = kinds[start..end]
            .iter()
            .filter(|kind| **kind == EntryKind::FinishedTool)
            .count();
        let is_settled = end < kinds.len() || !is_running;
        if tools >= MIN_GROUPED_TOOLS && is_settled {
            let before = kinds[..start]
                .iter()
                .rfind(|kind| **kind != EntryKind::Empty)
                .copied();
            rows[start].gap = gap_between(before, EntryKind::FinishedTool);
            rows[start].group = Group::Start { end };
            for row in &mut rows[start + 1..end] {
                row.group = Group::Member { start };
            }
        }
        start = end + 1;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use EntryKind::*;

    fn groups(kinds: &[EntryKind], is_running: bool) -> Vec<Group> {
        lay_out(kinds, is_running)
            .into_iter()
            .map(|row| row.group)
            .collect()
    }

    #[test]
    fn groups_finished_tools() {
        let kinds = [
            Message,
            FinishedTool,
            Thought,
            FinishedTool,
            FinishedTool,
            Answer,
        ];
        assert_eq!(
            groups(&kinds, true),
            [
                Group::None,
                Group::Start { end: 5 },
                Group::Member { start: 1 },
                Group::Member { start: 1 },
                Group::Member { start: 1 },
                Group::None,
            ]
        );
    }

    #[test]
    fn keeps_the_last_tools_apart_while_running() {
        let kinds = [Message, FinishedTool, FinishedTool, FinishedTool];
        assert_eq!(groups(&kinds, true), [Group::None; 4]);
        assert_eq!(groups(&kinds, false)[1], Group::Start { end: 4 });
    }

    #[test]
    fn does_not_group_a_few_tools_or_important_ones() {
        let kinds = [FinishedTool, FinishedTool, Tool, FinishedTool, Answer];
        assert_eq!(groups(&kinds, false), [Group::None; 5]);
    }

    #[test]
    fn marks_the_end_of_turns() {
        let rows = lay_out(&[Message, Answer, Message, Answer], false);
        let ends = rows.iter().map(|row| row.ends_turn).collect::<Vec<_>>();
        assert_eq!(ends, [false, true, false, false]);
    }
}
