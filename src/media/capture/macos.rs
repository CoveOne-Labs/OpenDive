//! CoreGraphics screen/window capturer behind the same `Capturer` API as the GDI one.

use super::{draw_cursor_arrow, ScreenGeometry};
use crate::media::source_roi::Region;
use crate::platform::macos::{
    self, cf_dict, cf_f64, cfstr, CGMainDisplayID, CGPoint, CGRect, CGSize, CFTypeRef, Cf, HWND,
};
use std::ffi::c_void;

/// `kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little`: bytes are B, G, R, unused.
const BGRX: u32 = 6 | 2 << 12;
const INTERPOLATION_NONE: i32 = 1;
const INTERPOLATION_MEDIUM: i32 = 4;
const WINDOW_LIST_INCLUDING_WINDOW: u32 = 1 << 3;
const WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING: u32 = 1;
const WINDOW_IMAGE_BEST_RESOLUTION: u32 = 1 << 3;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static CGRectNull: CGRect;
    fn CGDisplayCreateImage(display: u32) -> CFTypeRef;
    fn CGWindowListCreateImage(bounds: CGRect, option: u32, window: u32, image: u32) -> CFTypeRef;
    fn CGImageGetWidth(image: CFTypeRef) -> usize;
    fn CGImageGetHeight(image: CFTypeRef) -> usize;
    fn CGColorSpaceCreateWithName(name: CFTypeRef) -> CFTypeRef;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits: usize,
        stride: usize,
        space: CFTypeRef,
        info: u32,
    ) -> CFTypeRef;
    fn CGContextSetInterpolationQuality(ctx: CFTypeRef, quality: i32);
    fn CGContextDrawImage(ctx: CFTypeRef, rect: CGRect, image: CFTypeRef);
    fn CGBitmapContextCreateImage(ctx: CFTypeRef) -> CFTypeRef;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    static kCGImageDestinationLossyCompressionQuality: CFTypeRef;
    fn CGImageDestinationCreateWithData(data: CFTypeRef, kind: CFTypeRef, count: usize, options: CFTypeRef) -> CFTypeRef;
    fn CGImageDestinationAddImage(dest: CFTypeRef, image: CFTypeRef, props: CFTypeRef);
    fn CGImageDestinationFinalize(dest: CFTypeRef) -> bool;
    fn CFDataCreateMutable(allocator: CFTypeRef, capacity: isize) -> CFTypeRef;
    fn CFDataGetLength(data: CFTypeRef) -> isize;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
}

pub fn primary_monitor_geometry() -> ScreenGeometry {
    let (w, h) = macos::primary_size();
    ScreenGeometry { origin_x: 0, origin_y: 0, width: w.max(1), height: h.max(1) }
}

/// Bitmap context over its own BGRX pixels.
struct Canvas {
    ctx: Cf,
    px: Box<[u8]>,
    w: usize,
    h: usize,
}

impl Canvas {
    fn new(w: i32, h: i32, space: &Cf, quality: i32) -> Result<Self, String> {
        if w <= 0 || h <= 0 {
            return Err("empty capture size".into());
        }
        let (w, h) = (w as usize, h as usize);
        let mut px = vec![0u8; w * h * 4].into_boxed_slice();
        let ctx = Cf::own(unsafe {
            CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, space.as_ptr(), BGRX)
        })
        .ok_or("CGBitmapContextCreate failed")?;
        unsafe { CGContextSetInterpolationQuality(ctx.as_ptr(), quality) };
        Ok(Self { ctx, px, w, h })
    }

    /// Draws `image` scaled to `size`, with the top-left of the canvas at `offset` inside it.
    fn draw(&mut self, image: &Cf, offset: (i32, i32), size: (i32, i32)) {
        // CoreGraphics places the origin at the bottom-left.
        let y = self.h as f64 + offset.1 as f64 - size.1 as f64;
        let rect = CGRect {
            origin: CGPoint { x: -offset.0 as f64, y },
            size: CGSize { width: size.0 as f64, height: size.1 as f64 },
        };
        unsafe { CGContextDrawImage(self.ctx.as_ptr(), rect, image.as_ptr()) }
    }

    fn write_bgr24(&self, out: &mut [u8]) {
        let stride = (self.w * 3).div_ceil(4) * 4;
        for (src, dst) in self.px.chunks_exact(self.w * 4).zip(out.chunks_exact_mut(stride)) {
            for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(3)) {
                d.copy_from_slice(&s[..3]);
            }
        }
    }
}

/// JPEG through ImageIO, for the HTTP backend that uploads single frames.
pub(super) fn encode_jpeg(bgr: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let stride = (w * 3).div_ceil(4) * 4;
    if w == 0 || h == 0 || bgr.len() != stride * h {
        return None;
    }
    let space = Cf::own(unsafe { CGColorSpaceCreateWithName(cfstr("kCGColorSpaceSRGB").as_ptr()) })?;
    let mut canvas = Canvas::new(w as i32, h as i32, &space, INTERPOLATION_NONE).ok()?;
    for (src, dst) in bgr.chunks_exact(stride).zip(canvas.px.chunks_exact_mut(w * 4)) {
        for (s, d) in src.chunks_exact(3).zip(dst.chunks_exact_mut(4)) {
            d[..3].copy_from_slice(s);
        }
    }
    unsafe {
        let image = Cf::own(CGBitmapContextCreateImage(canvas.ctx.as_ptr()))?;
        let data = Cf::own(CFDataCreateMutable(std::ptr::null(), 0))?;
        let kind = cfstr("public.jpeg");
        let dest = Cf::own(CGImageDestinationCreateWithData(data.as_ptr(), kind.as_ptr(), 1, std::ptr::null()))?;
        let quality = cf_f64(0.8);
        let props = cf_dict(&[(kCGImageDestinationLossyCompressionQuality, quality.as_ptr())]);
        CGImageDestinationAddImage(dest.as_ptr(), image.as_ptr(), props.as_ptr());
        if !CGImageDestinationFinalize(dest.as_ptr()) {
            return None;
        }
        let len = CFDataGetLength(data.as_ptr()) as usize;
        Some(std::slice::from_raw_parts(CFDataGetBytePtr(data.as_ptr()), len).to_vec())
    }
}

pub(super) struct Capturer {
    src_origin: (i32, i32),
    src: (i32, i32),
    dst: (i32, i32),
    target_hwnd: Option<HWND>,
    space: Cf,
    canvas: Canvas,
    stride: usize,
    buf: Vec<u8>,
}

impl Capturer {
    pub(super) fn new(
        src_origin_x: i32,
        src_origin_y: i32,
        src_w: i32,
        src_h: i32,
        dst_w: i32,
        dst_h: i32,
        target_hwnd: Option<HWND>,
    ) -> Result<Self, String> {
        // Without the permission macOS hands out pictures of the bare wallpaper instead of failing.
        if !macos::screen_recording_granted() {
            return Err("Screen Recording permission missing (System Settings > Privacy & Security > Screen & System Audio Recording)".into());
        }
        if src_w <= 0 || src_h <= 0 {
            return Err("empty capture source".into());
        }
        let space = Cf::own(unsafe { CGColorSpaceCreateWithName(cfstr("kCGColorSpaceSRGB").as_ptr()) })
            .ok_or("sRGB color space unavailable")?;
        let quality =
            if (src_w, src_h) == (dst_w, dst_h) { INTERPOLATION_NONE } else { INTERPOLATION_MEDIUM };
        let canvas = Canvas::new(dst_w, dst_h, &space, quality)?;
        let stride = (dst_w as usize * 3).div_ceil(4) * 4;
        Ok(Self {
            src_origin: (src_origin_x, src_origin_y),
            src: (src_w, src_h),
            dst: (dst_w, dst_h),
            target_hwnd,
            space,
            canvas,
            stride,
            buf: vec![0u8; stride * dst_h as usize],
        })
    }

    pub(super) fn grab_bgr24(
        &mut self,
        cursor_override: Option<(i32, i32)>,
    ) -> Result<(&[u8], Option<(i32, i32)>), String> {
        let (b, c, _) = self.grab_bgr24_with_roi(cursor_override, None)?;
        Ok((b, c))
    }

    /// One image of the source, in the display's own pixels.
    fn snapshot(&self) -> Result<Cf, String> {
        let image = unsafe {
            match self.target_hwnd {
                Some(h) => CGWindowListCreateImage(
                    CGRectNull,
                    WINDOW_LIST_INCLUDING_WINDOW,
                    h as usize as u32,
                    WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING | WINDOW_IMAGE_BEST_RESOLUTION,
                ),
                None => CGDisplayCreateImage(CGMainDisplayID()),
            }
        };
        let image = Cf::own(image).ok_or("screen capture failed")?;
        let size = unsafe { (CGImageGetWidth(image.as_ptr()), CGImageGetHeight(image.as_ptr())) };
        // A window that is gone or minimized yields a 1x1 image.
        if size.0 <= 1 || size.1 <= 1 {
            return Err("captured image is empty".into());
        }
        let need = (self.src_origin.0 + self.src.0, self.src_origin.1 + self.src.1);
        if self.target_hwnd.is_none() && ((size.0 as i32) < need.0 || (size.1 as i32) < need.1) {
            return Err("display size changed".into());
        }
        Ok(image)
    }

    // The ordinary picture and the native crop are both drawn from one snapshot.
    pub(super) fn grab_bgr24_with_roi(
        &mut self,
        cursor_override: Option<(i32, i32)>,
        region: Option<Region>,
    ) -> Result<(&[u8], Option<(i32, i32)>, Option<Vec<u8>>), String> {
        let image = self.snapshot()?;
        // The whole image in source pixels: a window image covers exactly the source.
        let (origin, full) = if self.target_hwnd.is_some() {
            ((0, 0), self.src)
        } else {
            let p = image.as_ptr();
            (self.src_origin, unsafe { (CGImageGetWidth(p) as i32, CGImageGetHeight(p) as i32) })
        };
        let scale = |v: i32, axis: (i32, i32)| (v as f64 * axis.1 as f64 / axis.0 as f64).round() as i32;
        let (sx, sy) = ((self.src.0, self.dst.0), (self.src.1, self.dst.1));
        self.canvas.draw(
            &image,
            (scale(origin.0, sx), scale(origin.1, sy)),
            (scale(full.0, sx), scale(full.1, sy)),
        );
        self.canvas.write_bgr24(&mut self.buf);
        let native = region.and_then(|r| self.native_crop(&image, r, origin, full).ok());

        let (cx, cy) = cursor_override
            .or_else(|| {
                let p = macos::cursor_pos()?;
                Some((
                    scale(p.0 - self.src_origin.0, sx),
                    scale(p.1 - self.src_origin.1, sy),
                ))
            })
            .unwrap_or((-1, -1));
        let inside = cx >= 0 && cx < self.dst.0 && cy >= 0 && cy < self.dst.1;
        if inside {
            draw_cursor_arrow(&mut self.buf, self.stride, self.dst.0, self.dst.1, cx, cy);
        }
        Ok((&self.buf, inside.then_some((cx, cy)), native))
    }

    fn native_crop(
        &self,
        image: &Cf,
        r: Region,
        origin: (i32, i32),
        full: (i32, i32),
    ) -> Result<Vec<u8>, String> {
        if r.x < 0
            || r.y < 0
            || r.width <= 0
            || r.height <= 0
            || r.width > 128
            || r.height > 128
            || r.x.checked_add(r.width).is_none_or(|x| x > self.src.0)
            || r.y.checked_add(r.height).is_none_or(|y| y > self.src.1)
        {
            return Err("native ROI bounds".into());
        }
        let mut crop = Canvas::new(r.width, r.height, &self.space, INTERPOLATION_NONE)?;
        crop.draw(image, (origin.0 + r.x, origin.1 + r.y), full);
        let mut out = vec![0u8; (crop.w * 3).div_ceil(4) * 4 * crop.h];
        crop.write_bgr24(&mut out);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(space: &Cf, w: usize, h: usize) -> Canvas {
        let mut c = Canvas::new(w as i32, h as i32, space, INTERPOLATION_NONE).unwrap();
        for y in 0..h {
            for x in 0..w {
                c.px[(y * w + x) * 4..][..4].copy_from_slice(&[x as u8, y as u8, 200, 255]);
            }
        }
        c
    }

    #[test]
    fn drawing_is_top_down_and_crops_at_native_pixels() {
        let space =
            Cf::own(unsafe { CGColorSpaceCreateWithName(cfstr("kCGColorSpaceSRGB").as_ptr()) }).unwrap();
        let src = gradient(&space, 100, 60);
        let image = Cf::own(unsafe { CGBitmapContextCreateImage(src.ctx.as_ptr()) }).unwrap();
        let mut crop = Canvas::new(7, 5, &space, INTERPOLATION_NONE).unwrap();
        crop.draw(&image, (30, 20), (100, 60));
        let mut out = vec![0u8; 24 * 5];
        crop.write_bgr24(&mut out);
        assert_eq!(out[..3], [30, 20, 200]);
        assert_eq!(out[24 * 4 + 6 * 3..][..3], [36, 24, 200]);
        assert_eq!(out[21..24], [0, 0, 0], "row padding stays clear");
    }

    #[test]
    fn jpeg_is_encoded() {
        let jpeg = encode_jpeg(&vec![90u8; 24 * 5], 7, 5).unwrap();
        assert_eq!(jpeg[..3], [0xFF, 0xD8, 0xFF]);
        assert!(encode_jpeg(&[0; 3], 7, 5).is_none());
    }

    #[test]
    fn live_display_capture() {
        if !macos::screen_recording_granted() {
            return;
        }
        let g = primary_monitor_geometry();
        let mut c = Capturer::new(0, 0, g.width, g.height, 1280, 720, None).unwrap();
        let roi = Region { x: g.width - 9, y: g.height - 11, width: 9, height: 11 };
        let (frame, cursor, crop) = c.grab_bgr24_with_roi(Some((5, 5)), Some(roi)).unwrap();
        assert_eq!((frame.len(), cursor), (1280 * 720 * 3, Some((5, 5))));
        assert_eq!(crop.unwrap().len(), 28 * 11);
    }
}
