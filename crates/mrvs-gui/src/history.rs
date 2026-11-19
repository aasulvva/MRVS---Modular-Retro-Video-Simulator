//! Undo and redo, as snapshots of the whole [`Graph`].
//!
//! The editor changes the graph directly and calls [`History::commit`] once a gesture is over (no
//! drag in progress), so dragging a slider or a node is one step, however many frames it took.

use mrvs_core::graph::Graph;

/// How many steps undo goes back.
const LIMIT: usize = 200;

/// The states before and after the current one.
#[derive(Debug, Clone)]
pub struct History {
    undo: Vec<Graph>,
    redo: Vec<Graph>,
    /// The last committed state.
    current: Graph,
}

impl History {
    pub fn new(graph: &Graph) -> Self {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
            current: graph.clone(),
        }
    }

    /// Records `graph` as a step if it differs from the last one. Returns whether it did.
    pub fn commit(&mut self, graph: &Graph) -> bool {
        if *graph == self.current {
            return false;
        }
        let previous = std::mem::replace(&mut self.current, graph.clone());
        self.undo.push(previous);
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    /// Goes back one step (committing `graph` first if it has changed). Returns whether it did.
    pub fn undo(&mut self, graph: &mut Graph) -> bool {
        self.commit(graph);
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo
            .push(std::mem::replace(&mut self.current, previous));
        *graph = self.current.clone();
        true
    }

    /// Goes forward one step. Returns whether it did. An uncommitted change to `graph` is a new
    /// step, which ends the redo history.
    pub fn redo(&mut self, graph: &mut Graph) -> bool {
        if self.commit(graph) {
            return false;
        }
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.current, next));
        *graph = self.current.clone();
        true
    }

    pub fn can_undo(&self, graph: &Graph) -> bool {
        !self.undo.is_empty() || *graph != self.current
    }

    pub fn can_redo(&self, graph: &Graph) -> bool {
        !self.redo.is_empty() && *graph == self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeded(seed: u64) -> Graph {
        let mut g = Graph::new();
        g.set_seed(seed);
        g
    }

    #[test]
    fn undo_and_redo_steps() {
        let mut g = seeded(0);
        let mut h = History::new(&g);
        assert!(!h.can_undo(&g));
        g.set_seed(1);
        assert!(h.commit(&g));
        assert!(!h.commit(&g), "no change, no step");
        g.set_seed(2);
        // Not committed yet: undo commits it first, then steps back to 1.
        assert!(h.can_undo(&g));
        assert!(h.undo(&mut g));
        assert_eq!(g.seed(), 1);
        assert!(h.undo(&mut g));
        assert_eq!(g.seed(), 0);
        assert!(!h.undo(&mut g));
        assert!(h.redo(&mut g));
        assert_eq!(g.seed(), 1);
        assert!(h.can_redo(&g));
        // A new change ends the redo history.
        g.set_seed(5);
        assert!(!h.can_redo(&g));
        assert!(!h.redo(&mut g));
        assert_eq!(g.seed(), 5);
        assert!(h.undo(&mut g));
        assert_eq!(g.seed(), 1);
    }

    #[test]
    fn intermediate_states_are_one_step() {
        let mut g = seeded(0);
        let mut h = History::new(&g);
        // A drag: many changes, one commit at the end.
        for seed in 1..=10 {
            g.set_seed(seed);
        }
        h.commit(&g);
        h.undo(&mut g);
        assert_eq!(g.seed(), 0);
    }

    #[test]
    fn steps_are_limited() {
        let mut g = seeded(0);
        let mut h = History::new(&g);
        for seed in 1..=(LIMIT as u64 + 10) {
            g.set_seed(seed);
            h.commit(&g);
        }
        while h.undo(&mut g) {}
        assert_eq!(g.seed(), 10);
    }
}
