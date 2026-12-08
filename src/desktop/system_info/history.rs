//! Undo and redo for the overlay editor.

use std::collections::VecDeque;

use crate::overlay::model::Layout;

/// Steps kept in each direction.
const LIMIT: usize = 100;

/// Layouts before each edit, and layouts that an undo replaced.
#[derive(Default)]
pub struct History {
    undo: VecDeque<Layout>,
    redo: Vec<Layout>,
}

impl History {
    /// Remembers the layout before an edit. A new edit ends the redo steps.
    pub fn record(&mut self, before: &Layout) {
        self.push_undo(before.clone());
        self.redo.clear();
    }

    /// The layout before the last edit.
    pub fn undo(&mut self, current: &Layout) -> Option<Layout> {
        let previous = self.undo.pop_back()?;
        self.redo.push(current.clone());
        Some(previous)
    }

    /// The layout that the last undo replaced.
    pub fn redo(&mut self, current: &Layout) -> Option<Layout> {
        let next = self.redo.pop()?;
        self.push_undo(current.clone());
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn push_undo(&mut self, layout: Layout) {
        if self.undo.len() == LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(layout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::model::tests::sensor;

    fn layout(id: u32) -> Layout {
        Layout {
            texts: vec![sensor(id, "cpu.load")],
            shapes: Vec::new(),
        }
    }

    #[test]
    fn undo_and_redo_walk_the_history() {
        let mut history = History::default();
        assert_eq!(history.undo(&layout(1)), None);
        history.record(&layout(1));
        assert_eq!(history.undo(&layout(2)), Some(layout(1)));
        assert_eq!(history.redo(&layout(1)), Some(layout(2)));
        assert_eq!(history.redo(&layout(2)), None);
    }

    #[test]
    fn history_caps_at_100() {
        let mut history = History::default();
        for id in 0..150 {
            history.record(&layout(id));
        }
        let mut current = layout(999);
        let mut steps = 0;
        while let Some(previous) = history.undo(&current) {
            current = previous;
            steps += 1;
        }
        assert_eq!(steps, 100);
        assert_eq!(current, layout(50));
    }

    #[test]
    fn redo_clears_after_new_record() {
        let mut history = History::default();
        history.record(&layout(1));
        assert!(history.undo(&layout(2)).is_some());
        history.record(&layout(1));
        assert_eq!(history.redo(&layout(3)), None);
    }
}
