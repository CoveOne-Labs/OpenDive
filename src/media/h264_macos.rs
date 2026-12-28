//! In-process VideoToolbox H.264 encoder with the same `Encoder` API as `opendive-mf-h264-review`,
//! so `CapturePipeline` drives either one. Every input yields exactly one Annex-B access unit.

#![allow(non_upper_case_globals)]

use crate::platform::macos::{cf_dict, cf_i64, kCFBooleanFalse, kCFBooleanTrue, CFTypeRef, Cf};
use std::ffi::c_void;
use std::sync::Mutex;

type OsStatus = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

impl CMTime {
    const INVALID: Self = Self { value: 0, timescale: 0, flags: 0, epoch: 0 };
    fn new(value: i64, timescale: i32) -> Self {
        Self { value, timescale, flags: 1, epoch: 0 }
    }
}

const FOURCC_H264: u32 = u32::from_be_bytes(*b"avc1");
/// Bi-planar 4:2:0, video range (NV12).
const PIXEL_FORMAT_420V: u32 = u32::from_be_bytes(*b"420v");
const FRAME_DROPPED: u32 = 1 << 1;

type OutputCallback =
    extern "C" fn(*mut c_void, *mut c_void, OsStatus, u32, CFTypeRef);

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTCompressionPropertyKey_RealTime: CFTypeRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFTypeRef;
    static kVTProfileLevel_H264_Baseline_AutoLevel: CFTypeRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFTypeRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFTypeRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFTypeRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFTypeRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFTypeRef;
    fn VTCompressionSessionCreate(
        allocator: CFTypeRef,
        width: i32,
        height: i32,
        codec: u32,
        encoder_spec: CFTypeRef,
        source_attrs: CFTypeRef,
        data_allocator: CFTypeRef,
        callback: OutputCallback,
        refcon: *mut c_void,
        out: *mut CFTypeRef,
    ) -> OsStatus;
    fn VTSessionSetProperty(session: CFTypeRef, key: CFTypeRef, value: CFTypeRef) -> OsStatus;
    fn VTCompressionSessionPrepareToEncodeFrames(session: CFTypeRef) -> OsStatus;
    fn VTCompressionSessionEncodeFrame(
        session: CFTypeRef,
        image: CFTypeRef,
        pts: CMTime,
        duration: CMTime,
        frame_props: CFTypeRef,
        frame_refcon: *mut c_void,
        info: *mut u32,
    ) -> OsStatus;
    fn VTCompressionSessionCompleteFrames(session: CFTypeRef, until: CMTime) -> OsStatus;
    fn VTCompressionSessionInvalidate(session: CFTypeRef);
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetFormatDescription(sample: CFTypeRef) -> CFTypeRef;
    fn CMSampleBufferGetDataBuffer(sample: CFTypeRef) -> CFTypeRef;
    fn CMBlockBufferGetDataLength(block: CFTypeRef) -> usize;
    fn CMBlockBufferCopyDataBytes(
        block: CFTypeRef,
        offset: usize,
        len: usize,
        dst: *mut c_void,
    ) -> OsStatus;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        desc: CFTypeRef,
        index: usize,
        data: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_header_len: *mut i32,
    ) -> OsStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferIOSurfacePropertiesKey: CFTypeRef;
    static kCVImageBufferYCbCrMatrixKey: CFTypeRef;
    static kCVImageBufferYCbCrMatrix_ITU_R_601_4: CFTypeRef;
    fn CVPixelBufferCreate(
        allocator: CFTypeRef,
        width: usize,
        height: usize,
        format: u32,
        attrs: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(buf: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buf: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddressOfPlane(buf: CFTypeRef, plane: usize) -> *mut u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(buf: CFTypeRef, plane: usize) -> usize;
    fn CVBufferSetAttachment(buf: CFTypeRef, key: CFTypeRef, value: CFTypeRef, mode: u32);
}

pub struct Frame {
    pub annexb: Vec<u8>,
    pub key: bool,
}

/// Filled by the VideoToolbox callback, which has returned once `CompleteFrames` does.
type Slot = Mutex<Vec<Result<Frame, String>>>;

pub struct Encoder {
    session: Cf,
    pixels: Cf,
    slot: Box<Slot>,
    w: usize,
    h: usize,
    fps: u32,
    frame: i64,
}

fn check(status: OsStatus, stage: &str) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("{stage}:{status}")) }
}

impl Encoder {
    pub fn default_bitrate(w: usize, h: usize, fps: u32) -> u32 {
        (w.saturating_mul(h).saturating_mul(fps as usize).saturating_mul(20) / 100)
            .clamp(800_000, 4_000_000) as u32
    }

    pub fn new_with_bitrate(w: usize, h: usize, fps: u32, bitrate: u32) -> Result<Self, String> {
        if !(200_000..=4_000_000).contains(&bitrate) {
            return Err("encoder_bitrate_bound".into());
        }
        if w < 16 || h < 16 || w > 1920 || h > 1080 || w % 2 != 0 || h % 2 != 0
            || !(1..=30).contains(&fps)
        {
            return Err("encoder_shape".into());
        }
        let slot: Box<Slot> = Box::default();
        unsafe {
            let surface = cf_dict(&[]);
            let attrs = cf_dict(&[(kCVPixelBufferIOSurfacePropertiesKey, surface.as_ptr())]);
            let mut raw = std::ptr::null();
            check(
                CVPixelBufferCreate(std::ptr::null(), w, h, PIXEL_FORMAT_420V, attrs.as_ptr(), &mut raw),
                "pixel_buffer",
            )?;
            let pixels = Cf::own(raw).ok_or("pixel_buffer")?;
            // `fill_nv12` writes BT.601, the matrix decoders assume when a stream names none.
            CVBufferSetAttachment(
                raw,
                kCVImageBufferYCbCrMatrixKey,
                kCVImageBufferYCbCrMatrix_ITU_R_601_4,
                1,
            );

            let mut raw = std::ptr::null();
            check(
                VTCompressionSessionCreate(
                    std::ptr::null(),
                    w as i32,
                    h as i32,
                    FOURCC_H264,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    on_encoded,
                    (&*slot as *const Slot).cast_mut().cast(),
                    &mut raw,
                ),
                "vt_session",
            )?;
            // From here on Drop invalidates the session on every error path.
            let session = Cf::own(raw).ok_or("vt_session")?;
            let enc = Self { session, pixels, slot, w, h, fps, frame: 0 };
            let set = |key, value, stage: &str| {
                check(VTSessionSetProperty(enc.session.as_ptr(), key, value), stage)
            };
            set(
                kVTCompressionPropertyKey_ProfileLevel,
                kVTProfileLevel_H264_Baseline_AutoLevel,
                "vt_profile",
            )?;
            set(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse, "vt_no_bframes")?;
            set(
                kVTCompressionPropertyKey_AverageBitRate,
                cf_i64(bitrate as i64).as_ptr(),
                "vt_bitrate",
            )?;
            set(
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                cf_i64((fps * 2).clamp(4, 30) as i64).as_ptr(),
                "vt_gop",
            )?;
            // Hints only: an encoder that lacks them still honours the contract.
            let _ = set(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue, "vt_realtime");
            let _ = set(
                kVTCompressionPropertyKey_ExpectedFrameRate,
                cf_i64(fps as i64).as_ptr(),
                "vt_fps",
            );
            check(VTCompressionSessionPrepareToEncodeFrames(enc.session.as_ptr()), "vt_prepare")?;
            Ok(enc)
        }
    }

    /// `bgr` is a top-down BGR24 image with rows padded to four bytes.
    pub fn encode(&mut self, bgr: &[u8], force: bool) -> Result<Frame, String> {
        self.fill_nv12(bgr)?;
        let pts = CMTime::new(self.frame, self.fps as i32);
        self.frame += 1;
        let props = force
            .then(|| unsafe { cf_dict(&[(kVTEncodeFrameOptionKey_ForceKeyFrame, kCFBooleanTrue)]) });
        let mut info = 0u32;
        unsafe {
            check(
                VTCompressionSessionEncodeFrame(
                    self.session.as_ptr(),
                    self.pixels.as_ptr(),
                    pts,
                    CMTime::new(1, self.fps as i32),
                    props.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                    std::ptr::null_mut(),
                    &mut info,
                ),
                "vt_encode",
            )?;
            check(
                VTCompressionSessionCompleteFrames(self.session.as_ptr(), CMTime::INVALID),
                "vt_complete",
            )?;
        }
        let mut out = std::mem::take(&mut *self.slot.lock().map_err(|_| "vt_slot")?);
        if out.len() != 1 {
            return Err(format!("vt_output_count:{}", out.len()));
        }
        let frame = out.remove(0)?;
        if force && !frame.key {
            return Err("forced_idr_missing".into());
        }
        Ok(frame)
    }

    fn fill_nv12(&mut self, bgr: &[u8]) -> Result<(), String> {
        let (w, h) = (self.w, self.h);
        let stride = (w * 3).div_ceil(4) * 4;
        if bgr.len() != stride * h {
            return Err("frame_shape".into());
        }
        let buf = self.pixels.as_ptr();
        unsafe {
            check(CVPixelBufferLockBaseAddress(buf, 0), "pixel_lock")?;
            let (y_base, uv_base) =
                (CVPixelBufferGetBaseAddressOfPlane(buf, 0), CVPixelBufferGetBaseAddressOfPlane(buf, 1));
            let (y_pitch, uv_pitch) =
                (CVPixelBufferGetBytesPerRowOfPlane(buf, 0), CVPixelBufferGetBytesPerRowOfPlane(buf, 1));
            let ok = !y_base.is_null() && !uv_base.is_null() && y_pitch >= w && uv_pitch >= w;
            if ok {
                bgr_nv12(
                    bgr,
                    stride,
                    w,
                    h,
                    std::slice::from_raw_parts_mut(y_base, y_pitch * (h - 1) + w),
                    y_pitch,
                    std::slice::from_raw_parts_mut(uv_base, uv_pitch * (h / 2 - 1) + w),
                    uv_pitch,
                );
            }
            check(CVPixelBufferUnlockBaseAddress(buf, 0), "pixel_unlock")?;
            if ok { Ok(()) } else { Err("pixel_planes".into()) }
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // No callback can run after this returns, so `slot` may be freed.
        unsafe { VTCompressionSessionInvalidate(self.session.as_ptr()) }
    }
}

/// BT.601 limited range, the same integer conversion as the Media Foundation encoder.
#[allow(clippy::too_many_arguments)]
fn bgr_nv12(
    bgr: &[u8],
    stride: usize,
    w: usize,
    h: usize,
    y_out: &mut [u8],
    y_pitch: usize,
    uv_out: &mut [u8],
    uv_pitch: usize,
) {
    for y in (0..h).step_by(2) {
        let rows = [&bgr[y * stride..][..w * 3], &bgr[(y + 1) * stride..][..w * 3]];
        for x in (0..w).step_by(2) {
            let (mut rr, mut gg, mut bb) = (0i32, 0i32, 0i32);
            for (dy, row) in rows.iter().enumerate() {
                for dx in 0..2 {
                    let p = &row[(x + dx) * 3..][..3];
                    let (b, g, r) = (p[0] as i32, p[1] as i32, p[2] as i32);
                    rr += r;
                    gg += g;
                    bb += b;
                    y_out[(y + dy) * y_pitch + x + dx] =
                        (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                }
            }
            let (r, g, b) = ((rr + 2) / 4, (gg + 2) / 4, (bb + 2) / 4);
            let uv = y / 2 * uv_pitch + x;
            uv_out[uv] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            uv_out[uv + 1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
        }
    }
}

extern "C" fn on_encoded(
    refcon: *mut c_void,
    _frame: *mut c_void,
    status: OsStatus,
    info: u32,
    sample: CFTypeRef,
) {
    let slot = unsafe { &*(refcon as *const Slot) };
    let frame = if status != 0 {
        Err(format!("vt_output:{status}"))
    } else if info & FRAME_DROPPED != 0 || sample.is_null() {
        Err("vt_frame_dropped".to_string())
    } else {
        unsafe { read_sample(sample) }
    };
    if let Ok(mut g) = slot.lock() {
        g.push(frame);
    }
}

unsafe fn read_sample(sample: CFTypeRef) -> Result<Frame, String> {
    let desc = CMSampleBufferGetFormatDescription(sample);
    let block = CMSampleBufferGetDataBuffer(sample);
    if desc.is_null() || block.is_null() {
        return Err("vt_sample".into());
    }
    let mut avcc = vec![0u8; CMBlockBufferGetDataLength(block)];
    check(
        CMBlockBufferCopyDataBytes(block, 0, avcc.len(), avcc.as_mut_ptr().cast()),
        "vt_sample_bytes",
    )?;

    let (mut count, mut len_size) = (0usize, 0i32);
    let mut sets = Vec::new();
    let mut i = 0;
    loop {
        let (mut p, mut n) = (std::ptr::null(), 0usize);
        check(
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                desc, i, &mut p, &mut n, &mut count, &mut len_size,
            ),
            "vt_parameter_sets",
        )?;
        sets.push(std::slice::from_raw_parts(p, n).to_vec());
        i += 1;
        if i >= count {
            break;
        }
    }
    avcc_to_annexb(&avcc, len_size as usize, &sets)
}

/// Keeps only slices, and puts the parameter sets in front of an IDR. The RTP packetizer rejects
/// the SEI units VideoToolbox adds.
fn avcc_to_annexb(avcc: &[u8], len_size: usize, sets: &[Vec<u8>]) -> Result<Frame, String> {
    if !(1..=4).contains(&len_size) {
        return Err("avcc_length_size".into());
    }
    let mut slices = Vec::new();
    let mut rest = avcc;
    while !rest.is_empty() {
        if rest.len() < len_size {
            return Err("avcc_truncated".into());
        }
        let (head, tail) = rest.split_at(len_size);
        let n = head.iter().fold(0usize, |a, b| a << 8 | *b as usize);
        if n == 0 || n > tail.len() {
            return Err("avcc_length".into());
        }
        let (nal, tail) = tail.split_at(n);
        if matches!(nal[0] & 31, 1 | 5) {
            slices.push(nal);
        }
        rest = tail;
    }
    if slices.is_empty() {
        return Err("missing_vcl".into());
    }
    let key = slices.iter().any(|n| n[0] & 31 == 5);
    let mut annexb = Vec::with_capacity(avcc.len() + 64);
    let headers = if key { sets } else { &[] };
    for nal in headers.iter().map(Vec::as_slice).chain(slices) {
        annexb.extend_from_slice(&[0, 0, 0, 1]);
        annexb.extend_from_slice(nal);
    }
    Ok(Frame { annexb, key })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::capture::split_sps_pps_and_slice;

    #[test]
    fn nv12_black_white_and_padded_rows() {
        for (v, y) in [(0u8, 16u8), (255, 235)] {
            let (mut luma, mut chroma) = ([0u8; 6], [0u8; 4]);
            bgr_nv12(&[v; 16], 8, 2, 2, &mut luma, 4, &mut chroma, 4);
            assert_eq!(luma, [y, y, 0, 0, y, y]);
            assert_eq!(chroma, [128, 128, 0, 0]);
        }
    }

    #[test]
    fn annexb_drops_sei_and_prefixes_idr() {
        let sets = [vec![0x67, 1], vec![0x68, 2]];
        let idr = [0, 0, 0, 2, 0x06, 9, 0, 0, 0, 2, 0x65, 7];
        let f = avcc_to_annexb(&idr, 4, &sets).unwrap();
        assert!(f.key);
        assert_eq!(f.annexb, [0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 7]);
        let p = avcc_to_annexb(&[0, 0, 0, 2, 0x41, 7], 4, &sets).unwrap();
        assert!(!p.key);
        assert_eq!(p.annexb, [0, 0, 0, 1, 0x41, 7]);
        assert!(avcc_to_annexb(&[0, 0, 0, 9, 0x41], 4, &sets).is_err());
        assert!(avcc_to_annexb(&[0, 0, 0, 2, 0x06, 9], 4, &sets).is_err());
    }

    #[test]
    fn real_encoder_emits_one_unit_per_frame() {
        let (w, h) = (1280usize, 720usize);
        let mut enc = Encoder::new_with_bitrate(w, h, 8, Encoder::default_bitrate(w, h, 8)).unwrap();
        let stride = (w * 3).div_ceil(4) * 4;
        let mut bgr = vec![0u8; stride * h];
        let mut noise = 1u32;
        for i in 0..40 {
            // Noise is the worst case for rate control and must not make the encoder skip a frame.
            for b in bgr.iter_mut() {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *b = (noise >> 24) as u8;
            }
            let force = i == 0 || i == 17;
            let f = enc.encode(&bgr, force).unwrap();
            assert!(!force || f.key);
            let (hdr, body, key) = split_sps_pps_and_slice(&f.annexb);
            assert_eq!(key, f.key);
            assert_eq!(hdr.is_empty(), !key);
            assert!(!body.is_empty());
        }
        assert!(enc.encode(&bgr[1..], false).is_err());
    }
}
