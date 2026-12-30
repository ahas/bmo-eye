//! What more than one file of tests stands on: a folder of a test's own, settings with no backend, a stand-in
//! server, an address nothing answers on, a Korean question and a look as a caller sends it.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use bmo_eye_client::{Mode, NewLook, NewOptions, SourceRef};
use eye_server::config::Settings;

/// A folder of one test's own, by its canonical path, taken away when it goes out of scope.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
  pub(crate) fn new(name: &str) -> Self {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let made =
      Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("eye-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&made);
    std::fs::create_dir_all(&made).unwrap();

    Self(std::fs::canonicalize(made).unwrap())
  }
}

impl Deref for Scratch {
  type Target = Path;

  fn deref(&self) -> &Path {
    &self.0
  }
}

impl Drop for Scratch {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// The settings of a service whose store stands in `dir`, with a gateway it holds no key of, so nothing is asked,
/// and every other key at its default.
pub(crate) fn settings_at(dir: &Path) -> Settings {
  Settings::parse(&format!(
    "listen = \"127.0.0.1:0\"\nroot = {root:?}\ntoken_file = {token:?}\n[gateway]\naddress = \"http://127.0.0.1:9\"\n\
     key_file = {key:?}\n",
    root = dir.to_string_lossy(),
    token = dir.join("token").to_string_lossy(),
    key = dir.join("gateway.key").to_string_lossy(),
  ))
  .unwrap()
}

/// Serves a stand-in on a loopback port of its own and answers its address.
pub(crate) async fn serve(router: Router) -> String {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  address
}

/// An address nothing answers on for as long as the socket is held: bound, so no other test takes the port, and
/// never listening.
pub(crate) fn silent() -> (tokio::net::TcpSocket, String) {
  let socket = tokio::net::TcpSocket::new_v4().unwrap();
  socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
  let address = format!("http://{}", socket.local_addr().unwrap());
  (socket, address)
}

/// A Korean question, its syllables counted out rather than written into the test.
pub(crate) fn korean(syllables: u32) -> String {
  (0..syllables).map(|at| char::from_u32(0xac00 + at * 29).unwrap()).collect()
}

/// A look as a caller sends it, every option left to its default.
pub(crate) fn new_look(mode: Mode, question: &str, sources: Vec<SourceRef>) -> NewLook {
  NewLook {
    mode,
    question: question.into(),
    sources,
    options: NewOptions::default(),
    labels: Default::default(),
    agent: None,
  }
}

/// A look at one upload.
pub(crate) fn upload_look(mode: Mode, question: &str, upload_id: i64) -> NewLook {
  new_look(mode, question, vec![SourceRef::Upload { upload_id }])
}
