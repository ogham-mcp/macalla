// SPDX-License-Identifier: MIT
//! The sequence Apple's "Capturing system audio with Core Audio taps"
//! describes, proven by a bundled probe on 2026-09-22 (48 kHz, two
//! channels, 32-bit float): this process's audio object, a tap of every
//! process's output but this one's, the tap's UID, a private aggregate
//! device holding the tap, its input format, and an IO block on it.

use super::follow::{Built, Follow, Rebuild};
use super::pure::{
    chain_for, layout, ring_seconds_for, write_cycle, Buffer, Clock, Layout, Reader, Reread,
    MAX_CHANNELS,
};
use super::{CaptureError, OpenError, Step, TapFormat};
use block2::{Block, RcBlock};
use macalla_core::audio::chain::CaptureChain;
use macalla_core::audio::ring::CaptureSink;
use objc2::AllocAnyThread;
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertyStreamFormat, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput, kAudioObjectSystemObject,
    kAudioObjectUnknown, kAudioSubTapUIDKey, kAudioTapPropertyFormat, kAudioTapPropertyUID,
    AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID,
    AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectAddPropertyListenerBlock,
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListenerBlock, CATapDescription,
    CATapMuteBehavior,
};
use objc2_core_audio_types::{
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved, kAudioFormatLinearPCM, AudioBuffer,
    AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags,
};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber, NSString};
use std::cell::{Cell, RefCell};
use std::ffi::{c_void, CStr};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// The macOS capture: the poll loop ([`Follow`]) over the tap, which it
/// rebuilds in place when the tap's format moves.
pub(super) struct Capture {
    follow: Follow<MacTap>,
}

impl Capture {
    /// Build the tap, its private aggregate device and the callback,
    /// without starting it.
    pub(super) fn open(ring_seconds: f32) -> Result<Self, OpenError> {
        let recheck = Arc::new(AtomicBool::new(false));
        let (tap, format) = Tap::create(Arc::clone(&recheck))?;
        let mut device = MacTap {
            tap: None,
            recheck: Arc::clone(&recheck),
            ring_seconds: ring_seconds_for(ring_seconds),
        };
        let built = device.arm(tap, format)?;
        tracing::debug!(
            rate = built.layout.rate,
            channels = built.layout.channels,
            interleaved = built.layout.interleaved,
            "system audio armed (tap built, not started)"
        );
        let reader = Reader {
            chain: built.chain,
            built: built.layout,
            format: built.format,
            nominal_rate: built.nominal_rate,
            recheck,
            read_format: built.read_format,
        };
        Ok(Self {
            follow: Follow::new(device, reader, Box::new(Instant::now)),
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

    /// The rates Core Audio reports now: the aggregate device's stream and
    /// nominal rate, and the default output device's nominal rate.
    pub(super) fn device_rates(&self) -> super::DeviceRates {
        let aggregate = self.follow.device().tap.as_ref().map(|tap| tap.aggregate);
        super::DeviceRates {
            stream: aggregate.and_then(|a| stream_format(a).ok().map(|f| f.sample_rate)),
            aggregate_nominal: aggregate.and_then(|a| nominal_rate(a).ok()),
            output_nominal: default_output().and_then(|d| nominal_rate(d).ok()),
        }
    }
}

/// The default output device, if there is one.
fn default_output() -> Option<AudioObjectID> {
    let mut device: AudioObjectID = kAudioObjectUnknown;
    // SAFETY: kAudioHardwarePropertyDefaultOutputDevice writes an
    // AudioObjectID.
    unsafe {
        read::<_, ()>(
            kAudioObjectSystemObject as AudioObjectID,
            global(kAudioHardwarePropertyDefaultOutputDevice),
            None,
            &mut device,
            Step::ReadNominalRate,
        )
        .ok()?
    };
    (device != kAudioObjectUnknown).then_some(device)
}

/// The tap as [`Follow`] rebuilds it. `tap` is `None` only after a
/// recreate failed partway, until the next one works.
struct MacTap {
    tap: Option<Tap>,
    /// Shared by every tap's listeners and the reader, across rebuilds.
    recheck: Arc<AtomicBool>,
    ring_seconds: f32,
}

impl MacTap {
    /// Give `tap`, which delivers `format`, a ring, a chain and an IO proc,
    /// and keep it. Not started.
    fn arm(&mut self, mut tap: Tap, format: TapFormat) -> Result<Built, OpenError> {
        let layout = layout(&format)?;
        let (sink, chain): (CaptureSink, CaptureChain) = chain_for(layout, self.ring_seconds)?;
        tap.add_io_proc(sink, layout)?;
        let read_format = tap.format_reader();
        // The baseline a re-read's nominal rate is compared with. Unread,
        // the stream's rate stands in: a disagreement then counts as before.
        let nominal_rate = nominal_rate(tap.aggregate).unwrap_or_else(|error| {
            tracing::warn!(%error, "reading the system audio device's rate failed");
            format.sample_rate
        });
        self.tap = Some(tap);
        Ok(Built {
            chain,
            layout,
            format,
            nominal_rate,
            read_format,
        })
    }
}

impl Rebuild for MacTap {
    fn rearm(&mut self) -> Result<Built, OpenError> {
        let Some(mut tap) = self.tap.take() else {
            return self.recreate();
        };
        tap.remove_io_proc();
        // Cleared before the read, as when the tap was made: a notice from
        // here on is about this read or later.
        self.recheck.store(false, Ordering::Release);
        // A failure from here drops the tap: the next try recreates it.
        let format = stream_format(tap.aggregate)?;
        self.arm(tap, format)
    }

    fn recreate(&mut self) -> Result<Built, OpenError> {
        // The old tap goes first, so two never run at once.
        self.tap = None;
        let (tap, format) = Tap::create(Arc::clone(&self.recheck))?;
        self.arm(tap, format)
    }

    fn halt(&mut self) {
        if let Some(tap) = self.tap.as_mut() {
            tap.stop();
        }
    }

    fn start(&mut self) -> Result<(), OpenError> {
        match self.tap.as_mut() {
            Some(tap) => tap.start(),
            None => Err(OpenError::CoreAudio {
                step: Step::Start,
                status: 0,
            }),
        }
    }
}

/// The IO block's signature, as `AudioDeviceIOBlock` declares it.
type IoBlock = dyn Fn(
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
);

/// A property listener block's signature, as
/// `AudioObjectPropertyListenerBlock` declares it.
type ListenerBlock = dyn Fn(u32, NonNull<AudioObjectPropertyAddress>);

/// A listener registered on one property of one object, and our own
/// reference to its block, released after the listener is removed.
struct Listener {
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    block: NonNull<Block<ListenerBlock>>,
}

// SAFETY: the block captures only an `Arc<AtomicBool>`, which is Send
// and Sync, and a block's retain and release are atomic, so the
// reference may be released from whichever thread drops the tap.
unsafe impl Send for Listener {}

/// The Core Audio objects one tap owns. Each is filled in as it is made,
/// so a failure partway tears down exactly what was built.
pub(super) struct Tap {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    listeners: Vec<Listener>,
    io_proc: AudioDeviceIOProcID,
    running: bool,
}

impl Tap {
    /// The tap, with its aggregate device, and the format the device's
    /// input delivers. No callback yet: the ring it feeds is sized from
    /// the format. `recheck` is set whenever Core Audio says something
    /// about the tap's format or the device's sample rate from then on.
    pub(super) fn create(recheck: Arc<AtomicBool>) -> Result<(Self, TapFormat), OpenError> {
        let mut this = Self {
            tap: kAudioObjectUnknown,
            aggregate: kAudioObjectUnknown,
            listeners: Vec::new(),
            io_proc: None,
            running: false,
        };
        let own = own_process()?;

        // This process only. Another process working for the same app,
        // such as a WebKit helper playing the web view's sounds, is not
        // in the list.
        let excluded = NSArray::from_retained_slice(&[NSNumber::new_u32(own)]);
        // SAFETY: `alloc` is a fresh allocation handed straight to its
        // initialiser, which takes an array of NSNumber holding process
        // object ids, as `excluded` is. The setters take values of the
        // types declared. The description is only read by
        // `AudioHardwareCreateProcessTap` during the call; the tap keeps
        // its own (it is readable afterwards as
        // kAudioTapPropertyDescription), so ours may go when this returns.
        let status = unsafe {
            let description = CATapDescription::initStereoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &excluded,
            );
            description.setName(&NSString::from_str("Macalla system audio"));
            description.setPrivate(true);
            description.setMuteBehavior(CATapMuteBehavior::Unmuted);
            AudioHardwareCreateProcessTap(Some(&description), &mut this.tap)
        };
        check(status, Step::CreateTap)?;

        let uid = tap_uid(this.tap)?;
        this.aggregate = aggregate_with(&uid)?;

        // Listening, clearing, then reading, so no change can fall
        // between the read and the listening. A notice from here on only
        // asks the reader to read again, so one about a format this read
        // already sees costs a re-read, not the meeting.
        this.listen(this.tap, global(kAudioTapPropertyFormat), &recheck)?;
        this.listen(
            this.aggregate,
            global(kAudioDevicePropertyNominalSampleRate),
            &recheck,
        )?;
        recheck.store(false, Ordering::Release);
        // The tap's format is the mix Core Audio makes; the aggregate
        // device's input stream is how that mix reaches the IO block.
        // Apple documents the tap's format as "the format of that data
        // that will be accessible in any aggregate device that contains
        // the tap", so the two should agree. The IO block is handed the
        // device's, so the chain is built from the device's, and a
        // disagreement is logged.
        let tap = format_of(
            this.tap,
            global(kAudioTapPropertyFormat),
            Step::ReadTapFormat,
        )?;
        let stream = stream_format(this.aggregate)?;
        if tap != stream {
            tracing::warn!(?tap, ?stream, "the tap's format and its device's differ");
        }
        Ok((this, stream))
    }

    /// Reads the aggregate device's input stream format and its nominal
    /// rate again, for the reader to compare with what its chain was built
    /// for. The two are read apart because they can disagree: the stream
    /// can say 48 kHz while the device runs at 16 kHz. The reader counts a
    /// disagreement only when the nominal rate moved from the one read when
    /// the chain was built. It holds only the device's id: once the device
    /// is gone, the read fails, which the reader treats as a change.
    pub(super) fn format_reader(&self) -> super::pure::ReadFormat {
        let aggregate = self.aggregate;
        Box::new(move || {
            Ok(Reread {
                stream: stream_format(aggregate)?,
                nominal_rate: nominal_rate(aggregate)?,
            })
        })
    }

    /// Set `flag` whenever the property at `address` of `object`
    /// changes, until the tap is dropped.
    fn listen(
        &mut self,
        object: AudioObjectID,
        address: AudioObjectPropertyAddress,
        flag: &Arc<AtomicBool>,
    ) -> Result<(), OpenError> {
        let flag = Arc::clone(flag);
        // Only an atomic store: with no dispatch queue Core Audio calls
        // the block directly, on a thread of its own choosing.
        let block: RcBlock<ListenerBlock> = RcBlock::new(
            move |_count: u32, _addresses: NonNull<AudioObjectPropertyAddress>| {
                flag.store(true, Ordering::Release);
            },
        );
        let block = NonNull::new(RcBlock::into_raw(block)).ok_or(OpenError::CoreAudio {
            step: Step::Listen,
            status: 0,
        })?;
        // SAFETY: `address` is a valid local. The block is a heap block
        // of the listener signature; Core Audio `Block_copy`s it and
        // keeps that copy until the matching remove, and we keep our
        // own reference in `self.listeners` until after that remove.
        let status = unsafe {
            AudioObjectAddPropertyListenerBlock(
                object,
                NonNull::from(&address),
                None,
                block.as_ptr(),
            )
        };
        if let Err(error) = check(status, Step::Listen) {
            // SAFETY: not registered, so ours is the only reference,
            // taken by `into_raw` above and released here once.
            drop(unsafe { RcBlock::from_raw(block.as_ptr()) });
            return Err(error);
        }
        self.listeners.push(Listener {
            object,
            address,
            block,
        });
        Ok(())
    }

    /// Register the IO block that feeds `sink` with cycles laid out as
    /// `layout` says, with a clock of its own starting fresh. The block owns
    /// the sink and its clock: Core Audio copies the block and keeps it
    /// until the IO proc is destroyed, and releasing it then drops the sink.
    /// The tap must have no IO proc: [`Tap::remove_io_proc`] first.
    pub(super) fn add_io_proc(
        &mut self,
        sink: CaptureSink,
        layout: Layout,
    ) -> Result<(), OpenError> {
        debug_assert!(self.io_proc.is_none(), "one IO proc at a time");
        // Called only on the device's IO thread, one cycle at a time, so
        // neither cell is ever contended; `try_borrow_mut` rather than a
        // panic on a realtime thread all the same.
        let sink = RefCell::new(sink);
        let clock = Cell::new(Clock::default());
        let block: RcBlock<IoBlock> = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  input_time: NonNull<AudioTimeStamp>,
                  _output: NonNull<AudioBufferList>,
                  _output_time: NonNull<AudioTimeStamp>| {
                if let Ok(mut sink) = sink.try_borrow_mut() {
                    let mut now = clock.get();
                    // SAFETY: Core Audio passes a buffer list and an
                    // input time stamp valid for the duration of this
                    // call, and both are only read.
                    unsafe { copy_list(input, input_time, &mut now, layout, &mut sink) };
                    clock.set(now);
                }
            },
        );
        // SAFETY: `io_proc` is a valid place for the new id. With no
        // dispatch queue the block is invoked directly on the device's
        // IO thread. The block is `Block_copy`'d and that copy kept until
        // `AudioDeviceDestroyIOProcID`, so our reference may be dropped at
        // the end of this function.
        let status = unsafe {
            AudioDeviceCreateIOProcIDWithBlock(
                NonNull::from(&mut self.io_proc),
                self.aggregate,
                None,
                RcBlock::as_ptr(&block),
            )
        };
        check(status, Step::CreateIoProc)
    }

    /// Stop the device and destroy its IO proc, which drops the sink the
    /// block owned. The tap, its aggregate device and its listeners stay.
    pub(super) fn remove_io_proc(&mut self) {
        self.stop();
        if self.io_proc.is_some() {
            // SAFETY: created on this device, stopped above, destroyed
            // once. Core Audio releases the block, and the sink with it.
            let status = unsafe { AudioDeviceDestroyIOProcID(self.aggregate, self.io_proc) };
            warn_on(status, "destroying the system audio IO proc");
            self.io_proc = None;
        }
    }

    pub(super) fn start(&mut self) -> Result<(), OpenError> {
        if self.running {
            return Ok(());
        }
        // SAFETY: `io_proc` was created on this device and not destroyed.
        check(
            unsafe { AudioDeviceStart(self.aggregate, self.io_proc) },
            Step::Start,
        )?;
        self.running = true;
        Ok(())
    }

    pub(super) fn stop(&mut self) {
        if !self.running {
            return;
        }
        // SAFETY: as for `start`.
        let status = unsafe { AudioDeviceStop(self.aggregate, self.io_proc) };
        if status != 0 {
            tracing::warn!(status, "stopping the system audio tap failed");
        }
        self.running = false;
    }
}

impl Drop for Tap {
    /// Reverse order: stop, the listeners, the IO proc, the aggregate
    /// device, the tap.
    fn drop(&mut self) {
        self.stop();
        for listener in self.listeners.drain(..) {
            // SAFETY: registered on this object at this address with this
            // block and no queue, removed once, before the object goes.
            let status = unsafe {
                AudioObjectRemovePropertyListenerBlock(
                    listener.object,
                    NonNull::from(&listener.address),
                    None,
                    listener.block.as_ptr(),
                )
            };
            warn_on(status, "removing a system audio listener");
            // SAFETY: our reference from `listen`, released once, after
            // Core Audio has let go of its own.
            drop(unsafe { RcBlock::from_raw(listener.block.as_ptr()) });
        }
        self.remove_io_proc();
        if self.aggregate != kAudioObjectUnknown {
            // SAFETY: an aggregate device this process created, destroyed
            // once. A plain id: nothing is dereferenced.
            let status = unsafe { AudioHardwareDestroyAggregateDevice(self.aggregate) };
            warn_on(status, "destroying the system audio aggregate device");
        }
        if self.tap != kAudioObjectUnknown {
            // SAFETY: a tap this process created, destroyed once, after
            // the device that held it.
            let status = unsafe { AudioHardwareDestroyProcessTap(self.tap) };
            warn_on(status, "destroying the system audio tap");
        }
    }
}

fn check(status: i32, step: Step) -> Result<(), OpenError> {
    match status {
        0 => Ok(()),
        status => Err(OpenError::CoreAudio { step, status }),
    }
}

fn warn_on(status: i32, what: &str) {
    if status != 0 {
        tracing::warn!(status, "{what} failed");
    }
}

fn global(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Read the property at `address` of `object` into `out`.
///
/// # Safety
///
/// `T` must be the type Core Audio writes for `address` on `object`, and
/// `Q`, when given, the type it reads as the qualifier.
unsafe fn read<T, Q>(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    qualifier: Option<&Q>,
    out: &mut T,
    step: Step,
) -> Result<(), OpenError> {
    let mut size = std::mem::size_of::<T>() as u32;
    let (qualifier_size, qualifier) = match qualifier {
        Some(q) => (
            std::mem::size_of::<Q>() as u32,
            (q as *const Q).cast::<c_void>(),
        ),
        None => (0, std::ptr::null()),
    };
    // SAFETY: every pointer is to a live local or to `out`, sized as
    // stated; the caller vouches for the types.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            qualifier_size,
            qualifier,
            NonNull::from(&mut size),
            NonNull::from(out).cast(),
        )
    };
    check(status, step)
}

/// This process's audio object, so the tap can leave it out.
fn own_process() -> Result<AudioObjectID, OpenError> {
    // A `pid_t`, which is an i32 on every Apple platform.
    let pid = std::process::id() as i32;
    let mut own: AudioObjectID = kAudioObjectUnknown;
    // SAFETY: TranslatePIDToProcessObject reads a pid_t qualifier and
    // writes an AudioObjectID.
    unsafe {
        read(
            kAudioObjectSystemObject as AudioObjectID,
            global(kAudioHardwarePropertyTranslatePIDToProcessObject),
            Some(&pid),
            &mut own,
            Step::FindOwnProcess,
        )?;
    }
    // Core Audio answers kAudioObjectUnknown, not an error, for a pid it
    // does not know.
    if own == kAudioObjectUnknown {
        return Err(OpenError::OwnProcessUnknown);
    }
    Ok(own)
}

/// The tap's UID, which the aggregate device's tap list names it by.
fn tap_uid(tap: AudioObjectID) -> Result<CFRetained<CFString>, OpenError> {
    let mut uid: *const CFString = std::ptr::null();
    // SAFETY: kAudioTapPropertyUID writes a CFStringRef.
    unsafe {
        read::<_, ()>(
            tap,
            global(kAudioTapPropertyUID),
            None,
            &mut uid,
            Step::ReadTapUid,
        )?
    };
    let uid = NonNull::new(uid.cast_mut()).ok_or(OpenError::CoreAudio {
        step: Step::ReadTapUid,
        status: 0,
    })?;
    // SAFETY: CoreAudio's AudioHardware.h says of kAudioTapPropertyUID
    // that "the caller is responsible for releasing the returned
    // CFObject", so this reference is ours to release.
    Ok(unsafe { CFRetained::from_raw(uid) })
}

/// The format a device's input stream delivers.
fn stream_format(device: AudioObjectID) -> Result<TapFormat, OpenError> {
    format_of(
        device,
        AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyStreamFormat,
            mScope: kAudioObjectPropertyScopeInput,
            mElement: kAudioObjectPropertyElementMain,
        },
        Step::ReadStreamFormat,
    )
}

/// The rate a device says it runs at.
fn nominal_rate(device: AudioObjectID) -> Result<f64, OpenError> {
    let mut rate = 0.0f64;
    // SAFETY: kAudioDevicePropertyNominalSampleRate writes a Float64.
    unsafe {
        read::<_, ()>(
            device,
            global(kAudioDevicePropertyNominalSampleRate),
            None,
            &mut rate,
            Step::ReadNominalRate,
        )?
    };
    Ok(rate)
}

/// A stream format property: the tap's, or a device's input stream's.
fn format_of(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    step: Step,
) -> Result<TapFormat, OpenError> {
    let mut asbd = AudioStreamBasicDescription {
        mSampleRate: 0.0,
        mFormatID: 0,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 0,
        mBytesPerFrame: 0,
        mChannelsPerFrame: 0,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    // SAFETY: both kAudioTapPropertyFormat and
    // kAudioDevicePropertyStreamFormat write an
    // AudioStreamBasicDescription.
    unsafe { read::<_, ()>(object, address, None, &mut asbd, step)? };
    Ok(TapFormat {
        sample_rate: asbd.mSampleRate,
        channels: asbd.mChannelsPerFrame,
        bits_per_channel: asbd.mBitsPerChannel,
        linear_pcm: asbd.mFormatID == kAudioFormatLinearPCM,
        float: asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0,
        non_interleaved: asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0,
    })
}

fn cf_key(key: &CStr) -> CFRetained<CFString> {
    CFString::from_str(&key.to_string_lossy())
}

/// A private aggregate device whose only input is the tap, started with
/// the device.
fn aggregate_with(tap_uid: &CFString) -> Result<AudioObjectID, OpenError> {
    // Unique among this process's devices; a private device is visible
    // to no other process.
    static MADE: AtomicU64 = AtomicU64::new(0);
    let uid = CFString::from_str(&format!(
        "dev.macalla.system-audio.{}.{}",
        std::process::id(),
        MADE.fetch_add(1, Ordering::Relaxed)
    ));
    let name = CFString::from_str("Macalla system audio");
    let sub_tap = CFDictionary::<CFString, CFType>::from_slices(
        &[&*cf_key(kAudioSubTapUIDKey)],
        &[tap_uid.as_ref()],
    );
    let taps = CFArray::from_retained_objects(&[sub_tap]);
    let keys = [
        cf_key(kAudioAggregateDeviceNameKey),
        cf_key(kAudioAggregateDeviceUIDKey),
        cf_key(kAudioAggregateDeviceIsPrivateKey),
        cf_key(kAudioAggregateDeviceTapAutoStartKey),
        cf_key(kAudioAggregateDeviceTapListKey),
    ];
    let values: [&CFType; 5] = [
        name.as_ref(),
        uid.as_ref(),
        CFBoolean::new(true).as_ref(),
        CFBoolean::new(true).as_ref(),
        taps.as_ref(),
    ];
    let key_refs: Vec<&CFString> = keys.iter().map(|k| &**k).collect();
    let description = CFDictionary::<CFString, CFType>::from_slices(&key_refs, &values);

    let mut aggregate: AudioObjectID = kAudioObjectUnknown;
    // SAFETY: the description is a CFDictionary of CFString keys to the
    // CF values Core Audio documents for each key; it is read during the
    // call only. `aggregate` is a valid place for the new id.
    let status = unsafe {
        AudioHardwareCreateAggregateDevice(description.as_opaque(), NonNull::from(&mut aggregate))
    };
    check(status, Step::CreateAggregateDevice)?;
    Ok(aggregate)
}

/// Copy one IO cycle's input into the ring, with zeros first for any
/// cycles skipped since the last: [`write_cycle`], over Core Audio's
/// own structures.
///
/// # Safety
///
/// `list` must point to a valid `AudioBufferList` whose buffers hold
/// 32-bit floats, as the tap's format says, and `time` to a valid
/// `AudioTimeStamp`, both for the duration of the call.
unsafe fn copy_list(
    list: NonNull<AudioBufferList>,
    time: NonNull<AudioTimeStamp>,
    clock: &mut Clock,
    layout: Layout,
    sink: &mut CaptureSink,
) {
    // SAFETY: the caller vouches for `time`; it is copied out, not kept.
    let time = unsafe { *time.as_ptr() };
    let valid = time.mFlags.0 & AudioTimeStampFlags::SampleTimeValid.0 != 0;
    let sample_time = valid.then_some(time.mSampleTime);

    let list = list.as_ptr();
    // SAFETY: the caller vouches for `list`. `mBuffers` is declared as a
    // one-element array but holds `mNumberBuffers` buffers in a row, as
    // the C struct's flexible array does.
    let buffers: &[AudioBuffer] = unsafe {
        let count = (*list).mNumberBuffers as usize;
        let first = std::ptr::addr_of!((*list).mBuffers).cast::<AudioBuffer>();
        std::slice::from_raw_parts(first, count)
    };
    let mut seen = [Buffer {
        channels: 0,
        bytes: 0,
        data: None,
    }; MAX_CHANNELS as usize];
    // More buffers than any layout here has is a mismatch: passing all
    // that fit keeps it one, and the cycle becomes zeros.
    let n = buffers.len().min(seen.len());
    for (slot, buffer) in seen.iter_mut().zip(buffers) {
        let data = (!buffer.mData.is_null()).then(|| {
            let len = buffer.mDataByteSize as usize / std::mem::size_of::<f32>();
            // SAFETY: a non-null `mData` holds `mDataByteSize` bytes of
            // 32-bit floats for this call, suitably aligned for them.
            unsafe { std::slice::from_raw_parts(buffer.mData.cast::<f32>(), len) }
        });
        *slot = Buffer {
            channels: buffer.mNumberChannels,
            bytes: buffer.mDataByteSize,
            data,
        };
    }
    write_cycle(clock, sample_time, &seen[..n], layout, sink);
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::audio::ring::capture_ring;

    #[test]
    fn a_buffer_list_from_the_callback_reaches_the_ring_unclamped() {
        // What Core Audio hands the block for one cycle of stereo
        // interleaved float, with a peak above full scale, as measured.
        let mut samples = [0.5f32, -0.5, 1.28, -1.28];
        let mut list = AudioBufferList {
            mNumberBuffers: 1,
            mBuffers: [AudioBuffer {
                mNumberChannels: 2,
                mDataByteSize: std::mem::size_of_val(&samples) as u32,
                mData: samples.as_mut_ptr().cast(),
            }],
        };
        let (mut sink, mut source) = capture_ring(64, 2);
        let layout = Layout {
            rate: 48_000,
            channels: 2,
            interleaved: true,
        };
        let mut clock = Clock::default();
        // SAFETY: every field of AudioTimeStamp is a plain number or a
        // transparent wrapper of one, so all zeros is a valid value.
        let mut time: AudioTimeStamp = unsafe { std::mem::zeroed() };
        time.mFlags = AudioTimeStampFlags::SampleTimeValid;

        // Two cycles of two frames, the second stamped three frames late.
        for at in [100.0, 105.0] {
            time.mSampleTime = at;
            // SAFETY: `list` is a valid one-buffer list over `samples`,
            // and `time` a valid stamp, both outliving the call.
            unsafe {
                copy_list(
                    NonNull::from(&mut list),
                    NonNull::from(&mut time),
                    &mut clock,
                    layout,
                    &mut sink,
                )
            };
        }

        let mut out = Vec::new();
        source.read_into(&mut out);
        let cycle = [0.5, -0.5, 1.28, -1.28];
        let expected: Vec<f32> = cycle
            .iter()
            .chain(&[0.0; 6])
            .chain(&cycle)
            .copied()
            .collect();
        assert_eq!(
            out, expected,
            "unclamped, and the late cycle's gap is zeros"
        );
    }
}
