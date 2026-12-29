// SPDX-License-Identifier: MIT
//! Listen to what Windows plays, through WASAPI loopback, and write a JSON
//! summary of what arrived. For checking on real hardware, before the meeting
//! capture relies on it, which output devices a call plays on and what their
//! loopback streams deliver, including in silence.
//!
//! ```sh
//! cargo run -p macalla-platform --example call_audio_probe --release -- \
//!     --seconds 30 --out probe.json
//! ```
//!
//! The probe lists every active output device, marks the default console and
//! default communications devices, and opens each distinct default as a
//! loopback leg (shared mode, event driven, a 100 ms wait timeout) for the
//! given number of seconds, both legs at once. Per leg it records the mix
//! format, the frames and packets received, how many packets were flagged
//! silent or discontinuous, how many waits timed out, the peak and RMS for
//! each second of wall-clock time, and any failed call with its HRESULT.
//!
//! It writes no audio anywhere: only the summary, to `--out` and to stdout.
//! On other systems it prints "Windows only" and exits.

#[cfg(not(windows))]
fn main() {
    println!("Windows only");
}

#[cfg(windows)]
fn main() {
    if let Err(message) = win::run() {
        eprintln!("{message}");
        std::process::exit(2);
    }
}

/// Escape a string for a JSON string literal.
#[cfg_attr(not(windows), allow(dead_code))]
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(windows)]
mod win {
    use std::fmt::Write as _;
    use std::time::{Duration, Instant};

    use windows::core::{GUID, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::Media::Audio::{
        eCommunications, eConsole, eRender, ERole, IAudioCaptureClient, IAudioClient, IMMDevice,
        IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
        WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::{
        KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::{
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PropVariantToStringAlloc,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    use super::json_string;

    /// A call that failed, with the step it was.
    struct Failure {
        step: &'static str,
        hresult: i32,
    }

    impl Failure {
        fn json(&self) -> String {
            format!(
                "{{\"step\":{},\"hresult\":\"0x{:08X}\"}}",
                json_string(self.step),
                self.hresult as u32
            )
        }
    }

    fn at(step: &'static str) -> impl Fn(windows::core::Error) -> Failure {
        move |e| Failure {
            step,
            hresult: e.code().0,
        }
    }

    struct Args {
        seconds: u64,
        out: Option<std::path::PathBuf>,
    }

    fn args() -> Result<Args, String> {
        let mut seconds = 10;
        let mut out = None;
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--seconds" => {
                    seconds = it
                        .next()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--seconds needs a whole number")?;
                }
                "--out" => out = Some(it.next().ok_or("--out needs a file")?.into()),
                "--help" | "-h" => {
                    return Err("usage: call_audio_probe [--seconds N] [--out file.json]".into())
                }
                other => return Err(format!("unknown argument {other}")),
            }
        }
        Ok(Args { seconds, out })
    }

    unsafe fn take_pwstr(p: PWSTR) -> String {
        let text = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        text
    }

    unsafe fn device_id(device: &IMMDevice) -> Result<String, Failure> {
        Ok(take_pwstr(device.GetId().map_err(at("GetId"))?))
    }

    unsafe fn friendly_name(device: &IMMDevice) -> Result<String, Failure> {
        let store = device
            .OpenPropertyStore(STGM_READ)
            .map_err(at("OpenPropertyStore"))?;
        let mut value = store
            .GetValue(&PKEY_Device_FriendlyName)
            .map_err(at("GetValue(FriendlyName)"))?;
        let text = PropVariantToStringAlloc(&value).map(|p| take_pwstr(p));
        let _ = PropVariantClear(&mut value);
        text.map_err(at("PropVariantToStringAlloc"))
    }

    /// The parts of a mix format the probe reports and decodes by.
    #[derive(Clone, Copy)]
    struct Mix {
        rate: u32,
        channels: u16,
        bits: u16,
        valid_bits: u16,
        block_align: u16,
        float: bool,
        known: bool,
        channel_mask: Option<u32>,
        tag: u16,
    }

    impl Mix {
        unsafe fn read(format: *const WAVEFORMATEX) -> Mix {
            let f = std::ptr::read_unaligned(format);
            let tag = f.wFormatTag;
            let (float, known, valid_bits, channel_mask) =
                if u32::from(tag) == WAVE_FORMAT_EXTENSIBLE && f.cbSize >= 22 {
                    let x = std::ptr::read_unaligned(format as *const WAVEFORMATEXTENSIBLE);
                    let sub: GUID = x.SubFormat;
                    let valid = x.Samples.wValidBitsPerSample;
                    let mask = x.dwChannelMask;
                    let float = sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
                    let pcm = sub == KSDATAFORMAT_SUBTYPE_PCM;
                    (float, float || pcm, valid, Some(mask))
                } else {
                    let float = u32::from(tag) == WAVE_FORMAT_IEEE_FLOAT;
                    let pcm = u32::from(tag) == WAVE_FORMAT_PCM;
                    (float, float || pcm, f.wBitsPerSample, None)
                };
            Mix {
                rate: f.nSamplesPerSec,
                channels: f.nChannels,
                bits: f.wBitsPerSample,
                valid_bits,
                block_align: f.nBlockAlign,
                float,
                known,
                channel_mask,
                tag,
            }
        }

        fn sample_format(&self) -> &'static str {
            match (self.known, self.float, self.bits) {
                (true, true, 32) => "f32",
                (true, false, 16) => "i16",
                (true, false, 24) => "i24",
                (true, false, 32) => "i32",
                _ => "unknown",
            }
        }

        fn json(&self) -> String {
            format!(
                "{{\"rate\":{},\"channels\":{},\"sample_format\":{},\"bits\":{},\"valid_bits\":{},\"block_align\":{},\"format_tag\":\"0x{:04X}\",\"channel_mask\":{}}}",
                self.rate,
                self.channels,
                json_string(self.sample_format()),
                self.bits,
                self.valid_bits,
                self.block_align,
                self.tag,
                self.channel_mask
                    .map_or("null".to_string(), |m| format!("\"0x{m:08X}\"")),
            )
        }

        /// Every sample in `bytes`, interleaved, as f32 in -1..1.
        fn for_each_sample(&self, bytes: &[u8], mut f: impl FnMut(f32)) {
            match self.sample_format() {
                "f32" => bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .for_each(|b| f(f32::from_le_bytes(*b))),
                "i16" => bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .for_each(|b| f(f32::from(i16::from_le_bytes(*b)) / 32768.0)),
                "i24" => bytes.as_chunks::<3>().0.iter().for_each(|b| {
                    let v = i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8;
                    f(v as f32 / 8_388_608.0)
                }),
                "i32" => bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .for_each(|b| f(i32::from_le_bytes(*b) as f32 / 2_147_483_648.0)),
                _ => {}
            }
        }
    }

    #[derive(Default, Clone, Copy)]
    struct Window {
        frames: u64,
        samples: u64,
        peak: f32,
        sum_squares: f64,
    }

    impl Window {
        fn json(&self, second: usize) -> String {
            let rms = if self.samples == 0 {
                0.0
            } else {
                (self.sum_squares / self.samples as f64).sqrt()
            };
            format!(
                "{{\"second\":{second},\"frames\":{},\"peak\":{:.6},\"rms\":{:.6}}}",
                self.frames, self.peak, rms
            )
        }
    }

    #[derive(Default)]
    struct Leg {
        roles: Vec<&'static str>,
        id: String,
        name: String,
        mix: Option<Mix>,
        frames: u64,
        packets: u64,
        silent_packets: u64,
        discontinuities: u64,
        wait_timeouts: u64,
        windows: Vec<Window>,
        failure: Option<Failure>,
    }

    impl Leg {
        fn json(&self) -> String {
            let roles: Vec<String> = self.roles.iter().map(|r| json_string(r)).collect();
            let windows: Vec<String> = self
                .windows
                .iter()
                .enumerate()
                .map(|(i, w)| w.json(i))
                .collect();
            format!(
                "{{\"roles\":[{}],\"id\":{},\"name\":{},\"mix_format\":{},\"frames\":{},\"packets\":{},\"silent_packets\":{},\"discontinuities\":{},\"wait_timeouts\":{},\"windows\":[{}],\"error\":{}}}",
                roles.join(","),
                json_string(&self.id),
                json_string(&self.name),
                self.mix.map_or("null".to_string(), |m| m.json()),
                self.frames,
                self.packets,
                self.silent_packets,
                self.discontinuities,
                self.wait_timeouts,
                windows.join(","),
                self.failure.as_ref().map_or("null".to_string(), Failure::json),
            )
        }
    }

    /// Open `id` as a loopback leg and record it until `seconds` have passed.
    fn capture(leg: &mut Leg, seconds: u64) {
        if let Err(f) = unsafe { capture_inner(leg, seconds) } {
            leg.failure = Some(f);
        }
    }

    unsafe fn capture_inner(leg: &mut Leg, seconds: u64) -> Result<(), Failure> {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(at("CoInitializeEx"))?;
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(at("CoCreateInstance(MMDeviceEnumerator)"))?;
        let wide: Vec<u16> = leg.id.encode_utf16().chain(Some(0)).collect();
        let device = enumerator
            .GetDevice(windows::core::PCWSTR(wide.as_ptr()))
            .map_err(at("GetDevice"))?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(at("Activate(IAudioClient)"))?;
        let format = client.GetMixFormat().map_err(at("GetMixFormat"))?;
        let mix = Mix::read(format);
        leg.mix = Some(mix);
        // 200 ms of buffer, in 100 ns units; shared mode picks the period.
        let init = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            2_000_000,
            0,
            format,
            None,
        );
        CoTaskMemFree(Some(format as *const _));
        init.map_err(at("Initialize"))?;
        let event = CreateEventW(None, false, false, windows::core::PCWSTR::null())
            .map_err(at("CreateEvent"))?;
        let result = run_leg(leg, &client, event, mix, seconds);
        let _ = CloseHandle(event);
        result
    }

    unsafe fn run_leg(
        leg: &mut Leg,
        client: &IAudioClient,
        event: windows::Win32::Foundation::HANDLE,
        mix: Mix,
        seconds: u64,
    ) -> Result<(), Failure> {
        client.SetEventHandle(event).map_err(at("SetEventHandle"))?;
        let capture: IAudioCaptureClient = client
            .GetService()
            .map_err(at("GetService(IAudioCaptureClient)"))?;
        leg.windows = vec![Window::default(); seconds as usize + 1];
        client.Start().map_err(at("Start"))?;
        let start = Instant::now();
        let end = start + Duration::from_secs(seconds);
        let block = usize::from(mix.block_align.max(1));
        let outcome = loop {
            if Instant::now() >= end {
                break Ok(());
            }
            let wait = WaitForSingleObject(event, 100);
            if wait == WAIT_TIMEOUT {
                leg.wait_timeouts += 1;
            } else if wait != WAIT_OBJECT_0 {
                break Err(Failure {
                    step: "WaitForSingleObject",
                    hresult: wait.0 as i32,
                });
            }
            if let Err(f) = drain(leg, &capture, mix, block, start) {
                break Err(f);
            }
        };
        let _ = client.Stop();
        outcome
    }

    unsafe fn drain(
        leg: &mut Leg,
        capture: &IAudioCaptureClient,
        mix: Mix,
        block: usize,
        start: Instant,
    ) -> Result<(), Failure> {
        loop {
            let next = capture
                .GetNextPacketSize()
                .map_err(at("GetNextPacketSize"))?;
            if next == 0 {
                return Ok(());
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                .map_err(at("GetBuffer"))?;
            leg.packets += 1;
            leg.frames += u64::from(frames);
            let second = (start.elapsed().as_secs() as usize).min(leg.windows.len() - 1);
            let window = &mut leg.windows[second];
            window.frames += u64::from(frames);
            let samples = u64::from(frames) * u64::from(mix.channels);
            if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                leg.discontinuities += 1;
            }
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                leg.silent_packets += 1;
                window.samples += samples;
            } else {
                let bytes = std::slice::from_raw_parts(data, frames as usize * block);
                mix.for_each_sample(bytes, |s| {
                    window.samples += 1;
                    window.peak = window.peak.max(s.abs());
                    window.sum_squares += f64::from(s) * f64::from(s);
                });
            }
            capture.ReleaseBuffer(frames).map_err(at("ReleaseBuffer"))?;
        }
    }

    struct Endpoint {
        role: &'static str,
        id: String,
        name: String,
        failure: Option<Failure>,
    }

    unsafe fn default_for(
        enumerator: &IMMDeviceEnumerator,
        role: ERole,
        label: &'static str,
    ) -> Endpoint {
        let found = enumerator
            .GetDefaultAudioEndpoint(eRender, role)
            .map_err(at("GetDefaultAudioEndpoint"))
            .and_then(|d| Ok((device_id(&d)?, friendly_name(&d).unwrap_or_default())));
        match found {
            Ok((id, name)) => Endpoint {
                role: label,
                id,
                name,
                failure: None,
            },
            Err(f) => Endpoint {
                role: label,
                id: String::new(),
                name: String::new(),
                failure: Some(f),
            },
        }
    }

    pub fn run() -> Result<(), String> {
        let args = args()?;
        let mut json = String::from("{");
        let mut legs: Vec<Leg> = Vec::new();
        let mut devices_json = Vec::new();
        let mut defaults_json = Vec::new();
        let mut top_failure: Option<Failure> = None;
        unsafe {
            let setup = (|| -> Result<IMMDeviceEnumerator, Failure> {
                CoInitializeEx(None, COINIT_MULTITHREADED)
                    .ok()
                    .map_err(at("CoInitializeEx"))?;
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(at("CoCreateInstance(MMDeviceEnumerator)"))
            })();
            match setup {
                Err(f) => top_failure = Some(f),
                Ok(enumerator) => {
                    match enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
                        Err(e) => top_failure = Some(at("EnumAudioEndpoints")(e)),
                        Ok(all) => {
                            let count = all.GetCount().unwrap_or(0);
                            for i in 0..count {
                                let Ok(d) = all.Item(i) else { continue };
                                let id = device_id(&d).unwrap_or_default();
                                let name = friendly_name(&d).unwrap_or_default();
                                devices_json.push(format!(
                                    "{{\"id\":{},\"name\":{}}}",
                                    json_string(&id),
                                    json_string(&name)
                                ));
                            }
                        }
                    }
                    let console = default_for(&enumerator, eConsole, "console");
                    let comms = default_for(&enumerator, eCommunications, "communications");
                    for d in [&console, &comms] {
                        defaults_json.push(format!(
                            "{{\"role\":{},\"id\":{},\"name\":{},\"error\":{}}}",
                            json_string(d.role),
                            json_string(&d.id),
                            json_string(&d.name),
                            d.failure.as_ref().map_or("null".to_string(), Failure::json)
                        ));
                    }
                    let same = console.failure.is_none()
                        && comms.failure.is_none()
                        && console.id == comms.id;
                    let _ = write!(json, "\"same_default\":{same},");
                    if same {
                        legs.push(Leg {
                            roles: vec!["console", "communications"],
                            id: console.id.clone(),
                            name: console.name.clone(),
                            ..Leg::default()
                        });
                    } else {
                        for d in [&console, &comms] {
                            if d.failure.is_none() {
                                legs.push(Leg {
                                    roles: vec![d.role],
                                    id: d.id.clone(),
                                    name: d.name.clone(),
                                    ..Leg::default()
                                });
                            }
                        }
                    }
                }
            }
        }
        eprintln!(
            "Listening to {} output leg(s) for {} s. Play something, or hold a call.",
            legs.len(),
            args.seconds
        );
        let seconds = args.seconds;
        let legs: Vec<Leg> = std::thread::scope(|scope| {
            let handles: Vec<_> = legs
                .into_iter()
                .map(|mut leg| {
                    scope.spawn(move || {
                        capture(&mut leg, seconds);
                        leg
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("a capture thread panicked"))
                .collect()
        });
        let legs_json: Vec<String> = legs.iter().map(Leg::json).collect();
        let _ =
            write!(
            json,
            "\"seconds\":{},\"render_devices\":[{}],\"defaults\":[{}],\"legs\":[{}],\"error\":{}}}",
            seconds,
            devices_json.join(","),
            defaults_json.join(","),
            legs_json.join(","),
            top_failure.as_ref().map_or("null".to_string(), Failure::json)
        );
        println!("{json}");
        if let Some(path) = args.out {
            std::fs::write(&path, format!("{json}\n"))
                .map_err(|e| format!("could not write {}: {e}", path.display()))?;
            eprintln!("Wrote {}", path.display());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::json_string;

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json_string(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(json_string("x\ny\u{1}"), r#""x\ny\u0001""#);
        assert_eq!(
            json_string("{0.0.0.00000000}.{abc}"),
            r#""{0.0.0.00000000}.{abc}""#
        );
    }
}
