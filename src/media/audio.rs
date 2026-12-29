//! Real-time Win32 WaveIn microphone capture (48 kHz mono PCM16, 20 ms = 960 i16 samples = 1920 bytes)
//! matching SkydiveRTC.dll's exact `skydive_rtc_audio_v2(handle, const int16_t*, size_t num_samples)` ABI.
//! Uses a strict FIFO ring cursor so audio buffers are never delivered out of chronological order.

use crate::core::logx;
use crate::core::recorder::SessionRecorder;
use crate::net::rtc::RtcPeer;
#[cfg(target_os = "windows")]
use crate::platform::win32;
use std::collections::VecDeque;
#[cfg(target_os = "windows")]
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
#[cfg(any(target_os = "windows", test))]
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::play_wav_pcm16_mono;
#[cfg(target_os = "macos")]
use macos::{run_audio_queue_capture, run_vad_audio_queue};

const SAMPLE_RATE: u32 = 48_000;
#[cfg(target_os = "windows")]
const CHANNELS: u16 = 1;
#[cfg(target_os = "windows")]
const BITS_PER_SAMPLE: u16 = 16;
/// 20 ms at 48 kHz mono PCM16 = 960 i16 samples = 1920 bytes
const CHUNK_SAMPLES: usize = 960;
#[cfg(target_os = "windows")]
const CHUNK_BYTES: usize = CHUNK_SAMPLES * 2;
const NUM_BUFFERS: usize = 8;

// Cumulative aggregate only; no raw PCM, speech classification or transcript.
#[derive(Clone,Copy,Debug,Default,serde::Serialize)]
pub struct MicObservationStats{pub captured_20ms_frames:u64,pub enabled_20ms_frames:u64,pub muted_20ms_frames:u64,pub partial_capture_buffers:u64,pub rms_nonzero_frames:u64,pub rms_ge_005_frames:u64,pub rms_ge_015_frames:u64,pub rms_milli_sum:u64,pub capture_not_ready_frames:u64,pub capture_queue_rejected_frames:u64,pub capture_queued_frames:u64}
#[derive(Default)]
struct MicObservation{captured_20ms_frames:AtomicU64,enabled_20ms_frames:AtomicU64,muted_20ms_frames:AtomicU64,partial_capture_buffers:AtomicU64,rms_nonzero_frames:AtomicU64,rms_ge_005_frames:AtomicU64,rms_ge_015_frames:AtomicU64,rms_milli_sum:AtomicU64,capture_not_ready_frames:AtomicU64,capture_queue_rejected_frames:AtomicU64,capture_queued_frames:AtomicU64}
impl MicObservation{
 fn snapshot(&self)->MicObservationStats{MicObservationStats{captured_20ms_frames:self.captured_20ms_frames.load(Ordering::Relaxed),enabled_20ms_frames:self.enabled_20ms_frames.load(Ordering::Relaxed),muted_20ms_frames:self.muted_20ms_frames.load(Ordering::Relaxed),partial_capture_buffers:self.partial_capture_buffers.load(Ordering::Relaxed),rms_nonzero_frames:self.rms_nonzero_frames.load(Ordering::Relaxed),rms_ge_005_frames:self.rms_ge_005_frames.load(Ordering::Relaxed),rms_ge_015_frames:self.rms_ge_015_frames.load(Ordering::Relaxed),rms_milli_sum:self.rms_milli_sum.load(Ordering::Relaxed),capture_not_ready_frames:self.capture_not_ready_frames.load(Ordering::Relaxed),capture_queue_rejected_frames:self.capture_queue_rejected_frames.load(Ordering::Relaxed),capture_queued_frames:self.capture_queued_frames.load(Ordering::Relaxed)}}
 fn enabled(&self,rms:f32){
  self.enabled_20ms_frames.fetch_add(1,Ordering::Relaxed);
  if rms.is_finite()&&rms>0.0{
   self.rms_nonzero_frames.fetch_add(1,Ordering::Relaxed);
   self.rms_milli_sum.fetch_add((rms.clamp(0.0,1.0)*1000.0).round() as u64,Ordering::Relaxed);
   if rms>=0.005{self.rms_ge_005_frames.fetch_add(1,Ordering::Relaxed);}
   if rms>=0.015{self.rms_ge_015_frames.fetch_add(1,Ordering::Relaxed);}
  }
 }
 fn queue_result(&self,ready:bool,queued:bool){
  if !ready{self.capture_not_ready_frames.fetch_add(1,Ordering::Relaxed);}
  else if queued{self.capture_queued_frames.fetch_add(1,Ordering::Relaxed);}
  else{self.capture_queue_rejected_frames.fetch_add(1,Ordering::Relaxed);}
 }
}
pub struct MicStreamer {
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    observation:Arc<MicObservation>,
}

impl MicStreamer {
    pub fn start(
        rtc: Arc<RtcPeer>,
        mic_enabled: Arc<AtomicBool>,
        mic_level: Arc<AtomicU32>,
        recorder: Option<Arc<SessionRecorder>>,
    ) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_c = stop_flag.clone();
        let observation=Arc::new(MicObservation::default());let observation_c=observation.clone();
        let handle = thread::spawn(move || {
            #[cfg(target_os = "macos")]
            run_audio_queue_capture(rtc, mic_enabled, mic_level, stop_c, recorder, observation_c);
            #[cfg(target_os = "windows")]
            if !try_run_wasapi_capture(
                rtc.clone(),
                mic_enabled.clone(),
                mic_level.clone(),
                stop_c.clone(),
                recorder.clone(),observation_c.clone(),
            ) && !stop_c.load(Ordering::Relaxed)
            {
                logx::warn("AUDIO", "WASAPI unavailable; falling back to WinMM waveInOpen");
                run_wave_in(rtc, mic_enabled, mic_level, stop_c, recorder,observation_c);
            }
        });
        Self {
            stop_flag,
            handle: Some(handle),
            observation,
        }
    }
    pub fn observation_stats(&self)->MicObservationStats{self.observation.snapshot()}

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MicStreamer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "windows")]
struct WasapiCaptureSession {
    client: *mut win32::IAudioClient,
    capture: *mut win32::IAudioCaptureClient,
    event: win32::HANDLE,
    hw_sr: u32,
    hw_ch: u16,
    hw_bits: u16,
    role_name: &'static str,
}

#[cfg(target_os = "windows")]
impl WasapiCaptureSession {
    unsafe fn open_default() -> Option<Self> {
        let mut enum_ptr: *mut win32::IMMDeviceEnumerator = ptr::null_mut();
        let hr = win32::CoCreateInstance(
            &win32::CLSID_MMDEVICE_ENUMERATOR,
            ptr::null_mut(),
            win32::CLSCTX_ALL,
            &win32::IID_IMMDEVICE_ENUMERATOR,
            (&mut enum_ptr as *mut *mut win32::IMMDeviceEnumerator).cast(),
        );
        if hr < 0 || enum_ptr.is_null() {
            return None;
        }

        let roles = [
            (win32::E_CONSOLE, "console"),
            (win32::E_COMMUNICATIONS, "communications"),
        ];
        let mut dev_ptr: *mut win32::IMMDevice = ptr::null_mut();
        let mut role_name = "console";
        for (role, label) in roles {
            let hr_dev = ((*(*enum_ptr).lpVtbl).GetDefaultAudioEndpoint)(
                enum_ptr,
                win32::E_CAPTURE,
                role,
                &mut dev_ptr,
            );
            if hr_dev >= 0 && !dev_ptr.is_null() {
                role_name = label;
                break;
            }
            dev_ptr = ptr::null_mut();
        }
        ((*(*enum_ptr).lpVtbl).Release)(enum_ptr);
        if dev_ptr.is_null() {
            return None;
        }

        let mut client_ptr: *mut win32::IAudioClient = ptr::null_mut();
        let hr = ((*(*dev_ptr).lpVtbl).Activate)(
            dev_ptr,
            &win32::IID_IAUDIO_CLIENT,
            win32::CLSCTX_ALL,
            ptr::null_mut(),
            (&mut client_ptr as *mut *mut win32::IAudioClient).cast(),
        );
        ((*(*dev_ptr).lpVtbl).Release)(dev_ptr);
        if hr < 0 || client_ptr.is_null() {
            return None;
        }

        let mut mix_ptr: *mut win32::WAVEFORMATEX = ptr::null_mut();
        let _ = ((*(*client_ptr).lpVtbl).GetMixFormat)(client_ptr, &mut mix_ptr);
        let (hw_sr, hw_ch, hw_bits) = if !mix_ptr.is_null() {
            let sr = (*mix_ptr).nSamplesPerSec;
            let ch = (*mix_ptr).nChannels;
            let bits = (*mix_ptr).wBitsPerSample;
            win32::CoTaskMemFree(mix_ptr.cast());
            (sr, ch, bits)
        } else {
            (0, 0, 0)
        };

        let event = win32::CreateEventW(ptr::null_mut(), 0, 0, ptr::null());
        if event.is_null() {
            ((*(*client_ptr).lpVtbl).Release)(client_ptr);
            return None;
        }

        let req_fmt = win32::WAVEFORMATEX {
            wFormatTag: win32::WAVE_FORMAT_IEEE_FLOAT,
            nChannels: 1,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = win32::AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | win32::AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | win32::AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let hr = ((*(*client_ptr).lpVtbl).Initialize)(
            client_ptr,
            win32::AUDCLNT_SHAREMODE_SHARED,
            flags,
            400_000,
            0,
            &req_fmt,
            ptr::null(),
        );
        if hr < 0 {
            win32::CloseHandle(event);
            ((*(*client_ptr).lpVtbl).Release)(client_ptr);
            return None;
        }

        if ((*(*client_ptr).lpVtbl).SetEventHandle)(client_ptr, event) < 0 {
            win32::CloseHandle(event);
            ((*(*client_ptr).lpVtbl).Release)(client_ptr);
            return None;
        }

        let mut cap_ptr: *mut win32::IAudioCaptureClient = ptr::null_mut();
        let hr = ((*(*client_ptr).lpVtbl).GetService)(
            client_ptr,
            &win32::IID_IAUDIO_CAPTURE_CLIENT,
            (&mut cap_ptr as *mut *mut win32::IAudioCaptureClient).cast(),
        );
        if hr < 0 || cap_ptr.is_null() {
            win32::CloseHandle(event);
            ((*(*client_ptr).lpVtbl).Release)(client_ptr);
            return None;
        }

        if ((*(*client_ptr).lpVtbl).Start)(client_ptr) < 0 {
            ((*(*cap_ptr).lpVtbl).Release)(cap_ptr);
            win32::CloseHandle(event);
            ((*(*client_ptr).lpVtbl).Release)(client_ptr);
            return None;
        }

        Some(Self {
            client: client_ptr,
            capture: cap_ptr,
            event,
            hw_sr,
            hw_ch,
            hw_bits,
            role_name,
        })
    }
}

#[cfg(target_os = "windows")]
impl Drop for WasapiCaptureSession {
    fn drop(&mut self) {
        // SAFETY: All COM interfaces and the Win32 event handle were created in `open_default`
        // and belong exclusively to this session.
        unsafe {
            let _ = ((*(*self.client).lpVtbl).Stop)(self.client);
            let _ = ((*(*self.client).lpVtbl).Reset)(self.client);
            ((*(*self.capture).lpVtbl).Release)(self.capture);
            win32::CloseHandle(self.event);
            ((*(*self.client).lpVtbl).Release)(self.client);
        }
    }
}

/// Pause before a lost capture device is opened again.
#[cfg(any(target_os = "windows", test))]
const REOPEN_INTERVAL: Duration = Duration::from_secs(1);

/// Pause after a capture session that ran for `lived`, so a device that opens but fails right away
/// is not reopened in a tight loop.
#[cfg(any(target_os = "windows", test))]
fn reopen_delay(lived: Duration) -> Duration {
    if lived < REOPEN_INTERVAL { REOPEN_INTERVAL } else { Duration::ZERO }
}

/// Sleeps for `pause` or until `stop_flag` is set.
#[cfg(any(target_os = "windows", test))]
fn sleep_unless_stopped(pause: Duration, stop_flag: &AtomicBool) {
    let until = Instant::now() + pause;
    while Instant::now() < until && !stop_flag.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(40));
    }
}

#[cfg(target_os = "windows")]
/// Official `Skydive.exe`-aligned WASAPI Shared-Mode 48 kHz Microphone Capture (`IAudioClient` + `IAudioCaptureClient`).
/// Captures hardware-native `48,000 Hz` IEEE float32 (or Kaiser-sinc resampled `48,000 Hz` float32 via `AudioDG`),
/// preserving full `0–20 kHz` sibilant bandwidth without legacy 1995 `wdmaud.drv` `WAVE_MAPPER` muffling.
fn try_run_wasapi_capture(
    rtc: Arc<RtcPeer>,
    mic_enabled: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    recorder: Option<Arc<SessionRecorder>>,
    observation: Arc<MicObservation>,
) -> bool {
    const STALL_TIMEOUT: Duration = Duration::from_secs(2);

    // SAFETY: COM is initialized for the lifetime of this capture thread and matched by `CoUninitialize`.
    unsafe {
        let hr_co = win32::CoInitializeEx(ptr::null_mut(), win32::COINIT_MULTITHREADED);
        let need_uninit = hr_co == 0 || hr_co == 1;

        let mut ever_opened = false;
        let mut reported_retry = false;
        let mut fifo: Vec<i16> = Vec::with_capacity(CHUNK_SAMPLES * 4);
        let mut agc_gain = 1.0f32;
        let mut prev_in = 0.0f32;
        let mut smoothed = 0.0f32;
        let mut pushed_frames: u64 = 0;

        while !stop_flag.load(Ordering::Relaxed) {
            let Some(session) = WasapiCaptureSession::open_default() else {
                if !ever_opened {
                    if need_uninit {
                        win32::CoUninitialize();
                    }
                    return false;
                }
                if !reported_retry {
                    reported_retry = true;
                    logx::warn(
                        "AUDIO",
                        "WASAPI microphone unavailable after device change; retrying in the background",
                    );
                }
                smoothed = 0.0;
                mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
                sleep_unless_stopped(REOPEN_INTERVAL, &stop_flag);
                continue;
            };

            ever_opened = true;
            reported_retry = false;
            fifo.clear();
            logx::info(
                "AUDIO",
                &format!(
                    "WASAPI shared-mode capture active (role={}, hw={}Hz/{}ch/{}bit -> 48kHz float32 -> 960 PCM16 / 20ms)",
                    session.role_name, session.hw_sr, session.hw_ch, session.hw_bits
                ),
            );

            let opened = Instant::now();
            let mut last_packet = opened;
            while !stop_flag.load(Ordering::Relaxed) {
                win32::WaitForSingleObject(session.event, 35);
                let mut pkt_frames: u32 = 0;
                let mut reopen_reason: Option<String> = None;

                loop {
                    let hr_next = ((*(*session.capture).lpVtbl).GetNextPacketSize)(
                        session.capture,
                        &mut pkt_frames,
                    );
                    if hr_next < 0 {
                        reopen_reason = Some(format!(
                            "WASAPI capture device invalidated (GetNextPacketSize hr=0x{:08x}); reopening default input device",
                            hr_next as u32
                        ));
                        break;
                    }
                    if pkt_frames == 0 {
                        break;
                    }

                    let mut data_ptr: *mut u8 = ptr::null_mut();
                    let mut num_frames: u32 = 0;
                    let mut buf_flags: u32 = 0;
                    let hr_b = ((*(*session.capture).lpVtbl).GetBuffer)(
                        session.capture,
                        &mut data_ptr,
                        &mut num_frames,
                        &mut buf_flags,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    );
                    if hr_b < 0 {
                        reopen_reason = Some(format!(
                            "WASAPI capture buffer error (GetBuffer hr=0x{:08x}); reopening default input device",
                            hr_b as u32
                        ));
                        break;
                    }

                    let n = num_frames as usize;
                    if n > 0 {
                        last_packet = Instant::now();
                        if (buf_flags & win32::AUDCLNT_BUFFERFLAGS_SILENT) != 0
                            || data_ptr.is_null()
                        {
                            fifo.extend(std::iter::repeat_n(0i16, n));
                        } else {
                            let floats = std::slice::from_raw_parts(data_ptr.cast::<f32>(), n);
                            for &fv in floats {
                                let s = (fv.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                                fifo.push(s);
                            }
                        }
                    }

                    let hr_r =
                        ((*(*session.capture).lpVtbl).ReleaseBuffer)(session.capture, num_frames);
                    if hr_r < 0 {
                        reopen_reason = Some(format!(
                            "WASAPI capture release error (ReleaseBuffer hr=0x{:08x}); reopening default input device",
                            hr_r as u32
                        ));
                        break;
                    }
                }

                while fifo.len() >= CHUNK_SAMPLES {
                    let mut chunk: [i16; CHUNK_SAMPLES] = [0i16; CHUNK_SAMPLES];
                    chunk.copy_from_slice(&fifo[..CHUNK_SAMPLES]);
                    fifo.drain(..CHUNK_SAMPLES);
                    observation.captured_20ms_frames.fetch_add(1, Ordering::Relaxed);

                    if mic_enabled.load(Ordering::Relaxed) {
                        condition_mic_pcm16_48k(&mut chunk, &mut agc_gain, &mut prev_in);
                        let rms = compute_rms_norm(&chunk);
                        observation.enabled(rms);
                        smoothed = smoothed * 0.65 + rms * 0.35;
                        mic_level.store(smoothed.to_bits(), Ordering::Relaxed);
                        if let Some(ref rec) = recorder {
                            rec.record_audio_pcm(&chunk, false, rms);
                        }
                        let ready = rtc.audio_ready();
                        let queued = ready && rtc.push_audio_pcm16_48k_mono(&chunk);
                        observation.queue_result(ready, queued);
                        if queued {
                            pushed_frames += 1;
                            if pushed_frames == 1 {
                                logx::info(
                                    "AUDIO",
                                    "First 20ms WASAPI 48kHz audio frame (960 samples) queued to WebRTC",
                                );
                            }
                        }
                    } else {
                        observation.muted_20ms_frames.fetch_add(1, Ordering::Relaxed);
                        let silent = [0i16; CHUNK_SAMPLES];
                        if let Some(ref rec) = recorder {
                            rec.record_audio_pcm(&silent, true, 0.0);
                        }
                        smoothed *= 0.8;
                        mic_level.store(smoothed.to_bits(), Ordering::Relaxed);
                    }
                }

                if let Some(reason) = reopen_reason {
                    logx::warn("AUDIO", &reason);
                    break;
                }
                if last_packet.elapsed() >= STALL_TIMEOUT {
                    logx::warn(
                        "AUDIO",
                        "WASAPI microphone stalled; reopening the default input device",
                    );
                    break;
                }
            }
            drop(session);
            smoothed = 0.0;
            mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
            sleep_unless_stopped(reopen_delay(opened.elapsed()), &stop_flag);
        }

        mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
        if need_uninit {
            win32::CoUninitialize();
        }
        logx::info(
            "AUDIO",
            &format!(
                "WASAPI microphone capture stopped (queued {} x 20ms frames)",
                pushed_frames
            ),
        );
        true
    }
}

#[cfg(target_os = "windows")]
fn run_wave_in(
    rtc: Arc<RtcPeer>,
    mic_enabled: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    recorder: Option<Arc<SessionRecorder>>,
    observation:Arc<MicObservation>,
) {
    unsafe {
        let event = win32::CreateEventW(ptr::null_mut(), 0, 0, ptr::null());
        if event.is_null() {
            logx::warn("AUDIO", "CreateEventW failed; mic disabled");
            return;
        }

        let fmt = win32::WAVEFORMATEX {
            wFormatTag: win32::WAVE_FORMAT_PCM,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * (CHANNELS as u32) * ((BITS_PER_SAMPLE / 8) as u32),
            nBlockAlign: CHANNELS * (BITS_PER_SAMPLE / 8),
            wBitsPerSample: BITS_PER_SAMPLE,
            cbSize: 0,
        };

        let mut hwi: win32::HWAVEIN = ptr::null_mut();
        let res = win32::waveInOpen(
            &mut hwi,
            win32::WAVE_MAPPER,
            &fmt,
            event as usize,
            0,
            win32::CALLBACK_EVENT,
        );
        if res != win32::MMSYSERR_NOERROR || hwi.is_null() {
            logx::warn(
                "AUDIO",
                &format!(
                    "No microphone available or waveInOpen failed (err={}); continuing without mic",
                    res
                ),
            );
            win32::CloseHandle(event);
            return;
        }

        // Strongly-typed i16 buffers (960 samples = 1920 bytes = 20 ms each)
        let mut bufs: Vec<Vec<i16>> = (0..NUM_BUFFERS)
            .map(|_| vec![0i16; CHUNK_SAMPLES])
            .collect();
        let mut hdrs: Vec<win32::WAVEHDR> = (0..NUM_BUFFERS)
            .map(|i| win32::WAVEHDR {
                lpData: bufs[i].as_mut_ptr().cast::<u8>(),
                dwBufferLength: CHUNK_BYTES as u32,
                dwBytesRecorded: 0,
                dwUser: i,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: ptr::null_mut(),
                reserved: 0,
            })
            .collect();

        let hdr_sz = std::mem::size_of::<win32::WAVEHDR>() as u32;
        for h in &mut hdrs {
            let _ = win32::waveInPrepareHeader(hwi, h, hdr_sz);
            let _ = win32::waveInAddBuffer(hwi, h, hdr_sz);
        }
        let _ = win32::waveInStart(hwi);
        logx::info(
            "AUDIO",
            "Microphone capture active (48kHz mono PCM16, 960 samples / 20ms FIFO ring)",
        );

        let mut smoothed = 0.0f32;
        let mut agc_gain = 1.0f32;
        let mut prev_in = 0.0f32;
        let mut next_idx: usize = 0;
        let mut pushed_frames: u64 = 0;

        while !stop_flag.load(Ordering::Relaxed) {
            win32::WaitForSingleObject(event, 40);
            // Drain strictly in FIFO ring order so buffers never get reordered on wraparound!
            let mut drained = 0usize;
            while drained < NUM_BUFFERS && (hdrs[next_idx].dwFlags & win32::WHDR_DONE) != 0 {
                let recorded = hdrs[next_idx].dwBytesRecorded as usize;
                if recorded==CHUNK_BYTES{observation.captured_20ms_frames.fetch_add(1,Ordering::Relaxed);}else{observation.partial_capture_buffers.fetch_add(1,Ordering::Relaxed);}
                if recorded == CHUNK_BYTES && mic_enabled.load(Ordering::Relaxed) {
                    let raw_slice = &mut bufs[next_idx][..CHUNK_SAMPLES];
                    condition_mic_pcm16_48k(raw_slice, &mut agc_gain, &mut prev_in);
                    let samples: &[i16] = raw_slice;
                    let rms = compute_rms_norm(samples);
                    observation.enabled(rms);
                    smoothed = smoothed * 0.65 + rms * 0.35;
                    mic_level.store(smoothed.to_bits(), Ordering::Relaxed);
                    if let Some(ref rec) = recorder {
                        rec.record_audio_pcm(samples, false, rms);
                    }
                    let ready=rtc.audio_ready();let queued=ready&&rtc.push_audio_pcm16_48k_mono(samples);observation.queue_result(ready,queued);
                    if queued {
                        pushed_frames += 1;
                        if pushed_frames == 1 {
                            logx::info(
                                "AUDIO",
                                "First 20ms audio frame (960 samples) queued to WebRTC",
                            );
                        }
                    }
                } else {
                    if recorded == CHUNK_BYTES {
                        observation.muted_20ms_frames.fetch_add(1,Ordering::Relaxed);
                        if let Some(ref rec) = recorder {
                            let samples = &bufs[next_idx][..CHUNK_SAMPLES];
                            rec.record_audio_pcm(samples, true, 0.0);
                        }
                    }
                    smoothed *= 0.8;
                    mic_level.store(smoothed.to_bits(), Ordering::Relaxed);
                }

                hdrs[next_idx].dwBytesRecorded = 0;
                hdrs[next_idx].dwFlags &= !win32::WHDR_DONE;
                if !stop_flag.load(Ordering::Relaxed) {
                    let _ = win32::waveInAddBuffer(hwi, &mut hdrs[next_idx], hdr_sz);
                }
                next_idx = (next_idx + 1) % NUM_BUFFERS;
                drained += 1;
            }
        }

        mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
        let _ = win32::waveInStop(hwi);
        let _ = win32::waveInReset(hwi);
        for h in &mut hdrs {
            let _ = win32::waveInUnprepareHeader(hwi, h, hdr_sz);
        }
        let _ = win32::waveInClose(hwi);
        win32::CloseHandle(event);
        logx::info(
            "AUDIO",
            &format!(
                "Microphone capture stopped (queued {} x 20ms frames)",
                pushed_frames
            ),
        );
    }
}

fn compute_rms_norm(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum_sq = 0.0f64;
    for &s in samples {
        let f = s as f64 / 32768.0;
        sum_sq += f * f;
    }
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    (rms * 4.5).clamp(0.0, 1.0)
}

fn compute_raw_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum_sq = 0.0f64;
    for &s in samples {
        let f = s as f64 / 32768.0;
        sum_sq += f * f;
    }
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Anti-aliased 3:1 decimation from 48 kHz mono PCM16 (`960` samples/20ms) to 16 kHz (`320` samples/20ms).
pub fn downsample_48k_to_16k(samples_48k: &[i16], out_16k: &mut Vec<i16>) {
    let n = samples_48k.len() / 3;
    out_16k.reserve(n);
    for i in 0..n {
        let b = i * 3;
        let v =
            (samples_48k[b] as i32 + 2 * (samples_48k[b + 1] as i32) + samples_48k[b + 2] as i32)
                / 4;
        out_16k.push(v.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
    }
}

/// Encode 16 kHz mono PCM16 samples into a standard 44-byte RIFF WAVE container.
pub fn encode_wav_pcm16_mono(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate * 2;
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM = 1
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono = 1
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

/// Utterance-segmented Win32 WaveIn voice listener for `custom_lora` Omni mode.
/// - Drives live `mic_level` UI ring animation at 50 Hz.
/// - Uses adaptive noise-floor tracking + 300ms pre-roll + 560ms end-of-speech hangover
///   to segment complete spoken instructions into compact 16 kHz mono WAV clips (~32 KB/s).
pub struct VoiceCommandListener {
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl VoiceCommandListener {
    pub fn start(
        mic_enabled: Arc<AtomicBool>,
        mic_level: Arc<AtomicU32>,
        speaking_now: Arc<AtomicBool>,
        utterance_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    ) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_c = stop_flag.clone();
        let handle = thread::spawn(move || {
            #[cfg(target_os = "macos")]
            run_vad_audio_queue(mic_enabled, mic_level, speaking_now, stop_c, utterance_tx);
            #[cfg(target_os = "windows")]
            run_vad_wave_in(mic_enabled, mic_level, speaking_now, stop_c, utterance_tx);
        });
        Self {
            stop_flag,
            handle: Some(handle),
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for VoiceCommandListener {
    fn drop(&mut self) {
        self.stop();
    }
}

const PRE_ROLL_CHUNKS: usize = 15; // 300 ms pre-roll so initial syllable is never clipped
const START_CONSEC_CHUNKS: usize = 4; // 80 ms sustained voice above adaptive threshold
const END_SILENCE_CHUNKS: usize = 20; // 400 ms trailing pause marks end of spoken instruction
const MIN_VOICED_CHUNKS: usize = 10; // >= 200 ms active speech (filters clicks/coughs)
const MAX_UTTERANCE_CHUNKS: usize = 275; // 5.5 s max single utterance (never hangs 10s)

/// Splits the microphone stream into spoken utterances and drives the UI level ring.
struct VoiceSegmenter {
    mic_level: Arc<AtomicU32>,
    speaking_now: Arc<AtomicBool>,
    utterance_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    smoothed_ui: f32,
    noise_floor: f32,
    speech_peak: f32,
    pre_roll: VecDeque<Vec<i16>>,
    in_speech: bool,
    consec_above: usize,
    silence_run: usize,
    voiced_chunks: usize,
    total_chunks: usize,
    speech_pcm_16k: Vec<i16>,
}

impl VoiceSegmenter {
    fn new(
        mic_level: Arc<AtomicU32>,
        speaking_now: Arc<AtomicBool>,
        utterance_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    ) -> Self {
        Self {
            mic_level,
            speaking_now,
            utterance_tx,
            smoothed_ui: 0.0,
            noise_floor: 0.012,
            speech_peak: 0.0,
            pre_roll: VecDeque::with_capacity(PRE_ROLL_CHUNKS + 1),
            in_speech: false,
            consec_above: 0,
            silence_run: 0,
            voiced_chunks: 0,
            total_chunks: 0,
            speech_pcm_16k: Vec::new(),
        }
    }

    /// Feeds one 20 ms chunk recorded while the mic is enabled.
    fn push(&mut self, samples_48k: &[i16]) {
        let ui_rms = compute_rms_norm(samples_48k);
        self.smoothed_ui = self.smoothed_ui * 0.65 + ui_rms * 0.35;
        self.mic_level.store(self.smoothed_ui.to_bits(), Ordering::Relaxed);

        let raw_rms = compute_raw_rms(samples_48k);
        let mut chunk_16k = Vec::with_capacity(CHUNK_SAMPLES / 3);
        downsample_48k_to_16k(samples_48k, &mut chunk_16k);

        let start_thresh = (self.noise_floor * 2.6).max(0.022);

        if !self.in_speech {
            if raw_rms > start_thresh {
                self.consec_above += 1;
            } else {
                self.consec_above = 0;
                self.noise_floor = (self.noise_floor * 0.95 + raw_rms * 0.05).clamp(0.003, 0.045);
            }
            self.pre_roll.push_back(chunk_16k);
            while self.pre_roll.len() > PRE_ROLL_CHUNKS {
                self.pre_roll.pop_front();
            }
            if self.consec_above >= START_CONSEC_CHUNKS {
                self.in_speech = true;
                self.speaking_now.store(true, Ordering::SeqCst);
                self.speech_peak = raw_rms.clamp(0.03, 0.40);
                self.silence_run = 0;
                self.voiced_chunks = self.consec_above;
                self.total_chunks = self.pre_roll.len();
                self.speech_pcm_16k.clear();
                for c in &self.pre_roll {
                    self.speech_pcm_16k.extend_from_slice(c);
                }
                self.pre_roll.clear();
                logx::info(
                    "AUDIO",
                    &format!(
                        "Voice speech start (rms={:.4}, floor={:.4})",
                        raw_rms, self.noise_floor
                    ),
                );
            }
        } else {
            self.speech_pcm_16k.extend_from_slice(&chunk_16k);
            self.total_chunks += 1;
            self.speech_peak = self.speech_peak.max(raw_rms).min(0.45);

            // Dynamic end-of-speech threshold: adapts both to ambient floor AND >=80% drop from speaker peak!
            let keep_thresh = (self.noise_floor * 1.85).max(self.speech_peak * 0.20).max(0.015);
            if raw_rms >= keep_thresh {
                self.voiced_chunks += 1;
                self.silence_run = 0;
            } else {
                self.silence_run += 1;
                self.noise_floor = (self.noise_floor * 0.96 + raw_rms * 0.04).clamp(0.003, 0.045);
            }

            if self.silence_run >= END_SILENCE_CHUNKS || self.total_chunks >= MAX_UTTERANCE_CHUNKS
            {
                self.speaking_now.store(false, Ordering::SeqCst);
                if self.voiced_chunks >= MIN_VOICED_CHUNKS && self.speech_peak >= 0.028 {
                    let dur_s = self.speech_pcm_16k.len() as f32 / 16_000.0;
                    let wav = encode_wav_pcm16_mono(&self.speech_pcm_16k, 16_000);
                    logx::info(
                        "AUDIO",
                        &format!(
                            "Voice utterance captured ({:.2}s, {} voiced frames, peak={:.3}, {} bytes WAV)",
                            dur_s,
                            self.voiced_chunks,
                            self.speech_peak,
                            wav.len()
                        ),
                    );
                    let _ = self.utterance_tx.send(wav);
                } else {
                    logx::info(
                        "AUDIO",
                        &format!(
                            "Discarded brief/quiet transient ({} voiced frames, peak={:.3})",
                            self.voiced_chunks, self.speech_peak
                        ),
                    );
                }
                self.in_speech = false;
                self.consec_above = 0;
                self.silence_run = 0;
                self.voiced_chunks = 0;
                self.total_chunks = 0;
                self.speech_peak = 0.0;
                self.speech_pcm_16k.clear();
            }
        }
    }

    /// Mic muted: flush any partial utterance & reset UI ring
    fn muted(&mut self) {
        if self.in_speech {
            self.in_speech = false;
            self.speaking_now.store(false, Ordering::SeqCst);
            self.consec_above = 0;
            self.silence_run = 0;
            self.voiced_chunks = 0;
            self.total_chunks = 0;
            self.speech_peak = 0.0;
            self.speech_pcm_16k.clear();
        }
        self.pre_roll.clear();
        self.smoothed_ui *= 0.8;
        self.mic_level.store(self.smoothed_ui.to_bits(), Ordering::Relaxed);
    }

    fn finish(&self) {
        self.speaking_now.store(false, Ordering::SeqCst);
        self.mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(target_os = "windows")]
fn run_vad_wave_in(
    mic_enabled: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    speaking_now: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    utterance_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
) {
    unsafe {
        let event = win32::CreateEventW(ptr::null_mut(), 0, 0, ptr::null());
        if event.is_null() {
            logx::warn("AUDIO", "CreateEventW failed; LoRA voice listener disabled");
            return;
        }

        let fmt = win32::WAVEFORMATEX {
            wFormatTag: win32::WAVE_FORMAT_PCM,
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * (CHANNELS as u32) * ((BITS_PER_SAMPLE / 8) as u32),
            nBlockAlign: CHANNELS * (BITS_PER_SAMPLE / 8),
            wBitsPerSample: BITS_PER_SAMPLE,
            cbSize: 0,
        };

        let mut hwi: win32::HWAVEIN = ptr::null_mut();
        let res = win32::waveInOpen(
            &mut hwi,
            win32::WAVE_MAPPER,
            &fmt,
            event as usize,
            0,
            win32::CALLBACK_EVENT,
        );
        if res != win32::MMSYSERR_NOERROR || hwi.is_null() {
            logx::warn(
                "AUDIO",
                &format!(
                    "No microphone available or waveInOpen failed (err={}); LoRA voice disabled",
                    res
                ),
            );
            win32::CloseHandle(event);
            return;
        }

        let mut bufs: Vec<Vec<i16>> = (0..NUM_BUFFERS)
            .map(|_| vec![0i16; CHUNK_SAMPLES])
            .collect();
        let mut hdrs: Vec<win32::WAVEHDR> = (0..NUM_BUFFERS)
            .map(|i| win32::WAVEHDR {
                lpData: bufs[i].as_mut_ptr().cast::<u8>(),
                dwBufferLength: CHUNK_BYTES as u32,
                dwBytesRecorded: 0,
                dwUser: i,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: ptr::null_mut(),
                reserved: 0,
            })
            .collect();

        let hdr_sz = std::mem::size_of::<win32::WAVEHDR>() as u32;
        for h in &mut hdrs {
            let _ = win32::waveInPrepareHeader(hwi, h, hdr_sz);
            let _ = win32::waveInAddBuffer(hwi, h, hdr_sz);
        }
        let _ = win32::waveInStart(hwi);
        logx::info(
            "AUDIO",
            "LoRA VAD microphone listener active (48kHz->16kHz peak-relative VAD, 400ms end-silence)",
        );

        let mut seg = VoiceSegmenter::new(mic_level, speaking_now, utterance_tx);
        let mut next_idx: usize = 0;

        while !stop_flag.load(Ordering::Relaxed) {
            win32::WaitForSingleObject(event, 40);
            let mut drained = 0usize;
            while drained < NUM_BUFFERS && (hdrs[next_idx].dwFlags & win32::WHDR_DONE) != 0 {
                let recorded = hdrs[next_idx].dwBytesRecorded as usize;
                if recorded == CHUNK_BYTES && mic_enabled.load(Ordering::Relaxed) {
                    seg.push(&bufs[next_idx][..CHUNK_SAMPLES]);
                } else {
                    seg.muted();
                }

                hdrs[next_idx].dwBytesRecorded = 0;
                hdrs[next_idx].dwFlags &= !win32::WHDR_DONE;
                if !stop_flag.load(Ordering::Relaxed) {
                    let _ = win32::waveInAddBuffer(hwi, &mut hdrs[next_idx], hdr_sz);
                }
                next_idx = (next_idx + 1) % NUM_BUFFERS;
                drained += 1;
            }
        }

        seg.finish();
        let _ = win32::waveInStop(hwi);
        let _ = win32::waveInReset(hwi);
        for h in &mut hdrs {
            let _ = win32::waveInUnprepareHeader(hwi, h, hdr_sz);
        }
        let _ = win32::waveInClose(hwi);
        win32::CloseHandle(event);
        logx::info("AUDIO", "LoRA VAD microphone listener stopped");
    }
}

/// 48 kHz voice conditioner before Opus RTP encoding:
/// 1. Fast-attack / slow-release AGC preventing Windows Microphone Boost saturation (`rms_peak=1.0`).
/// 2. Gentle high-shelf sibilant pre-emphasis (`y[n] = x[n] + 0.28*(x[n] - x[n-1])`) restoring
///    4–8 kHz Mandarin/English consonants (`ch/sh/x/q/Edge/Chrome/标签页`) dulled by WinMM resampling.
/// 3. Smooth `tanh` soft-knee peak limiter at `-1.2 dBFS` (`28_500`).
fn condition_mic_pcm16_48k(samples: &mut [i16], agc_gain: &mut f32, prev_in: &mut f32) {
    if samples.is_empty() {
        return;
    }
    let mut peak = 0.0f32;
    let mut sum_sq = 0.0f64;
    for &s in samples.iter() {
        let f = s as f32 / 32_768.0;
        peak = peak.max(f.abs());
        sum_sq += (f as f64) * (f as f64);
    }
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;

    // Fast attack when hot/clipping; gentle boost only on active speech (`rms > 0.015`)
    let desired_gain = if peak > 0.72 {
        (0.62 / peak).clamp(0.32, 1.0)
    } else if rms > 0.015 && rms < 0.10 {
        (0.13 / rms).min(0.68 / peak.max(1e-4)).clamp(1.0, 2.2)
    } else {
        1.0
    };
    let alpha = if desired_gain < *agc_gain { 0.35 } else { 0.06 };
    *agc_gain = *agc_gain + alpha * (desired_gain - *agc_gain);

    const KNEE: f32 = 20_500.0;
    const CEIL: f32 = 28_800.0;
    const HEADROOM: f32 = CEIL - KNEE;

    let g = *agc_gain;
    for s in samples.iter_mut() {
        let x = *s as f32;
        let diff = x - *prev_in;
        *prev_in = x;
        let v = (x + 0.26 * diff) * g;
        let av = v.abs();
        let out = if av > KNEE {
            let excess = (av - KNEE) / HEADROOM;
            (KNEE + HEADROOM * excess.tanh()).copysign(v)
        } else {
            v
        };
        *s = out.round().clamp(-32_767.0, 32_767.0) as i16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_observability_capture_counts_distinguish_signal_muted_and_queue(){
        let c=MicObservation::default();c.captured_20ms_frames.fetch_add(5,Ordering::Relaxed);
        for rms in [0.0,0.006,0.020,0.100]{c.enabled(rms);}
        c.muted_20ms_frames.fetch_add(1,Ordering::Relaxed);
        c.queue_result(false,false);c.queue_result(true,false);c.queue_result(true,true);c.queue_result(true,true);
        let s=c.snapshot();assert_eq!((s.captured_20ms_frames,s.enabled_20ms_frames,s.muted_20ms_frames),(5,4,1));
        assert_eq!((s.rms_nonzero_frames,s.rms_ge_005_frames,s.rms_ge_015_frames,s.rms_milli_sum),(3,3,2,126));
        assert_eq!((s.capture_not_ready_frames,s.capture_queue_rejected_frames,s.capture_queued_frames),(1,1,2));
    }
    #[test]
    fn short_lived_capture_sessions_back_off_until_stopped() {
        assert_eq!(reopen_delay(Duration::ZERO), REOPEN_INTERVAL);
        assert_eq!(reopen_delay(Duration::from_millis(999)), REOPEN_INTERVAL);
        assert_eq!(reopen_delay(REOPEN_INTERVAL), Duration::ZERO);

        let begun = Instant::now();
        sleep_unless_stopped(Duration::from_millis(60), &AtomicBool::new(false));
        assert!(begun.elapsed() >= Duration::from_millis(60));
        let begun = Instant::now();
        sleep_unless_stopped(Duration::from_secs(30), &AtomicBool::new(true));
        assert!(begun.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn test_downsample_and_wav_header() {
        let src_48k = vec![1000i16; 960];
        let mut out_16k = Vec::new();
        downsample_48k_to_16k(&src_48k, &mut out_16k);
        assert_eq!(out_16k.len(), 320);
        assert_eq!(out_16k[0], 1000);

        let wav = encode_wav_pcm16_mono(&out_16k, 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 320 * 2);
    }
}
