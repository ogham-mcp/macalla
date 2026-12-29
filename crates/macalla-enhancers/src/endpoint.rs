// SPDX-License-Identifier: MIT
//! An OpenAI-compatible chat-completions endpoint: Ollama, llama-server,
//! LM Studio or vLLM on a machine the person runs, or a cloud provider that
//! answers the same request, with their key.
//!
//! Each block goes out as its own request and comes back as plain text. No
//! grammar or JSON schema is honoured by every server, and Tier 1 returns text
//! only, so the core's guard ([`macalla_core::enhance::rewrite_each`]) is what
//! stops a reply that answers, summarises or wraps the text.
//!
//! Reasoning models are asked not to reason for the default prompt, which only
//! punctuates: on 2026-09-11, granite4.2:8b on Ollama took 105 to 112 s per
//! sentence with its default reasoning and 1.4 to 1.6 s without it.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use macalla_core::block::Block;
use macalla_core::enhance::{self, Enhancer, EnhancerCaps, RecentTimes};
use macalla_core::text_model::{Shape, ShapedModel, ShapedReply, TextModel};
use macalla_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::provider_error::{self, parse_openai_detail};

pub const BACKEND_ID: &str = "endpoint";

/// Long enough for a server on the local network to accept, short enough that
/// one that is switched off gives up on the segment quickly. Not measured.
const CONNECT: Duration = Duration::from_secs(3);

/// The most one request may take. By then the text has long been pasted from
/// Tier 0, and this only decides whether history gets the enhanced text; a
/// small model on a CPU can take several seconds. Not measured.
const WHOLE_REQUEST: Duration = Duration::from_secs(30);

/// Same reasoning as [`CONNECT`], for [`list_models`]'s own requests.
const LIST_CONNECT: Duration = Duration::from_secs(3);

/// A model list or one model's metadata is a small JSON reply with no
/// generation involved, so a healthy server answers in well under a second;
/// 5 s catches a stalled connection without a settings screen waiting
/// anywhere near [`WHOLE_REQUEST`]. Not measured.
const LIST_REQUEST: Duration = Duration::from_secs(5);

/// A reply bigger than this is not a model list, so refusing it early avoids
/// reading an unbounded body into memory from a server that misbehaves.
/// 1 MiB comfortably holds a few thousand model entries. Checked on the
/// *decoded* body, by [`macalla_core::bounded_read::read_capped`] -- `ureq`'s
/// own `.limit()` sits beneath its gzip/brotli decoder and would only bound
/// the compressed wire bytes, not what the `String` this becomes actually
/// holds.
const LIST_BODY_LIMIT: u64 = 1024 * 1024;

/// No `max_tokens` goes out on this request (unlike
/// [`crate::anthropic::Anthropic`], which sends one and can size its own
/// cap from it), so [`reply_limit`] is a heuristic guard against an
/// unbounded reply rather than a tight bound on a well-behaved one:
/// `enhance::rewrite_each` only ever asks Tier 1 to punctuate or lightly
/// rewrite what it is given, but a reasoning model may also emit a
/// `<think>` block ([`reply_text`]) ahead of the real answer, of a length
/// this module has no way to bound in the request. 20x the input's byte
/// length gives generous room for both without ever letting a decoded
/// reply grow unbounded; this floor keeps a short block's cap from being
/// tiny too. Derived, not measured.
const CHAT_REPLY_FLOOR: u64 = 1024 * 1024;

/// See [`CHAT_REPLY_FLOOR`]'s doc for the derivation. Checked on the
/// *decoded* body, by [`macalla_core::bounded_read::read_capped`] --
/// `ureq`'s own `.limit()` sits beneath its gzip/brotli decoder and would
/// only bound the compressed wire bytes, not what the `String` this becomes
/// actually holds.
fn reply_limit(text: &str) -> u64 {
    (text.len() as u64 * 20).max(CHAT_REPLY_FLOOR)
}

/// However many models a server names, a settings screen only ever shows a
/// short list; capping avoids an unbounded number of per-model `/api/show`
/// requests if a server claims to have thousands. Shared with
/// [`crate::openai`] and [`crate::mistral`] for the same reason, against
/// their own unpaginated `/v1/models`.
pub(crate) const MAX_MODELS: usize = 200;

/// How many `/api/show` lookups run at once. One at a time, at up to
/// [`LIST_REQUEST`] each, would take minutes against a server with a
/// realistic model count; 8 keeps the whole capability phase inside
/// [`LIST_TOTAL`] without opening enough sockets at once to look like a scan.
const SHOW_CONCURRENCY: usize = 8;

/// The whole capability phase -- every `/api/show` call together, however
/// many run at once -- gets this long before whatever hasn't answered yet is
/// left with `capabilities: None` rather than delaying the list further.
/// At [`SHOW_CONCURRENCY`]-way concurrency and [`LIST_REQUEST`] per call,
/// 15 s comfortably covers several dozen models on a healthy server, and
/// bounds a "check my server" action to that even against one that hangs.
const LIST_TOTAL: Duration = Duration::from_secs(15);

/// How much a reasoning model may think before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reasoning {
    /// As little as the server allows. Asked for none; a server that refuses
    /// that is asked for minimal, and one that refuses minimal too is asked
    /// again without the field, and then reasons at its own default, which
    /// can be higher (OpenAI's chat request schema gives `medium`).
    Least,
    /// Nothing is said about reasoning, so the server and model decide.
    ServerDefault,
}

/// What [`Endpoint::warm`] sends in place of dictated text: a fixed,
/// harmless sentence, unpunctuated as a transcript is, so the request is
/// shaped exactly as a dictation's cleanup would be and nothing the person
/// said is ever in it.
pub const WARM_TEXT: &str = "this is a short test of cleanup before you dictate";

/// How long a warm-up's request may take, in place of [`WHOLE_REQUEST`]: a
/// probe nobody is waiting for gives up sooner on a server that is slow to
/// answer, and a dictation finds out the usual way. Not measured.
pub const WARM_LIMIT: Duration = Duration::from_secs(10);

/// What [`Endpoint::warm`] found.
#[derive(Debug)]
pub enum Warmed {
    /// The probe was answered, so this server and model now know what they
    /// refuse, or that they refuse nothing; a cleanup starts in that shape.
    Learned,
    /// Already known and not out of date, so nothing was sent.
    AlreadyKnown,
    /// The probe failed, so nothing was learned; a dictation finds out the
    /// usual way.
    Failed(Error),
}

/// No `Debug`: it holds the key.
pub struct Endpoint {
    url: String,
    model: String,
    key: Option<String>,
    prompt: String,
    /// Set by [`Endpoint::with_reasoning`]; otherwise [`Reasoning::Least`].
    reasoning: Option<Reasoning>,
    /// What this server and model have refused so far, shared with every
    /// other `Endpoint` for the same address and model in this process, so a
    /// rebuilt one does not pay the refused round trips again. See
    /// [`LearnedStore`].
    learned: Arc<Learned>,
    /// Milliseconds since the Unix epoch, for stamping what is learned.
    clock: fn() -> u64,
    agent: ureq::Agent,
    /// How long one request may take; [`WHOLE_REQUEST`] unless
    /// [`Endpoint::answering_within`] set another.
    time_limit: Duration,
    /// The most tokens a shaped reply may run to, sent as the reply cap
    /// ([`reply_cap`]: `max_tokens`, or `max_completion_tokens` for OpenAI's
    /// own API) on shaped requests only; set by
    /// [`Endpoint::capping_shaped_replies_at`].
    shaped_reply_tokens: Option<u32>,
    times: Mutex<RecentTimes>,
}

impl Endpoint {
    /// `address` is what the person typed: a server
    /// (`http://localhost:11434`), an API root with a path (`.../v1`), or the
    /// full chat-completions URL. `key` is sent as a bearer token when set.
    pub fn new(address: &str, model: &str, key: Option<String>) -> Self {
        Self::new_in(&GLOBAL, address, model, key)
    }

    /// [`Endpoint::new`], sharing what it learns through `store` rather than
    /// the process-wide one. Public as a deliberate seam, so another crate's
    /// tests can use a store of their own; the apps use [`Endpoint::new`].
    pub fn new_in(store: &LearnedStore, address: &str, model: &str, key: Option<String>) -> Self {
        let url = chat_url(address);
        let model = model.trim().to_string();
        Self {
            learned: store.learned_for(&url, &model),
            clock: system_now_ms,
            url,
            model,
            key,
            prompt: enhance::DEFAULT_PROMPT.to_string(),
            reasoning: None,
            agent: agent_within(WHOLE_REQUEST),
            time_limit: WHOLE_REQUEST,
            shaped_reply_tokens: None,
            times: Mutex::default(),
        }
    }

    /// Wait up to `limit` for each reply instead of [`WHOLE_REQUEST`]. A
    /// meeting summary part asks for far more than one segment of cleanup.
    pub fn answering_within(mut self, limit: Duration) -> Self {
        self.agent = agent_within(limit);
        self.time_limit = limit;
        self
    }

    /// How long a request waits for its reply.
    pub fn time_limit(&self) -> Duration {
        self.time_limit
    }

    /// Send `tokens` as the reply cap ([`reply_cap`]: `max_tokens`, or
    /// `max_completion_tokens` for OpenAI's own API) with every shaped
    /// request, and with nothing else: not cleanup, not [`TextModel::complete`], not a model list. A
    /// model that loops under a server's grammar then stops in seconds, where
    /// without a cap it runs until [`Endpoint::answering_within`]'s limit. A
    /// reply cut at the cap comes back as whatever the server sent, as any
    /// reply does; this module does not read `finish_reason`. A server that
    /// refuses the cap is asked again without it, and later shaped
    /// requests to the same server and model go without it.
    pub fn capping_shaped_replies_at(mut self, tokens: u32) -> Self {
        self.shaped_reply_tokens = Some(tokens);
        self
    }

    /// The cap [`Endpoint::capping_shaped_replies_at`] set, if any.
    pub fn shaped_reply_tokens(&self) -> Option<u32> {
        self.shaped_reply_tokens
    }

    /// Use the person's own instructions instead of the default.
    pub fn with_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.prompt = prompt.into();
        self
    }

    /// Choose how much a reasoning model thinks, instead of following the
    /// prompt. For comparing the two.
    pub fn with_reasoning(mut self, reasoning: Reasoning) -> Self {
        self.reasoning = Some(reasoning);
        self
    }

    /// Where requests go.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Learn what this server and model refuse before the person dictates:
    /// one cleanup request for [`WARM_TEXT`], built and stepped down the
    /// refusal ladder exactly as [`Enhancer::enhance`] asks for a block, with
    /// the same instructions, reasoning and reply limit, so it learns what a
    /// dictation would. The reply is read and dropped. Sends nothing when
    /// what this model refuses is already known: learned in this process,
    /// or read back from a saved row under 30 days old.
    ///
    /// An answered probe is remembered even when nothing was refused, so a
    /// model that takes every default is not asked again on every launch.
    /// A failed one teaches nothing, as a failed cleanup teaches nothing.
    pub fn warm(&self) -> Warmed {
        if self.model.is_empty() {
            return Warmed::Failed(self.error("no model is named to warm".to_string()));
        }
        // Anything stamped is known for the rest of this process; a saved
        // row's age is checked once, when [`LearnedStore::import`] reads it
        // back at launch.
        if self.learned.learned_at_ms.load(Ordering::Relaxed) != 0 {
            return Warmed::AlreadyKnown;
        }
        let now = (self.clock)();
        let instructions = enhance::instructions(&self.prompt, &[]);
        match self.answer_with(&instructions, WARM_TEXT, self.reasoning(), None) {
            Ok(_) => {
                self.learned.stamp(now);
                Warmed::Learned
            }
            Err(error) => Warmed::Failed(error),
        }
    }

    fn reasoning(&self) -> Reasoning {
        self.reasoning
            // The least for every prompt, the person's own included: the
            // paste waits at most 5 s for cleanup, and a model left to think
            // at its own default can take a minute or more, which also ties
            // up the person's server long after the paste gave up on it.
            .unwrap_or(Reasoning::Least)
    }

    /// [`Self::complete`], with the reasoning setting [`Self::reasoning`]
    /// picks: [`Self::reasoning`] if [`Endpoint::with_reasoning`] set one,
    /// [`Reasoning::Least`] otherwise. Used by
    /// [`Enhancer::enhance`].
    pub(crate) fn complete(&self, instructions: &str, text: &str) -> Result<String> {
        self.complete_with(instructions, text, self.reasoning(), None)
    }

    /// [`Endpoint::complete`], with the reasoning setting passed in rather
    /// than taken from [`Self::reasoning`], so a caller can ask for a
    /// setting the Enhancer prompt would not have chosen -- see
    /// [`TextModel::complete`]'s use of [`Reasoning::Least`] always.
    ///
    /// With `shape`, the reply is asked for as JSON matching it: through
    /// `response_format` while the server accepts that, and in the
    /// instructions once it has refused it.
    fn complete_with(
        &self,
        instructions: &str,
        text: &str,
        reasoning: Reasoning,
        shape: Option<&Shape>,
    ) -> Result<String> {
        self.answer_with(instructions, text, reasoning, shape)?
            .ok_or_else(|| {
                self.error(format!(
                    "the reply from {} had no text in it",
                    redacted(&self.url)
                ))
            })
    }

    /// [`Self::complete_with`], with an answer that had no text in it at
    /// all ([`reply_text`] read none) as `Ok(None)` rather than an error,
    /// so a shaped summary can tell it from a request that failed (see
    /// [`ShapedModel::complete_shaped_or_no_text`]).
    fn answer_with(
        &self,
        instructions: &str,
        text: &str,
        reasoning: Reasoning,
        shape: Option<&Shape>,
    ) -> Result<Option<String>> {
        let shape_in_instructions =
            shape.is_some() && self.learned.shape_refused.load(Ordering::Relaxed);
        let system = match shape {
            Some(shape) if shape_in_instructions => instructions_with_schema(instructions, shape),
            _ => instructions.to_string(),
        };
        let mut body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": text},
            ],
            "temperature": 0,
            "stream": false,
        });
        if let (Some(shape), false) = (shape, shape_in_instructions) {
            if let Some(fields) = body.as_object_mut() {
                fields.insert("response_format".into(), response_format(shape));
            }
        }
        let reply_cap_refused = self.learned.reply_cap_refused.load(Ordering::Relaxed);
        if let (Some(_), Some(tokens), false) = (shape, self.shaped_reply_tokens, reply_cap_refused)
        {
            if let (Some(fields), Value::Object(cap)) =
                (body.as_object_mut(), reply_cap(&self.url, tokens))
            {
                fields.extend(cap);
            }
        }
        // Whether *this* request still carries the reasoning field --
        // `Endpoint` is shared across the worker threads `cleanup.rs` spawns
        // per dictation, so two `complete_with` calls can be in flight at
        // once. The shared floor and `AtomicBool` below are memory for
        // *later* calls only (start from what a model is already known to
        // accept); they must never decide whether *this* response's refusal
        // is this request's own reasoning field or its `temperature`, or one
        // call's retry could read another call's state and blame the wrong
        // parameter -- see the loop's own comment.
        if reasoning == Reasoning::Least {
            if let (Some(fields), Some(effort)) = (
                body.as_object_mut(),
                self.learned.reasoning_floor.get().effort(),
            ) {
                if let Value::Object(extra) = least_reasoning(&self.url, effort) {
                    fields.extend(extra);
                }
            }
        }
        if self.learned.temperature_refused.load(Ordering::Relaxed) {
            if let Some(fields) = body.as_object_mut() {
                fields.remove("temperature");
            }
        }

        let mut response = self.send(&body)?;
        let shown = redacted(&self.url);
        // A refused 400/422 here may be `temperature` or the reasoning
        // field. Whether a step may fire is decided from the provider's own
        // `param` (see `ProviderDetail`'s doc); the message text only
        // decides how far a reasoning step goes (the efforts it lists, see
        // `listed_reasoning_step`) or whether the field goes at once (the
        // field is not enabled, see `reasoning_not_enabled`). The temperature step
        // fires only for `param == "temperature"`; the reasoning step only
        // for a `param` [`refuses_reasoning`] accepts -- absent, or one of
        // the reasoning parameter names this module itself sends. Anything
        // else (a context-length error, an unrelated field) takes neither
        // step and fails through `refusal_failure` untouched, rather than
        // spending a reasoning retry on a refusal reasoning had nothing to
        // do with. Each step below also fires only while *this call's own*
        // `body` still carries the value it would change
        // (`body.get("temperature")`, the reasoning effort `lower_reasoning`
        // reads), and changes it the moment it fires -- never gated on the
        // shared state, so two overlapping calls each decide from their own
        // request only. Reasoning steps down none -> minimal -> low -> no
        // field, one step per value (or straight to the least value a
        // refusal lists as taken, which only skips steps), because a model that is sent no field
        // reasons at its default, and OpenAI's chat request schema gives
        // `medium` as the default; `low` is there for reasoning models whose
        // lowest effort it is (Mistral's GLM 5.3 Flash). That bounds a call
        // without a shape to at most 5 sends: the first, one retry for
        // temperature and three for reasoning. With no `param`, the
        // temperature goes at `low`, before the field does (see the step
        // below), and is forgotten like the reasoning steps if only the
        // reply cap step cures the refusal. A shaped request may also drop
        // its schema and its reply cap (`max_tokens` or
        // `max_completion_tokens`) once each, so at most 7 -- fewer whenever a
        // refusal's `param` rules a step out. The cap goes either for a
        // refusal that names it or, with no `param`, as the last step once
        // the reasoning ladder is spent; whichever comes first removes it, so
        // it is still one send. The steps taken are remembered for later
        // calls only once a stepped request succeeds: a refusal that no step
        // cured says nothing about what the server accepts.
        let mut dropped_temperature = false;
        // Set when the temperature went on a refusal that named no `param`:
        // a guess, forgotten if the reply cap step is what cures it.
        let mut guessed_temperature = false;
        let mut dropped_shape = false;
        let mut dropped_reply_cap = false;
        let mut lowered_to = None;
        loop {
            let status = response.status().as_u16();
            if response.status().is_success() || !matches!(status, 400 | 422) {
                break;
            }
            let detail = provider_error::provider_detail(&mut response, parse_openai_detail);

            if refuses_response_format(detail.param.as_deref())
                && body.get("response_format").is_some()
            {
                if let Some(shape) = shape {
                    tracing::info!(
                        status,
                        url = %shown,
                        model = %self.model,
                        param = detail.param.as_deref(),
                        code = detail.code.as_deref(),
                        "the server refused a JSON schema; \
                         asking again with the schema in the instructions"
                    );
                    provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                    dropped_shape = true;
                    if let Some(fields) = body.as_object_mut() {
                        fields.remove("response_format");
                    }
                    body["messages"][0]["content"] =
                        json!(instructions_with_schema(instructions, shape));
                    response = self.send(&body)?;
                    continue;
                }
            }

            // A refusal that names the cap in `param` drops it here. One
            // without a `param` takes the reasoning steps below first and
            // drops the cap only when none of them cures it.
            if let Some(field) = refused_reply_cap(detail.param.as_deref(), &body) {
                tracing::info!(
                    status,
                    url = %shown,
                    model = %self.model,
                    param = detail.param.as_deref(),
                    code = detail.code.as_deref(),
                    "the server refused the request's reply cap; asking again without it"
                );
                provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                dropped_reply_cap = true;
                if let Some(fields) = body.as_object_mut() {
                    fields.remove(field);
                }
                response = self.send(&body)?;
                continue;
            }

            if detail.param.as_deref() == Some("temperature") && body.get("temperature").is_some() {
                tracing::info!(
                    status,
                    url = %shown,
                    model = %self.model,
                    param = detail.param.as_deref(),
                    code = detail.code.as_deref(),
                    "the server refused the request's temperature; asking again without it"
                );
                provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                dropped_temperature = true;
                if let Some(fields) = body.as_object_mut() {
                    fields.remove("temperature");
                }
                response = self.send(&body)?;
                continue;
            }

            if refuses_reasoning(detail.param.as_deref())
                && reasoning_not_enabled(detail.message.as_deref())
            {
                if let Some(level) = drop_reasoning(&mut body) {
                    tracing::info!(
                        status,
                        url = %shown,
                        model = %self.model,
                        param = detail.param.as_deref(),
                        code = detail.code.as_deref(),
                        "the server takes no reasoning field for this model; \
                         asking again without it"
                    );
                    provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                    lowered_to = Some(level);
                    response = self.send(&body)?;
                    continue;
                }
            }

            // A refusal with no `param` at the bottom of the effort ladder
            // may be the temperature, not the effort: Mistral refuses
            // `temperature: 0` for a model whose effort sets its temperature,
            // with `param: null` like its effort refusals (mistral-5-nano,
            // 2026-12-18). The effort was accepted or it would have said so
            // at `none`/`minimal` the same way, so the temperature goes
            // first and the effort stays; only if that is refused too does
            // the field go. Decided from `param` and this body alone.
            if detail.param.is_none()
                && body.get("temperature").is_some()
                && next_step_omits_reasoning(&body)
            {
                tracing::info!(
                    status,
                    url = %shown,
                    model = %self.model,
                    code = detail.code.as_deref(),
                    "the server refused the request at low reasoning with no parameter named; \
                     asking again without its temperature"
                );
                provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                dropped_temperature = true;
                guessed_temperature = true;
                if let Some(fields) = body.as_object_mut() {
                    fields.remove("temperature");
                }
                response = self.send(&body)?;
                continue;
            }

            // A refusal that lists the efforts the model takes goes straight
            // to the least of them the ladder sends, rather than one step
            // per refusal; see `listed_reasoning_step`.
            if refuses_reasoning(detail.param.as_deref()) {
                let listed = sent_reasoning(&body)
                    .and_then(|from| listed_reasoning_step(detail.message.as_deref(), from));
                if let Some(level) = listed.and_then(|to| set_reasoning(&mut body, to)) {
                    if guessed_temperature {
                        guessed_temperature = false;
                        dropped_temperature = false;
                        body["temperature"] = json!(0);
                    }
                    tracing::info!(
                        status,
                        url = %shown,
                        model = %self.model,
                        param = detail.param.as_deref(),
                        code = detail.code.as_deref(),
                        effort = level.effort(),
                        "the server refused the request's reasoning and listed the efforts it \
                         takes; asking again with the least of them, or without the field"
                    );
                    provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                    lowered_to = Some(level);
                    response = self.send(&body)?;
                    continue;
                }
            }

            if refuses_reasoning(detail.param.as_deref()) {
                if let Some(level) = lower_reasoning(&mut body) {
                    // The temperature went on a guess and that send was
                    // refused too, so it was not the cause: the field goes
                    // with the temperature back as it was, and the guess is
                    // forgotten. Without a guess, this step is what it was.
                    if guessed_temperature {
                        guessed_temperature = false;
                        dropped_temperature = false;
                        body["temperature"] = json!(0);
                    }
                    match level {
                        ReasoningLevel::Minimal => tracing::info!(
                            status,
                            url = %shown,
                            model = %self.model,
                            param = detail.param.as_deref(),
                            code = detail.code.as_deref(),
                            "the server refused the request for no reasoning; \
                             asking again with minimal reasoning"
                        ),
                        ReasoningLevel::Low => tracing::info!(
                            status,
                            url = %shown,
                            model = %self.model,
                            param = detail.param.as_deref(),
                            code = detail.code.as_deref(),
                            "the server refused the request for minimal reasoning; \
                             asking again with low reasoning"
                        ),
                        _ => tracing::info!(
                            status,
                            url = %shown,
                            model = %self.model,
                            param = detail.param.as_deref(),
                            code = detail.code.as_deref(),
                            "the server refused the request for low reasoning; \
                             asking again without it"
                        ),
                    }
                    provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                    lowered_to = Some(level);
                    response = self.send(&body)?;
                    continue;
                }
            }

            // Last step, once the ladder is spent: a refusal with no `param`
            // can be a context-length refusal (vLLM-style servers send one
            // for prompt plus cap over the context), so a request that still
            // carries its reply cap is sent once more without it, as it was
            // sent before it had one. The reasoning steps above cured
            // nothing, so they are not remembered; the dropped cap is, once
            // this send succeeds, like a cap dropped for a refusal that
            // names it.
            if detail.param.is_none() {
                if let Some(field) = REPLY_CAP_FIELDS
                    .into_iter()
                    .find(|field| body.get(*field).is_some())
                {
                    tracing::info!(
                        status,
                        url = %shown,
                        model = %self.model,
                        code = detail.code.as_deref(),
                        "the server refused the request with no parameter named and no \
                         reasoning step cured it; asking again without the reply cap"
                    );
                    provider_error::debug_provider_message(&shown, &self.model, status, &detail);
                    dropped_reply_cap = true;
                    lowered_to = None;
                    if guessed_temperature {
                        dropped_temperature = false;
                    }
                    if let Some(fields) = body.as_object_mut() {
                        fields.remove(field);
                    }
                    response = self.send(&body)?;
                    continue;
                }
            }

            return Err(self.refusal_failure(&shown, status, &detail));
        }
        if response.status().is_success() {
            if dropped_shape {
                self.learned.shape_refused.store(true, Ordering::Relaxed);
            }
            if dropped_reply_cap {
                self.learned
                    .reply_cap_refused
                    .store(true, Ordering::Relaxed);
            }
            if dropped_temperature {
                self.learned
                    .temperature_refused
                    .store(true, Ordering::Relaxed);
            }
            if let Some(level) = lowered_to {
                self.learned.reasoning_floor.record(level);
            }
            if dropped_shape || dropped_reply_cap || dropped_temperature || lowered_to.is_some() {
                self.learned.stamp((self.clock)());
            }
        }
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let detail = provider_error::provider_detail(&mut response, parse_openai_detail);
            return Err(self.refusal_failure(&shown, status, &detail));
        }
        // `.reader()` decodes gzip/brotli before read_capped ever sees a
        // byte, so the cap below is on the decoded body -- see
        // CHAT_REPLY_FLOOR's doc.
        let reader = response.body_mut().with_config().reader();
        let raw =
            macalla_core::bounded_read::read_capped(reader, reply_limit(text)).map_err(|e| {
                self.error(format!(
                    "reading the reply from {}: {e}",
                    redacted(&self.url)
                ))
            })?;
        Ok(reply_text(&raw))
    }

    fn request(
        &self,
        body: &Value,
    ) -> std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let mut request = self
            .agent
            .post(&self.url)
            .header("Content-Type", "application/json");
        if let Some(key) = &self.key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        request.send(body_text(body))
    }

    /// [`Self::request`], with a transport failure (connect, TLS, timeout --
    /// the agent no longer turns a 4xx/5xx into one of these, see
    /// [`Endpoint::new`]) turned into an [`Error::EnhanceRefused`] whose
    /// reason says which ([`provider_error::reason_for_transport`]), worded
    /// as every other failure in this module is.
    fn send(&self, body: &Value) -> Result<ureq::http::Response<ureq::Body>> {
        self.request(body).map_err(|e| Error::EnhanceRefused {
            backend: BACKEND_ID,
            reason: provider_error::reason_for_transport(&e),
            message: format!(
                "the request to {} for model {} failed: {e}",
                redacted(&self.url),
                self.model
            ),
        })
    }

    fn error(&self, message: String) -> Error {
        Error::Enhance {
            backend: BACKEND_ID,
            message,
        }
    }

    /// The [`Error`] for a refused request [`Self::complete_with`]'s retry
    /// steps gave up on: logs the provider's own message at debug (see
    /// [`provider_error::debug_provider_message`]) and returns the info-safe
    /// status/param/code text, never the provider's free text, with the
    /// reason the status gives ([`provider_error::reason_for_status`]).
    fn refusal_failure(
        &self,
        url: &str,
        status: u16,
        detail: &provider_error::ProviderDetail,
    ) -> Error {
        provider_error::debug_provider_message(url, &self.model, status, detail);
        Error::EnhanceRefused {
            backend: BACKEND_ID,
            reason: provider_error::reason_for_status(status, detail),
            message: provider_error::status_message(url, &self.model, status, detail),
        }
    }
}

impl Enhancer for Endpoint {
    fn caps(&self) -> EnhancerCaps {
        EnhancerCaps {
            id: BACKEND_ID,
            typical_ms: self.times.lock().ok().and_then(|t| t.median_ms()),
            constrained_output: false,
        }
    }

    /// Whether one is set up. Whether it answers is found by the request
    /// itself, which gives up within [`CONNECT`] when nothing is listening:
    /// asking first would add a round trip to every segment.
    fn is_available(&self) -> bool {
        !self.model.is_empty()
    }

    fn enhance(&self, blocks: &[Block], terms: &[String]) -> Result<Vec<Block>> {
        let instructions = enhance::instructions(&self.prompt, terms);
        let started = Instant::now();
        let guard = enhance::Guard::for_prompt(&self.prompt);
        let out = enhance::rewrite_each(blocks, guard, |text| self.complete(&instructions, text))?;
        if let Ok(mut times) = self.times.lock() {
            times.record(started.elapsed());
        }
        Ok(out)
    }
}

impl TextModel for Endpoint {
    /// Same check as [`Enhancer::is_available`]: whether one is set up, not
    /// whether it answers.
    fn ready(&self) -> bool {
        !self.model.is_empty()
    }

    /// Always asks for the least reasoning, whatever [`Endpoint::with_prompt`]
    /// or [`Endpoint::with_reasoning`] set for `enhance()` -- see
    /// [`macalla_core::text_model::TextModel`]'s doc.
    fn complete(&self, instructions: &str, text: &str) -> Result<String> {
        self.complete_with(instructions, text, Reasoning::Least, None)
    }
}

impl ShapedModel for Endpoint {
    /// Same check as [`TextModel::ready`].
    fn ready(&self) -> bool {
        !self.model.is_empty()
    }

    /// Asks for a reply matching `shape` through `response_format`'s JSON
    /// schema, which Ollama, llama-server, LM Studio, vLLM and the
    /// OpenAI-compatible cloud APIs accept. A server that refuses the field is
    /// asked again with the schema written into the instructions, and so is
    /// every later shaped request to the same server and model. Least
    /// reasoning, as [`TextModel::complete`].
    fn complete_shaped(&self, instructions: &str, text: &str, shape: &Shape) -> Result<String> {
        self.complete_with(instructions, text, Reasoning::Least, Some(shape))
    }

    /// [`ShapedModel::complete_shaped`], with a reply that had no text in it
    /// at all as [`ShapedReply::NoText`]: a message whose content was null
    /// or missing, held no text part or was another non-string, or a body
    /// that was not JSON.
    fn complete_shaped_or_no_text(
        &self,
        instructions: &str,
        text: &str,
        shape: &Shape,
    ) -> Result<ShapedReply> {
        Ok(self
            .answer_with(instructions, text, Reasoning::Least, Some(shape))?
            .map_or(ShapedReply::NoText, ShapedReply::Text))
    }
}

/// `shape` as a JSON Schema in the strict form OpenAI's structured outputs
/// take: every field required, no others allowed. Field descriptions go on
/// the field's own schema, where the model reads them.
fn json_schema(shape: &Shape) -> Value {
    match shape {
        Shape::Text => json!({"type": "string"}),
        Shape::OneOf { choices, .. } => json!({"type": "string", "enum": choices}),
        Shape::List(of) => json!({"type": "array", "items": json_schema(of)}),
        Shape::Record { fields, .. } => {
            let mut properties = serde_json::Map::new();
            for field in fields {
                let mut schema = json_schema(&field.shape);
                if let Some(object) = schema.as_object_mut() {
                    object.insert("description".into(), json!(field.description));
                }
                properties.insert(field.name.clone(), schema);
            }
            let required: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
            json!({
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            })
        }
    }
}

/// The `response_format` asking for a reply matching `shape`. Its name is the
/// top record's, kept to the characters OpenAI allows in one.
fn response_format(shape: &Shape) -> Value {
    let name = match shape {
        Shape::Record { name, .. } | Shape::OneOf { name, .. } => name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .collect::<String>(),
        _ => String::new(),
    };
    let name = if name.is_empty() {
        "reply".to_string()
    } else {
        name
    };
    json!({
        "type": "json_schema",
        "json_schema": {"name": name, "strict": true, "schema": json_schema(shape)},
    })
}

/// `instructions` with the schema for `shape` written after them, for a
/// server that takes no `response_format`.
fn instructions_with_schema(instructions: &str, shape: &Shape) -> String {
    format!(
        "{instructions}\n\nReply with JSON only, matching this JSON Schema:\n{}",
        body_text(&json_schema(shape))
    )
}

/// `body` as JSON text, with every schema's `properties` in the order its
/// `required` lists them, which [`json_schema`] makes the order the
/// [`Shape`] declares. Everything else is written as [`Value`]'s own
/// `to_string` writes it.
///
/// A [`Value`] cannot keep that order itself: without serde_json's
/// `preserve_order` feature its objects are sorted maps, so the schema went
/// out alphabetically (action_items, decisions, key_points; owner, quote,
/// text). A server that builds a grammar from the schema, as Ollama does,
/// follows `properties` and not `required`, so the model had to write each
/// quote before its text, the order [`Shape::Record`]'s callers chose
/// against. The feature is not turned on, because Cargo would turn it on for
/// every crate in both apps and reorder every JSON object they write.
fn body_text(body: &Value) -> String {
    serde_json::to_string(&Declared(body)).unwrap_or_else(|_| body.to_string())
}

/// A [`Value`] written with its schemas' `properties` in declared order; see
/// [`body_text`].
struct Declared<'a>(&'a Value);

impl serde::Serialize for Declared<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self.0 {
            Value::Object(object) => {
                let order = object.get("required").and_then(Value::as_array);
                let mut map = serializer.serialize_map(Some(object.len()))?;
                for (key, value) in object {
                    match (key.as_str(), value, order) {
                        ("properties", Value::Object(properties), Some(order)) => {
                            map.serialize_entry(key, &InOrder { properties, order })?
                        }
                        _ => map.serialize_entry(key, &Declared(value))?,
                    }
                }
                map.end()
            }
            Value::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&Declared(item))?;
                }
                seq.end()
            }
            other => other.serialize(serializer),
        }
    }
}

/// A schema's `properties`, the ones `order` names first and in its order,
/// then any it does not name, as they come.
struct InOrder<'a> {
    properties: &'a serde_json::Map<String, Value>,
    order: &'a [Value],
}

impl serde::Serialize for InOrder<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let named: Vec<&str> = self.order.iter().filter_map(Value::as_str).collect();
        let mut map = serializer.serialize_map(Some(self.properties.len()))?;
        for name in &named {
            if let Some(value) = self.properties.get(*name) {
                map.serialize_entry(name, &Declared(value))?;
            }
        }
        for (key, value) in self.properties {
            if !named.contains(&key.as_str()) {
                map.serialize_entry(key, &Declared(value))?;
            }
        }
        map.end()
    }
}

/// The agent every request goes through, giving up on a reply after `limit`.
fn agent_within(limit: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT))
        .timeout_global(Some(limit))
        // A 4xx/5xx is read like any other reply, not turned into
        // `Err(ureq::Error::StatusCode(n))`: that variant's `Display`
        // is just "http status: n" and ureq drops the body building
        // it, which is exactly where OpenAI's error envelope
        // (`{"error": {"message", "param", "code"}}`) lives -- see
        // `complete_with` and `provider_detail`.
        .http_status_as_error(false)
        .build()
        .into()
}

/// The OpenAI-compatible API root for what a person typed. A bare server
/// gets `/v1` appended; an address with a path is taken as the API root
/// as-is, since cloud providers put theirs in different places; a full
/// chat-completions URL has that last segment stripped back off.
fn api_root(address: &str) -> String {
    let base = address.trim().trim_end_matches('/');
    if let Some(root) = base.strip_suffix("/chat/completions") {
        return root.to_string();
    }
    let after_scheme = base.split_once("://").map_or(base, |(_, rest)| rest);
    if after_scheme.contains('/') {
        base.to_string()
    } else {
        format!("{base}/v1")
    }
}

/// The chat-completions URL for what a person typed.
fn chat_url(address: &str) -> String {
    format!("{}/chat/completions", api_root(address))
}

/// The server root for Ollama's own routes (`/api/tags`, `/api/show`), or
/// `None` when `address`'s own path is not the shape those routes are ever
/// guessed at: a bare host, with or without a port, or a path of exactly
/// `/v1`. Anything else -- OpenRouter's `https://openrouter.ai/api/v1`, or a
/// proxy's `https://host/some-prefix/v1` -- keeps its own path prefix, and
/// Ollama's routes are never guessed there: they live at the bare server
/// root, and guessing would send those requests to an unrelated endpoint
/// that happens to share the last path segment.
fn ollama_root(address: &str) -> Option<String> {
    let base = address.trim().trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    let after_scheme = base.split_once("://").map_or(base, |(_, rest)| rest);
    match after_scheme.split_once('/') {
        None => Some(base.to_string()),
        Some((_, "v1")) => Some(base.strip_suffix("/v1").unwrap_or(base).to_string()),
        Some(_) => None,
    }
}

/// `url` with any userinfo (`user:pass@`) removed, for anywhere a URL goes
/// into an error string or a log field. A typed address may carry
/// `http://user:pass@host:port/...` -- ureq sends that as basic auth, same
/// as a browser would, but leaving it in an error the page shows, or a log
/// that outlives the call, would put the password somewhere it doesn't
/// belong.
///
/// Everything up to the last `@` in the address is taken as userinfo, not
/// only what comes before the first `/`, `?` or `#`: a password typed with a
/// raw `/`, `?` or `#` in it would otherwise end the authority early and be
/// shown whole. The cost is that an address with an `@` in its path or query
/// loses the part before it when shown, which reveals less, never more.
pub(crate) fn redacted(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    match rest.rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_string(),
    }
}

/// One model a server offers, as much detail as could be had without asking
/// the model to run.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerModel {
    pub id: String,
    /// Ollama only.
    pub size_bytes: Option<u64>,
    /// Ollama only.
    pub parameter_size: Option<String>,
    /// Ollama only.
    pub quantization: Option<String>,
    /// `None` when the server never answered `/api/show` (not Ollama, or
    /// this one model's own lookup failed) -- never used to hide a model,
    /// only to mark that its capabilities are unknown.
    pub capabilities: Option<Vec<String>>,
}

/// List the models a server names: the OpenAI-compatible `GET /v1/models`
/// every such server answers, filled in with Ollama's own detail
/// (`/api/tags`, `/api/show`) when the address is plausibly one
/// ([`ollama_root`]) and the server actually answers those routes.
/// `address` is resolved the same way [`Endpoint::new`] resolves the chat
/// completions URL, so a person's address means the same server for a list
/// or a chat. `key` is sent as a bearer token on `/v1/models` only --
/// Ollama's own routes are probed without it, so a proxied Ollama that
/// demands auth for them fails open to names only rather than looking wrong.
///
/// A model whose `/api/show` capabilities do not include `"completion"` (an
/// embedding-only model) is left out. A model whose `/api/show` call fails,
/// or was never reached before [`LIST_TOTAL`] ran out, is kept with
/// `capabilities: None`: a failed or skipped lookup must never hide a model.
/// Not being Ollama at all is not an error -- most OpenAI-compatible servers
/// are not -- so [`list_models`] only fails when `/v1/models` itself does
/// not answer or does not parse.
pub fn list_models(address: &str, key: Option<&str>) -> Result<Vec<ServerModel>> {
    list_models_with(address, key, &list_agent(), SHOW_CONCURRENCY, LIST_TOTAL)
}

/// [`list_models`], with the agent, capability-phase concurrency and total
/// budget as parameters -- so a test can use a tiny budget and a short-timeout
/// agent instead of waiting out [`LIST_REQUEST`] or [`LIST_TOTAL`] for real.
fn list_models_with(
    address: &str,
    key: Option<&str>,
    agent: &ureq::Agent,
    concurrency: usize,
    budget: Duration,
) -> Result<Vec<ServerModel>> {
    let root = api_root(address);
    let names = list_names(agent, &format!("{root}/models"), key)?;

    let ollama = ollama_root(address);
    let tags = ollama
        .as_deref()
        .and_then(|root| list_tags(agent, &format!("{root}/api/tags")));

    let mut models: Vec<ServerModel> = names
        .into_iter()
        .map(|id| {
            let detail = tags.as_ref().and_then(|t| t.get(&id));
            ServerModel {
                size_bytes: detail.and_then(|d| d.size_bytes),
                parameter_size: detail.and_then(|d| d.parameter_size.clone()),
                quantization: detail.and_then(|d| d.quantization.clone()),
                capabilities: None,
                id,
            }
        })
        .collect();

    // Only when the address is plausibly Ollama's and it actually answered
    // /api/tags does a settings screen get asked to wait for capabilities
    // too; a plain OpenAI-compatible server has no such route to ask, and an
    // address shaped like OpenRouter's or a proxy's own path is never
    // guessed at it (see ollama_root).
    if let Some(ollama) = ollama.filter(|_| tags.is_some()) {
        let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
        let caps = show_capabilities_bounded(agent, &ollama, &ids, concurrency, budget);
        for (model, cap) in models.iter_mut().zip(caps) {
            model.capabilities = cap;
        }
        models.retain(|m| {
            m.capabilities
                .as_ref()
                .is_none_or(|caps| caps.iter().any(|c| c == "completion"))
        });
    }

    Ok(models)
}

/// Shared with [`crate::openai`] and [`crate::mistral`], whose own listing
/// requests have the same shape (a small JSON reply, no generation
/// involved) as this module's `/v1/models`.
pub(crate) fn list_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(LIST_CONNECT))
        .timeout_global(Some(LIST_REQUEST))
        .build()
        .into()
}

fn list_error(message: String) -> Error {
    Error::Enhance {
        backend: BACKEND_ID,
        message,
    }
}

/// A bounded `GET`, with the same bearer header the chat request sends. The
/// error is a plain message either way: a connection failure's `Display` or
/// [`macalla_core::bounded_read::read_capped`]'s, since every caller here
/// either formats it into its own message or discards it with `.ok()`.
/// Shared with [`crate::openai`] and [`crate::mistral`], which send the same
/// bearer-token `GET` against their own OpenAI-shaped `/v1/models`.
pub(crate) fn get(
    agent: &ureq::Agent,
    url: &str,
    key: Option<&str>,
) -> std::result::Result<String, String> {
    let mut request = agent.get(url);
    if let Some(key) = key {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    let mut response = request.call().map_err(|e| e.to_string())?;
    // `.reader()` decodes gzip/brotli before read_capped ever sees a byte,
    // so the cap is on the decoded body -- see LIST_BODY_LIMIT's doc.
    let reader = response.body_mut().with_config().reader();
    macalla_core::bounded_read::read_capped(reader, LIST_BODY_LIMIT).map_err(|e| e.to_string())
}

/// The names from an OpenAI-compatible `GET /v1/models`, capped at
/// [`MAX_MODELS`]. A malformed reply -- not JSON, no `data` array, or an
/// entry with no `id` -- is a clear error, since this route is the one every
/// such server is expected to answer.
fn list_names(agent: &ureq::Agent, url: &str, key: Option<&str>) -> Result<Vec<String>> {
    let shown = redacted(url);
    let raw = get(agent, url, key)
        .map_err(|e| list_error(format!("the request to {shown} failed: {e}")))?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|_| list_error(format!("the reply from {shown} was not valid JSON")))?;
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| list_error(format!("the reply from {shown} had no model list in it")))?;
    let mut names = Vec::new();
    for entry in data.iter().take(MAX_MODELS) {
        let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| {
            list_error(format!("the reply from {shown} named a model with no id"))
        })?;
        names.push(id.to_string());
    }
    Ok(names)
}

/// One Ollama `/api/tags` entry's detail.
struct TagDetail {
    size_bytes: Option<u64>,
    parameter_size: Option<String>,
    quantization: Option<String>,
}

/// Ollama's own `GET /api/tags`, keyed by model name. Sent with no key, even
/// when one was given for `/v1/models`: this route is only ever guessed at,
/// never asked for by the person, so a proxied Ollama that demands auth for
/// it fails open to `None` (names only) rather than leaking a key to a route
/// that turns out not to be Ollama's at all. `None` for anything that goes
/// wrong -- connection error, non-2xx status, or a reply that doesn't parse
/// -- since a server simply not being Ollama is normal, not a failure to
/// report.
fn list_tags(agent: &ureq::Agent, url: &str) -> Option<HashMap<String, TagDetail>> {
    let raw = get(agent, url, None).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    let models = value.get("models")?.as_array()?;
    Some(
        models
            .iter()
            .filter_map(|entry| {
                let name = entry.get("name")?.as_str()?.to_string();
                let size_bytes = entry.get("size").and_then(Value::as_u64);
                let details = entry.get("details");
                let parameter_size = details
                    .and_then(|d| d.get("parameter_size"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let quantization = details
                    .and_then(|d| d.get("quantization_level"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                Some((
                    name,
                    TagDetail {
                        size_bytes,
                        parameter_size,
                        quantization,
                    },
                ))
            })
            .collect(),
    )
}

/// Ollama's own `POST /api/show`, for one model's capabilities. Sent with no
/// key, same reasoning as [`list_tags`]. `None` for anything that goes
/// wrong, same reasoning too: the caller keeps the model with unknown
/// capabilities rather than hiding it.
fn show_capabilities(agent: &ureq::Agent, ollama_root: &str, model: &str) -> Option<Vec<String>> {
    let url = format!("{ollama_root}/api/show");
    let mut response = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .send(json!({"model": model}).to_string())
        .ok()?;
    // `.reader()` decodes gzip/brotli before read_capped ever sees a byte,
    // so the cap is on the decoded body -- see LIST_BODY_LIMIT's doc.
    let reader = response.body_mut().with_config().reader();
    let raw = macalla_core::bounded_read::read_capped(reader, LIST_BODY_LIMIT).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    let caps = value.get("capabilities")?.as_array()?;
    Some(
        caps.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    )
}

/// [`show_capabilities`] for every id in `ids`, `concurrency` lookups at a
/// time, for no longer than `budget` in total. When the budget runs out, no
/// new lookup is started; whatever hasn't been asked about yet, or hasn't
/// answered yet, is left `None` -- never hidden, never waited for past the
/// budget.
fn show_capabilities_bounded(
    agent: &ureq::Agent,
    ollama_root: &str,
    ids: &[String],
    concurrency: usize,
    budget: Duration,
) -> Vec<Option<Vec<String>>> {
    if ids.is_empty() {
        return Vec::new();
    }
    let deadline = Instant::now() + budget;
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<Vec<String>>>> = ids.iter().map(|_| Mutex::new(None)).collect();
    thread::scope(|scope| {
        for _ in 0..concurrency.min(ids.len()).max(1) {
            scope.spawn(|| loop {
                if Instant::now() >= deadline {
                    return;
                }
                let idx = next.fetch_add(1, Ordering::Relaxed);
                if idx >= ids.len() {
                    return;
                }
                let caps = show_capabilities(agent, ollama_root, &ids[idx]);
                *results[idx].lock().unwrap() = caps;
            });
        }
    });
    results
        .into_iter()
        .map(|m| m.into_inner().unwrap())
        .collect()
}

/// How little reasoning a request asks for, least first. The order is what
/// [`ReasoningFloor`] relies on: it only ever moves to a larger value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
enum ReasoningLevel {
    /// `effort: "none"`, the first thing asked for.
    None = 0,
    /// `effort: "minimal"`, after a server refused `"none"`.
    Minimal = 1,
    /// `effort: "low"`, after a server refused `"minimal"` too: Mistral
    /// serves reasoning models whose lowest effort is `"low"` (GLM 5.3 Flash
    /// on 2026-12-11), and dropping the field would have them reason at
    /// length instead.
    Low = 2,
    /// No reasoning field, after a server refused `"low"` too.
    Omitted = 3,
}

impl ReasoningLevel {
    /// The effort value to send, or `None` for no field at all.
    fn effort(self) -> Option<&'static str> {
        match self {
            Self::None => Some("none"),
            Self::Minimal => Some("minimal"),
            Self::Low => Some("low"),
            Self::Omitted => None,
        }
    }
}

/// What a server and model are known to refuse. Both parts only ever move
/// one way -- the floor down the ladder, temperature from accepted to
/// refused -- so any number of `Endpoint`s and overlapping calls can write
/// to one without a writer that learned less undoing one that learned more.
#[derive(Default)]
struct Learned {
    /// The least reasoning the server has accepted, so later requests start
    /// there rather than failing once each.
    reasoning_floor: ReasoningFloor,
    /// The server refused the request's `temperature`, so later requests go
    /// without it rather than failing once each. Independent of
    /// `reasoning_floor`: a model can refuse either, both, or neither.
    temperature_refused: AtomicBool,
    /// The server refused a JSON schema in `response_format`, so later
    /// shaped requests carry the schema in their instructions instead.
    shape_refused: AtomicBool,
    /// The server refused a shaped request's reply cap, so later shaped
    /// requests go without one rather than failing once each.
    reply_cap_refused: AtomicBool,
    /// When the first of these was learned, in Unix milliseconds; 0 while
    /// nothing has been. Merging a saved row keeps the earlier time, so a
    /// fact is never made to look newer than it is.
    learned_at_ms: AtomicU64,
}

impl Learned {
    /// Record when a fact was learned: 0 becomes `at_ms`, otherwise the
    /// earlier of the two stays, so merging a saved row can only make an
    /// entry older, never renew it. A zero `at_ms` says nothing.
    fn stamp(&self, at_ms: u64) {
        if at_ms == 0 {
            return;
        }
        let _ = self
            .learned_at_ms
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                Some(if current == 0 {
                    at_ms
                } else {
                    current.min(at_ms)
                })
            });
    }
}

/// How long a saved fact is trusted. Past it the model is probed again,
/// because a provider's rules change.
const LEARNED_TTL_MS: u64 = 30 * DAY_MS;

/// A saved time this far ahead of the clock is not believed: it would never
/// expire.
const DAY_MS: u64 = 24 * 60 * 60 * 1_000;

fn system_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// What one server and model are known to refuse, in a form the caller can
/// keep anywhere. `url` is the chat URL without userinfo, query or fragment:
/// no key is ever in here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedEntry {
    url: String,
    model: String,
    reasoning_floor: ReasoningLevel,
    temperature_refused: bool,
    shape_refused: bool,
    reply_cap_refused: bool,
    /// Unix milliseconds. The entry expires as one: a fact learned later on
    /// an older entry is re-probed with it.
    learned_at_ms: u64,
}

/// Every [`LearnedEntry`] a [`LearnedStore`] holds, for saving between runs.
/// A field added to [`LearnedEntry`] later must be `#[serde(default)]`, so an
/// older binary keeps a newer one's rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedSnapshot {
    entries: Vec<LearnedEntry>,
}

impl LearnedSnapshot {
    /// Read a snapshot written by [`LearnedSnapshot::to_json`]. `None` when
    /// the text is not an object with an `entries` list; inside the list an
    /// entry that does not read is skipped, so one bad row costs only itself.
    pub fn from_json(json: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(json).ok()?;
        let entries = value
            .get("entries")?
            .as_array()?
            .iter()
            .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
            .collect();
        Some(Self { entries })
    }

    /// The same entries, in order, as the text [`LearnedSnapshot::from_json`]
    /// reads.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Which [`Learned`] an endpoint shares: the chat URL with its userinfo,
/// query and fragment removed, and the model id. Nothing a person could
/// have typed as a secret is kept as a key, even in memory. A typed query is
/// dropped from the key, so two addresses that differ only in their query
/// share what they learned.
fn learned_key(url: &str, model: &str) -> (String, String) {
    let shown = redacted(url);
    let bare = shown.split(['?', '#']).next().unwrap_or_default();
    (bare.to_string(), model.to_string())
}

/// Every [`Learned`] in one place, by [`learned_key`]. This crate keeps it in
/// memory only; a caller that wants it to outlive the process saves
/// [`LearnedStore::export`] and merges it back with [`LearnedStore::import`].
/// A `BTreeMap` because its constructor is `const`, so the
/// process-wide store is a plain `static`.
// build-less: one small entry per address and model ever built, never
// evicted; fine for the handful a person configures. Upgrade trigger: a
// caller that builds endpoints for arbitrary addresses in a loop.
#[derive(Default)]
pub struct LearnedStore(Mutex<BTreeMap<(String, String), Arc<Learned>>>);

/// The store [`Endpoint::new`] shares through.
static GLOBAL: LearnedStore = LearnedStore(Mutex::new(BTreeMap::new()));

/// The process-wide [`LearnedStore`].
pub fn global_learned() -> &'static LearnedStore {
    &GLOBAL
}

impl LearnedStore {
    /// Everything learned that is not the default, and every model a probe
    /// found refusing nothing, in key order, so the same state always
    /// exports the same snapshot.
    pub fn export(&self) -> LearnedSnapshot {
        let map = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = map
            .iter()
            .filter_map(|((url, model), learned)| {
                let entry = LearnedEntry {
                    url: url.clone(),
                    model: model.clone(),
                    reasoning_floor: learned.reasoning_floor.get(),
                    temperature_refused: learned.temperature_refused.load(Ordering::Relaxed),
                    shape_refused: learned.shape_refused.load(Ordering::Relaxed),
                    reply_cap_refused: learned.reply_cap_refused.load(Ordering::Relaxed),
                    learned_at_ms: learned.learned_at_ms.load(Ordering::Relaxed),
                };
                // A stamp with every flag at its default is a probe that
                // found nothing refused ([`Endpoint::warm`]): kept, so the
                // model is not probed again until it expires.
                let learned_nothing = entry.reasoning_floor == ReasoningLevel::None
                    && !entry.temperature_refused
                    && !entry.shape_refused
                    && !entry.reply_cap_refused
                    && entry.learned_at_ms == 0;
                (!learned_nothing).then_some(entry)
            })
            .collect();
        LearnedSnapshot { entries }
    }

    /// Merge a saved snapshot in, one way: the floor only moves down the
    /// ladder and a refusal only turns on, so a stale row never undoes
    /// something learned in this run. Entries learned more than 30 days
    /// before `now_ms` are skipped, so that model is probed again.
    pub fn import(&self, snapshot: &LearnedSnapshot, now_ms: u64) {
        for entry in &snapshot.entries {
            let too_old = now_ms.saturating_sub(entry.learned_at_ms) > LEARNED_TTL_MS;
            let from_the_future = entry.learned_at_ms > now_ms.saturating_add(DAY_MS);
            if too_old || from_the_future {
                continue;
            }
            let learned = self.learned_for(&entry.url, &entry.model);
            learned.reasoning_floor.record(entry.reasoning_floor);
            if entry.temperature_refused {
                learned.temperature_refused.store(true, Ordering::Relaxed);
            }
            if entry.shape_refused {
                learned.shape_refused.store(true, Ordering::Relaxed);
            }
            if entry.reply_cap_refused {
                learned.reply_cap_refused.store(true, Ordering::Relaxed);
            }
            learned.stamp(entry.learned_at_ms);
        }
    }

    /// The [`Learned`] for `url` and `model`, made on first use.
    fn learned_for(&self, url: &str, model: &str) -> Arc<Learned> {
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(map.entry(learned_key(url, model)).or_default())
    }
}

/// The least reasoning a server has accepted, shared by overlapping calls.
/// It only moves down the ladder (none, minimal, low, omitted): a writer that
/// learned less never undoes one that learned more.
#[derive(Default)]
struct ReasoningFloor(AtomicU8);

impl ReasoningFloor {
    fn get(&self) -> ReasoningLevel {
        match self.0.load(Ordering::Relaxed) {
            0 => ReasoningLevel::None,
            1 => ReasoningLevel::Minimal,
            2 => ReasoningLevel::Low,
            _ => ReasoningLevel::Omitted,
        }
    }

    fn record(&self, level: ReasoningLevel) {
        self.0.fetch_max(level as u8, Ordering::Relaxed);
    }
}

/// Whether a refusal's `param` names the reasoning field, so
/// [`Endpoint::complete_with`]'s loop takes a reasoning step rather than
/// failing through [`Endpoint::refusal_failure`] untouched. `None` counts:
/// a server may refuse the reasoning field without naming it (no `param`,
/// `param: null`, or an `error` that is only a string), and such a refusal
/// still needs the step.
/// Otherwise `param` must name exactly one of the reasoning parameters this
/// module itself sends ([`least_reasoning`]): OpenAI's flat
/// `"reasoning_effort"`, or OpenRouter's nested `"reasoning"` field, named
/// either as the field itself or as the `"reasoning.effort"` JSON-pointer
/// path some providers report. Anything else -- `"top_p"`, `"messages"`, a
/// context-length param -- is a refusal reasoning had nothing to do with.
const REASONING_PARAMS: [&str; 3] = ["reasoning_effort", "reasoning", "reasoning.effort"];

/// Whether a refusal's `param` names `response_format` or a field inside it
/// (`response_format.json_schema`, say). Decided from the provider's own
/// `param`, never its message, as every other step here.
fn refuses_response_format(param: Option<&str>) -> bool {
    param.is_some_and(|p| p == "response_format" || p.starts_with("response_format."))
}

/// See [`REASONING_PARAMS`]'s doc.
fn refuses_reasoning(param: Option<&str>) -> bool {
    param.is_none_or(|p| REASONING_PARAMS.contains(&p))
}

/// Take the request `body` one step down the reasoning ladder, from what it
/// carries now: `"none"` becomes `"minimal"`, `"minimal"` becomes `"low"`,
/// anything else drops the field.
/// `None`, and the body unchanged, if it carries no reasoning field. Works on
/// both shapes [`least_reasoning`] writes.
fn lower_reasoning(body: &mut Value) -> Option<ReasoningLevel> {
    let path = ["/reasoning_effort", "/reasoning/effort"]
        .into_iter()
        .find(|path| body.pointer(path).is_some())?;
    if let Some(effort) = body.pointer_mut(path) {
        match effort.as_str() {
            Some("none") => {
                *effort = json!("minimal");
                return Some(ReasoningLevel::Minimal);
            }
            Some("minimal") => {
                *effort = json!("low");
                return Some(ReasoningLevel::Low);
            }
            _ => {}
        }
    }
    let fields = body.as_object_mut()?;
    fields.remove("reasoning");
    fields.remove("reasoning_effort");
    Some(ReasoningLevel::Omitted)
}

/// Whether [`lower_reasoning`]'s next step on `body` would remove the
/// reasoning field rather than raise the effort: the body carries a field
/// whose effort is neither `"none"` nor `"minimal"`.
fn next_step_omits_reasoning(body: &Value) -> bool {
    ["/reasoning_effort", "/reasoning/effort"]
        .into_iter()
        .find_map(|path| body.pointer(path))
        .is_some_and(|effort| !matches!(effort.as_str(), Some("none" | "minimal")))
}

/// Whether a refusal says the model takes no reasoning field at all, so
/// stepping down [`lower_reasoning`]'s ladder would only collect more of the
/// same refusal. Mistral's wording for a model without reasoning (Ministral
/// 3B, 2026-12-11): "reasoning_effort is not enabled for this model", under
/// the same code, 3051, as its refusal of one value of the field for a model
/// that does reason, which lists the values it takes instead -- so the
/// message, not the code, tells the two apart.
fn reasoning_not_enabled(message: Option<&str>) -> bool {
    message.is_some_and(|m| {
        let m = m.to_ascii_lowercase();
        m.contains("reasoning") && m.contains("not enabled")
    })
}

/// The level a refusal of `from` should go to when its message lists the
/// efforts the model takes: the least listed one below the ladder's end that
/// is further down than `from`, or [`ReasoningLevel::Omitted`] when none of
/// them is listed (a model that takes only `high` and `max`, say). Mistral
/// lists them after "supported values:" (zai-glm-5-3-flash, 2026-12-11:
/// `supported values: ['low', 'high', 'max']`), so one refusal can skip the
/// steps the list already rules out. `None` when the message has no list
/// that reads as efforts taken (see the checks below), so the ladder takes
/// its usual one step. Only the level is
/// taken from the message; nothing in it is logged or kept.
fn listed_reasoning_step(message: Option<&str>, from: ReasoningLevel) -> Option<ReasoningLevel> {
    const MARKER: &str = "supported values";
    let message = message?.to_ascii_lowercase();
    // At a word boundary, so "unsupported values: 'none'", which names what
    // was refused, is not read as what is taken.
    let at = message
        .match_indices(MARKER)
        .map(|(at, _)| at)
        .find(|&at| {
            !message[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphabetic())
        })?;
    // The list ends at the first '.', ';', ']' or line break: prose after it
    // is not part of it.
    let rest = &message[at + MARKER.len()..];
    let list = rest.split(['.', ';', ']', '\n']).next().unwrap_or_default();
    let listed: Vec<&str> = list
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .filter(|value| !value.is_empty())
        .collect();
    // A list with no effort name in it is some other parameter's (a
    // temperature's "supported values: 1"), and one that names the effort
    // just refused contradicts the refusal: neither is believed.
    let names_an_effort = listed.iter().any(|value| KNOWN_EFFORTS.contains(value));
    let names_the_refused = from.effort().is_some_and(|e| listed.contains(&e));
    if !names_an_effort || names_the_refused {
        return None;
    }
    let step = [
        ReasoningLevel::None,
        ReasoningLevel::Minimal,
        ReasoningLevel::Low,
    ]
    .into_iter()
    .filter(|level| *level as u8 > from as u8)
    .find(|level| level.effort().is_some_and(|e| listed.contains(&e)));
    Some(step.unwrap_or(ReasoningLevel::Omitted))
}

/// Every reasoning effort name a provider is known to list, the ladder's own
/// and the higher ones (OpenAI's chat request schema; Mistral's listing of
/// `max` for zai-glm-5-3-flash, 2026-12-11).
const KNOWN_EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The level of the reasoning field `body` carries, either shape
/// [`least_reasoning`] writes; an effort the ladder does not send counts as
/// its last sent step, `low`. `None` if it carries none.
fn sent_reasoning(body: &Value) -> Option<ReasoningLevel> {
    let effort = ["/reasoning_effort", "/reasoning/effort"]
        .into_iter()
        .find_map(|path| body.pointer(path))?;
    Some(match effort.as_str() {
        Some("none") => ReasoningLevel::None,
        Some("minimal") => ReasoningLevel::Minimal,
        _ => ReasoningLevel::Low,
    })
}

/// Set the reasoning field `body` carries to `level`, keeping its shape, or
/// remove it for [`ReasoningLevel::Omitted`]. `None`, and the body
/// unchanged, if it carries none.
fn set_reasoning(body: &mut Value, level: ReasoningLevel) -> Option<ReasoningLevel> {
    let path = ["/reasoning_effort", "/reasoning/effort"]
        .into_iter()
        .find(|path| body.pointer(path).is_some())?;
    match level.effort() {
        Some(effort) => *body.pointer_mut(path)? = json!(effort),
        None => {
            drop_reasoning(body)?;
        }
    }
    Some(level)
}

/// Remove the reasoning field from the request `body`, both shapes
/// [`least_reasoning`] writes. `None`, and the body unchanged, if it carries
/// none.
fn drop_reasoning(body: &mut Value) -> Option<ReasoningLevel> {
    let fields = body.as_object_mut()?;
    let had = fields.remove("reasoning").is_some() | fields.remove("reasoning_effort").is_some();
    had.then_some(ReasoningLevel::Omitted)
}

/// The request fields that ask for `effort` reasoning (`"none"`,
/// `"minimal"` or `"low"`). OpenRouter takes one object and translates it for each
/// provider (<https://openrouter.ai/docs/use-cases/reasoning-tokens>), and
/// `exclude` keeps any reasoning out of the reply. Ollama and other servers
/// take the OpenAI-style field
/// (<https://docs.ollama.com/api/openai-compatibility>).
fn least_reasoning(url: &str, effort: &str) -> Value {
    let host = host(url);
    if host == "openrouter.ai" || host.ends_with(".openrouter.ai") {
        json!({"reasoning": {"effort": effort, "exclude": true}})
    } else {
        json!({"reasoning_effort": effort})
    }
}

/// The field that caps a reply at `tokens`, for the server at `url`, chosen
/// by host as [`least_reasoning`] chooses its field. OpenAI's own API takes
/// `max_completion_tokens`, which "includes visible output tokens and
/// reasoning tokens", and marks `max_tokens` deprecated and "not compatible
/// with o-series models" (OpenAI's chat request schema). Every other server
/// is sent `max_tokens`, the field OpenAI-compatible servers such as Ollama
/// take.
fn reply_cap(url: &str, tokens: u32) -> Value {
    if host(url) == "api.openai.com" {
        json!({"max_completion_tokens": tokens})
    } else {
        json!({"max_tokens": tokens})
    }
}

/// Both names [`reply_cap`] may give the reply cap.
const REPLY_CAP_FIELDS: [&str; 2] = ["max_tokens", "max_completion_tokens"];

/// The reply cap field a refusal names in `param`, when `body` carries it:
/// either name [`reply_cap`] sends.
fn refused_reply_cap(param: Option<&str>, body: &Value) -> Option<&'static str> {
    REPLY_CAP_FIELDS
        .into_iter()
        .find(|field| param == Some(*field) && body.get(*field).is_some())
}

/// The host in `url`, without any userinfo or port.
fn host(url: &str) -> String {
    let shown = redacted(url);
    shown
        .split_once("://")
        .map_or(shown.as_str(), |(_, rest)| rest)
        .split(['/', ':'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// The reply's text, without a leading `<think>...</think>` block: some
/// servers leave a model's reasoning in the text, and some leave an empty block
/// even with reasoning off, which the guard would reject as added markup.
/// Mistral sends a reasoning model's reply as a list of parts, its thinking
/// first; only the `text` parts are the reply, and a list with none has no
/// text.
fn reply_text(raw: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(raw).ok()?;
    let content = reply.pointer("/choices/0/message/content")?;
    let joined;
    let content = match content {
        Value::String(text) => text.as_str(),
        Value::Array(parts) => {
            let texts: Vec<&str> = parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect();
            if texts.is_empty() {
                return None;
            }
            joined = texts.concat();
            joined.as_str()
        }
        _ => return None,
    };
    let start = content.trim_start();
    let text = start
        .strip_prefix("<think>")
        .and_then(|rest| rest.split_once("</think>"))
        .map_or(content, |(_, after)| after.trim_start());
    Some(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{answer, item, serve, serve_once, serve_raw, Capture};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    fn reply(text: &str) -> String {
        json!({"choices": [{"message": {"role": "assistant", "content": text}}]}).to_string()
    }

    #[test]
    fn a_block_goes_out_with_the_prompt_terms_and_model_and_comes_back_punctuated() {
        let (address, server) =
            serve_once("200 OK", reply("We need to ship the parser by Friday."));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "qwen2.5:1.5b", None);
        assert_eq!(endpoint.caps().typical_ms, None);

        let out = endpoint
            .enhance(
                &item("we need to ship the parser by friday"),
                &["Macalla".into()],
            )
            .unwrap();

        assert_eq!(out, item("We need to ship the parser by Friday."));
        let (head, sent) = server.join().unwrap();
        assert!(head.starts_with("post /v1/chat/completions "), "{head}");
        assert!(!head.contains("authorization"));
        assert_eq!(sent["model"], "qwen2.5:1.5b");
        assert_eq!(sent["temperature"], 0);
        assert_eq!(sent["stream"], false);
        assert_eq!(sent["messages"][1]["role"], "user");
        assert_eq!(
            sent["messages"][1]["content"],
            "we need to ship the parser by friday"
        );
        let system = sent["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with(enhance::DEFAULT_PROMPT));
        assert!(system.contains("Macalla"));
        assert!(endpoint.caps().typical_ms.is_some());
    }

    #[test]
    fn with_the_default_prompt_a_reasoning_model_is_asked_not_to_reason() {
        let (address, server) = serve_once("200 OK", reply("Review the spec."));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "granite4.2:8b", None);
        endpoint.enhance(&item("review the spec"), &[]).unwrap();
        let (_, sent) = server.join().unwrap();
        assert_eq!(sent["reasoning_effort"], "none");
        assert!(sent.get("reasoning").is_none(), "{sent}");
    }

    #[test]
    fn openrouter_is_asked_in_its_own_shape_and_other_servers_in_openais() {
        assert_eq!(
            least_reasoning("https://openrouter.ai/api/v1/chat/completions", "none"),
            json!({"reasoning": {"effort": "none", "exclude": true}})
        );
        for url in [
            "http://localhost:11434/v1/chat/completions",
            "https://api.openai.com/v1/chat/completions",
            "https://notopenrouter.ai/v1/chat/completions",
        ] {
            assert_eq!(
                least_reasoning(url, "none"),
                json!({"reasoning_effort": "none"}),
                "{url}"
            );
        }
        // The host is read as `host` reads it: without userinfo, in any case.
        for url in [
            "https://user:pass@openrouter.ai/api/v1/chat/completions",
            "https://OpenRouter.AI/api/v1/chat/completions",
        ] {
            assert_eq!(
                least_reasoning(url, "none"),
                json!({"reasoning": {"effort": "none", "exclude": true}}),
                "{url}"
            );
        }
    }

    #[test]
    fn a_server_that_refuses_the_reasoning_field_is_asked_again_and_not_asked_twice() {
        let (address, server) = serve(vec![
            (
                "400 Bad Request",
                json!({"error": "unknown field"}).to_string(),
            ),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        assert_eq!(
            endpoint.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );
        assert_eq!(
            endpoint.enhance(&item("ship it"), &[]).unwrap(),
            item("Ship it.")
        );
        let sent = server.join().unwrap();
        assert_eq!(sent[0].1["reasoning_effort"], "none");
        assert_eq!(sent[1].1["reasoning_effort"], "minimal", "{}", sent[1].1);
        assert_eq!(sent[2].1["reasoning_effort"], "minimal", "{}", sent[2].1);
    }

    #[test]
    fn a_leading_think_block_is_not_part_of_the_reply() {
        let (address, server) = serve_once(
            "200 OK",
            reply("<think>\n\n</think>\n\nWe need to ship the parser by Friday."),
        );
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        assert_eq!(
            endpoint
                .enhance(&item("we need to ship the parser by friday"), &[])
                .unwrap(),
            item("We need to ship the parser by Friday.")
        );
        server.join().unwrap();
    }

    #[test]
    fn a_key_goes_in_the_authorization_header() {
        let (address, server) = serve_once("200 OK", reply("Review the spec."));
        let endpoint = Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "model",
            Some("sk-test".into()),
        );
        endpoint.enhance(&item("review the spec"), &[]).unwrap();
        let (head, _) = server.join().unwrap();
        assert!(head.contains("authorization: bearer sk-test"), "{head}");
    }

    #[test]
    fn a_reply_that_answers_instead_of_punctuating_keeps_the_tier_0_text() {
        let (address, server) = serve_once(
            "200 OK",
            reply("The latency budget is three hundred milliseconds."),
        );
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        let asked = item("what is the latency budget for the parser");
        assert_eq!(endpoint.enhance(&asked, &[]).unwrap(), asked);
        server.join().unwrap();
    }

    #[test]
    fn with_the_default_prompt_a_swapped_word_keeps_the_tier_0_text() {
        let (address, server) =
            serve_once("200 OK", reply("The PostgreSQL database uses pgvector."));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        let asked = item("the postgres database uses pgvector");
        assert_eq!(endpoint.enhance(&asked, &[]).unwrap(), asked);
        server.join().unwrap();
    }

    #[test]
    fn a_prompt_the_person_wrote_is_held_to_the_ratio_and_asks_for_the_least_reasoning() {
        let (address, server) =
            serve_once("200 OK", reply("The PostgreSQL database uses pgvector."));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None)
            .with_prompt("Fix product names.");
        let out = endpoint
            .enhance(&item("the postgres database uses pgvector"), &[])
            .unwrap();
        assert_eq!(out, item("The PostgreSQL database uses pgvector."));
        let (_, sent) = server.join().unwrap();
        assert_eq!(sent["reasoning_effort"], "none", "{sent}");
    }

    #[test]
    fn reasoning_can_be_chosen_whatever_the_prompt() {
        let (address, server) = serve_once("200 OK", reply("Review the spec."));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None)
            .with_reasoning(Reasoning::ServerDefault);
        endpoint.enhance(&item("review the spec"), &[]).unwrap();
        let (_, sent) = server.join().unwrap();
        assert!(sent.get("reasoning_effort").is_none(), "{sent}");
    }

    #[test]
    fn a_server_error_fails_and_names_the_address() {
        let (address, server) = serve_once("500 Internal Server Error", "{}".into());
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
        assert!(error.to_string().contains(&address), "{error}");
        server.join().unwrap();
    }

    /// The reason a refused request's error carries, checking on the way
    /// that its message holds no key.
    fn refused_reason(error: Error, key: &str) -> macalla_core::CloudReason {
        match error {
            Error::EnhanceRefused {
                reason, message, ..
            } => {
                assert!(!message.contains(key), "{message}");
                reason
            }
            other => panic!("not sorted into a reason: {other:?}"),
        }
    }

    #[test]
    fn a_refused_request_carries_the_reason_its_status_gives() {
        use macalla_core::CloudReason;
        for (status, body, reason) in [
            (
                "401 Unauthorized",
                "{}".to_string(),
                CloudReason::KeyRefused,
            ),
            (
                "402 Payment Required",
                "{}".to_string(),
                CloudReason::OutOfCredit,
            ),
            (
                "403 Forbidden",
                "{}".to_string(),
                CloudReason::AccountRefused,
            ),
            ("404 Not Found", "{}".to_string(), CloudReason::Refused),
            (
                "429 Too Many Requests",
                "{}".to_string(),
                CloudReason::RateLimited,
            ),
            (
                "429 Too Many Requests",
                json!({"error": {"type": "insufficient_quota", "code": "insufficient_quota"}})
                    .to_string(),
                CloudReason::OutOfCredit,
            ),
            (
                "503 Service Unavailable",
                "{}".to_string(),
                CloudReason::ProviderDown,
            ),
            // A 400 no retry step takes, failing after the ladder.
            (
                "400 Bad Request",
                openai_error("no", "frequency_penalty", "unsupported"),
                CloudReason::Refused,
            ),
        ] {
            let (address, server) = serve_once(status, body);
            let endpoint = Endpoint::new_in(
                &LearnedStore::default(),
                &address,
                "model",
                Some("sk-secret".into()),
            );
            let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
            assert!(error.to_string().contains(&address), "{error}");
            assert_eq!(refused_reason(error, "sk-secret"), reason, "{status}");
            server.join().unwrap();
        }
    }

    // -------------------------------------------- provider error detail

    fn openai_error(message: &str, param: &str, code: &str) -> String {
        json!({
            "error": {
                "message": message,
                "type": "invalid_request_error",
                "param": param,
                "code": code,
            }
        })
        .to_string()
    }

    #[test]
    fn a_model_that_refuses_reasoning_effort_and_then_temperature_is_enhanced_on_the_third_request()
    {
        let refuses_reasoning = openai_error(
            "Unsupported value: 'reasoning_effort' is not supported with this model.",
            "reasoning_effort",
            "unsupported_value",
        );
        let refuses_temperature = openai_error(
            "Unsupported value: 'temperature' does not support 0 with this model.",
            "temperature",
            "unsupported_value",
        );
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses_reasoning),
            ("400 Bad Request", refuses_temperature),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-nano", None);

        assert_eq!(
            endpoint.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );
        assert_eq!(
            endpoint.enhance(&item("ship it"), &[]).unwrap(),
            item("Ship it.")
        );

        let sent = server.join().unwrap();
        assert_eq!(
            sent.len(),
            4,
            "full, then minimal reasoning, then minimal and no temperature, \
             then one more the same"
        );
        assert_eq!(sent[0].1["reasoning_effort"], "none");
        assert_eq!(sent[0].1["temperature"], 0);
        assert_eq!(sent[1].1["reasoning_effort"], "minimal", "{}", sent[1].1);
        assert_eq!(sent[1].1["temperature"], 0);
        assert_eq!(sent[2].1["reasoning_effort"], "minimal", "{}", sent[2].1);
        assert!(sent[2].1.get("temperature").is_none(), "{}", sent[2].1);
        assert_eq!(sent[3].1["reasoning_effort"], "minimal", "{}", sent[3].1);
        assert!(sent[3].1.get("temperature").is_none(), "{}", sent[3].1);
    }

    #[test]
    fn a_model_that_refuses_only_temperature_keeps_reasoning_effort_and_is_enhanced_on_the_second_request(
    ) {
        let refuses_temperature = openai_error(
            "Unsupported value: 'temperature' does not support 0 with this model.",
            "temperature",
            "unsupported_value",
        );
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses_temperature),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-nano", None);

        assert_eq!(
            endpoint.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );
        assert_eq!(
            endpoint.enhance(&item("ship it"), &[]).unwrap(),
            item("Ship it.")
        );

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 3, "full, then no temperature, then one more");
        assert_eq!(sent[0].1["reasoning_effort"], "none");
        assert_eq!(sent[0].1["temperature"], 0);
        assert_eq!(
            sent[1].1["reasoning_effort"], "none",
            "reasoning_effort is kept on the retry: only temperature was refused -- {}",
            sent[1].1
        );
        assert!(sent[1].1.get("temperature").is_none(), "{}", sent[1].1);
        assert_eq!(sent[2].1["reasoning_effort"], "none");
        assert!(sent[2].1.get("temperature").is_none(), "{}", sent[2].1);
    }

    #[test]
    fn an_unknown_param_is_not_retried_and_nothing_dictated_leaks_into_the_error() {
        let body = openai_error(
            "Unsupported value: 'top_p' is not supported with this model.",
            "top_p",
            "unsupported_value",
        );
        let (address, server) = serve_once("400 Bad Request", body);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-nano", None)
            .with_reasoning(Reasoning::ServerDefault);
        let marker = "do-not-leak-this-dictated-text";

        let error = endpoint
            .enhance(&item(marker), &["do-not-leak-this-term".into()])
            .unwrap_err()
            .to_string();

        assert!(error.contains("400"), "{error}");
        assert!(error.contains("gpt-5-nano"), "{error}");
        assert!(error.contains("top_p"), "{error}");
        assert!(error.contains("unsupported_value"), "{error}");
        // The provider's own message is debug-only: it can quote input.
        assert!(
            !error.contains("is not supported with this model"),
            "{error}"
        );
        assert!(!error.contains(marker), "{error}");
        assert!(!error.contains("do-not-leak-this-term"), "{error}");
        assert!(!error.contains(enhance::DEFAULT_PROMPT), "{error}");

        let (_, sent) = server.join().unwrap();
        assert_eq!(sent["temperature"], 0, "{sent}");
        assert!(sent.get("reasoning_effort").is_none(), "{sent}");
    }

    #[test]
    fn an_unknown_param_is_not_retried_as_reasoning_at_the_default_least_setting() {
        // With the default `Reasoning::Least`, the reasoning field is still
        // in this request's own body, but `param` names something the
        // reasoning step doesn't recognise, so it takes no step -- see
        // `refuses_reasoning` and the loop's own comment in `complete_with`.
        // `temperature` is untouched too, since its own step only ever fires
        // for `param == "temperature"`.
        let body = openai_error(
            "Unsupported value: 'top_p' is not supported with this model.",
            "top_p",
            "unsupported_value",
        );
        // A second reply is queued, so a reasoning retry would turn this
        // call into a success and fail the test outright; otherwise the next
        // enhance takes it.
        let (address, server) = serve(vec![
            ("400 Bad Request", body),
            ("200 OK", reply("Review the spec.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-nano", None);

        let error = endpoint
            .enhance(&item("review the spec"), &[])
            .unwrap_err()
            .to_string();

        assert!(error.contains("400"), "{error}");
        assert!(error.contains("gpt-5-nano"), "{error}");
        assert!(error.contains("top_p"), "{error}");
        assert!(
            !error.contains("is not supported with this model"),
            "the provider's own message is debug-only: {error}"
        );

        assert_eq!(
            endpoint.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 2, "no reasoning retry, then the next enhance");
        for (_, body) in &sent {
            assert_eq!(body["reasoning_effort"], "none", "{body}");
            assert_eq!(body["temperature"], 0, "{body}");
        }
    }

    #[test]
    fn a_context_length_refusal_takes_no_reasoning_step_and_leaves_the_floor_unchanged() {
        let marker = "do-not-leak-this-dictated-text";
        let body = openai_error(
            &format!("This model's maximum context length is 4096 tokens, in '{marker}'"),
            "messages",
            "context_length_exceeded",
        );
        let (address, server) = serve(vec![
            ("400 Bad Request", body),
            ("200 OK", reply("Ship it.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-nano", None);

        let error = endpoint
            .enhance(&item(marker), &["do-not-leak-this-term".into()])
            .unwrap_err()
            .to_string();

        assert!(error.contains("400"), "{error}");
        assert!(error.contains("gpt-5-nano"), "{error}");
        assert!(error.contains("messages"), "{error}");
        // The provider's own message is debug-only: it can quote input.
        assert!(!error.contains("maximum context length"), "{error}");
        assert!(!error.contains(marker), "{error}");
        assert!(!error.contains("do-not-leak-this-term"), "{error}");

        assert_eq!(
            endpoint.enhance(&item("ship it"), &[]).unwrap(),
            item("Ship it.")
        );

        let sent = server.join().unwrap();
        assert_eq!(
            sent.len(),
            2,
            "one send for the refused call, no reasoning retry; one for the next"
        );
        assert_eq!(
            sent[0].1["reasoning_effort"], "none",
            "the first call never gets to send a second request"
        );
        assert_eq!(
            sent[1].1["reasoning_effort"], "none",
            "an unrelated refusal never moves reasoning_floor: {}",
            sent[1].1
        );
    }

    #[test]
    fn a_400_with_no_param_still_runs_the_reasoning_ladder() {
        let body = json!({
            "error": {
                "message": "Unsupported value: 'reasoning_effort' is not supported with this model.",
                "type": "invalid_request_error",
                "code": "unsupported_value",
            }
        })
        .to_string();
        let (address, server) = serve(vec![
            ("400 Bad Request", body),
            ("200 OK", reply("Review the spec.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-mini", None);

        assert_eq!(
            endpoint.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 2, "none, then minimal, then accepted");
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(effort(&sent[1].1), Some("minimal"));
    }

    #[test]
    fn a_non_json_error_body_still_reports_status_and_model_without_panicking() {
        let (address, server) = serve_once("400 Bad Request", "not json at all".into());
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model-x", None)
            .with_reasoning(Reasoning::ServerDefault);
        let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
        assert!(error.to_string().contains("400"), "{error}");
        assert!(error.to_string().contains("model-x"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn a_server_error_without_reasoning_sends_one_request_and_reports_status_and_model() {
        let (address, server) = serve_once("500 Internal Server Error", "{}".into());
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model-y", None)
            .with_reasoning(Reasoning::ServerDefault);
        let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
        assert!(error.to_string().contains("500"), "{error}");
        assert!(error.to_string().contains("model-y"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn a_long_or_multiline_provider_message_is_logged_at_debug_on_one_line_and_capped() {
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let capture = Capture {
            events: events.clone(),
        };
        let long_message = format!("line one\nline two\n{}", "x".repeat(500));
        let body = openai_error(&long_message, "temperature", "unsupported_value");
        let (address, server) = serve_once("400 Bad Request", body);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model-z", None)
            .with_reasoning(Reasoning::ServerDefault);
        let error = crate::test_support::with_capture(capture, || {
            endpoint.enhance(&item("review the spec"), &[]).unwrap_err()
        })
        .to_string();
        server.join().unwrap();

        assert!(!error.contains("line one"), "{error}");
        let events = events.lock().unwrap();
        let debug = events
            .iter()
            .find(|e| e.fields.contains_key("provider_message"))
            .expect("the provider's message was logged");
        assert_eq!(debug.level, tracing::Level::DEBUG);
        let logged = &debug.fields["provider_message"];
        assert!(logged.contains("line one line two"), "{logged}");
        assert!(!logged.contains('\n'), "{logged}");
        assert!(logged.len() < long_message.len(), "{logged}");
    }

    #[test]
    fn the_retry_log_line_carries_the_model_and_the_providers_detail() {
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let capture = Capture {
            events: events.clone(),
        };
        let marker = "do-not-leak-this-dictated-text";
        // A provider can quote the input back in its message.
        let body = openai_error(
            &format!("'temperature' does not support 0, in '{marker}'"),
            "temperature",
            "unsupported_value",
        );
        let (address, server) = serve(vec![
            ("400 Bad Request", body),
            ("200 OK", reply("Review the spec.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-nano", None);

        crate::test_support::with_capture(capture, || {
            endpoint
                .enhance(&item(marker), &["do-not-leak-this-term".into()])
                .unwrap();
        });
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].1.get("temperature").is_none(), "{}", sent[1].1);
        assert_eq!(sent[1].1["reasoning_effort"], "none", "{}", sent[1].1);

        let events = events.lock().unwrap();
        let retry = events
            .iter()
            .find(|e| e.message.contains("temperature; asking again"))
            .expect("the retry log line was emitted");
        assert_eq!(
            retry.fields.get("model").map(String::as_str),
            Some("gpt-5-nano")
        );
        assert!(
            retry
                .fields
                .get("param")
                .is_some_and(|v| v.contains("temperature")),
            "{:?}",
            retry.fields
        );
        assert!(
            retry
                .fields
                .get("code")
                .is_some_and(|v| v.contains("unsupported_value")),
            "{:?}",
            retry.fields
        );
        assert_eq!(retry.level, tracing::Level::INFO);
        assert!(
            !retry.fields.contains_key("provider_message"),
            "the provider's message is debug-only: {:?}",
            retry.fields
        );
        let debug = events
            .iter()
            .find(|e| e.fields.contains_key("provider_message"))
            .expect("the provider's message was logged at debug");
        assert_eq!(debug.level, tracing::Level::DEBUG);
        assert!(debug.fields["provider_message"].contains("does not support 0"));
        // The quoted input reaches the debug message and nothing else.
        assert!(debug.fields["provider_message"].contains(marker));
        assert_eq!(
            debug.fields.get("model").map(String::as_str),
            Some("gpt-5-nano")
        );
        // Nothing sent is logged anywhere but the debug provider_message.
        for event in events.iter() {
            let all = format!("{} {:?}", event.message, event.fields);
            let outside_provider_message = format!(
                "{} {:?}",
                event.message,
                event
                    .fields
                    .iter()
                    .filter(|(name, _)| name.as_str() != "provider_message")
                    .collect::<Vec<_>>()
            );
            assert!(
                !outside_provider_message.contains(marker),
                "{outside_provider_message}"
            );
            assert!(!all.contains("do-not-leak-this-term"), "{all}");
            assert!(!all.contains(enhance::DEFAULT_PROMPT), "{all}");
        }
    }

    // ------------------------------------------- the reasoning ladder

    fn refuses_param(param: &str) -> String {
        openai_error(
            &format!("Unsupported value: '{param}' is not supported with this model."),
            param,
            "unsupported_value",
        )
    }

    /// The reasoning setting a request carried, in either shape.
    fn effort(sent: &Value) -> Option<&str> {
        sent.get("reasoning_effort")
            .or_else(|| sent.pointer("/reasoning/effort"))
            .and_then(Value::as_str)
    }

    fn two_enhances(endpoint: &Endpoint) {
        assert_eq!(
            endpoint.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );
        assert_eq!(
            endpoint.enhance(&item("ship it"), &[]).unwrap(),
            item("Ship it.")
        );
    }

    #[test]
    // Also covers a 400 whose `param` is exactly "reasoning_effort": every
    // `refuses_param("reasoning_effort")` reply below is that case, and
    // `refuses_reasoning` accepts it.
    fn a_model_that_refuses_no_reasoning_is_asked_for_minimal_and_keeps_it() {
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "gpt-5-mini",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 3, "none, then minimal, then minimal again");
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(effort(&sent[1].1), Some("minimal"));
        assert_eq!(effort(&sent[2].1), Some("minimal"));
        for (_, body) in &sent {
            assert_eq!(body["temperature"], 0, "{body}");
        }
    }

    #[test]
    fn a_model_that_refuses_none_minimal_and_low_goes_without_the_field() {
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "gpt-4.1-nano",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 5, "none, minimal, low, no field, then no field");
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(effort(&sent[1].1), Some("minimal"));
        assert_eq!(effort(&sent[2].1), Some("low"));
        assert!(sent[3].1.get("reasoning_effort").is_none(), "{}", sent[3].1);
        assert!(sent[4].1.get("reasoning_effort").is_none(), "{}", sent[4].1);
    }

    /// Mistral's refusal of an effort a model does not take, as its API sent
    /// it on 2026-12-11 for zai-glm-5-3-flash: no `error` wrapper, and
    /// `param: null`.
    fn mistral_refuses_effort(effort: &str) -> String {
        json!({
            "object": "error",
            "message": format!(
                "reasoning_effort '{effort}' is not supported for this model; \
                 supported values: ['low', 'high', 'max']"
            ),
            "type": "invalid_request_invalid_args",
            "param": null,
            "code": "3051",
            "raw_status_code": 400
        })
        .to_string()
    }

    #[test]
    fn a_model_that_refuses_none_and_lists_low_is_asked_for_low_before_no_field() {
        let (address, server) = serve(vec![
            ("400 Bad Request", mistral_refuses_effort("none")),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "zai-glm-5-3-flash",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 3, "none, low as listed, then low again");
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(effort(&sent[1].1), Some("low"), "{}", sent[1].1);
        assert_eq!(effort(&sent[2].1), Some("low"), "{}", sent[2].1);
    }

    /// Mistral's refusal of `temperature: 0` for a model whose temperature
    /// its reasoning effort sets, as its API sent it on 2026-12-18 for
    /// mistral-5-nano at `low`: `param: null`, like the effort refusals.
    fn mistral_refuses_temperature() -> String {
        json!({
            "object": "error",
            "message": "temperature is controlled by reasoning_effort for this model; \
                        omit it or use 1.0.",
            "type": "invalid_request_invalid_args",
            "param": null,
            "code": "3051",
            "raw_status_code": 400
        })
        .to_string()
    }

    #[test]
    fn a_refusal_with_no_param_at_low_drops_the_temperature_before_the_reasoning_field() {
        let (address, server) = serve(vec![
            ("400 Bad Request", mistral_refuses_effort("none")),
            ("400 Bad Request", mistral_refuses_temperature()),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "mistral-5-nano",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(
            sent.len(),
            4,
            "none, low as listed, low without temperature, then that again"
        );
        assert_eq!(effort(&sent[1].1), Some("low"), "{}", sent[1].1);
        assert_eq!(sent[1].1["temperature"], 0, "{}", sent[1].1);
        for (_, body) in &sent[2..] {
            assert_eq!(effort(body), Some("low"), "{body}");
            assert!(body.get("temperature").is_none(), "{body}");
        }
    }

    #[test]
    fn a_temperature_that_was_not_the_cause_is_sent_again_and_not_learned() {
        let refusal = || json!({"error": {"message": "bad request"}}).to_string();
        let (address, server) = serve(vec![
            ("400 Bad Request", refusal()),
            ("400 Bad Request", refusal()),
            ("400 Bad Request", refusal()),
            ("400 Bad Request", refusal()),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "model",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(
            sent.len(),
            6,
            "none, minimal, low, low without temperature, no field, no field"
        );
        assert!(sent[3].1.get("temperature").is_none(), "{}", sent[3].1);
        // Dropping the field cured it, with the temperature back as it was.
        for (_, body) in &sent[4..] {
            assert!(effort(body).is_none(), "{body}");
            assert_eq!(body["temperature"], 0, "{body}");
        }
    }

    /// Mistral's refusal for a model with no reasoning at all (Ministral 3B,
    /// 2026-12-11): the same code as [`mistral_refuses_effort`], but no
    /// value of the field is accepted.
    fn mistral_reasoning_not_enabled() -> String {
        json!({
            "object": "error",
            "message": "reasoning_effort is not enabled for this model",
            "type": "invalid_request_invalid_args",
            "param": null,
            "code": "3051",
            "raw_status_code": 400
        })
        .to_string()
    }

    #[test]
    fn a_model_with_reasoning_not_enabled_drops_the_field_after_one_refusal() {
        let (address, server) = serve(vec![
            ("400 Bad Request", mistral_reasoning_not_enabled()),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "ministral-3b-latest",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 3, "none, then no field, then no field again");
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(effort(&sent[1].1), None, "{}", sent[1].1);
        assert_eq!(effort(&sent[2].1), None, "{}", sent[2].1);
    }

    /// A Mistral-shaped refusal of `effort` whose message lists `supported`
    /// as the values the model takes, written the plain way.
    fn refuses_effort_listing(effort: &str, supported: &str) -> String {
        json!({
            "object": "error",
            "message": format!(
                "reasoning_effort '{effort}' is not supported for this model; \
                 supported values: {supported}"
            ),
            "type": "invalid_request_invalid_args",
            "param": null,
            "code": "3051",
            "raw_status_code": 400
        })
        .to_string()
    }

    #[test]
    fn a_refusal_that_lists_low_is_asked_for_low_at_once_and_low_is_learned() {
        let store = LearnedStore::default();
        let (address, server) = serve(vec![
            (
                "400 Bad Request",
                refuses_effort_listing("none", "low, high, max"),
            ),
            ("200 OK", reply("Review the spec.")),
        ]);
        let endpoint = Endpoint::new_in(&store, &address, "mistral-5-nano", None);
        assert_eq!(
            endpoint.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 2, "none, then low straight away");
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(effort(&sent[1].1), Some("low"), "{}", sent[1].1);
        assert!(
            store
                .learned_for(endpoint.url(), "mistral-5-nano")
                .reasoning_floor
                .get()
                == ReasoningLevel::Low
        );
    }

    #[test]
    fn a_refusal_that_lists_only_higher_efforts_goes_without_the_field_at_once() {
        let store = LearnedStore::default();
        let (address, server) = serve(vec![
            (
                "400 Bad Request",
                refuses_effort_listing("none", "high, max"),
            ),
            ("200 OK", reply("Review the spec.")),
        ]);
        let endpoint = Endpoint::new_in(&store, &address, "model", None);
        endpoint.enhance(&item("review the spec"), &[]).unwrap();
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 2, "none, then no field");
        assert_eq!(effort(&sent[1].1), None, "{}", sent[1].1);
        assert_eq!(sent[1].1["temperature"], 0, "{}", sent[1].1);
        assert!(
            store
                .learned_for(endpoint.url(), "model")
                .reasoning_floor
                .get()
                == ReasoningLevel::Omitted
        );
    }

    #[test]
    fn the_listed_values_are_read_in_either_shape_and_only_ever_move_down() {
        let level =
            |message: &str, from: ReasoningLevel| listed_reasoning_step(Some(message), from);
        let bracketed = "reasoning_effort 'none' is not supported for this model; \
                         supported values: ['low', 'high', 'max']";
        assert_eq!(
            level(bracketed, ReasoningLevel::None),
            Some(ReasoningLevel::Low)
        );
        assert_eq!(
            level("Supported values: minimal, low", ReasoningLevel::None),
            Some(ReasoningLevel::Minimal)
        );
        // Listed values below what was refused are not a step back up.
        assert_eq!(
            level("supported values: none, low", ReasoningLevel::Minimal),
            Some(ReasoningLevel::Low)
        );
        assert_eq!(
            level("supported values: high, max", ReasoningLevel::None),
            Some(ReasoningLevel::Omitted)
        );
        // No list, or one that does not read, keeps the one-step ladder.
        assert_eq!(level("'none' is not supported", ReasoningLevel::None), None);
        assert_eq!(level("supported values: ", ReasoningLevel::None), None);
        assert_eq!(listed_reasoning_step(None, ReasoningLevel::None), None);
        // "lower" is not "low", and a list with no effort name in it is not
        // a list of efforts.
        assert_eq!(
            level("supported values: lower, highest", ReasoningLevel::None),
            None
        );
    }

    #[test]
    fn a_list_is_believed_only_when_it_reads_as_the_efforts_taken() {
        let level =
            |message: &str, from: ReasoningLevel| listed_reasoning_step(Some(message), from);
        // "Unsupported values" names what was refused, not what is taken.
        assert_eq!(
            level("Unsupported values: 'none'", ReasoningLevel::None),
            None
        );
        // The same with an effort other than the one refused, which only the
        // word boundary rules out.
        assert_eq!(
            level("Unsupported values: 'low'", ReasoningLevel::None),
            None
        );
        // Not a list of efforts at all.
        assert_eq!(
            level(
                "temperature is fixed for this model; supported values: 1",
                ReasoningLevel::None
            ),
            None
        );
        // A list that names the effort just refused contradicts itself.
        assert_eq!(
            level("supported values: none, low", ReasoningLevel::None),
            None
        );
        // Only the list counts, not the prose after it.
        assert_eq!(
            level(
                "supported values: low, high. A minimal effort is not offered",
                ReasoningLevel::None
            ),
            Some(ReasoningLevel::Low)
        );
        assert_eq!(
            level(
                "supported values: ['high', 'max']; use minimal elsewhere",
                ReasoningLevel::None
            ),
            Some(ReasoningLevel::Omitted)
        );
        assert_eq!(
            level(
                "supported values: high\nminimal is gone",
                ReasoningLevel::None
            ),
            Some(ReasoningLevel::Omitted)
        );
    }

    #[test]
    fn a_temperature_refusal_listing_a_number_still_reaches_the_temperature_step() {
        let refusal = || {
            json!({
                "object": "error",
                "message": "temperature is fixed for this model; supported values: 1",
                "type": "invalid_request_invalid_args",
                "param": null,
                "code": "3051"
            })
            .to_string()
        };
        let (address, server) = serve(vec![
            ("400 Bad Request", refusal()),
            ("400 Bad Request", refusal()),
            ("400 Bad Request", refusal()),
            ("200 OK", reply("Review the spec.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        endpoint.enhance(&item("review the spec"), &[]).unwrap();
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 4, "none, minimal, low, low without temperature");
        assert_eq!(effort(&sent[1].1), Some("minimal"), "{}", sent[1].1);
        assert_eq!(effort(&sent[3].1), Some("low"), "{}", sent[3].1);
        assert!(sent[3].1.get("temperature").is_none(), "{}", sent[3].1);
    }

    // ------------------------------------------------------ the probe

    #[test]
    fn a_probe_learns_what_mistral_refuses_so_the_first_cleanup_sends_one_request() {
        let store = LearnedStore::default();
        let (address, server) = serve(vec![
            ("400 Bad Request", mistral_refuses_effort("none")),
            ("400 Bad Request", mistral_refuses_temperature()),
            ("200 OK", reply("This is a test.")),
            ("200 OK", reply("Review the spec.")),
        ]);
        let probe = Endpoint::new_in(&store, &address, "mistral-5-nano", None);
        assert!(matches!(probe.warm(), Warmed::Learned), "the probe learns");
        drop(probe);

        let dictation = Endpoint::new_in(&store, &address, "mistral-5-nano", None);
        assert_eq!(
            dictation.enhance(&item("review the spec"), &[]).unwrap(),
            item("Review the spec.")
        );
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 4, "three for the probe, one for the cleanup");
        for (_, body) in &sent[..3] {
            assert_eq!(body["messages"][1]["content"], WARM_TEXT, "{body}");
            assert_eq!(
                body["messages"][0]["content"],
                enhance::instructions(enhance::DEFAULT_PROMPT, &[]),
                "the probe asks with the cleanup's own instructions"
            );
        }
        let cleanup = &sent[3].1;
        assert_eq!(effort(cleanup), Some("low"), "{cleanup}");
        assert!(cleanup.get("temperature").is_none(), "{cleanup}");
    }

    #[test]
    fn a_probe_of_a_model_already_learned_sends_nothing() {
        let store = LearnedStore::default();
        // A model that refuses nothing is learned too, so it is not asked
        // again on every launch.
        let (address, server) = serve(vec![("200 OK", reply("This is a test."))]);
        let first = Endpoint::new_in(&store, &address, "gpt-5-mini", None);
        assert!(matches!(first.warm(), Warmed::Learned));
        assert_eq!(server.join().unwrap().len(), 1);

        // Nothing listens now: a request would fail rather than be known.
        let rebuilt = Endpoint::new_in(&store, &address, "gpt-5-mini", None);
        assert!(matches!(rebuilt.warm(), Warmed::AlreadyKnown));

        // In this process it stays known, however long ago: only a saved
        // row read back at launch expires.
        let mut much_later = Endpoint::new_in(&store, &address, "gpt-5-mini", None);
        much_later.clock = || system_now_ms() + 40 * DAY_MS;
        assert!(matches!(much_later.warm(), Warmed::AlreadyKnown));

        // And what it learned outlives the process like any refusal.
        let fresh = LearnedStore::default();
        fresh.import(&store.export(), system_now_ms());
        let reloaded = Endpoint::new_in(&fresh, &address, "gpt-5-mini", None);
        assert!(matches!(reloaded.warm(), Warmed::AlreadyKnown));
    }

    #[test]
    fn a_probe_that_fails_changes_nothing_and_says_why() {
        let store = LearnedStore::default();
        let (address, server) = serve(vec![
            ("400 Bad Request", mistral_refuses_effort("none")),
            ("500 Internal Server Error", "{}".to_string()),
        ]);
        let probe = Endpoint::new_in(&store, &address, "mistral-5-nano", None);
        assert!(matches!(
            probe.warm(),
            Warmed::Failed(Error::EnhanceRefused { .. })
        ));
        assert_eq!(server.join().unwrap().len(), 2);
        assert_eq!(store.export(), LearnedSnapshot::default());

        let nothing_listening = Endpoint::new_in(&store, "http://127.0.0.1:9", "model", None);
        assert!(matches!(nothing_listening.warm(), Warmed::Failed(_)));
        assert_eq!(store.export(), LearnedSnapshot::default());

        let unnamed = Endpoint::new_in(&store, &address, " ", None);
        assert!(matches!(unnamed.warm(), Warmed::Failed(_)));
    }

    #[test]
    fn a_reply_in_thinking_and_text_parts_is_read_as_its_text_parts() {
        // Mistral's shape for a model that reasons: `content` is a list of
        // parts, the thinking first.
        let raw = json!({"choices": [{"message": {"role": "assistant", "content": [
            {"type": "thinking", "thinking": [{"type": "text", "text": "The user wants capitals."}]},
            {"type": "text", "text": "Ship it."}
        ]}}]})
        .to_string();
        assert_eq!(reply_text(&raw).as_deref(), Some("Ship it."));

        let no_text = json!({"choices": [{"message": {"content": [
            {"type": "thinking", "thinking": [{"type": "text", "text": "Hmm."}]}
        ]}}]})
        .to_string();
        assert_eq!(reply_text(&no_text), None, "thinking alone is not a reply");
    }

    #[test]
    fn a_model_that_refuses_none_then_temperature_keeps_minimal_without_temperature() {
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("400 Bad Request", refuses_param("temperature")),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "gpt-5-mini",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(
            sent.len(),
            4,
            "none, minimal, minimal without temperature, then the same"
        );
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(sent[0].1["temperature"], 0);
        assert_eq!(effort(&sent[1].1), Some("minimal"));
        assert_eq!(sent[1].1["temperature"], 0);
        for (_, body) in &sent[2..] {
            assert_eq!(effort(body), Some("minimal"), "{body}");
            assert!(body.get("temperature").is_none(), "{body}");
        }
    }

    #[test]
    fn a_model_that_refuses_every_effort_and_temperature_is_answered_by_the_fifth_send() {
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("400 Bad Request", refuses_param("reasoning_effort")),
            ("400 Bad Request", refuses_param("temperature")),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        two_enhances(&Endpoint::new_in(
            &LearnedStore::default(),
            &address,
            "gpt-5-mini",
            None,
        ));
        let sent = server.join().unwrap();
        assert_eq!(
            sent.len(),
            6,
            "five sends for the first call, one for the next"
        );
        assert_eq!(effort(&sent[0].1), Some("none"));
        assert_eq!(effort(&sent[1].1), Some("minimal"));
        assert_eq!(effort(&sent[2].1), Some("low"));
        assert!(sent[3].1.get("reasoning_effort").is_none(), "{}", sent[3].1);
        assert_eq!(sent[3].1["temperature"], 0);
        for (_, body) in &sent[4..] {
            assert!(body.get("reasoning_effort").is_none(), "{body}");
            assert!(body.get("temperature").is_none(), "{body}");
        }
    }

    #[test]
    fn openrouter_is_asked_for_minimal_in_its_own_shape() {
        let mut body = json!({"reasoning": {"effort": "none", "exclude": true}});
        assert!(lower_reasoning(&mut body) == Some(ReasoningLevel::Minimal));
        assert_eq!(
            body,
            json!({"reasoning": {"effort": "minimal", "exclude": true}})
        );
        assert!(lower_reasoning(&mut body) == Some(ReasoningLevel::Low));
        assert_eq!(
            body,
            json!({"reasoning": {"effort": "low", "exclude": true}})
        );
        assert!(lower_reasoning(&mut body) == Some(ReasoningLevel::Omitted));
        assert_eq!(body, json!({}));
        assert!(lower_reasoning(&mut body).is_none());
    }

    #[test]
    fn the_remembered_reasoning_level_only_moves_down() {
        let floor = ReasoningFloor::default();
        assert!(floor.get() == ReasoningLevel::None);
        floor.record(ReasoningLevel::Omitted);
        floor.record(ReasoningLevel::Minimal);
        floor.record(ReasoningLevel::None);
        assert!(floor.get() == ReasoningLevel::Omitted);

        let floor = ReasoningFloor::default();
        floor.record(ReasoningLevel::Minimal);
        assert!(floor.get() == ReasoningLevel::Minimal);
    }

    #[test]
    fn each_reasoning_step_logs_its_own_line_and_nothing_dictated_outside_debug() {
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let capture = Capture {
            events: events.clone(),
        };
        let marker = "do-not-leak-this-dictated-text";
        let body = openai_error(
            &format!("'reasoning_effort' is not supported, in '{marker}'"),
            "reasoning_effort",
            "unsupported_value",
        );
        let (address, server) = serve(vec![
            ("400 Bad Request", body.clone()),
            ("400 Bad Request", body.clone()),
            ("400 Bad Request", body),
            ("200 OK", reply("Review the spec.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "gpt-5-mini", None);
        crate::test_support::with_capture(capture, || {
            endpoint.enhance(&item(marker), &[]).unwrap();
        });
        assert_eq!(server.join().unwrap().len(), 4);

        let events = events.lock().unwrap();
        for line in [
            "the server refused the request for no reasoning; asking again with minimal reasoning",
            "the server refused the request for minimal reasoning; asking again with low reasoning",
            "the server refused the request for low reasoning; asking again without it",
        ] {
            let step = events
                .iter()
                .find(|e| e.message == line)
                .unwrap_or_else(|| panic!("no log line {line:?}"));
            assert_eq!(step.level, tracing::Level::INFO);
            assert_eq!(
                step.fields.get("model").map(String::as_str),
                Some("gpt-5-mini")
            );
            assert!(!step.fields.contains_key("provider_message"));
        }
        for event in events.iter() {
            let outside_provider_message = format!(
                "{} {:?}",
                event.message,
                event
                    .fields
                    .iter()
                    .filter(|(name, _)| name.as_str() != "provider_message")
                    .collect::<Vec<_>>()
            );
            assert!(
                !outside_provider_message.contains(marker),
                "{outside_provider_message}"
            );
        }
        let debug: Vec<_> = events
            .iter()
            .filter(|e| e.fields.contains_key("provider_message"))
            .collect();
        assert_eq!(debug.len(), 3, "one debug line per refused request");
        assert!(debug
            .iter()
            .all(|e| e.level == tracing::Level::DEBUG
                && e.fields["provider_message"].contains(marker)));
    }

    #[test]
    fn a_reply_with_no_text_in_it_fails() {
        let (address, server) = serve_once("200 OK", json!({"choices": []}).to_string());
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
        assert!(error.to_string().contains("no text"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn an_oversize_reply_is_rejected_not_read_whole() {
        let huge = "a".repeat(CHAT_REPLY_FLOOR as usize + 1);
        let (address, server) = serve_once("200 OK", reply(&huge));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
        assert!(error.to_string().contains("more than"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn nothing_listening_fails_rather_than_waiting() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let started = Instant::now();
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
        assert!(started.elapsed() <= CONNECT, "took {:?}", started.elapsed());
        assert_eq!(
            refused_reason(error, "no key"),
            macalla_core::CloudReason::Offline
        );
    }

    #[test]
    fn the_address_a_person_types_becomes_the_chat_url() {
        for (typed, url) in [
            (
                "http://localhost:11434",
                "http://localhost:11434/v1/chat/completions",
            ),
            (
                "http://localhost:11434/",
                "http://localhost:11434/v1/chat/completions",
            ),
            (
                " http://box:8080/v1 ",
                "http://box:8080/v1/chat/completions",
            ),
            (
                "https://api.example.com/openai/v1",
                "https://api.example.com/openai/v1/chat/completions",
            ),
            (
                "http://box/v1/chat/completions",
                "http://box/v1/chat/completions",
            ),
            (
                "http://[::1]:11434",
                "http://[::1]:11434/v1/chat/completions",
            ),
            (
                "https://openrouter.ai/api/v1",
                "https://openrouter.ai/api/v1/chat/completions",
            ),
        ] {
            assert_eq!(chat_url(typed), url, "typed {typed:?}");
        }
    }

    #[test]
    fn with_no_model_named_it_is_not_available() {
        assert!(!Endpoint::new_in(
            &LearnedStore::default(),
            "http://localhost:11434",
            " ",
            None
        )
        .is_available());
        assert!(Endpoint::new_in(
            &LearnedStore::default(),
            "http://localhost:11434",
            "qwen2.5:0.5b",
            None
        )
        .is_available());
    }

    // ---------------------------------------------------------- ShapedModel

    use macalla_core::text_model::Field;

    /// A summary-like shape: a list of points, each with text and a quote,
    /// and a verdict that is one of two words.
    fn points_shape() -> Shape {
        let point = Shape::Record {
            name: "point".into(),
            fields: vec![
                Field {
                    name: "text".into(),
                    description: "The point.".into(),
                    shape: Shape::Text,
                },
                Field {
                    name: "quote".into(),
                    description: "Words copied from the transcript.".into(),
                    shape: Shape::Text,
                },
            ],
        };
        Shape::Record {
            name: "summary".into(),
            fields: vec![
                Field {
                    name: "points".into(),
                    description: "What was said.".into(),
                    shape: Shape::List(Box::new(point)),
                },
                Field {
                    name: "verdict".into(),
                    description: "Whether anything was decided.".into(),
                    shape: Shape::OneOf {
                        name: "verdict".into(),
                        choices: vec!["yes".into(), "no".into()],
                    },
                },
            ],
        }
    }

    #[test]
    fn a_shaped_request_sends_the_shape_as_a_json_schema_and_returns_the_reply() {
        let answer =
            r#"{"points":[{"text":"Ship Friday.","quote":"we ship on friday"}],"verdict":"yes"}"#;
        let (address, server) = serve_once("200 OK", reply(answer));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "granite4.1:3b", None);

        let out = endpoint
            .complete_shaped("Summarise.", "we ship on friday", &points_shape())
            .unwrap();

        assert_eq!(out, answer);
        let (_, sent) = server.join().unwrap();
        assert_eq!(sent["messages"][0]["content"], "Summarise.");
        assert_eq!(sent["messages"][1]["content"], "we ship on friday");
        assert_eq!(sent["reasoning_effort"], "none", "{sent}");
        let format = &sent["response_format"];
        assert_eq!(format["type"], "json_schema", "{sent}");
        assert_eq!(format["json_schema"]["name"], "summary");
        assert_eq!(format["json_schema"]["strict"], true);
        let schema = &format["json_schema"]["schema"];
        assert_eq!(
            *schema,
            json!({
                "type": "object",
                "properties": {
                    "points": {
                        "type": "array",
                        "description": "What was said.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "text": {"type": "string", "description": "The point."},
                                "quote": {"type": "string", "description": "Words copied from the transcript."},
                            },
                            "required": ["text", "quote"],
                            "additionalProperties": false,
                        },
                    },
                    "verdict": {
                        "type": "string",
                        "enum": ["yes", "no"],
                        "description": "Whether anything was decided.",
                    },
                },
                "required": ["points", "verdict"],
                "additionalProperties": false,
            })
        );
    }

    #[test]
    fn a_server_that_refuses_the_json_schema_gets_it_in_the_instructions_from_then_on() {
        let refuses = openai_error(
            "response_format json_schema is not supported",
            "response_format",
            "unsupported_parameter",
        );
        let answer = r#"{"points":[],"verdict":"no"}"#;
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses),
            ("200 OK", reply(answer)),
            ("200 OK", reply(answer)),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);

        for _ in 0..2 {
            assert_eq!(
                endpoint
                    .complete_shaped("Summarise.", "nothing was said", &points_shape())
                    .unwrap(),
                answer
            );
        }

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 3, "refused, asked again, then the next call");
        assert!(sent[0].1.get("response_format").is_some());
        for (_, later) in &sent[1..] {
            assert!(later.get("response_format").is_none(), "{later}");
            let system = later["messages"][0]["content"].as_str().unwrap();
            assert!(system.starts_with("Summarise."), "{system}");
            assert!(system.contains("JSON"), "{system}");
            assert!(system.contains("\"verdict\""), "{system}");
        }
    }

    /// A summary's shape, declared in an order that is not alphabetical at
    /// any level: key_points, decisions, action_items; text before quote; an
    /// action item's owner first.
    fn summary_shape() -> Shape {
        let text = |name: &str| Field {
            name: name.into(),
            description: format!("The {name}."),
            shape: Shape::Text,
        };
        let point = Shape::Record {
            name: "Point".into(),
            fields: vec![text("text"), text("quote")],
        };
        let action = Shape::Record {
            name: "Action".into(),
            fields: vec![
                Field {
                    name: "owner".into(),
                    description: "Who.".into(),
                    shape: Shape::OneOf {
                        name: "Owner".into(),
                        choices: vec!["You".into(), "none".into()],
                    },
                },
                text("text"),
                text("quote"),
            ],
        };
        let list = |name: &str, of: &Shape| Field {
            name: name.into(),
            description: format!("The {name}."),
            shape: Shape::List(Box::new(of.clone())),
        };
        Shape::Record {
            name: "Summary".into(),
            fields: vec![
                list("key_points", &point),
                list("decisions", &point),
                list("action_items", &action),
            ],
        }
    }

    /// Where `key` first opens an object in `json`, after `from`.
    fn opens(json: &str, key: &str, from: usize) -> usize {
        let needle = format!("\"{key}\":{{");
        json[from..]
            .find(&needle)
            .map(|at| at + from)
            .unwrap_or_else(|| panic!("no {needle} after {from} in {json}"))
    }

    /// That `json` writes [`summary_shape`]'s properties in declared order at
    /// every level: the lists, each point's fields, and the action's fields.
    fn assert_declared_order(json: &str) {
        let key_points = opens(json, "key_points", 0);
        let decisions = opens(json, "decisions", key_points);
        let action_items = opens(json, "action_items", decisions);
        for (list, start, end) in [
            ("key_points", key_points, decisions),
            ("decisions", decisions, action_items),
        ] {
            let item = &json[start..end];
            let text = opens(item, "text", 0);
            assert!(
                item[text..].contains("\"quote\":{"),
                "{list}: text is not before quote in {item}"
            );
            assert!(
                !item[..text].contains("\"quote\":{"),
                "{list}: quote is before text in {item}"
            );
        }
        let action = &json[action_items..];
        let owner = opens(action, "owner", 0);
        let text = opens(action, "text", owner);
        opens(action, "quote", text);
        assert!(
            !action[..owner].contains("\"text\":{") && !action[..owner].contains("\"quote\":{"),
            "action_items: owner is not first in {action}"
        );
    }

    #[test]
    fn a_shaped_request_lists_the_schemas_properties_in_the_order_the_shape_declares() {
        let (address, server) = serve_raw(vec![(
            "200 OK",
            reply(r#"{"key_points":[],"decisions":[],"action_items":[]}"#),
        )]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);

        endpoint
            .complete_shaped("Summarise.", "nothing was said", &summary_shape())
            .unwrap();

        let sent = server.join().unwrap().remove(0);
        let schema_at = sent.find("\"response_format\"").expect("a response_format");
        assert_declared_order(&sent[schema_at..]);
        // `required` was already in declared order; it stays so.
        assert!(
            sent.contains(r#""required":["key_points","decisions","action_items"]"#),
            "{sent}"
        );
        assert!(
            sent.contains(r#""required":["owner","text","quote"]"#),
            "{sent}"
        );
    }

    #[test]
    fn a_schema_written_into_the_instructions_keeps_the_declared_order_too() {
        let refuses = openai_error(
            "response_format json_schema is not supported",
            "response_format",
            "unsupported_parameter",
        );
        let answer = r#"{"key_points":[],"decisions":[],"action_items":[]}"#;
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses),
            ("200 OK", reply(answer)),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);

        endpoint
            .complete_shaped("Summarise.", "nothing was said", &summary_shape())
            .unwrap();

        let sent = server.join().unwrap();
        let system = sent[1].1["messages"][0]["content"].as_str().unwrap();
        assert_declared_order(system);
    }

    #[test]
    fn a_body_without_a_schema_is_written_exactly_as_before() {
        let body = json!({
            "model": "m",
            "messages": [{"role": "system", "content": "a \"quoted\" \u{e9} line\n"}],
            "temperature": 0,
            "stream": false,
            "reasoning": {"effort": "none", "nested": {"z": 1.5, "a": null}},
        });
        assert_eq!(body_text(&body), body.to_string());
    }

    #[test]
    fn only_a_shaped_request_carries_the_reply_cap_and_only_when_one_is_set() {
        let answer = r#"{"points":[],"verdict":"no"}"#;
        let (address, server) = serve(vec![
            ("200 OK", reply(answer)),
            ("200 OK", reply("Three words.")),
            ("200 OK", reply("Ship it Friday.")),
            ("200 OK", reply(answer)),
        ]);
        let capped = Endpoint::new_in(&LearnedStore::default(), &address, "model", None)
            .capping_shaped_replies_at(4_096);
        assert_eq!(capped.shaped_reply_tokens(), Some(4_096));

        capped
            .complete_shaped("Summarise.", "nothing was said", &points_shape())
            .unwrap();
        TextModel::complete(&capped, "Summarise in three words.", "we shipped it").unwrap();
        capped.enhance(&item("ship it friday"), &[]).unwrap();
        let uncapped = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        assert_eq!(uncapped.shaped_reply_tokens(), None);
        uncapped
            .complete_shaped("Summarise.", "nothing was said", &points_shape())
            .unwrap();

        let sent = server.join().unwrap();
        assert_eq!(sent[0].1["max_tokens"], 4_096, "{}", sent[0].1);
        for (_, later) in &sent[1..] {
            assert!(later.get("max_tokens").is_none(), "{later}");
        }
    }

    #[test]
    fn a_shaped_request_with_its_schema_in_the_instructions_keeps_the_reply_cap() {
        let refuses = openai_error(
            "response_format json_schema is not supported",
            "response_format",
            "unsupported_parameter",
        );
        let answer = r#"{"points":[],"verdict":"no"}"#;
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses),
            ("200 OK", reply(answer)),
        ]);
        let capped = Endpoint::new_in(&LearnedStore::default(), &address, "model", None)
            .capping_shaped_replies_at(4_096);

        capped
            .complete_shaped("Summarise.", "nothing was said", &points_shape())
            .unwrap();

        for (_, sent) in server.join().unwrap() {
            assert_eq!(sent["max_tokens"], 4_096, "{sent}");
        }
    }

    #[test]
    fn openais_own_host_takes_the_reply_cap_as_max_completion_tokens() {
        for url in [
            "https://api.openai.com/v1/chat/completions",
            "https://user:pass@api.openai.com:443/v1/chat/completions",
        ] {
            assert_eq!(
                reply_cap(url, 4_096),
                json!({"max_completion_tokens": 4_096}),
                "{url}"
            );
        }
        for url in [
            "http://localhost:11434/v1/chat/completions",
            "https://openrouter.ai/api/v1/chat/completions",
            "https://api.mistral.ai/v1/chat/completions",
            "https://notapi.openai.com.example/v1/chat/completions",
        ] {
            assert_eq!(reply_cap(url, 4_096), json!({"max_tokens": 4_096}), "{url}");
        }
    }

    #[test]
    fn a_refused_reply_cap_is_remembered_so_a_later_part_is_not_refused_again() {
        let refuses = openai_error(
            "Unsupported parameter: 'max_tokens' is not supported with this model.",
            "max_tokens",
            "unsupported_parameter",
        );
        let answer = r#"{"points":[],"verdict":"no"}"#;
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses),
            ("200 OK", reply(answer)),
            ("200 OK", reply(answer)),
        ]);
        let store = LearnedStore::default();
        let capped =
            || Endpoint::new_in(&store, &address, "model", None).capping_shaped_replies_at(4_096);

        for _ in 0..2 {
            capped()
                .complete_shaped("Summarise.", "nothing was said", &points_shape())
                .unwrap();
        }

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 3, "one refused request across two parts");
        assert_eq!(sent[0].1["max_tokens"], 4_096);
        for (_, later) in &sent[1..] {
            assert!(later.get("max_tokens").is_none(), "{later}");
            assert!(later.get("response_format").is_some(), "{later}");
        }
    }

    #[test]
    fn a_refused_reply_cap_is_remembered_for_that_model_only() {
        let refuses = openai_error(
            "Unsupported parameter: 'max_tokens' is not supported with this model.",
            "max_tokens",
            "unsupported_parameter",
        );
        let answer = r#"{"points":[],"verdict":"no"}"#;
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses),
            ("200 OK", reply(answer)),
            ("200 OK", reply(answer)),
        ]);
        let store = LearnedStore::default();
        let capped = |model: &str| {
            Endpoint::new_in(&store, &address, model, None).capping_shaped_replies_at(4_096)
        };

        capped("refuses-the-cap")
            .complete_shaped("Summarise.", "nothing was said", &points_shape())
            .unwrap();
        capped("takes-the-cap")
            .complete_shaped("Summarise.", "nothing was said", &points_shape())
            .unwrap();

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 3);
        assert!(sent[1].1.get("max_tokens").is_none(), "{}", sent[1].1);
        assert_eq!(sent[2].1["model"], "takes-the-cap");
        assert_eq!(sent[2].1["max_tokens"], 4_096, "{}", sent[2].1);
    }

    /// A context-length refusal as vLLM-style servers send it: no `param`,
    /// so nothing in it names the reply cap that pushed the request over.
    fn context_refusal_without_param() -> String {
        json!({
            "error": {
                "message": "This model's maximum context length is 8192 tokens. \
                            However, you requested 4096 output tokens and your \
                            prompt contains at least 4097 input tokens.",
                "type": "BadRequestError",
                "param": null,
                "code": 400,
            }
        })
        .to_string()
    }

    #[test]
    fn a_shaped_request_refused_without_a_param_drops_its_reply_cap_after_the_ladder() {
        let answer = r#"{"points":[],"verdict":"no"}"#;
        let (address, server) = serve(vec![
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("200 OK", reply(answer)),
            ("200 OK", reply(answer)),
        ]);
        let store = LearnedStore::default();
        let capped =
            || Endpoint::new_in(&store, &address, "model", None).capping_shaped_replies_at(4_096);

        assert_eq!(
            capped()
                .complete_shaped("Summarise.", "nothing was said", &points_shape())
                .unwrap(),
            answer
        );
        capped()
            .complete_shaped("Summarise.", "nothing was said", &points_shape())
            .unwrap();

        let sent = server.join().unwrap();
        assert_eq!(
            sent.len(),
            7,
            "the ladder, one send without the cap, then the next part"
        );
        let efforts: Vec<_> = sent[..6]
            .iter()
            .map(|(_, body)| body.get("reasoning_effort").and_then(Value::as_str))
            .collect();
        assert_eq!(
            efforts,
            [
                Some("none"),
                Some("minimal"),
                Some("low"),
                Some("low"),
                None,
                None
            ]
        );
        assert_eq!(sent[2].1["temperature"], 0, "{}", sent[2].1);
        assert!(sent[3].1.get("temperature").is_none(), "{}", sent[3].1);
        for (_, body) in &sent[..5] {
            assert_eq!(body["max_tokens"], 4_096, "{body}");
        }
        assert!(sent[5].1.get("max_tokens").is_none(), "{}", sent[5].1);
        for (_, body) in &sent[..6] {
            assert!(body.get("response_format").is_some(), "{body}");
        }
        // The step that cured the refusal is remembered; the reasoning and
        // temperature steps, which cured nothing, are not.
        assert!(sent[6].1.get("max_tokens").is_none(), "{}", sent[6].1);
        assert_eq!(sent[6].1["reasoning_effort"], "none", "{}", sent[6].1);
        assert_eq!(sent[6].1["temperature"], 0, "{}", sent[6].1);
    }

    #[test]
    fn a_request_without_a_reply_cap_refused_without_a_param_still_fails_after_the_ladder() {
        let (address, server) = serve(vec![
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("400 Bad Request", context_refusal_without_param()),
            ("200 OK", reply("Ship it.")),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None)
            .capping_shaped_replies_at(4_096);

        assert!(endpoint.enhance(&item("review the spec"), &[]).is_err());
        endpoint.enhance(&item("ship it"), &[]).unwrap();

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 6, "five for the failed ladder, one after");
        for (_, body) in &sent {
            assert!(body.get("max_tokens").is_none(), "{body}");
        }
        assert_eq!(sent[5].1["reasoning_effort"], "none", "{}", sent[5].1);
    }

    #[test]
    fn the_refusal_step_matches_either_name_of_the_cap_only_when_it_was_sent() {
        let with = |field: &str| json!({ "model": "m", field: 4_096 });
        for field in ["max_tokens", "max_completion_tokens"] {
            assert_eq!(refused_reply_cap(Some(field), &with(field)), Some(field));
        }
        assert_eq!(
            refused_reply_cap(Some("max_completion_tokens"), &with("max_tokens")),
            None
        );
        assert_eq!(
            refused_reply_cap(Some("temperature"), &with("max_tokens")),
            None
        );
        assert_eq!(refused_reply_cap(None, &with("max_tokens")), None);
    }

    #[test]
    fn a_server_that_refuses_max_tokens_is_asked_again_without_it() {
        // OpenAI's chat request schema: max_tokens "is not compatible with
        // o-series models".
        let refuses = openai_error(
            "Unsupported parameter: 'max_tokens' is not supported with this model.",
            "max_tokens",
            "unsupported_parameter",
        );
        let answer = r#"{"points":[],"verdict":"no"}"#;
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses),
            ("200 OK", reply(answer)),
        ]);
        let capped = Endpoint::new_in(&LearnedStore::default(), &address, "model", None)
            .capping_shaped_replies_at(4_096);

        assert_eq!(
            capped
                .complete_shaped("Summarise.", "nothing was said", &points_shape())
                .unwrap(),
            answer
        );

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].1["max_tokens"], 4_096);
        assert!(sent[1].1.get("max_tokens").is_none(), "{}", sent[1].1);
        assert!(sent[1].1.get("response_format").is_some(), "{}", sent[1].1);
    }

    #[test]
    fn a_request_gives_up_after_the_time_it_was_given() {
        // A server that takes a second to answer.
        let slow = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                std::io::Read::read_exact(&mut reader, &mut body).unwrap();
                std::thread::sleep(Duration::from_millis(1_000));
                let reply = reply(r#"{"points":[],"verdict":"no"}"#);
                let _ = std::io::Write::write_all(
                    &mut stream,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    )
                    .as_bytes(),
                );
            });
            (address, server)
        };

        let (address, server) = slow();
        let hurried = Endpoint::new_in(&LearnedStore::default(), &address, "m", None)
            .answering_within(Duration::from_millis(200));
        assert_eq!(hurried.time_limit(), Duration::from_millis(200));
        let error = hurried
            .complete_shaped("Summarise.", "nothing", &points_shape())
            .unwrap_err();
        assert!(error.to_string().contains("timeout"), "{error}");
        assert_eq!(
            refused_reason(error, "no key"),
            macalla_core::CloudReason::TimedOut
        );
        server.join().unwrap();

        let (address, server) = slow();
        let patient = Endpoint::new_in(&LearnedStore::default(), &address, "m", None)
            .answering_within(Duration::from_secs(10));
        assert!(patient
            .complete_shaped("Summarise.", "nothing", &points_shape())
            .is_ok());
        server.join().unwrap();
        assert_eq!(
            Endpoint::new_in(&LearnedStore::default(), &address, "m", None).time_limit(),
            WHOLE_REQUEST
        );
    }

    #[test]
    fn a_shaped_request_is_ready_when_a_model_is_set() {
        let endpoint = Endpoint::new_in(&LearnedStore::default(), "http://localhost:1", "m", None);
        assert!(ShapedModel::ready(&endpoint));
        let none = Endpoint::new_in(&LearnedStore::default(), "http://localhost:1", " ", None);
        assert!(!ShapedModel::ready(&none));
    }

    // ---------------------------------------------------------- TextModel

    #[test]
    fn text_model_complete_sends_the_instructions_and_text_and_returns_the_reply() {
        let (address, server) = serve_once("200 OK", reply("Three words: parser shipped Friday."));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);

        let out = TextModel::complete(
            &endpoint,
            "Summarise in three words.",
            "we shipped the parser on friday",
        )
        .unwrap();

        assert_eq!(out, "Three words: parser shipped Friday.");
        let (_, sent) = server.join().unwrap();
        assert_eq!(sent["messages"][0]["content"], "Summarise in three words.");
        assert_eq!(
            sent["messages"][1]["content"],
            "we shipped the parser on friday"
        );
    }

    #[test]
    fn text_model_complete_returns_an_error_reply_as_an_error() {
        let (address, server) = serve_once("500 Internal Server Error", "{}".into());
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);

        let error = TextModel::complete(&endpoint, "Summarise in three words.", "we shipped it")
            .unwrap_err();

        assert!(error.to_string().contains(&address), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn text_model_complete_asks_for_the_least_reasoning_whatever_the_enhancer_prompt_says() {
        // enhance() is set to the server's default here. TextModel::complete
        // must ignore that and still ask for the least reasoning.
        let (address, server) = serve_once("200 OK", reply("Three words: parser shipped Friday."));
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None)
            .with_prompt("Fix product names.")
            .with_reasoning(Reasoning::ServerDefault);

        TextModel::complete(&endpoint, "Summarise in three words.", "we shipped it").unwrap();

        let (_, sent) = server.join().unwrap();
        assert_eq!(sent["reasoning_effort"], "none");
    }

    // ------------------------------------------------------------ list_models

    fn openai_models(ids: &[&str]) -> String {
        json!({
            "object": "list",
            "data": ids.iter().map(|id| json!({
                "id": id, "object": "model", "created": 1_789_129_412u64, "owned_by": "library",
            })).collect::<Vec<_>>(),
        })
        .to_string()
    }

    #[test]
    fn an_openai_only_server_gives_names_only() {
        let (address, server) = serve(vec![
            ("200 OK", openai_models(&["granite4.1:3b"])),
            ("404 Not Found", "{}".to_string()),
        ]);
        let models = list_models(&address, None).unwrap();
        assert_eq!(
            models,
            vec![ServerModel {
                id: "granite4.1:3b".to_string(),
                size_bytes: None,
                parameter_size: None,
                quantization: None,
                capabilities: None,
            }]
        );
        let sent = server.join().unwrap();
        assert!(sent[0].0.starts_with("get /v1/models "), "{}", sent[0].0);
        assert!(sent[1].0.starts_with("get /api/tags "), "{}", sent[1].0);
    }

    #[test]
    fn an_ollama_server_gives_details_and_filters_out_an_embedding_only_model() {
        let (address, server) = serve(vec![
            (
                "200 OK",
                openai_models(&["granite4.1:3b", "nomic-embed-text"]),
            ),
            (
                "200 OK",
                json!({"models": [
                    {
                        "name": "granite4.1:3b",
                        "size": 2_099_520_281u64,
                        "details": {
                            "format": "gguf", "family": "granite", "families": ["granite"],
                            "parameter_size": "3.4B", "quantization_level": "Q4_K_M",
                            "context_length": 131_072,
                        },
                    },
                    {
                        "name": "nomic-embed-text",
                        "size": 274_302_450u64,
                        "details": {
                            "format": "gguf", "family": "nomic-bert", "families": ["nomic-bert"],
                            "parameter_size": "137M", "quantization_level": "F16",
                            "context_length": 2048,
                        },
                    },
                ]})
                .to_string(),
            ),
            (
                "200 OK",
                json!({"capabilities": ["completion", "tools"]}).to_string(),
            ),
            ("200 OK", json!({"capabilities": ["embedding"]}).to_string()),
        ]);
        // Concurrency 1: the show calls below assume request order, which is
        // only guaranteed sequentially -- the concurrency itself has its own
        // test, a_stalled_show_phase_returns_within_the_budget_and_keeps_
        // every_model, below.
        let models = list_models_with(&address, None, &list_agent(), 1, LIST_TOTAL).unwrap();
        assert_eq!(
            models,
            vec![ServerModel {
                id: "granite4.1:3b".to_string(),
                size_bytes: Some(2_099_520_281),
                parameter_size: Some("3.4B".to_string()),
                quantization: Some("Q4_K_M".to_string()),
                capabilities: Some(vec!["completion".to_string(), "tools".to_string()]),
            }]
        );
        let sent = server.join().unwrap();
        assert!(sent[0].0.starts_with("get /v1/models "), "{}", sent[0].0);
        assert!(sent[1].0.starts_with("get /api/tags "), "{}", sent[1].0);
        assert!(sent[2].0.starts_with("post /api/show "), "{}", sent[2].0);
        assert_eq!(sent[2].1["model"], "granite4.1:3b");
        assert!(sent[3].0.starts_with("post /api/show "), "{}", sent[3].0);
        assert_eq!(sent[3].1["model"], "nomic-embed-text");
    }

    #[test]
    fn a_failing_show_call_keeps_the_model_with_unknown_capabilities() {
        let (address, server) = serve(vec![
            ("200 OK", openai_models(&["granite4.1:3b"])),
            (
                "200 OK",
                json!({"models": [{
                    "name": "granite4.1:3b",
                    "size": 2_099_520_281u64,
                    "details": {"parameter_size": "3.4B", "quantization_level": "Q4_K_M"},
                }]})
                .to_string(),
            ),
            ("500 Internal Server Error", "{}".to_string()),
        ]);
        let models = list_models(&address, None).unwrap();
        assert_eq!(
            models,
            vec![ServerModel {
                id: "granite4.1:3b".to_string(),
                size_bytes: Some(2_099_520_281),
                parameter_size: Some("3.4B".to_string()),
                quantization: Some("Q4_K_M".to_string()),
                capabilities: None,
            }]
        );
        server.join().unwrap();
    }

    #[test]
    fn a_malformed_models_reply_is_an_error() {
        let (address, server) = serve_once("200 OK", json!({"object": "list"}).to_string());
        let error = list_models(&address, None).unwrap_err();
        assert!(error.to_string().contains("no model list"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn a_data_entry_with_no_id_gives_a_specific_error() {
        let (address, server) = serve_once(
            "200 OK",
            json!({"object": "list", "data": [{"object": "model"}]}).to_string(),
        );
        let error = list_models(&address, None).unwrap_err();
        assert!(error.to_string().contains("no id"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn an_unreachable_address_fails_bounded_and_names_the_address() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let started = Instant::now();
        let error = list_models(&address, None).unwrap_err();
        assert!(
            started.elapsed() <= LIST_CONNECT * 2,
            "took {:?}",
            started.elapsed()
        );
        assert!(error.to_string().contains(&address), "{error}");
    }

    #[test]
    fn a_key_reaches_models_only_when_given_and_never_tags_or_show() {
        let (address, server) = serve(vec![
            ("200 OK", openai_models(&["m"])),
            ("200 OK", json!({"models": [{"name": "m"}]}).to_string()),
            (
                "200 OK",
                json!({"capabilities": ["completion"]}).to_string(),
            ),
        ]);
        list_models(&address, Some("sk-test")).unwrap();
        let sent = server.join().unwrap();
        assert!(
            sent[0].0.contains("authorization: bearer sk-test"),
            "{}",
            sent[0].0
        );
        // A proxied Ollama that demands auth for its own routes must still
        // fail open to names only, so these two never carry the key at all,
        // whether or not the server would have accepted it.
        assert!(!sent[1].0.contains("authorization"), "{}", sent[1].0);
        assert!(!sent[2].0.contains("authorization"), "{}", sent[2].0);

        let (address, server) = serve(vec![
            ("200 OK", openai_models(&["m"])),
            ("404 Not Found", "{}".to_string()),
        ]);
        list_models(&address, None).unwrap();
        let sent = server.join().unwrap();
        assert!(!sent[0].0.contains("authorization"), "{}", sent[0].0);
    }

    // ------------------------------------------------- ollama_root gating

    #[test]
    fn an_openrouter_shaped_address_is_never_probed_for_ollama_routes() {
        let (root, server) = serve_once_and_watch("200 OK", openai_models(&["gpt-x"]));
        let address = format!("{root}/api/v1");
        let models = list_models(&address, None).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-x");
        assert!(
            !server.join().unwrap(),
            "a second request was made to an OpenRouter-shaped address"
        );
    }

    #[test]
    fn ollama_root_is_none_for_anything_but_a_bare_host_or_a_bare_v1_path() {
        for address in [
            "http://localhost:11434",
            "http://localhost:11434/v1",
            "http://localhost:11434/v1/chat/completions",
        ] {
            assert!(ollama_root(address).is_some(), "{address}");
        }
        for address in [
            "https://openrouter.ai/api/v1",
            "https://host/some-prefix/v1",
            "https://api.openai.com/v1/chat/completions/v1",
        ] {
            assert!(ollama_root(address).is_none(), "{address}");
        }
    }

    // ------------------------------------------------------- bounded concurrency

    /// A server that answers `/v1/models` and `/api/tags` normally, then
    /// never answers `/api/show` at all: every such connection is read and
    /// then left hanging, so it's the client's own timeout that ends the
    /// call, not the server closing it.
    fn stalling_show_server(v1_models: String, tags: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            answer(&listener, "200 OK", &v1_models);
            answer(&listener, "200 OK", &tags);
            loop {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                        line.clear();
                    }
                    thread::sleep(Duration::from_secs(3600));
                });
            }
        });
        address
    }

    fn tiny_timeout_agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_millis(50)))
            .timeout_global(Some(Duration::from_millis(100)))
            .build()
            .into()
    }

    #[test]
    fn a_stalled_show_phase_returns_within_the_budget_and_keeps_every_model() {
        let ids: Vec<String> = (0..6).map(|i| format!("m{i}")).collect();
        let names: Vec<&str> = ids.iter().map(String::as_str).collect();
        let tags = json!({
            "models": ids.iter().map(|id| json!({"name": id})).collect::<Vec<_>>(),
        })
        .to_string();
        let address = stalling_show_server(openai_models(&names), tags);

        let budget = Duration::from_millis(150);
        let started = Instant::now();
        let models = list_models_with(&address, None, &tiny_timeout_agent(), 2, budget).unwrap();
        let elapsed = started.elapsed();

        assert!(
            elapsed < budget + Duration::from_millis(500),
            "took {elapsed:?}, budget was {budget:?}"
        );
        assert_eq!(models.len(), ids.len(), "no model is hidden by a timeout");
        assert!(
            models.iter().all(|m| m.capabilities.is_none()),
            "{models:?}"
        );
    }

    // ------------------------------------------------ refusals across rebuilds

    /// A server that refuses `none`, then `minimal`, then `temperature` for
    /// one model, then answers `extra` more requests.
    fn refusing_everything_then(extra: usize) -> (String, JoinHandle<Vec<(String, Value)>>) {
        let mut replies = vec![
            (
                "400 Bad Request",
                openai_error("no", "reasoning_effort", "unsupported_value"),
            ),
            (
                "400 Bad Request",
                openai_error("no", "reasoning_effort", "unsupported_value"),
            ),
            (
                "400 Bad Request",
                openai_error("no", "reasoning_effort", "unsupported_value"),
            ),
            (
                "400 Bad Request",
                openai_error("no", "temperature", "unsupported_value"),
            ),
            ("200 OK", reply("Review the spec.")),
        ];
        replies.extend((0..extra).map(|_| ("200 OK", reply("Ship it."))));
        serve(replies)
    }

    #[test]
    fn a_rebuilt_endpoint_for_the_same_address_and_model_asks_in_the_learned_shape_at_once() {
        let store = LearnedStore::default();
        let (address, server) = refusing_everything_then(1);
        let first = Endpoint::new_in(&store, &address, "gpt-5-mini", None);
        first.enhance(&item("review the spec"), &[]).unwrap();
        drop(first);

        let rebuilt = Endpoint::new_in(&store, &format!("{address}/v1/"), " gpt-5-mini ", None);
        assert_eq!(
            rebuilt.enhance(&item("ship it"), &[]).unwrap(),
            item("Ship it.")
        );

        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 6, "five for the first, one for the rebuilt");
        let last = &sent[5].1;
        assert!(last.get("reasoning_effort").is_none(), "{last}");
        assert!(last.get("temperature").is_none(), "{last}");
    }

    const NOW_MS: u64 = 100 * DAY_MS;

    fn learn(
        store: &LearnedStore,
        url: &str,
        model: &str,
        floor: ReasoningLevel,
        at_ms: u64,
    ) -> Arc<Learned> {
        let learned = store.learned_for(url, model);
        learned.reasoning_floor.record(floor);
        learned.stamp(at_ms);
        learned
    }

    #[test]
    fn what_is_exported_imports_into_a_fresh_store_unchanged() {
        let store = LearnedStore::default();
        let a = learn(
            &store,
            "https://a.test/v1/chat/completions",
            "glm",
            ReasoningLevel::Low,
            NOW_MS - 5,
        );
        a.temperature_refused.store(true, Ordering::Relaxed);
        a.shape_refused.store(true, Ordering::Relaxed);
        let b = learn(
            &store,
            "https://b.test/v1/chat/completions",
            "m",
            ReasoningLevel::None,
            NOW_MS - 9,
        );
        b.reply_cap_refused.store(true, Ordering::Relaxed);
        // Learned nothing: not exported.
        store.learned_for("https://c.test/v1/chat/completions", "idle");

        let snapshot = store.export();
        assert_eq!(snapshot.entries.len(), 2);
        let json = serde_json::to_string(&snapshot).unwrap();
        let parsed: LearnedSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, snapshot);

        let fresh = LearnedStore::default();
        fresh.import(&parsed, NOW_MS);
        assert_eq!(fresh.export(), snapshot);
        assert_eq!(
            snapshot.entries[0],
            LearnedEntry {
                url: "https://a.test/v1/chat/completions".into(),
                model: "glm".into(),
                reasoning_floor: ReasoningLevel::Low,
                temperature_refused: true,
                shape_refused: true,
                reply_cap_refused: false,
                learned_at_ms: NOW_MS - 5,
            }
        );
    }

    #[test]
    fn a_stale_saved_row_never_undoes_what_this_run_learned() {
        let url = "https://a.test/v1/chat/completions";
        let live = LearnedStore::default();
        let learned = learn(&live, url, "glm", ReasoningLevel::Low, NOW_MS - 1);
        learned.shape_refused.store(false, Ordering::Relaxed);

        let saved = LearnedStore::default();
        let old = learn(&saved, url, "glm", ReasoningLevel::None, NOW_MS - 10);
        old.shape_refused.store(true, Ordering::Relaxed);
        old.temperature_refused.store(true, Ordering::Relaxed);
        // `None` with a refusal is exported because of the flag.
        live.import(&saved.export(), NOW_MS);

        let after = live.export().entries.remove(0);
        assert_eq!(after.reasoning_floor, ReasoningLevel::Low);
        assert!(after.shape_refused, "saved true over live false gives true");
        assert!(after.temperature_refused);
        assert_eq!(after.learned_at_ms, NOW_MS - 10, "the earlier time is kept");
    }

    #[test]
    fn a_saved_row_cannot_lower_a_live_refusal_either() {
        let url = "https://a.test/v1/chat/completions";
        let live = LearnedStore::default();
        let learned = learn(&live, url, "glm", ReasoningLevel::Minimal, NOW_MS);
        learned.temperature_refused.store(true, Ordering::Relaxed);
        let saved = LearnedStore::default();
        learn(&saved, url, "glm", ReasoningLevel::Omitted, NOW_MS - 3);
        live.import(&saved.export(), NOW_MS);
        let after = live.export().entries.remove(0);
        assert_eq!(after.reasoning_floor, ReasoningLevel::Omitted);
        assert!(after.temperature_refused);
    }

    #[test]
    fn a_row_older_than_thirty_days_is_skipped_and_a_newer_one_is_kept() {
        let store = LearnedStore::default();
        learn(
            &store,
            "https://old.test/v1/chat/completions",
            "m",
            ReasoningLevel::Minimal,
            NOW_MS - 31 * DAY_MS,
        );
        learn(
            &store,
            "https://new.test/v1/chat/completions",
            "m",
            ReasoningLevel::Minimal,
            NOW_MS - 29 * DAY_MS,
        );
        let fresh = LearnedStore::default();
        fresh.import(&store.export(), NOW_MS);
        let urls: Vec<_> = fresh.export().entries.into_iter().map(|e| e.url).collect();
        assert_eq!(urls, ["https://new.test/v1/chat/completions"]);
    }

    #[test]
    fn merging_a_saved_row_never_makes_a_live_one_look_newer_than_the_saved_time() {
        let url = "https://a.test/v1/chat/completions";
        let live = LearnedStore::default();
        learn(&live, url, "glm", ReasoningLevel::Minimal, NOW_MS);
        let saved = LearnedStore::default();
        learn(
            &saved,
            url,
            "glm",
            ReasoningLevel::Minimal,
            NOW_MS - 29 * DAY_MS,
        );
        live.import(&saved.export(), NOW_MS);
        assert_eq!(live.export().entries[0].learned_at_ms, NOW_MS - 29 * DAY_MS);
    }

    #[test]
    fn a_row_stamped_in_the_future_is_skipped() {
        let saved = LearnedStore::default();
        learn(
            &saved,
            "https://a.test/v1/chat/completions",
            "m",
            ReasoningLevel::Low,
            NOW_MS + 365 * DAY_MS,
        );
        let fresh = LearnedStore::default();
        fresh.import(&saved.export(), NOW_MS);
        assert!(fresh.export().entries.is_empty());
    }

    #[test]
    fn a_malformed_entry_costs_only_itself() {
        let json = r#"{"entries":[
            {"url":"https://a.test/v1/chat/completions","model":"m","reasoning_floor":"minimal",
             "temperature_refused":false,"shape_refused":false,"reply_cap_refused":false,
             "learned_at_ms":99},
            {"url":7},
            {"url":"https://b.test/x","model":"m","reasoning_floor":"sideways",
             "temperature_refused":false,"shape_refused":false,"reply_cap_refused":false,
             "learned_at_ms":99}
        ]}"#;
        let snapshot = LearnedSnapshot::from_json(json).expect("the list itself is readable");
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].reasoning_floor, ReasoningLevel::Minimal);
        assert!(LearnedSnapshot::from_json("not json").is_none());
        assert!(LearnedSnapshot::from_json("{}").is_none());
        assert_eq!(
            LearnedSnapshot::from_json(&snapshot.to_json()).unwrap(),
            snapshot
        );
    }

    /// Teach a store one refusal against a real server, carry it through
    /// JSON into a fresh store, and return the first request body a new
    /// endpoint sends from there.
    fn first_request_after_a_saved_refusal(refusal: String) -> Value {
        let (taught_at, taught) = serve(vec![
            ("400 Bad Request", refusal),
            ("200 OK", reply("Review the spec.")),
        ]);
        let store = LearnedStore::default();
        let mut endpoint = Endpoint::new_in(&store, &taught_at, "m", None);
        endpoint.clock = || NOW_MS - 1_000;
        endpoint.enhance(&item("review the spec"), &[]).unwrap();
        assert_eq!(taught.join().unwrap().len(), 2);

        let (address, server) = serve(vec![("200 OK", reply("Ship it."))]);
        // A test server has a new port each time, so the saved row is
        // moved to the new server's address; everything else is as saved.
        let json = store.export().to_json().replace(&taught_at, &address);
        let saved = LearnedSnapshot::from_json(&json).unwrap();
        let fresh = LearnedStore::default();
        fresh.import(&saved, NOW_MS);
        Endpoint::new_in(&fresh, &address, "m", None)
            .enhance(&item("ship it"), &[])
            .unwrap();
        let mut sent = server.join().unwrap();
        assert_eq!(sent.len(), 1, "no refused request on the second launch");
        sent.remove(0).1
    }

    #[test]
    fn a_saved_reasoning_refusal_starts_the_next_launch_at_the_level_that_worked() {
        let body = first_request_after_a_saved_refusal(openai_error(
            "no",
            "reasoning_effort",
            "unsupported_value",
        ));
        assert_eq!(body["reasoning_effort"], "minimal", "{body}");
    }

    #[test]
    fn a_saved_temperature_refusal_leaves_it_out_of_the_next_launchs_first_request() {
        let body = first_request_after_a_saved_refusal(openai_error(
            "no",
            "temperature",
            "unsupported_value",
        ));
        assert!(body.get("temperature").is_none(), "{body}");
    }

    #[test]
    fn a_refusal_is_stamped_with_the_endpoints_clock() {
        let refuses = openai_error("no", "reasoning_effort", "unsupported_value");
        let (address, server) = serve(vec![
            ("400 Bad Request", refuses),
            ("200 OK", reply("Review the spec.")),
        ]);
        let store = LearnedStore::default();
        let mut endpoint = Endpoint::new_in(&store, &address, "m", None);
        endpoint.clock = || 1_234;
        endpoint.enhance(&item("review the spec"), &[]).unwrap();
        server.join().unwrap();
        let entry = store.export().entries.remove(0);
        assert_eq!(entry.reasoning_floor, ReasoningLevel::Minimal);
        assert_eq!(entry.learned_at_ms, 1_234);
    }

    #[test]
    fn a_rebuilt_endpoint_keeps_only_the_steps_that_were_taken() {
        let store = LearnedStore::default();
        let (address, server) = serve(vec![
            (
                "400 Bad Request",
                openai_error("no", "reasoning_effort", "unsupported_value"),
            ),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
        ]);
        Endpoint::new_in(&store, &address, "gpt-5-mini", None)
            .enhance(&item("review the spec"), &[])
            .unwrap();
        Endpoint::new_in(&store, &address, "gpt-5-mini", None)
            .enhance(&item("ship it"), &[])
            .unwrap();
        let sent = server.join().unwrap();
        assert_eq!(sent[2].1["reasoning_effort"], "minimal", "{}", sent[2].1);
        assert_eq!(sent[2].1["temperature"], 0, "{}", sent[2].1);
    }

    #[test]
    fn a_ladder_that_ends_in_failure_teaches_a_rebuilt_endpoint_nothing() {
        // An unrelated 400 with no param: every reasoning step is taken and
        // none cures it, so nothing about the server was learned.
        let store = LearnedStore::default();
        let unrelated = || json!({"error": {"message": "bad request"}}).to_string();
        let (address, server) = serve(vec![
            ("400 Bad Request", unrelated()),
            ("400 Bad Request", unrelated()),
            ("400 Bad Request", unrelated()),
            ("400 Bad Request", unrelated()),
            ("400 Bad Request", unrelated()),
            ("200 OK", reply("Ship it.")),
        ]);
        let first = Endpoint::new_in(&store, &address, "gpt-5-mini", None);
        assert!(first.enhance(&item("review the spec"), &[]).is_err());
        let rebuilt = Endpoint::new_in(&store, &address, "gpt-5-mini", None);
        rebuilt.enhance(&item("ship it"), &[]).unwrap();
        let sent = server.join().unwrap();
        assert_eq!(sent.len(), 6, "five for the failed ladder, one after");
        assert!(sent[3].1.get("temperature").is_none(), "{}", sent[3].1);
        assert!(sent[4].1.get("reasoning_effort").is_none(), "{}", sent[4].1);
        assert_eq!(sent[5].1["reasoning_effort"], "none", "{}", sent[5].1);
        assert_eq!(sent[5].1["temperature"], 0, "{}", sent[5].1);
    }

    #[test]
    fn another_model_or_another_address_starts_fresh() {
        let store = LearnedStore::default();
        let (address, server) = refusing_everything_then(1);
        Endpoint::new_in(&store, &address, "gpt-5-mini", None)
            .enhance(&item("review the spec"), &[])
            .unwrap();
        Endpoint::new_in(&store, &address, "gpt-4.1-mini", None)
            .enhance(&item("ship it"), &[])
            .unwrap();
        let sent = server.join().unwrap();
        assert_eq!(sent[5].1["reasoning_effort"], "none", "{}", sent[5].1);
        assert_eq!(sent[5].1["temperature"], 0, "{}", sent[5].1);

        let (other, server) = serve_once("200 OK", reply("Ship it."));
        Endpoint::new_in(&store, &other, "gpt-5-mini", None)
            .enhance(&item("ship it"), &[])
            .unwrap();
        let (_, sent) = server.join().unwrap();
        assert_eq!(sent["reasoning_effort"], "none", "{sent}");
        assert_eq!(sent["temperature"], 0, "{sent}");
    }

    /// A local stand-in for a server at any address: an HTTP CONNECT proxy
    /// that answers each request it tunnels with the next reply, and hands
    /// back each request's body as it arrived. An endpoint whose agent goes
    /// through it can be given an address on a real provider's host, so the
    /// request is built as for that host, and still never leave the machine:
    /// an HTTP CONNECT proxy is left to resolve the target, so nothing is
    /// looked up here either.
    fn serve_through_proxy(replies: Vec<(&str, String)>) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let replies: Vec<(String, String)> = replies
            .into_iter()
            .map(|(status, body)| (status.to_string(), body))
            .collect();
        let server = thread::spawn(move || {
            replies
                .iter()
                .map(|(status, body)| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert!(line.starts_with("CONNECT openrouter.ai:80 "), "{line}");
                    while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                        line.clear();
                    }
                    write!(stream, "HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line.trim().is_empty() {
                            break;
                        }
                        let line = line.to_ascii_lowercase();
                        if let Some(value) = line.strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut sent = vec![0; length];
                    reader.read_exact(&mut sent).unwrap();
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                    String::from_utf8(sent).unwrap()
                })
                .collect()
        });
        (proxy, server)
    }

    #[test]
    fn openrouters_refusal_naming_no_param_is_learned_for_a_rebuilt_endpoint() {
        // OpenRouter's refusal of `"effort": "none"` for a model whose
        // reasoning is mandatory: a 400 whose error names no param.
        let mandatory = json!({"error": {
            "message": "Reasoning is mandatory for this endpoint and cannot be disabled.",
            "code": 400,
        }})
        .to_string();
        let store = LearnedStore::default();
        let (proxy, server) = serve_through_proxy(vec![
            ("400 Bad Request", mandatory),
            ("200 OK", reply("Review the spec.")),
            ("200 OK", reply("Ship it.")),
            ("200 OK", reply("Ship it.")),
            ("200 OK", reply("Ship it.")),
        ]);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(Some(ureq::Proxy::new(&proxy).unwrap()))
            .timeout_global(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .build()
            .into();
        // Plain http, so the tunnel carries the request as it is, with no TLS.
        let address = "http://openrouter.ai/api/v1";
        let at = |address: &str, model: &str| {
            let mut endpoint = Endpoint::new_in(&store, address, model, None);
            endpoint.agent = agent.clone();
            endpoint
        };

        // The same host through the same proxy at another path: another
        // server, so what was learned at the first does not carry over.
        let second = "http://openrouter.ai/api/v2";

        at(address, "z-ai/glm-5.3-flash")
            .enhance(&item("review the spec"), &[])
            .unwrap();
        at(address, "z-ai/glm-5.3-flash")
            .enhance(&item("ship it"), &[])
            .unwrap();
        at(address, "z-ai/glm-5.3")
            .enhance(&item("ship it"), &[])
            .unwrap();
        at(second, "z-ai/glm-5.3-flash")
            .enhance(&item("ship it"), &[])
            .unwrap();

        let sent: Vec<Value> = server
            .join()
            .unwrap()
            .iter()
            .map(|raw| serde_json::from_str(raw).unwrap())
            .collect();
        assert_eq!(sent.len(), 5, "one refusal, then one request each");
        let reasoning = |i: usize| sent[i]["reasoning"].clone();
        assert_eq!(reasoning(0), json!({"effort": "none", "exclude": true}));
        assert_eq!(reasoning(1), json!({"effort": "minimal", "exclude": true}));
        assert_eq!(
            reasoning(2),
            json!({"effort": "minimal", "exclude": true}),
            "the rebuilt endpoint starts at minimal, with no 400"
        );
        assert_eq!(sent[2]["model"], "z-ai/glm-5.3-flash");
        assert_eq!(
            reasoning(3),
            json!({"effort": "none", "exclude": true}),
            "another model at the same address starts fresh"
        );
        assert_eq!(sent[3]["model"], "z-ai/glm-5.3");
        assert_eq!(
            reasoning(4),
            json!({"effort": "none", "exclude": true}),
            "the same model at a second address starts fresh"
        );
        assert_eq!(sent[4]["model"], "z-ai/glm-5.3-flash");
        for request in &sent {
            assert!(request.get("reasoning_effort").is_none(), "{request}");
        }
    }

    #[test]
    fn endpoint_new_shares_the_process_wide_store() {
        // No request: an address nothing listens on, a model no other test
        // names, so no other test's learning can reach it.
        let address = "http://127.0.0.1:9/process-wide-store-test";
        let first = Endpoint::new(address, "only-this-test", None);
        let second = Endpoint::new(address, "only-this-test", None);
        assert!(Arc::ptr_eq(&first.learned, &second.learned));
        assert!(!Arc::ptr_eq(
            &first.learned,
            &Endpoint::new(address, "only-this-test-2", None).learned
        ));
    }

    #[test]
    fn what_was_learned_never_moves_back_under_two_writers() {
        for _ in 0..50 {
            let learned = Arc::new(Learned::default());
            let writers: Vec<_> = [
                [ReasoningLevel::Omitted, ReasoningLevel::None],
                [ReasoningLevel::None, ReasoningLevel::Minimal],
            ]
            .into_iter()
            .map(|levels| {
                let learned = Arc::clone(&learned);
                thread::spawn(move || {
                    for level in levels {
                        learned.reasoning_floor.record(level);
                    }
                    learned.temperature_refused.store(true, Ordering::Relaxed);
                })
            })
            .collect();
            for writer in writers {
                writer.join().unwrap();
            }
            assert!(learned.reasoning_floor.get() == ReasoningLevel::Omitted);
            assert!(learned.temperature_refused.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn the_stores_key_holds_no_userinfo_query_or_fragment() {
        let url = chat_url("https://user:hunter2@api.example.com/v1?api-key=sk-secret#frag");
        let (address, model) = learned_key(&url, "gpt-5-mini");
        assert!(!address.contains("hunter2"), "{address}");
        assert!(!address.contains("user"), "{address}");
        assert!(!address.contains("sk-secret"), "{address}");
        assert!(!address.contains("frag"), "{address}");
        assert_eq!(address, "https://api.example.com/v1");
        assert_eq!(model, "gpt-5-mini");

        let plain = chat_url("https://api.example.com/v1");
        assert_eq!(
            learned_key(&plain, "m").0,
            "https://api.example.com/v1/chat/completions"
        );
    }

    // ------------------------------------------------------- credential redaction

    #[test]
    fn userinfo_is_stripped_from_a_url_for_display() {
        assert_eq!(
            redacted("http://user:hunter2@host:11434/v1/models"),
            "http://host:11434/v1/models"
        );
        assert_eq!(
            redacted("http://user:hunter2@host:11434"),
            "http://host:11434"
        );
        assert_eq!(redacted("http://host:11434/v1"), "http://host:11434/v1");
    }

    #[test]
    fn a_password_with_a_slash_in_it_is_stripped_too() {
        assert_eq!(
            redacted("https://user:pa/ss@host:8443/v1/chat/completions"),
            "https://host:8443/v1/chat/completions"
        );
        assert_eq!(redacted("http://u:a/b/c@host"), "http://host");
        assert_eq!(
            redacted("http://host/v1?next=a@b"),
            "http://b",
            "an @ anywhere is taken as userinfo: less is shown, never more"
        );
        assert_eq!(redacted("https://u:p?s@host/v1"), "https://host/v1");
        assert_eq!(redacted("https://u:p#s@host/v1"), "https://host/v1");
        assert_eq!(redacted("https://u:p:w@host/v1"), "https://host/v1");
        let (address, _) = learned_key(&chat_url("http://u:pa/ss@host/v1"), "m");
        assert_eq!(address, "http://host/v1/chat/completions");
    }

    #[test]
    fn a_password_in_the_address_never_reaches_a_chat_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let address = format!("http://user:hunter2@127.0.0.1:{port}");
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "model", None);
        let error = endpoint.enhance(&item("review the spec"), &[]).unwrap_err();
        assert!(!error.to_string().contains("hunter2"), "{error}");
    }

    #[test]
    fn a_password_in_the_address_never_reaches_a_list_models_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let address = format!("http://user:hunter2@127.0.0.1:{port}");
        let error = list_models(&address, None).unwrap_err();
        assert!(!error.to_string().contains("hunter2"), "{error}");
    }

    // ------------------------------------------------- serve_once_and_watch

    /// Answers one request, then reports whether the client tried a second
    /// one within a short window. A guarded probe that is skipped and one
    /// that is attempted-but-fails both leave the return value unchanged, so
    /// asserting "no second request" needs a server that can tell the
    /// difference -- this one keeps listening afterwards instead of exiting.
    fn serve_once_and_watch(status: &str, body: String) -> (String, JoinHandle<bool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let status = status.to_string();
        let handle = thread::spawn(move || {
            answer(&listener, &status, &body);
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_millis(200);
            while Instant::now() < deadline {
                if listener.accept().is_ok() {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            false
        });
        (address, handle)
    }

    // ------------------------------------------- an empty shaped summary reply

    /// How long [`serve_raw_for_a_while`] waits for the next request. It is
    /// only reached when a test has already failed by sending fewer requests
    /// than there are replies, so a long one costs passing runs nothing.
    const NEXT_REQUEST_WITHIN: Duration = Duration::from_secs(10);

    /// [`serve_raw`] that stops waiting for the next request after
    /// [`NEXT_REQUEST_WITHIN`], so a test sent fewer requests than it has
    /// replies fails on its count instead of waiting forever.
    fn serve_raw_for_a_while(replies: Vec<(&str, String)>) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let replies: Vec<(String, String)> = replies
            .into_iter()
            .map(|(status, body)| (status.to_string(), body))
            .collect();
        let server = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let mut sent = Vec::new();
            for (status, body) in &replies {
                let deadline = Instant::now() + NEXT_REQUEST_WITHIN;
                let stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break Some(stream),
                        Err(_) if Instant::now() < deadline => {
                            thread::sleep(Duration::from_millis(5))
                        }
                        Err(_) => break None,
                    }
                };
                let Some(stream) = stream else { break };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    let line = line.to_ascii_lowercase();
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body_sent = vec![0; length];
                reader.read_exact(&mut body_sent).unwrap();
                let mut stream = stream;
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                sent.push(String::from_utf8(body_sent).unwrap());
            }
            sent
        });
        (address, server)
    }

    /// Four turns that a 60-character budget cuts into one part each.
    fn four_part_meeting() -> Vec<macalla_core::vtt::Turn> {
        [
            "We need to ship the parser by Friday.",
            "Then we test the parser over the weekend.",
            "The release notes go out on Monday morning.",
            "Marketing gets the screenshots by Tuesday.",
        ]
        .iter()
        .enumerate()
        .map(|(i, text)| macalla_core::vtt::Turn {
            speaker: None,
            start_ms: i as u64 * 4_000,
            end_ms: (i as u64 + 1) * 4_000,
            text: text.to_string(),
        })
        .collect()
    }

    /// A good shaped reply with one key point quoting `quote`.
    fn shaped_point(quote: &str) -> String {
        reply(
            &json!({
                "key_points": [{"text": "A point", "quote": quote}],
                "decisions": [],
                "action_items": [],
            })
            .to_string(),
        )
    }

    /// An OpenRouter-style 200 whose message `content` is `content`, as it
    /// answers when a reply's reasoning used up the reply cap.
    fn openrouter_reply_with_content(content: Value) -> String {
        json!({
            "id": "gen-0000000000-test",
            "provider": "Example",
            "model": "z-ai/glm-5.3-flash",
            "object": "chat.completion",
            "choices": [{
                "index": 0,
                "finish_reason": "length",
                "message": {"role": "assistant", "content": content},
            }],
            "usage": {"prompt_tokens": 478, "completion_tokens": 4096},
        })
        .to_string()
    }

    /// Summarise [`four_part_meeting`] through one endpoint at `address`,
    /// shaped first and plain text for a degenerate part, as the session does.
    fn summarise_four_parts(
        address: &str,
    ) -> (
        Vec<macalla_core::meeting_summary::PartSummary>,
        Vec<macalla_core::meeting_summary::Fallback>,
    ) {
        let endpoint = Endpoint::new_in(
            &LearnedStore::default(),
            address,
            "z-ai/glm-5.3-flash",
            None,
        );
        let mut fallbacks = Vec::new();
        let parts = macalla_core::meeting_summary::summarise_shaped_server(
            &endpoint,
            &endpoint,
            &four_part_meeting(),
            "",
            60,
            &mut |_| {},
            &mut |fallback| fallbacks.push(fallback),
        );
        (parts, fallbacks)
    }

    #[test]
    fn an_empty_shaped_reply_for_one_part_is_asked_again_in_plain_text() {
        use macalla_core::meeting_summary::{Degenerate, Fallback, INSTRUCTIONS};
        let (address, server) =
            serve_raw_for_a_while(vec![
            ("200 OK", shaped_point("We need to ship the parser by Friday")),
            ("200 OK", shaped_point("we test the parser over the weekend")),
            ("200 OK", openrouter_reply_with_content(json!(""))),
            (
                "200 OK",
                reply(
                    "Key points\n- Notes go out Monday \"The release notes go out on Monday\"\n\
                     Decisions\nNone.\nAction items\nNone.",
                ),
            ),
            ("200 OK", shaped_point("Marketing gets the screenshots by Tuesday")),
        ]);

        let (parts, fallbacks) = summarise_four_parts(&address);

        assert_eq!(parts.len(), 4);
        assert_eq!(
            fallbacks,
            [Fallback {
                part: 3,
                of: 4,
                why: Degenerate::Empty
            }]
        );
        let sent: Vec<Value> = server
            .join()
            .unwrap()
            .iter()
            .map(|raw| serde_json::from_str(raw).unwrap())
            .collect();
        assert_eq!(sent.len(), 5, "four shaped asks and one plain-text ask");
        for (i, request) in sent.iter().enumerate() {
            assert_eq!(
                request.get("response_format").is_some(),
                i != 3,
                "only the fourth request is plain text: {request}"
            );
        }
        assert_eq!(sent[3]["messages"][0]["content"], INSTRUCTIONS);
        assert_eq!(
            sent[3]["messages"][1]["content"],
            sent[2]["messages"][1]["content"]
        );
        for (part, quote) in [
            (0, "We need to ship the parser by Friday"),
            (1, "we test the parser over the weekend"),
            (2, "The release notes go out on Monday"),
            (3, "Marketing gets the screenshots by Tuesday"),
        ] {
            let lists = parts[part].lists.as_ref().expect("every part has lists");
            assert_eq!(lists.key_points.len(), 1, "part {part}: {lists:?}");
            assert_eq!(lists.key_points[0].quote, quote, "part {part}");
        }
    }

    #[test]
    fn a_shaped_reply_with_no_text_for_one_part_is_asked_again_in_plain_text() {
        // A meeting of four parts where the third part's shaped reply was a
        // 200 with no text in it, and the other three were normal.
        use macalla_core::meeting_summary::{Degenerate, Fallback, INSTRUCTIONS};
        let (address, server) = serve_raw_for_a_while(vec![
            (
                "200 OK",
                shaped_point("We need to ship the parser by Friday"),
            ),
            (
                "200 OK",
                shaped_point("we test the parser over the weekend"),
            ),
            ("200 OK", openrouter_reply_with_content(Value::Null)),
            ("200 OK", plain_for_part_three()),
            (
                "200 OK",
                shaped_point("Marketing gets the screenshots by Tuesday"),
            ),
        ]);

        let (parts, fallbacks) = summarise_four_parts(&address);

        assert_eq!(
            fallbacks,
            [Fallback {
                part: 3,
                of: 4,
                why: Degenerate::NoText
            }]
        );
        let sent: Vec<Value> = server
            .join()
            .unwrap()
            .iter()
            .map(|raw| serde_json::from_str(raw).unwrap())
            .collect();
        assert_eq!(sent.len(), 5, "four shaped asks and one plain-text ask");
        for (i, request) in sent.iter().enumerate() {
            assert_eq!(
                request.get("response_format").is_some(),
                i != 3,
                "only the fourth request is plain text: {request}"
            );
        }
        assert_eq!(sent[3]["messages"][0]["content"], INSTRUCTIONS);
        assert_eq!(
            sent[3]["messages"][1]["content"],
            sent[2]["messages"][1]["content"]
        );
        for (part, quote) in [
            (0, "We need to ship the parser by Friday"),
            (1, "we test the parser over the weekend"),
            (2, "The release notes go out on Monday"),
            (3, "Marketing gets the screenshots by Tuesday"),
        ] {
            let lists = parts[part].lists.as_ref().expect("every part has lists");
            assert_eq!(lists.key_points.len(), 1, "part {part}: {lists:?}");
            assert_eq!(lists.key_points[0].quote, quote, "part {part}");
        }
    }

    /// The plain-text answer for [`four_part_meeting`]'s third part.
    fn plain_for_part_three() -> String {
        reply(
            "Key points\n- Notes go out Monday \"The release notes go out on Monday\"\n\
             Decisions\nNone.\nAction items\nNone.",
        )
    }

    #[test]
    fn an_empty_shaped_reply_is_empty_and_one_with_no_text_is_no_text() {
        use macalla_core::meeting_summary::Degenerate;
        let good = |quote: &str| ("200 OK", shaped_point(quote));
        let no_text = [
            openrouter_reply_with_content(Value::Null),
            json!({"choices": [{"message": {"role": "assistant"}}]}).to_string(),
            json!({"choices": [{"message": {"content": [
                {"type": "thinking", "thinking": [{"type": "text", "text": "Hmm."}]}
            ]}}]})
            .to_string(),
            json!({"choices": [{"message": {"content": 7}}]}).to_string(),
            "not json".to_string(),
        ];
        let cases = std::iter::once((openrouter_reply_with_content(json!("")), Degenerate::Empty))
            .chain(no_text.into_iter().map(|body| (body, Degenerate::NoText)));
        for (body, why) in cases {
            let (address, server) = serve_raw_for_a_while(vec![
                good("We need to ship the parser by Friday"),
                good("we test the parser over the weekend"),
                ("200 OK", body.clone()),
                ("200 OK", plain_for_part_three()),
                good("Marketing gets the screenshots by Tuesday"),
            ]);
            let (parts, fallbacks) = summarise_four_parts(&address);
            assert_eq!(server.join().unwrap().len(), 5, "{body}");
            assert_eq!(fallbacks.len(), 1, "{body}");
            assert_eq!(fallbacks[0].why, why, "{body}");
            assert!(parts.iter().all(|part| part.lists.is_ok()), "{body}");
        }
    }

    #[test]
    fn a_plain_text_retry_with_no_text_either_is_the_parts_error_and_is_not_asked_again() {
        use macalla_core::meeting_summary::Degenerate;
        let (address, server) = serve_raw_for_a_while(vec![
            (
                "200 OK",
                shaped_point("We need to ship the parser by Friday"),
            ),
            (
                "200 OK",
                shaped_point("we test the parser over the weekend"),
            ),
            ("200 OK", openrouter_reply_with_content(Value::Null)),
            ("200 OK", openrouter_reply_with_content(Value::Null)),
            (
                "200 OK",
                shaped_point("Marketing gets the screenshots by Tuesday"),
            ),
        ]);
        let (parts, fallbacks) = summarise_four_parts(&address);

        assert_eq!(server.join().unwrap().len(), 5, "one retry, no more");
        assert_eq!(fallbacks.len(), 1);
        assert_eq!(fallbacks[0].why, Degenerate::NoText);
        let error = parts[2].lists.as_ref().unwrap_err().to_string();
        assert!(error.ends_with(" had no text in it"), "{error}");
        assert!(parts[3].lists.is_ok());
    }

    #[test]
    fn a_shaped_request_refused_by_the_server_is_the_parts_error_and_is_not_asked_again() {
        let refused = json!({"error": {"message": "the server is having a bad day"}}).to_string();
        let (address, server) = serve_raw_for_a_while(vec![
            (
                "200 OK",
                shaped_point("We need to ship the parser by Friday"),
            ),
            (
                "200 OK",
                shaped_point("we test the parser over the weekend"),
            ),
            ("500 Internal Server Error", refused),
            (
                "200 OK",
                shaped_point("Marketing gets the screenshots by Tuesday"),
            ),
        ]);
        let (parts, fallbacks) = summarise_four_parts(&address);

        assert_eq!(
            server.join().unwrap().len(),
            4,
            "the part is not asked again"
        );
        assert!(fallbacks.is_empty(), "{fallbacks:?}");
        let error = parts[2].lists.as_ref().unwrap_err().to_string();
        assert!(error.contains("500"), "{error}");
        assert!(parts[3].lists.is_ok());
    }

    #[test]
    fn a_shaped_request_that_runs_out_of_time_is_the_parts_error_and_is_not_asked_again() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (returned, client_returned) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            // Take the request and never answer it, and hold the stream
            // until the client side has returned (or 30 s, so a broken test
            // cannot hang), so a loaded runner cannot see EOF before the
            // client's own time limit.
            let (held, _) = listener.accept().unwrap();
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut again = false;
            while Instant::now() < deadline
                && client_returned.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty)
            {
                again |= listener.accept().is_ok();
                thread::sleep(Duration::from_millis(5));
            }
            // A last look for a second request that landed just before.
            again |= listener.accept().is_ok();
            drop(held);
            again
        });
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "m", None)
            .answering_within(Duration::from_millis(200));
        let turns = &four_part_meeting()[..1];
        let mut fallbacks = Vec::new();
        let parts = macalla_core::meeting_summary::summarise_shaped_server(
            &endpoint,
            &endpoint,
            turns,
            "",
            10_000,
            &mut |_| {},
            &mut |fallback| fallbacks.push(fallback),
        );
        returned.send(()).unwrap();

        assert!(!server.join().unwrap(), "the part is not asked again");
        assert!(fallbacks.is_empty(), "{fallbacks:?}");
        let error = parts[0].lists.as_ref().unwrap_err().to_string();
        assert!(error.contains("timeout"), "{error}");
    }

    #[test]
    fn a_plain_request_with_no_text_is_still_an_error_worded_as_before() {
        // A cleanup pool tries its next model on this error, and logs it as
        // a reply that had no text by these words.
        let (address, server) = serve_raw_for_a_while(vec![
            ("200 OK", openrouter_reply_with_content(Value::Null)),
            ("200 OK", openrouter_reply_with_content(Value::Null)),
        ]);
        let endpoint = Endpoint::new_in(&LearnedStore::default(), &address, "m", None);
        let url = format!("{address}/v1/chat/completions");
        let expected = format!("the reply from {url} had no text in it");

        let plain = TextModel::complete(&endpoint, "Summarise.", "nothing").unwrap_err();
        let cleanup = endpoint.enhance(&item("ship it"), &[]).unwrap_err();

        for error in [plain, cleanup] {
            match error {
                Error::Enhance { backend, message } => {
                    assert_eq!(backend, BACKEND_ID);
                    assert_eq!(message, expected);
                }
                other => panic!("not an enhancer error: {other:?}"),
            }
        }
        assert_eq!(server.join().unwrap().len(), 2);
    }
}
