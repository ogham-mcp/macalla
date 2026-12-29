// SPDX-License-Identifier: MIT
//! WASAPI loopback on the default outputs: the communications device, which
//! call apps play on, and the console device, which everything else plays
//! on. One leg when they are the same device, two when they differ, each
//! read into its own ring by a thread of its own and summed by [`Mixdown`].
//!
//! Each leg's thread owns every COM object the leg uses, from opening the
//! device to releasing it, so nothing COM crosses a thread. It opens a
//! shared-mode loopback client that signals an event, waits on the event
//! for at most 100 ms (an output playing nothing signals nothing), writes
//! packets flagged silent as zeros, and pads with zeros where the device
//! delivered nothing ([`Pacer`]).
//!
//! A change of default output for either role, a device invalidated under
//! a leg, or any other failure of a running leg is reported through
//! [`DeviceWatch`]: the notice with the role whose default changed, a
//! leg's loss with the token it was armed with. The poll loop in
//! `follow_legs.rs` then rebuilds only the legs that changed, in place.
//!
//! Each leg registers the default-device listener on its own thread, first
//! thing when it opens, so from the last leg going down to the first one
//! back (in a rebuild that replaces every leg, and between failed tries)
//! nothing listens, and a default that moves then sends no notice. Each
//! try reads the defaults again, and after a rebuild that brought a leg
//! back from none, `follow_legs.rs` reads them once more, when that leg is
//! listening, and takes a difference as a notice: a move in the gap is
//! followed by one more rebuild, not missed.
//!
//! Not through cpal, which the microphone uses: its default device and its
//! change notices are for the console role only, its capture wait never
//! times out, so it never wakes in silence, and it ignores the silent flag.

use super::follow_legs::{FollowLegs, OpenedLeg, Outputs};
use super::pure::{
    chain_for, layout, legs_for, ring_seconds_for, tap_format, DeviceWatch, Flow, LegPlan,
    LegToken, Pacer, Role, SubFormat, WaveFormat, IN_BAND_GAP_SECONDS, WAVE_FORMAT_EXTENSIBLE,
};
use super::{CaptureError, LegReport, OpenError, WasapiStep};
use macalla_core::audio::chain::CaptureChain;
use macalla_core::audio::ring::CaptureSink;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Instant;
use windows::core::{implement, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole,
    IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_PCM;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// How long a leg's thread waits for its event before it looks at the
/// clock and the stop flag anyway, in milliseconds.
const WAIT_MS: u32 = 100;

/// The loopback buffer asked for, in 100 ns units: 200 ms, twice the wait,
/// so a thread that wakes late still finds every packet.
const BUFFER_HNS: i64 = 2_000_000;

/// `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)`: what `GetDefaultAudioEndpoint`
/// answers when a role has no default device.
const E_NOTFOUND: i32 = 0x8007_0490_u32 as i32;

/// The Windows capture: the poll loop ([`FollowLegs`]) over a leg per
/// default output, which it rebuilds when the outputs change.
pub(super) struct Capture {
    follow: FollowLegs<Wasapi>,
}

impl Capture {
    /// Find the default outputs, and open a loopback leg on each distinct
    /// one, without starting them.
    pub(super) fn open(ring_seconds: f32) -> Result<Self, OpenError> {
        let wasapi = Wasapi {
            ring_seconds: ring_seconds_for(ring_seconds),
        };
        Ok(Self {
            follow: FollowLegs::open(wasapi, DeviceWatch::default(), Box::new(Instant::now))?,
        })
    }

    pub(super) fn play(&mut self) -> Result<(), OpenError> {
        self.follow.play()
    }

    pub(super) fn poll_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        self.follow.poll_into(out)
    }

    pub(super) fn finish_into(mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        self.follow.finish_into(out)
    }

    pub(super) fn input_rate(&self) -> u32 {
        self.follow.input_rate()
    }

    pub(super) fn channels(&self) -> u16 {
        self.follow.channels()
    }

    pub(super) fn overruns(&self) -> u64 {
        self.follow.overruns()
    }

    pub(super) fn gaps(&self) -> u64 {
        self.follow.gaps()
    }

    pub(super) fn rebuilds(&self) -> u64 {
        self.follow.rebuilds()
    }

    pub(super) fn last_rebuild(&self) -> Option<super::RebuildReason> {
        self.follow.last_rebuild()
    }

    pub(super) fn last_legs(&self) -> &[LegReport] {
        self.follow.last_legs()
    }
}

/// The default outputs, as [`FollowLegs`] opens and reopens them.
struct Wasapi {
    ring_seconds: f32,
}

impl Outputs for Wasapi {
    type Leg = Leg;

    fn plans(&mut self) -> Result<Vec<LegPlan>, OpenError> {
        let (console, communications) = default_ids()?;
        legs_for(console, communications)
    }

    fn open(
        &mut self,
        plan: &LegPlan,
        watch: &DeviceWatch,
        token: LegToken,
    ) -> Result<OpenedLeg<Leg>, OpenError> {
        let (leg, chain, rate, channels) = Leg::open(plan, self.ring_seconds, watch, token)?;
        Ok(OpenedLeg {
            leg,
            chain,
            rate,
            channels,
        })
    }

    fn start(&mut self, leg: &mut Leg) -> Result<(), OpenError> {
        leg.start()
    }
}

/// The watch, and the token a leg's thread reports its loss with.
struct Armed {
    watch: DeviceWatch,
    token: LegToken,
}

impl Armed {
    /// This leg's device went away, or its capture failed.
    fn lost(&self) {
        self.watch.lost_leg(self.token);
    }
}

/// One output's thread, and how to start and stop it.
struct Leg {
    start: Option<mpsc::Sender<()>>,
    started: mpsc::Receiver<Result<(), OpenError>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Leg {
    /// Start the thread for `plan`, and wait for it to open its device and
    /// hand back the chain that reads its ring, with the rate and channels.
    fn open(
        plan: &LegPlan,
        ring_seconds: f32,
        watch: &DeviceWatch,
        token: LegToken,
    ) -> Result<(Self, CaptureChain, u32, u16), OpenError> {
        let (opened_tx, opened) = mpsc::channel();
        let (start, start_rx) = mpsc::channel();
        let (started_tx, started) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let id = plan.id.clone();
            let watch = Armed {
                watch: watch.clone(),
                token,
            };
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("macalla-system-audio".into())
                .spawn(move || {
                    leg_thread(
                        &id,
                        ring_seconds,
                        &watch,
                        &stop,
                        opened_tx,
                        start_rx,
                        started_tx,
                    )
                })
                .map_err(|_| no_thread())?
        };
        let leg = Self {
            start: Some(start),
            started,
            stop,
            thread: Some(thread),
        };
        match opened.recv() {
            Ok(Ok((chain, rate, channels))) => Ok((leg, chain, rate, channels)),
            Ok(Err(error)) => Err(error),
            // The thread ended without a word: it panicked. Dropping the
            // leg joins it.
            Err(_) => Err(no_thread()),
        }
    }

    /// Ask the thread to start its client, and wait for the answer.
    fn start(&mut self) -> Result<(), OpenError> {
        let asked = self
            .start
            .as_ref()
            .is_some_and(|start| start.send(()).is_ok());
        if !asked {
            return Err(no_thread());
        }
        self.started.recv().unwrap_or_else(|_| Err(no_thread()))
    }
}

impl Drop for Leg {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // A thread still waiting to be started sees the channel close.
        self.start = None;
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                tracing::warn!("a system audio capture thread panicked");
            }
        }
    }
}

fn no_thread() -> OpenError {
    OpenError::Wasapi {
        step: WasapiStep::Thread,
        hresult: 0,
    }
}

fn at(step: WasapiStep) -> impl Fn(windows::core::Error) -> OpenError {
    move |error| OpenError::Wasapi {
        step,
        hresult: error.code().0,
    }
}

/// COM joined on this thread, multithreaded, until dropped.
struct Com;

impl Com {
    fn join() -> Result<Self, OpenError> {
        // SAFETY: no reserved pointer; balanced by `CoUninitialize` in
        // `drop`, on the same thread, only when this succeeded.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        result.ok().map_err(at(WasapiStep::InitializeCom))?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: COM was joined on this thread by `join`, and every COM
        // object made on it was declared after this guard, so is gone.
        unsafe { CoUninitialize() };
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator, OpenError> {
    // SAFETY: a class id and interface WASAPI documents together; COM is
    // joined on this thread by the caller.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(at(WasapiStep::CreateDeviceEnumerator))
}

/// The default console and communications outputs' ids, read on a short
/// thread of their own, so COM is never joined on the caller's thread,
/// which may have joined it differently.
fn default_ids() -> Result<(Option<String>, Option<String>), OpenError> {
    std::thread::Builder::new()
        .name("macalla-system-audio-defaults".into())
        .spawn(|| {
            let _com = Com::join()?;
            let enumerator = enumerator()?;
            Ok((
                default_id(&enumerator, eConsole)?,
                default_id(&enumerator, eCommunications)?,
            ))
        })
        .map_err(|_| no_thread())?
        .join()
        .unwrap_or_else(|_| Err(no_thread()))
}

/// The default output's id for `role`, or `None` when there is none.
fn default_id(enumerator: &IMMDeviceEnumerator, role: ERole) -> Result<Option<String>, OpenError> {
    // SAFETY: a plain call on a live enumerator.
    match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) } {
        Ok(device) => device_id(&device).map(Some),
        Err(error) if error.code().0 == E_NOTFOUND => Ok(None),
        Err(error) => Err(at(WasapiStep::DefaultDevice)(error)),
    }
}

fn device_id(device: &IMMDevice) -> Result<String, OpenError> {
    // SAFETY: `GetId` hands back a string the caller frees with
    // `CoTaskMemFree`, once, after it is copied.
    unsafe {
        let id: PWSTR = device.GetId().map_err(at(WasapiStep::ReadDeviceId))?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0 as *const _));
        text.map_err(|_| OpenError::Wasapi {
            step: WasapiStep::ReadDeviceId,
            hresult: 0,
        })
    }
}

/// Copy the parts this reads out of a mix format.
///
/// # Safety
///
/// `format` must point to a valid `WAVEFORMATEX`, followed by the rest of
/// a `WAVEFORMATEXTENSIBLE` when its tag and `cbSize` say so.
unsafe fn wave_format(format: *const WAVEFORMATEX) -> WaveFormat {
    // SAFETY: the caller vouches for the pointer; the struct is packed, so
    // it is read unaligned.
    let base = unsafe { std::ptr::read_unaligned(format) };
    let extended = base.wFormatTag == WAVE_FORMAT_EXTENSIBLE
        && usize::from(base.cbSize)
            >= std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>();
    let sub_format = extended.then(|| {
        // SAFETY: the tag and `cbSize` say the extension follows.
        let full = unsafe { std::ptr::read_unaligned(format.cast::<WAVEFORMATEXTENSIBLE>()) };
        sub_format(full.SubFormat)
    });
    WaveFormat {
        tag: base.wFormatTag,
        channels: base.nChannels,
        rate: base.nSamplesPerSec,
        bits: base.wBitsPerSample,
        sub_format,
    }
}

fn sub_format(guid: GUID) -> SubFormat {
    if guid == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
        SubFormat::Float
    } else if guid == KSDATAFORMAT_SUBTYPE_PCM {
        SubFormat::Pcm
    } else {
        SubFormat::Other
    }
}

/// Hears Windows' default-device notices, and passes the ones that matter
/// to the watch. Windows calls it on a thread of its own; it only stores an
/// atomic, as the notice's documentation asks.
#[implement(IMMNotificationClient)]
struct Notices {
    watch: DeviceWatch,
}

impl IMMNotificationClient_Impl for Notices_Impl {
    fn OnDeviceStateChanged(
        &self,
        _id: &PCWSTR,
        _state: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _id: &PCWSTR,
    ) -> windows::core::Result<()> {
        self.watch.default_changed(flow_of(flow), role_of(role));
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _id: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

fn flow_of(flow: EDataFlow) -> Flow {
    if flow == eRender {
        Flow::Render
    } else if flow == eCapture {
        Flow::Capture
    } else {
        Flow::Other
    }
}

fn role_of(role: ERole) -> Role {
    if role == eConsole {
        Role::Console
    } else if role == eMultimedia {
        Role::Multimedia
    } else if role == eCommunications {
        Role::Communications
    } else {
        Role::Other
    }
}

/// A notification client registered on an enumerator, unregistered when
/// dropped.
struct Listening {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Listening {
    fn on(enumerator: IMMDeviceEnumerator, watch: &DeviceWatch) -> Result<Self, OpenError> {
        let client: IMMNotificationClient = Notices {
            watch: watch.clone(),
        }
        .into();
        // SAFETY: a live enumerator and client; the client is kept until it
        // is unregistered in `drop`.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }
            .map_err(at(WasapiStep::Listen))?;
        Ok(Self { enumerator, client })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        // SAFETY: registered on this enumerator by `on`, removed once.
        if let Err(error) = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        } {
            tracing::warn!(%error, "removing the system audio device listener failed");
        }
    }
}

/// An event handle, closed when dropped.
struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: made by `CreateEventW`, closed once, after the client
        // that signals it is stopped.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Everything one leg opened, on its own thread. Fields drop in the order
/// they are declared, which is the order they must go: the client is
/// stopped first (in `leg_thread`), then the capture client and the client
/// are released, then the event closed and the listener removed. COM is
/// left after all of it, by the guard declared before it.
struct Opened {
    capture: IAudioCaptureClient,
    client: IAudioClient,
    _event: Event,
    event: HANDLE,
    _listening: Listening,
    channels: usize,
    rate: u32,
}

/// Open the loopback client on `id`, and the ring and chain its audio
/// goes through.
fn open_leg(
    id: &str,
    ring_seconds: f32,
    watch: &DeviceWatch,
) -> Result<(Opened, CaptureSink, CaptureChain), OpenError> {
    let enumerator = enumerator()?;
    let listening = Listening::on(enumerator.clone(), watch)?;
    let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 id that outlives the call.
    let device = unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) }
        .map_err(at(WasapiStep::GetDevice))?;
    // SAFETY: a plain activation of a documented interface.
    let client: IAudioClient =
        unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(at(WasapiStep::ActivateClient))?;
    // SAFETY: `GetMixFormat` hands back a format the caller frees with
    // `CoTaskMemFree`, once, after `Initialize` has read it.
    let (format, initialized) = unsafe {
        let mix = client
            .GetMixFormat()
            .map_err(at(WasapiStep::ReadMixFormat))?;
        let format = wave_format(mix);
        let initialized = layout(&tap_format(&format)).map(|layout| {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    BUFFER_HNS,
                    0,
                    mix,
                    None,
                )
                .map(|()| layout)
        });
        CoTaskMemFree(Some(mix as *const _));
        (format, initialized)
    };
    let layout = initialized?.map_err(at(WasapiStep::Initialize))?;
    tracing::debug!(?format, "system audio mix format");
    // SAFETY: an unnamed auto-reset event, closed by `Event`'s drop.
    let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
        .map_err(at(WasapiStep::CreateEvent))?;
    let owned = Event(event);
    // SAFETY: a live event, kept until after the client stops.
    unsafe { client.SetEventHandle(event) }.map_err(at(WasapiStep::SetEventHandle))?;
    // SAFETY: a plain service query on an initialized client.
    let capture: IAudioCaptureClient =
        unsafe { client.GetService() }.map_err(at(WasapiStep::GetCaptureClient))?;
    let (sink, chain) = chain_for(layout, ring_seconds)?;
    Ok((
        Opened {
            capture,
            client,
            _event: owned,
            event,
            _listening: listening,
            channels: usize::from(layout.channels),
            rate: layout.rate,
        },
        sink,
        chain,
    ))
}

type ChainHandedBack = Result<(CaptureChain, u32, u16), OpenError>;

/// The whole of a leg's thread: open, hand the chain back, wait to be
/// started, capture until stopped. A failure after the start is reported
/// as this leg's loss, through its token.
fn leg_thread(
    id: &str,
    ring_seconds: f32,
    watch: &Armed,
    stop: &AtomicBool,
    opened_tx: mpsc::Sender<ChainHandedBack>,
    start: mpsc::Receiver<()>,
    started: mpsc::Sender<Result<(), OpenError>>,
) {
    let _com = match Com::join() {
        Ok(com) => com,
        Err(error) => {
            let _ = opened_tx.send(Err(error));
            return;
        }
    };
    let (opened, mut sink, chain) = match open_leg(id, ring_seconds, &watch.watch) {
        Ok(leg) => leg,
        Err(error) => {
            let _ = opened_tx.send(Err(error));
            return;
        }
    };
    let (rate, channels) = (opened.rate, opened.channels as u16);
    if opened_tx.send(Ok((chain, rate, channels))).is_err() {
        return;
    }
    // Closed rather than sent: the capture was dropped unstarted.
    if start.recv().is_err() {
        return;
    }
    // SAFETY: a plain call on an initialized client.
    let result = unsafe { opened.client.Start() }.map_err(at(WasapiStep::Start));
    let ok = result.is_ok();
    let _ = started.send(result);
    if !ok {
        return;
    }
    run(&opened, &mut sink, watch, stop);
    // SAFETY: as for `Start`.
    if let Err(error) = unsafe { opened.client.Stop() } {
        tracing::warn!(%error, "stopping a system audio leg failed");
    }
}

/// Capture until `stop` is set or the leg fails: wait for the event or
/// the timeout, drain every packet, then pad for whatever the device did
/// not deliver. A failure is this leg's loss, reported with its token: a late
/// one, from a leg already dropped or replaced, is ignored by the watch.
fn run(opened: &Opened, sink: &mut CaptureSink, watch: &Armed, stop: &AtomicBool) {
    let began = Instant::now();
    let mut pacer = Pacer::new(opened.rate);
    let in_band = opened.rate as usize * IN_BAND_GAP_SECONDS as usize;
    while !stop.load(Ordering::Acquire) {
        // SAFETY: a live event handle.
        let waited = unsafe { WaitForSingleObject(opened.event, WAIT_MS) };
        if waited != WAIT_OBJECT_0 && waited != WAIT_TIMEOUT {
            tracing::warn!(
                wait = waited.0,
                "waiting for system audio failed; rebuilding the leg"
            );
            watch.lost();
            return;
        }
        if let Err(error) = drain(opened, sink, &mut pacer) {
            if error.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                tracing::info!("a system audio output went away");
            } else {
                tracing::warn!(%error, "reading system audio failed; rebuilding the leg");
            }
            watch.lost();
            return;
        }
        let owed = pacer.owed(began.elapsed());
        if owed > 0 {
            sink.skip_frames(owed as usize, in_band);
        }
    }
}

/// Every packet waiting, into the ring: packets flagged silent, or with no
/// data, as zeros.
fn drain(opened: &Opened, sink: &mut CaptureSink, pacer: &mut Pacer) -> windows::core::Result<()> {
    loop {
        // SAFETY: plain calls on a started capture client.
        if unsafe { opened.capture.GetNextPacketSize() }? == 0 {
            return Ok(());
        }
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut frames = 0u32;
        let mut flags = 0u32;
        // SAFETY: valid places for the three answers; the buffer is held
        // until `ReleaseBuffer` below.
        unsafe {
            opened
                .capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
        }?;
        let n = frames as usize;
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        if silent || data.is_null() || data.align_offset(std::mem::align_of::<f32>()) != 0 {
            sink.skip_frames(n, n);
        } else {
            // SAFETY: the mix format is 32-bit float (`layout` refused any
            // other), so the buffer holds `frames` interleaved frames of
            // `channels` floats, aligned as checked, until it is released.
            let samples =
                unsafe { std::slice::from_raw_parts(data.cast::<f32>(), n * opened.channels) };
            sink.write(samples);
        }
        pacer.wrote(u64::from(frames));
        // SAFETY: releases what `GetBuffer` handed out, once.
        unsafe { opened.capture.ReleaseBuffer(frames) }?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0;

    fn extensible(sub: GUID, bits: u16, cb_size: u16) -> WAVEFORMATEXTENSIBLE {
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE,
                nChannels: 2,
                nSamplesPerSec: 48_000,
                nAvgBytesPerSec: 48_000 * 2 * u32::from(bits / 8),
                nBlockAlign: 2 * bits / 8,
                wBitsPerSample: bits,
                cbSize: cb_size,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: bits,
            },
            dwChannelMask: 0x3,
            SubFormat: sub,
        }
    }

    #[test]
    fn a_shared_mode_float_mix_format_is_read_as_float() {
        let format = extensible(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, 32, 22);
        // SAFETY: a whole WAVEFORMATEXTENSIBLE that outlives the call.
        let read = unsafe { wave_format(&format.Format) };
        assert_eq!(
            read,
            WaveFormat {
                tag: WAVE_FORMAT_EXTENSIBLE,
                channels: 2,
                rate: 48_000,
                bits: 32,
                sub_format: Some(SubFormat::Float),
            }
        );
        assert!(layout(&tap_format(&read)).is_ok());
    }

    #[test]
    fn a_pcm_extension_is_read_and_refused() {
        let format = extensible(KSDATAFORMAT_SUBTYPE_PCM, 16, 22);
        // SAFETY: as above.
        let read = unsafe { wave_format(&format.Format) };
        assert_eq!(read.sub_format, Some(SubFormat::Pcm));
        assert!(matches!(
            layout(&tap_format(&read)),
            Err(OpenError::Format(_))
        ));
    }

    #[test]
    fn an_extensible_tag_without_its_extension_has_no_sub_format() {
        let format = extensible(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, 32, 0);
        // SAFETY: as above; `cbSize` says nothing follows, so nothing past
        // the base is read.
        let read = unsafe { wave_format(&format.Format) };
        assert_eq!(read.sub_format, None);
        assert!(layout(&tap_format(&read)).is_err());
    }

    #[test]
    fn windows_flows_and_roles_map_to_the_watchs() {
        assert_eq!(flow_of(eRender), Flow::Render);
        assert_eq!(flow_of(eCapture), Flow::Capture);
        assert_eq!(role_of(eConsole), Role::Console);
        assert_eq!(role_of(eMultimedia), Role::Multimedia);
        assert_eq!(role_of(eCommunications), Role::Communications);
    }

    #[test]
    fn the_not_found_hresult_is_windows_own() {
        assert_eq!(
            windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_NOT_FOUND.0).0,
            E_NOTFOUND
        );
    }
}
