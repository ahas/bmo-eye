//! The work behind one look: the sources, a video's frames and speech, then the chain (`docs/modes.md`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bmo_eye_client::State as LookState;
use bmo_eye_client::*;

use crate::admission::NAMESPACE;
use crate::chain::Chain;
use crate::config::{Settings, expand};
use crate::ground::Ground;
use crate::media::{self, ImagePart, Material};
use crate::routes::App;
use crate::store::Outcome;

/// The folder one look's work is written into, taken away when it goes out of scope. Nothing makes it before
/// something is written.
struct WorkDir(PathBuf);

impl WorkDir {
  fn of(settings: &Settings, look: i64) -> WorkDir {
    WorkDir(expand(&settings.media.work_dir).join(format!("look-{look}")))
  }
}

impl Drop for WorkDir {
  fn drop(&mut self) {
    if let Err(e) = std::fs::remove_dir_all(&self.0)
      && e.kind() != std::io::ErrorKind::NotFound
    {
      eprintln!("bmo-eye: the work folder {}: {e}", self.0.display());
    }
  }
}

/// Runs a look to its end and records what came of it.
pub(crate) async fn run_look(app: Arc<App>, id: i64, ground: Option<Ground>) {
  let look = match app.store.look(id) {
    Ok(l) => l,
    Err(_) => return,
  };
  if look.state == "stopped" {
    return;
  }
  let _ = app.store.set_running(id);
  let _ = app.store.event("look.running", &serde_json::json!({"id": id}));
  let mode = Mode::parse(&look.mode).unwrap_or(Mode::See);
  let outcome =
    prepare_and_answer(&app, &look, mode, ground.as_ref())
      .await
      .unwrap_or_else(|why| Outcome {
        error: Some(why),
        ..Outcome::default()
      });
  let state = if outcome.error.is_none() { LookState::Done } else { LookState::Failed };
  if let Err(e) = app.store.finish(id, state, &outcome) {
    let failed = Outcome {
      error: Some(e),
      ..outcome
    };
    let _ = app.store.finish(id, LookState::Failed, &failed);
    let _ = app.store.event("look.failed", &serde_json::json!({"id": id}));
    return;
  }
  let _ = app.store.event(
    if state == LookState::Done { "look.done" } else { "look.failed" },
    &serde_json::json!({"id": id, "backend": outcome.backend.map(|b| b.name)}),
  );
}

async fn prepare_and_answer(
  app: &App,
  look: &Look,
  mode: Mode,
  ground: Option<&Ground>,
) -> Result<Outcome, String> {
  let settings = &app.settings;
  let key = settings.identity_key(NAMESPACE);
  let question = crate::english::question(&settings.gate, key.as_deref(), &look.question, look.id).await;
  let material = gather(app, look, mode, ground, question).await?;
  let chain = Chain::for_options(settings, &look.options);
  // A document is asked page by page, so `pages` carries each page's own answer.
  if mode == Mode::Read && material.images.len() > 1 {
    return Ok(read_pages(settings, &chain, look, material).await);
  }
  Ok(chain.walk(settings, mode, &look.options, &material).await)
}

/// What the look's sources give a backend to read: their pictures, or a video's frames and speech.
async fn gather(
  app: &App,
  look: &Look,
  mode: Mode,
  ground: Option<&Ground>,
  question: String,
) -> Result<Material, String> {
  let settings = &app.settings;
  let work = WorkDir::of(settings, look.id);
  let mut images = Vec::new();
  let mut video: Option<PathBuf> = None;
  for (i, source) in look.sources.iter().enumerate() {
    let fetched = work.0.join(format!("{i}.mp4"));
    let (bytes, media, path) = media::read_source(settings, &app.store, source, ground, &fetched).await?;
    match mode {
      Mode::Watch => {
        // The video is always a copy this service wrote or fetched in its work folder, so ffprobe and ffmpeg
        // never open a path the caller named.
        video = match path {
          Some(p) => Some(p),
          None => {
            let p = work.0.join(format!("{i}.video"));
            let written = std::fs::create_dir_all(&work.0).is_ok() && std::fs::write(&p, &bytes).is_ok();
            if written { Some(p) } else { None }
          }
        };
      }
      _ if media == "application/pdf" => {
        let pdf = work.0.join(format!("{i}.pdf"));
        let _ = std::fs::create_dir_all(&work.0);
        std::fs::write(&pdf, &bytes).map_err(|e| e.to_string())?;
        let drawn = work.0.join(format!("{i}-pages"));
        images.append(&mut media::pdf_pages(&pdf, &drawn, look.options.pages.as_deref())?);
      }
      _ => images.push(ImagePart {
        bytes,
        media_type: media,
      }),
    }
  }
  if mode == Mode::Watch {
    let video = video.ok_or("the video could not be read")?;
    return video_material(settings, look, &work, &video, question).await;
  }
  Ok(Material {
    text: question,
    images,
    ..Material::default()
  })
}

/// A video as a backend reads it: its frames, its length and, where the look asks for it, what was said.
async fn video_material(
  settings: &Settings,
  look: &Look,
  work: &WorkDir,
  video: &Path,
  question: String,
) -> Result<Material, String> {
  let options = &look.options;
  let (frames, fps) = media::frames(
    settings,
    video,
    &work.0.join("frames"),
    options.max_frames,
    options.fps,
    options.start_s,
    options.end_s,
  )
  .map_err(|e| format!("the frames: {e}"))?;
  if frames.is_empty() {
    return Err("no frame was taken from the video".into());
  }
  let mut material = Material {
    text: question.clone(),
    duration_s: media::probe_duration(settings, video).ok(),
    frames: Some(Frames {
      count: frames.len() as i64,
      fps,
      tokens_per_frame: None,
    }),
    images: frames,
    speech: None,
    speech_failed: false,
  };
  if options.speech {
    match heard(settings, work, video, &options.language, look.id).await {
      Ok(Some(speech)) => {
        material.text = format!("{question}\n\n[Speech transcript]\n{}", speech.text);
        material.speech = Some(speech);
      }
      Ok(None) => {}
      Err(()) => material.speech_failed = true,
    }
  }
  Ok(material)
}

/// What was said in the video, none where it has no sound track or no words. A failure is logged here and its
/// words go no further.
async fn heard(
  settings: &Settings,
  work: &WorkDir,
  video: &Path,
  language: &str,
  look: i64,
) -> Result<Option<Speech>, ()> {
  let logged = |step: &str, why: String| eprintln!("bmo-eye: the {step} of look {look}: {why}");
  if !media::has_audio(settings, video).map_err(|e| logged("sound track", e))? {
    return Ok(None);
  }
  let wav = work.0.join("audio.wav");
  media::audio(settings, video, &wav).map_err(|e| logged("audio", e))?;
  media::speech(settings, &wav, language, look).await.map_err(|e| logged("speech", e))
}

/// Asks the chain about each page alone and stops at the first page no backend answers. The look's outcome is the
/// first page's, with the pages answered so far.
async fn read_pages(settings: &Settings, chain: &Chain, look: &Look, material: Material) -> Outcome {
  let mut collected = Vec::new();
  let mut first: Option<Outcome> = None;
  for (i, image) in material.images.into_iter().enumerate() {
    let one = Material {
      text: material.text.clone(),
      images: vec![image],
      ..Material::default()
    };
    let outcome = chain.walk(settings, Mode::Read, &look.options, &one).await;
    let page = outcome.answer.as_ref().map(|a| Page {
      page: i as i64 + 1,
      text: a.text.clone(),
      truncated: a.truncated,
    });
    first.get_or_insert(outcome);
    let Some(page) = page else { break };
    collected.push(page);
  }
  let mut outcome = first.unwrap_or_default();
  if !collected.is_empty() {
    outcome.pages = Some(collected);
  }
  outcome
}
