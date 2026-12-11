//! The node pool that spreads looks over the idle local engine nodes, tested on its own: a node is read
//! one look at a time, and a look is sent to a free node rather than piling onto the first.

use std::sync::Arc;

use eye_server::chain::Rung;
use eye_server::pool::NodePool;

/// A local rung for a node of the given name.
fn local(name: &str) -> Rung {
  Rung::Local {
    node: name.into(),
    address: "127.0.0.1:1".into(),
    model: "m".into(),
    key_file: "/dev/null".into(),
    images: false,
  }
}

#[tokio::test]
async fn the_pool_hands_out_each_free_node_in_order() {
  let pool = NodePool::new(vec![local("a"), local("b"), local("c")]);
  let g1 = pool.acquire(&[]).await.unwrap();
  let g2 = pool.acquire(&[]).await.unwrap();
  let g3 = pool.acquire(&[]).await.unwrap();
  assert_eq!(g1.rung().node().as_deref(), Some("a"));
  assert_eq!(g2.rung().node().as_deref(), Some("b"));
  assert_eq!(g3.rung().node().as_deref(), Some("c"));
  assert!(pool.busy(0) && pool.busy(1) && pool.busy(2));
  drop(g1);
  drop(g2);
  drop(g3);
  assert!(!pool.busy(0) && !pool.busy(1) && !pool.busy(2));
}

#[tokio::test]
async fn the_pool_lets_a_node_go_when_its_guard_drops() {
  let pool = NodePool::new(vec![local("a"), local("b")]);
  let g1 = pool.acquire(&[]).await.unwrap();
  assert!(pool.busy(0));
  assert!(!pool.busy(1));
  drop(g1);
  assert!(!pool.busy(0));
  // The freed node is handed out again.
  let g = pool.acquire(&[]).await.unwrap();
  assert_eq!(g.rung().node().as_deref(), Some("a"));
}

#[tokio::test]
async fn the_pool_skips_nodes_already_tried() {
  let pool = NodePool::new(vec![local("a"), local("b")]);
  let g = pool.acquire(&[0]).await.unwrap();
  assert_eq!(g.rung().node().as_deref(), Some("b"));
}

#[tokio::test]
async fn the_pool_returns_no_node_when_every_node_is_tried() {
  let pool = NodePool::new(vec![local("a")]);
  assert!(pool.acquire(&[0]).await.is_none());
}

#[tokio::test]
async fn the_pool_waits_for_a_node_to_come_free() {
  let pool = Arc::new(NodePool::new(vec![local("a"), local("b")]));
  let ga = pool.acquire(&[]).await.unwrap();
  let gb = pool.acquire(&[]).await.unwrap();
  // Both nodes read a look. A new look waits, and freeing one lets it through onto that node.
  let pool2 = pool.clone();
  let (tx, rx) = tokio::sync::oneshot::channel();
  tokio::spawn(async move {
    let guard = pool2.acquire(&[]).await.unwrap();
    let _ = tx.send(guard.index());
  });
  drop(ga);
  let index = rx.await.unwrap();
  assert_eq!(index, 0);
  drop(gb);
}
