//! The pool of local engine nodes: which node reads a look now, and which is free for the next. A node
//! reads one look at a time, so a look asks the pool for a free node and waits while every node reads
//! one (`docs/modes.md`, 「The rule every mode follows」).

use std::sync::Arc;

use futures_util::future::select_all;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::chain::Rung;

/// One node of the pool: the rung that asks it and a semaphore of a single permit that stands for the
/// node being free. The permit is taken while the node reads a look and let go when it answers or fails.
struct PoolNode {
  rung: Rung,
  free: Arc<Semaphore>,
}

/// The local engine nodes as one pool, in the order the settings name them.
pub struct NodePool {
  nodes: Vec<PoolNode>,
}

/// A node held for one look: the node stands busy while the guard stands and free once it drops. The
/// permit is never read; holding it is what keeps the node busy, and dropping it is what lets it go.
pub struct NodeGuard {
  _permit: OwnedSemaphorePermit,
  index: usize,
  rung: Rung,
}

impl NodeGuard {
  /// The rung of the node this guard holds, which the look is sent to.
  pub fn rung(&self) -> &Rung {
    &self.rung
  }

  /// The node's place in the pool, which the chain marks tried when the look fails on it.
  pub fn index(&self) -> usize {
    self.index
  }
}

impl NodePool {
  /// The pool over the local rungs, in the order the settings name them.
  pub fn new(rungs: Vec<Rung>) -> NodePool {
    NodePool {
      nodes: rungs
        .into_iter()
        .map(|rung| PoolNode {
          rung,
          free: Arc::new(Semaphore::new(1)),
        })
        .collect(),
    }
  }

  /// Whether the pool holds no node.
  pub fn is_empty(&self) -> bool {
    self.nodes.is_empty()
  }

  /// Whether the node at `index` reads a look now.
  pub fn busy(&self, index: usize) -> bool {
    self.nodes.get(index).map(|node| node.free.available_permits() == 0).unwrap_or(false)
  }

  /// Takes a free node that is not among `tried`, waiting while every other node reads a look. None
  /// where the pool holds no node or every node it holds is among `tried`.
  pub async fn acquire(&self, tried: &[usize]) -> Option<NodeGuard> {
    let candidates: Vec<usize> = (0..self.nodes.len()).filter(|i| !tried.contains(i)).collect();
    if candidates.is_empty() {
      return None;
    }
    let asking: Vec<_> = candidates
      .iter()
      .map(|&i| Box::pin(self.nodes[i].free.clone().acquire_owned()))
      .collect();
    let (acquired, won, _) = select_all(asking).await;
    // A node's semaphore is never closed, so the acquire only errs where it cannot; that reads as no node.
    let permit = acquired.ok()?;
    let index = candidates[won];
    Some(NodeGuard {
      _permit: permit,
      index,
      rung: self.nodes[index].rung.clone(),
    })
  }
}
