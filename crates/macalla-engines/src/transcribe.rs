// SPDX-License-Identifier: MIT
//! transcribe.cpp, the runtime under every non-Apple engine.
//!
//! What the engines on it share: loading a model quietly, and for a streaming
//! model, a session that lives on a thread of its own.
//!
//! Why a thread. `transcribe_cpp::Session::stream` returns a stream that
//! borrows the session for as long as it is open, and
//! [`macalla_core::stt::SttEngine::stream`] has to return a stream that owns
//! everything it needs. A value holding both a session and a borrow of that
//! same session cannot be written without `unsafe`. So the session never
//! leaves one thread: the engine and each stream send it work over channels,
//! and the borrow begins and ends inside that thread's loop.
//!
//! Input is a bounded channel, so a file pushed faster than the model takes it
//! waits instead of piling up in memory -- the backpressure the Apple engine
//! applies too. Live audio never gets that far ahead.
//!
//! One stream at a time, which is the product: the record loop finishes or
//! drops a stream before it opens the next. A second stream opened while the
//! first is still alive waits behind it.

use crate::models::{Family, ModelSpec};
use macalla_core::audio::{AudioSegment, SAMPLE_RATE};
use macalla_core::stt::{SttEngine, SttStream, Transcript};
use macalla_core::{Error, Result};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::Mutex;

/// Open the engine for a model already in the store. The registry has checked
/// the language and found the file; the family decides the rest.
pub(crate) fn open(spec: &'static ModelSpec, path: &Path) -> Result<Box<dyn SttEngine>> {
    Ok(match spec.family {
        Family::Parakeet => Box::new(crate::parakeet::ParakeetEngine::load(path)?),
        Family::Nemotron => Box::new(crate::nemotron::NemotronEngine::load(path)?),
        Family::Whisper => Box::new(crate::whisper::WhisperEngine::load(spec, path)?),
        Family::CohereV2 => Box::new(crate::cohere::CohereEngine::load(spec, path)?),
        Family::Voxtral => Box::new(crate::voxtral::VoxtralEngine::load(path)?),
        // The registry lists no engine on it, so this is a bug if reached.
        Family::NemotronDiarization => {
            return Err(Error::Stt {
                engine: "registry",
                message: format!("{} is not a transcription model", spec.id),
            })
        }
    })
}

/// Pushes queued for the session before the next one waits: five seconds of
/// the record loop's 100 ms chunks.
const QUEUE: usize = 50;

/// A model and one session on it.
pub(crate) struct Loaded {
    pub model: transcribe_cpp::Model,
    pub session: transcribe_cpp::Session,
    /// Open until the model's first run returns ([`crate::gpu::Fence`]).
    /// Last, so it ends after the model and session are freed.
    pub fence: crate::gpu::Fence,
}

/// Load a model file with the runtime started: logging quieted and backends
/// registered, once per process each. Shared by every user of the runtime,
/// the diarization separator included, which opens its own kind of session.
///
/// Every model in the process loads here, so this is where a load on the
/// graphics card is fenced ([`crate::CardTrial`]): begun before the
/// backends are registered (which already runs the card's driver) and the
/// model loads, ended at once if the model landed on the processor, and
/// otherwise by its first run, which the caller owns along with the
/// returned fence.
pub(crate) fn load_model(path: &Path, engine: &'static str) -> Result<Fenced> {
    // The library prints decoder statistics to stderr on every run.
    // Once, before any model exists, per its contract.
    static QUIET: std::sync::Once = std::sync::Once::new();
    QUIET.call_once(transcribe_cpp::disable_logging);
    let (fence, place) = crate::gpu::begin(engine);
    backends().map_err(|message| Error::Stt {
        engine,
        message: message.clone(),
    })?;
    let options = transcribe_cpp::ModelOptions {
        backend: match place {
            crate::gpu::Place::Default => transcribe_cpp::Backend::Auto,
            crate::gpu::Place::Processor => transcribe_cpp::Backend::Cpu,
        },
        ..Default::default()
    };
    let started = std::time::Instant::now();
    let model = transcribe_cpp::Model::load_with(path, &options).map_err(|e| Error::Stt {
        engine,
        message: format!("loading {}: {e}", path.display()),
    })?;
    let device = model.device().ok().map(|d| d.device_type);
    fence.loaded_on(match device {
        Some(transcribe_cpp::DeviceType::Cpu | transcribe_cpp::DeviceType::Accel) => {
            crate::gpu::Device::Processor
        }
        Some(_) => crate::gpu::Device::Card,
        None => crate::gpu::Device::Unknown,
    });
    tracing::info!(
        engine,
        backend = %model.backend(),
        // Which kind of device the runtime says the model is on, for the
        // log only: a start on the graphics card does not trust it.
        device = ?device,
        load_ms = started.elapsed().as_millis() as u64,
        "model loaded"
    );
    Ok(Fenced { model, fence })
}

/// A model and its fence, in this order, so that an early return drops the
/// model before the fence ends.
pub(crate) struct Fenced {
    pub model: transcribe_cpp::Model,
    pub fence: crate::gpu::Fence,
}

/// Load a model from a file in the store. The first load on a machine compiles
/// the Metal shader library and takes around ten seconds; every later one is
/// under half a second.
pub(crate) fn load(path: &Path, engine: &'static str) -> Result<Loaded> {
    let fenced = load_model(path, engine)?;
    let session = fenced.model.session().map_err(|e| Error::Stt {
        engine,
        message: format!("opening a session: {e}"),
    })?;
    let Fenced { model, fence } = fenced;
    Ok(Loaded {
        model,
        session,
        fence,
    })
}

/// The mask to register backends under, or `None` for the runtime's own
/// default. Only a build with a backend to switch off is ever narrowed.
fn backend_mask(gpu_allowed: bool, switchable: bool) -> Option<transcribe_cpp::BackendMask> {
    (switchable && !gpu_allowed).then_some(transcribe_cpp::BackendMask::CPU)
}

/// Register the compute backends, once per process, before the first model.
///
/// Where the build ships them as loadable modules (Windows x64), this loads
/// them from the folder holding the transcribe.cpp library, the executable's
/// own, and the CPU module picked is the best one this PC's processor runs.
/// Elsewhere they are compiled in and this does nothing. Unless an app has
/// allowed the graphics card ([`crate::set_gpu_allowed`]), only the CPU is
/// registered where there is a card to keep out.
/// The contract allows one attempt per process, so the outcome is kept and
/// every later load gets the same answer.
fn backends() -> std::result::Result<(), &'static String> {
    static INIT: std::sync::OnceLock<std::result::Result<(), String>> = std::sync::OnceLock::new();
    INIT.get_or_init(|| {
        match backend_mask(crate::gpu::gpu_allowed(), crate::GPU_SWITCHABLE) {
            Some(mask) => {
                tracing::info!("graphics card not allowed; registering the CPU only");
                transcribe_cpp::init_backends_with(None::<&Path>, mask)
            }
            None => transcribe_cpp::init_backends_default(),
        }
        .map_err(|e| format!("registering compute backends: {e}"))?;
        let devices: Vec<String> = transcribe_cpp::devices()
            .iter()
            .map(|d| format!("{} ({})", d.name, d.description))
            .collect();
        tracing::info!(devices = ?devices, "compute devices");
        Ok(())
    })
    .as_ref()
    .map(|_| ())
}

/// A session for one-shot runs, the batch engines' path. One session is not
/// reentrant and `SttEngine::transcribe` takes `&self`, so it sits behind a
/// lock; one dictation at a time is the product anyway. Unlike [`Worker`] it
/// frees the model on the thread that drops it.
pub(crate) struct Batch {
    engine: &'static str,
    session: Mutex<transcribe_cpp::Session>,
    model: transcribe_cpp::Model,
    fence: crate::gpu::Fence,
}

impl Batch {
    pub(crate) fn new(loaded: Loaded, engine: &'static str) -> Self {
        Self {
            engine,
            session: Mutex::new(loaded.session),
            model: loaded.model,
            fence: loaded.fence,
        }
    }

    pub(crate) fn model(&self) -> &transcribe_cpp::Model {
        &self.model
    }

    /// Transcribe audio that already exists, as one committed transcript.
    pub(crate) fn run(
        &self,
        audio: &AudioSegment,
        options: &transcribe_cpp::RunOptions,
    ) -> Result<Transcript> {
        let started = std::time::Instant::now();
        let result = {
            // Recovered, not refused, if an earlier run panicked: see
            // `lock_recovering` for why that is safe for this FFI session.
            let mut session = crate::session_lock::lock_recovering(&self.session, self.engine);
            session.run(&audio.samples, options)
        };
        // The first run returned, an answer or an error alike.
        self.fence.ran();
        let result = result.map_err(|e| Error::Stt {
            engine: self.engine,
            message: e.to_string(),
        })?;
        tracing::debug!(
            engine = self.engine,
            audio_ms = audio.duration_ms(),
            ms = started.elapsed().as_millis() as u64,
            "transcribed"
        );
        Ok(Transcript {
            text: result.text.trim().to_string(),
            is_final: true,
            start_ms: audio.start_ms,
            end_ms: audio.start_ms + audio.duration_ms(),
        })
    }
}

enum Job {
    Stream {
        run: transcribe_cpp::RunOptions,
        input: Receiver<Input>,
        output: Sender<Output>,
    },
    Run {
        samples: Vec<f32>,
        run: transcribe_cpp::RunOptions,
        reply: Sender<std::result::Result<String, String>>,
    },
}

enum Input {
    Samples(Vec<f32>),
    Finish,
}

enum Output {
    /// The text so far, whenever it changed.
    Text(String),
    Final(String),
    Failed(String),
}

/// A session on a thread of its own.
///
/// Dropping it closes the queue and waits for the thread to free the model.
/// The wait is the point: a model still being freed on another thread while
/// the process exits runs into ggml's own teardown of the Metal device, which
/// asserts and aborts -- `macalla transcribe` did exactly that, after printing
/// a complete transcript, until this joined. A stream still open at that
/// moment would keep the thread waiting on its input, so a stream must not
/// outlive its engine; the record loop finishes or drops it long before.
pub(crate) struct Worker {
    engine: &'static str,
    /// `None` only while dropping, so the queue is closed before the join.
    jobs: Option<SyncSender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    pub(crate) fn spawn(loaded: Loaded, engine: &'static str) -> Result<Self> {
        let (jobs, queue) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name(format!("{engine} session"))
            .spawn(move || serve(loaded, queue))
            .map_err(|e| Error::Stt {
                engine,
                message: format!("starting the session thread: {e}"),
            })?;
        Ok(Self {
            engine,
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    fn send(&self, job: Job) -> Result<()> {
        self.jobs
            .as_ref()
            .ok_or_else(|| stopped(self.engine))?
            .send(job)
            .map_err(|_| stopped(self.engine))
    }

    pub(crate) fn stream(&self, run: transcribe_cpp::RunOptions) -> Result<Box<dyn SttStream>> {
        let (input, queued) = mpsc::sync_channel(QUEUE);
        let (results, output) = mpsc::channel();
        self.send(Job::Stream {
            run,
            input: queued,
            output: results,
        })?;
        Ok(Box::new(WorkerStream {
            engine: self.engine,
            input,
            output,
            pushed: 0,
        }))
    }

    /// One-shot, for audio that already exists.
    pub(crate) fn run(
        &self,
        audio: &AudioSegment,
        run: transcribe_cpp::RunOptions,
    ) -> Result<String> {
        let (reply, answer) = mpsc::channel();
        self.send(Job::Run {
            samples: audio.samples.clone(),
            run,
            reply,
        })?;
        answer
            .recv()
            .map_err(|_| stopped(self.engine))?
            .map_err(|message| Error::Stt {
                engine: self.engine,
                message,
            })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn stopped(engine: &'static str) -> Error {
    Error::Stt {
        engine,
        message: "the session thread stopped".into(),
    }
}

/// The session's thread: one job at a time until the engine is dropped.
fn serve(mut loaded: Loaded, jobs: Receiver<Job>) {
    for job in jobs {
        match job {
            Job::Run {
                samples,
                run,
                reply,
            } => {
                let result = loaded
                    .session
                    .run(&samples, &run)
                    .map(|t| t.text.trim().to_string())
                    .map_err(|e| e.to_string());
                loaded.fence.ran();
                let _ = reply.send(result);
            }
            Job::Stream { run, input, output } => {
                stream(&mut loaded.session, &run, &input, &output, &loaded.fence)
            }
        }
    }
    drop(loaded.model);
}

/// One stream, start to finish, on the session's thread. Input closing without
/// a finish is an abandoned dictation, and dropping the stream resets the
/// session for the next one. The first feed that moved the model on, a
/// failure, or the finish ends `fence`.
fn stream(
    session: &mut transcribe_cpp::Session,
    run: &transcribe_cpp::RunOptions,
    input: &Receiver<Input>,
    output: &Sender<Output>,
    fence: &crate::gpu::Fence,
) {
    let mut stream = match session.stream(run, &transcribe_cpp::StreamOptions::default()) {
        Ok(stream) => stream,
        Err(e) => {
            let _ = output.send(Output::Failed(e.to_string()));
            return;
        }
    };
    while let Ok(item) = input.recv() {
        match item {
            Input::Samples(samples) => match stream.feed(&samples) {
                Ok(update) => {
                    if fed_the_model(&update) {
                        fence.ran();
                    }
                    if update.result_changed {
                        let _ = output.send(Output::Text(stream.text().display()));
                    }
                }
                Err(e) => {
                    fence.ran();
                    let _ = output.send(Output::Failed(e.to_string()));
                    return;
                }
            },
            Input::Finish => {
                let finished = stream.finalize();
                fence.ran();
                let done = match finished {
                    Ok(_) => Output::Final(stream.snapshot().text),
                    Err(e) => Output::Failed(e.to_string()),
                };
                let _ = output.send(done);
                return;
            }
        }
    }
}

/// Whether a feed moved the model on: audio committed, or text changed.
fn fed_the_model(update: &transcribe_cpp::StreamUpdate) -> bool {
    update.audio_committed_ms > 0 || update.result_changed
}

/// The record loop's end of a stream on the session's thread.
struct WorkerStream {
    engine: &'static str,
    input: SyncSender<Input>,
    output: Receiver<Output>,
    /// Samples pushed: the clock transcripts are placed on.
    pushed: u64,
}

impl WorkerStream {
    fn transcript(&self, text: &str, is_final: bool) -> Option<Transcript> {
        let text = text.trim();
        (!text.is_empty()).then(|| Transcript {
            text: text.to_string(),
            is_final,
            start_ms: 0,
            end_ms: self.pushed * 1_000 / SAMPLE_RATE as u64,
        })
    }

    fn failed(&self, message: String) -> Error {
        Error::Stt {
            engine: self.engine,
            message,
        }
    }

    /// Why the session's thread stopped listening, if it said.
    fn why_stopped(&self) -> Error {
        while let Ok(out) = self.output.try_recv() {
            if let Output::Failed(message) = out {
                return self.failed(message);
            }
        }
        stopped(self.engine)
    }
}

impl SttStream for WorkerStream {
    fn push(&mut self, samples: &[f32]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        self.input
            .send(Input::Samples(samples.to_vec()))
            .map_err(|_| self.why_stopped())?;
        self.pushed += samples.len() as u64;
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<Transcript>> {
        // Only the newest text matters: each one is the whole text so far.
        let mut latest = None;
        loop {
            match self.output.try_recv() {
                Ok(Output::Text(text)) => latest = Some(text),
                Ok(Output::Failed(message)) => return Err(self.failed(message)),
                // Sent only in answer to a finish, which consumes the stream.
                Ok(Output::Final(_)) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(stopped(self.engine)),
            }
        }
        Ok(latest
            .and_then(|text| self.transcript(&text, false))
            .into_iter()
            .collect())
    }

    fn finish(self: Box<Self>) -> Result<Vec<Transcript>> {
        self.input
            .send(Input::Finish)
            .map_err(|_| self.why_stopped())?;
        loop {
            match self.output.recv() {
                Ok(Output::Text(_)) => {}
                Ok(Output::Final(text)) => {
                    return Ok(self.transcript(&text, true).into_iter().collect())
                }
                Ok(Output::Failed(message)) => return Err(self.failed(message)),
                Err(_) => return Err(stopped(self.engine)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// Every model in the process loads in `load_model`, so the fence is
    /// begun there before anything touches the card: before the backends are
    /// registered, which runs the card's driver, and before the load.
    #[test]
    fn every_load_begins_its_graphics_card_fence_before_the_card_is_touched() {
        let source = include_str!("transcribe.rs");
        let body = &source[source.find("pub(crate) fn load_model(").unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        let begun = body.find("crate::gpu::begin(engine)").expect("begun");
        assert!(begun < body.find("backends()").expect("backends"));
        assert!(begun < body.find("Model::load_with(").expect("load"));
        assert!(
            body.contains("fence.loaded_on("),
            "a processor load ends at once"
        );
    }

    /// Every production source file in the crate, test modules cut off:
    /// exactly one way into a model, the fenced one above.
    #[test]
    fn the_crate_has_exactly_one_production_model_load() {
        fn walk(dir: &Path, found: &mut Vec<(std::path::PathBuf, usize)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let production = source
                        .find("\n#[cfg(test)]\nmod tests")
                        .map_or(source.as_str(), |at| &source[..at]);
                    let loads = production.matches("Model::load").count();
                    if loads > 0 {
                        found.push((path, loads));
                    }
                }
            }
        }
        let mut found = Vec::new();
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].0.ends_with("transcribe.rs") && found[0].1 == 1,
            "{found:?}"
        );
    }

    #[test]
    fn a_feed_moved_the_model_on_when_audio_was_committed_or_text_changed() {
        use transcribe_cpp::StreamUpdate;
        assert!(!fed_the_model(&StreamUpdate::default()), "buffered only");
        assert!(fed_the_model(&StreamUpdate {
            audio_committed_ms: 80,
            ..StreamUpdate::default()
        }));
        assert!(fed_the_model(&StreamUpdate {
            result_changed: true,
            ..StreamUpdate::default()
        }));
    }

    use super::*;
    use transcribe_cpp::BackendMask;

    /// The decision alone: nothing here registers a backend.
    #[test]
    fn only_a_build_with_a_graphics_backend_is_held_to_the_processor_when_asked() {
        assert_eq!(backend_mask(false, true), Some(BackendMask::CPU));
        assert_eq!(backend_mask(true, true), None, "the default registration");
        assert_eq!(backend_mask(false, false), None, "Metal is left alone");
        assert_eq!(backend_mask(true, false), None);
    }
}
