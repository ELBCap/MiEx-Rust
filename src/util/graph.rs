//! Ordering the nodes of a graph.

use std::fmt;

/// The index of a node that depends on itself.
#[derive(Debug, PartialEq, Eq)]
pub struct Cycle(pub usize);

impl fmt::Display for Cycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node {} depends on itself", self.0)
    }
}

enum Visit {
    Enter(usize),
    Leave(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    New,
    Open,
    Done,
}

/// Everything that `roots` depend on, including themselves, with the inputs of a node before the
/// node. `inputs` appends the inputs of a node to a list.
pub fn evaluation_order(
    node_count: usize,
    roots: impl IntoIterator<Item = usize>,
    inputs: impl Fn(usize, &mut Vec<usize>),
) -> Result<Vec<usize>, Cycle> {
    let mut states = vec![State::New; node_count];
    let mut order = Vec::new();
    let mut stack = Vec::new();
    let mut found = Vec::new();
    for root in roots {
        stack.push(Visit::Enter(root));
        while let Some(visit) = stack.pop() {
            match visit {
                Visit::Leave(node) => {
                    states[node] = State::Done;
                    order.push(node);
                }
                Visit::Enter(node) => match states[node] {
                    State::Done => {}
                    // Only the nodes between the root and this one are open.
                    State::Open => return Err(Cycle(node)),
                    State::New => {
                        states[node] = State::Open;
                        stack.push(Visit::Leave(node));
                        inputs(node, &mut found);
                        stack.extend(found.drain(..).rev().map(Visit::Enter));
                    }
                },
            }
        }
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(edges: &[&[usize]], roots: &[usize]) -> Result<Vec<usize>, Cycle> {
        evaluation_order(edges.len(), roots.iter().copied(), |n, out| out.extend(edges[n]))
    }

    #[test]
    fn inputs_come_first() {
        assert_eq!(order(&[&[1, 2], &[2], &[], &[0]], &[0]), Ok(vec![2, 1, 0]));
        assert_eq!(order(&[&[1, 1], &[], &[0]], &[2, 1]), Ok(vec![1, 0, 2]));
    }

    #[test]
    fn finds_cycles() {
        assert_eq!(order(&[&[1], &[2], &[0]], &[0]), Err(Cycle(0)));
        assert_eq!(order(&[&[], &[1]], &[1]), Err(Cycle(1)));
    }
}
