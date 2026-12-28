//! AudioQueue microphone capture and playback. The queue converts from whatever the device runs at,
//! so callers always see 48 kHz mono PCM16.

use super::*;
use crate::platform::macos::{microphone_permission, CFTypeRef, MicPermission};
use std::ffi::c_void;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

type OsStatus = i32;
type AudioQueueRef = *mut c_void;

#[repr(C)]
struct StreamFormat {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

impl StreamFormat {
    fn pcm16_mono(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate as f64,
            format_id: u32::from_be_bytes(*b"lpcm"),
            format_flags: 1 << 2 | 1 << 3, // signed integer, packed
            bytes_per_packet: 2,
            frames_per_packet: 1,
            bytes_per_frame: 2,
            channels: 1,
            bits: 16,
            reserved: 0,
        }
    }
}

#[repr(C)]
struct AudioQueueBuffer {
    capacity: u32,
    data: *mut c_void,
    byte_size: u32,
    user: *mut c_void,
    packet_capacity: u32,
    packets: *mut c_void,
    packet_count: u32,
}

type InputCallback = extern "C" fn(
    *mut c_void,
    AudioQueueRef,
    *mut AudioQueueBuffer,
    *const c_void,
    u32,
    *const c_void,
);
type OutputCallback = extern "C" fn(*mut c_void, AudioQueueRef, *mut AudioQueueBuffer);

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioQueueNewInput(
        format: *const StreamFormat,
        callback: InputCallback,
        user: *mut c_void,
        run_loop: CFTypeRef,
        mode: CFTypeRef,
        flags: u32,
        out: *mut AudioQueueRef,
    ) -> OsStatus;
    fn AudioQueueNewOutput(
        format: *const StreamFormat,
        callback: OutputCallback,
        user: *mut c_void,
        run_loop: CFTypeRef,
        mode: CFTypeRef,
        flags: u32,
        out: *mut AudioQueueRef,
    ) -> OsStatus;
    fn AudioQueueAllocateBuffer(
        queue: AudioQueueRef,
        size: u32,
        out: *mut *mut AudioQueueBuffer,
    ) -> OsStatus;
    fn AudioQueueEnqueueBuffer(
        queue: AudioQueueRef,
        buffer: *mut AudioQueueBuffer,
        packets: u32,
        descs: *const c_void,
    ) -> OsStatus;
    fn AudioQueueStart(queue: AudioQueueRef, at: *const c_void) -> OsStatus;
    fn AudioQueueStop(queue: AudioQueueRef, immediate: u8) -> OsStatus;
    fn AudioQueueDispose(queue: AudioQueueRef, immediate: u8) -> OsStatus;
}

/// Stops and frees the queue. The synchronous dispose also waits for a running callback.
struct Queue(AudioQueueRef);

impl Drop for Queue {
    fn drop(&mut self) {
        unsafe {
            AudioQueueStop(self.0, 1);
            AudioQueueDispose(self.0, 1);
        }
    }
}

struct InputQueue {
    rx: Receiver<Vec<i16>>,
    fifo: Vec<i16>,
    // Declared before `_tx`, which the callback reads until the queue is disposed.
    _queue: Queue,
    _tx: Box<SyncSender<Vec<i16>>>,
}

extern "C" fn on_input(
    user: *mut c_void,
    queue: AudioQueueRef,
    buffer: *mut AudioQueueBuffer,
    _time: *const c_void,
    _packets: u32,
    _descs: *const c_void,
) {
    unsafe {
        let b = &*buffer;
        if !b.data.is_null() && b.byte_size >= 2 {
            let samples = std::slice::from_raw_parts(b.data.cast::<i16>(), b.byte_size as usize / 2);
            // Never block the audio thread: a stalled consumer loses audio instead.
            let _ = (*(user as *const SyncSender<Vec<i16>>)).try_send(samples.to_vec());
        }
        // Fails once the queue is stopping, which is the end of this buffer's life.
        AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null());
    }
}

impl InputQueue {
    fn open() -> Result<Self, OsStatus> {
        let (tx, rx) = sync_channel(64);
        let tx = Box::new(tx);
        let format = StreamFormat::pcm16_mono(SAMPLE_RATE);
        let mut raw = std::ptr::null_mut();
        let check = |s: OsStatus| if s == 0 { Ok(()) } else { Err(s) };
        unsafe {
            check(AudioQueueNewInput(
                &format,
                on_input,
                (&*tx as *const SyncSender<Vec<i16>>).cast_mut().cast(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                &mut raw,
            ))?;
            let queue = Queue(raw);
            for _ in 0..NUM_BUFFERS {
                let mut buffer = std::ptr::null_mut();
                check(AudioQueueAllocateBuffer(raw, CHUNK_SAMPLES as u32 * 2, &mut buffer))?;
                check(AudioQueueEnqueueBuffer(raw, buffer, 0, std::ptr::null()))?;
            }
            check(AudioQueueStart(raw, std::ptr::null()))?;
            Ok(Self { rx, fifo: Vec::with_capacity(CHUNK_SAMPLES * 4), _queue: queue, _tx: tx })
        }
    }

    /// Waits up to 40 ms and moves whatever arrived into the FIFO.
    fn fill(&mut self) -> bool {
        match self.rx.recv_timeout(Duration::from_millis(40)) {
            Ok(v) => self.fifo.extend_from_slice(&v),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return false,
        }
        while let Ok(v) = self.rx.try_recv() {
            self.fifo.extend_from_slice(&v);
        }
        true
    }
}

/// Runs `on_chunk` for every 20 ms of audio until `stop_flag` is set.
fn capture_loop(stop_flag: &AtomicBool, mut on_chunk: impl FnMut(&mut [i16])) {
    const STALL: Duration = Duration::from_secs(2);
    if microphone_permission() == MicPermission::Denied {
        logx::warn(
            "AUDIO",
            "Microphone permission denied (System Settings > Privacy & Security > Microphone); macOS delivers silence",
        );
    }
    let mut reported = false;
    while !stop_flag.load(Ordering::Relaxed) {
        let mut input = match InputQueue::open() {
            Ok(v) => v,
            Err(status) => {
                if !reported {
                    reported = true;
                    logx::warn(
                        "AUDIO",
                        &format!("No microphone available (AudioQueue status={status}); retrying in the background"),
                    );
                }
                let until = Instant::now() + STALL;
                while Instant::now() < until && !stop_flag.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(40));
                }
                continue;
            }
        };
        reported = false;
        logx::info("AUDIO", "AudioQueue capture active (48kHz mono PCM16, 960 samples / 20ms)");
        let mut last = Instant::now();
        while !stop_flag.load(Ordering::Relaxed) {
            if input.fill() {
                last = Instant::now();
            } else if last.elapsed() >= STALL {
                // The input device went away; a new queue binds to the current default device.
                logx::warn("AUDIO", "Microphone stalled; reopening the default input device");
                break;
            }
            let whole = input.fifo.len() / CHUNK_SAMPLES * CHUNK_SAMPLES;
            for chunk in input.fifo[..whole].chunks_exact_mut(CHUNK_SAMPLES) {
                on_chunk(chunk);
            }
            input.fifo.drain(..whole);
        }
    }
}

pub(super) fn run_audio_queue_capture(
    rtc: Arc<RtcPeer>,
    mic_enabled: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    recorder: Option<Arc<SessionRecorder>>,
    observation: Arc<MicObservation>,
) {
    let mut agc_gain = 1.0f32;
    let mut prev_in = 0.0f32;
    let mut smoothed = 0.0f32;
    let mut pushed_frames: u64 = 0;
    capture_loop(&stop_flag, |chunk| {
        observation.captured_20ms_frames.fetch_add(1, Ordering::Relaxed);
        if mic_enabled.load(Ordering::Relaxed) {
            condition_mic_pcm16_48k(chunk, &mut agc_gain, &mut prev_in);
            let rms = compute_rms_norm(chunk);
            observation.enabled(rms);
            smoothed = smoothed * 0.65 + rms * 0.35;
            if let Some(ref rec) = recorder {
                rec.record_audio_pcm(chunk, false, rms);
            }
            let ready = rtc.audio_ready();
            let queued = ready && rtc.push_audio_pcm16_48k_mono(chunk);
            observation.queue_result(ready, queued);
            if queued {
                pushed_frames += 1;
                if pushed_frames == 1 {
                    logx::info("AUDIO", "First 20ms audio frame (960 samples) queued to WebRTC");
                }
            }
        } else {
            observation.muted_20ms_frames.fetch_add(1, Ordering::Relaxed);
            if let Some(ref rec) = recorder {
                rec.record_audio_pcm(&[0i16; CHUNK_SAMPLES], true, 0.0);
            }
            smoothed *= 0.8;
        }
        mic_level.store(smoothed.to_bits(), Ordering::Relaxed);
    });
    mic_level.store(0.0f32.to_bits(), Ordering::Relaxed);
    logx::info(
        "AUDIO",
        &format!("Microphone capture stopped (queued {pushed_frames} x 20ms frames)"),
    );
}

pub(super) fn run_vad_audio_queue(
    mic_enabled: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    speaking_now: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    utterance_tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
) {
    let mut seg = VoiceSegmenter::new(mic_level, speaking_now, utterance_tx);
    capture_loop(&stop_flag, |chunk| {
        if mic_enabled.load(Ordering::Relaxed) {
            seg.push(chunk);
        } else {
            seg.muted();
        }
    });
    seg.finish();
    logx::info("AUDIO", "LoRA VAD microphone listener stopped");
}

extern "C" fn on_output(_user: *mut c_void, _queue: AudioQueueRef, _buffer: *mut AudioQueueBuffer) {}

/// Plays a canonical 44-byte-header mono PCM16 WAV on the default output, blocking until it ends.
pub fn play_wav_pcm16_mono(wav: &[u8]) -> Result<(), String> {
    if wav.len() <= 44 || &wav[..4] != b"RIFF" || &wav[36..40] != b"data" {
        return Err("unsupported WAV".into());
    }
    let rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
    let pcm = &wav[44..];
    let pcm = &pcm[..pcm.len() & !1];
    if !(8_000..=192_000).contains(&rate) {
        return Err("unsupported sample rate".into());
    }
    let check = |s: OsStatus, stage: &str| if s == 0 { Ok(()) } else { Err(format!("{stage}:{s}")) };
    let format = StreamFormat::pcm16_mono(rate);
    unsafe {
        let mut raw = std::ptr::null_mut();
        check(
            AudioQueueNewOutput(
                &format,
                on_output,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                &mut raw,
            ),
            "audio_output",
        )?;
        let _queue = Queue(raw);
        let mut buffer = std::ptr::null_mut();
        check(AudioQueueAllocateBuffer(raw, pcm.len() as u32, &mut buffer), "audio_buffer")?;
        std::ptr::copy_nonoverlapping(pcm.as_ptr(), (*buffer).data.cast::<u8>(), pcm.len());
        (*buffer).byte_size = pcm.len() as u32;
        check(AudioQueueEnqueueBuffer(raw, buffer, 0, std::ptr::null()), "audio_enqueue")?;
        check(AudioQueueStart(raw, std::ptr::null()), "audio_start")?;
        // Extra time covers the device's own latency, so the tail is not cut off.
        thread::sleep(Duration::from_secs_f64(pcm.len() as f64 / 2.0 / rate as f64 + 0.25));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_wav_is_rejected() {
        assert!(play_wav_pcm16_mono(b"RIFF").is_err());
        assert!(play_wav_pcm16_mono(&encode_wav_pcm16_mono(&[0; 16], 1)).is_err());
    }

    #[test]
    #[ignore = "uses the microphone and speaker; needs Microphone permission"]
    fn devices_run_in_real_time() {
        play_wav_pcm16_mono(&encode_wav_pcm16_mono(&[0; 4800], SAMPLE_RATE)).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stopper = stop.clone();
        let timer = thread::spawn(move || {
            thread::sleep(Duration::from_secs(2));
            stopper.store(true, Ordering::Relaxed);
        });
        let (mut chunks, mut peak) = (0, 0);
        capture_loop(&stop, |c| {
            assert_eq!(c.len(), CHUNK_SAMPLES);
            chunks += 1;
            peak = peak.max(c.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0));
        });
        timer.join().unwrap();
        println!("chunks={chunks} peak={peak}");
        // 100 chunks in two seconds, less the time the device takes to start.
        assert!((50..=105).contains(&chunks));
    }
}
