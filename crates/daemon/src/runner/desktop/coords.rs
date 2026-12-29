//! Pure coordinate transforms (HiDPI/Retina logical <-> physical <-> model screenshot pixels)
//! and shared image helpers for both Isolated and Host CUA backends.

use serde_json::Value;

/// Screenshots handed to a model are shrunk to fit within this long side and total pixel budget.
pub const SHOT_SIDE: f64 = 1568.0;
pub const SHOT_PIXELS: f64 = 1_150_000.0;

/// A captured frame: 24-bit RGB (`width * height * 3` bytes) plus optional logical display
/// dimensions for Retina / HiDPI mapping.
#[derive(Clone, Debug)]
pub struct Shot {
    /// Physical capture width in pixels.
    pub width: u32,
    /// Physical capture height in pixels.
    pub height: u32,
    /// Logical input width in display points (equals `width` at 1x scale; `width / 2` on 2x Retina).
    pub logical_width: u32,
    /// Logical input height in display points.
    pub logical_height: u32,
    /// Tightly packed RGB8 pixels (`width * height * 3`).
    pub rgb: Vec<u8>,
}

impl Shot {
    pub fn from_rgb(width: u32, height: u32, rgb: Vec<u8>) -> Self {
        Self {
            width,
            height,
            logical_width: width,
            logical_height: height,
            rgb,
        }
    }

    pub fn with_logical(mut self, logical_width: u32, logical_height: u32) -> Self {
        if logical_width > 0 && logical_height > 0 {
            self.logical_width = logical_width;
            self.logical_height = logical_height;
        }
        self
    }

    /// Integer display scale factor (e.g. `2` on Retina, `1` on standard DPI).
    pub fn scale_factor(&self) -> u32 {
        if self.logical_width == 0 {
            return 1;
        }
        ((f64::from(self.width) / f64::from(self.logical_width)).round() as u32).max(1)
    }
}

/// Maps coordinates between:
/// 1. **Model screenshot pixels** (the JPEG returned by `desktop_screenshot`, possibly shrunk by
///    [`for_model`]).
/// 2. **Logical display points** (what OS input APIs like macOS `CGEvent`, `AXUIElement`, X11,
///    and Wayland logical pointer coordinates expect).
/// 3. **Physical capture pixels** (what raw screenshots and `desktop_zoom` crop from).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoordTransform {
    pub physical_width: u32,
    pub physical_height: u32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub shot_width: u32,
    pub shot_height: u32,
}

impl Default for CoordTransform {
    fn default() -> Self {
        Self::identity(1280, 800)
    }
}

impl CoordTransform {
    pub fn identity(width: u32, height: u32) -> Self {
        Self {
            physical_width: width.max(1),
            physical_height: height.max(1),
            logical_width: width.max(1),
            logical_height: height.max(1),
            shot_width: width.max(1),
            shot_height: height.max(1),
        }
    }

    pub fn from_shot(shot: &Shot, shot_width: u32, shot_height: u32) -> Self {
        Self {
            physical_width: shot.width.max(1),
            physical_height: shot.height.max(1),
            logical_width: shot.logical_width.max(1),
            logical_height: shot.logical_height.max(1),
            shot_width: shot_width.max(1),
            shot_height: shot_height.max(1),
        }
    }

    /// Map a point `(mx, my)` from the last whole-screen screenshot to logical OS input points,
    /// clamped inside `[0, logical_size - 1]`.
    pub fn model_to_logical(&self, mx: f64, my: f64) -> (f64, f64) {
        let sx = f64::from(self.logical_width) / f64::from(self.shot_width.max(1));
        let sy = f64::from(self.logical_height) / f64::from(self.shot_height.max(1));
        let lx = (mx * sx).clamp(0.0, f64::from(self.logical_width.saturating_sub(1)));
        let ly = (my * sy).clamp(0.0, f64::from(self.logical_height.saturating_sub(1)));
        (lx, ly)
    }

    /// Map a region `[x, y, w, h]` from the last whole-screen screenshot to physical capture pixels
    /// for cropping (`desktop_screenshot { region }` / `desktop_zoom`).
    pub fn model_to_physical_rect(&self, r: (u32, u32, u32, u32)) -> (u32, u32, u32, u32) {
        let sx = f64::from(self.physical_width) / f64::from(self.shot_width.max(1));
        let sy = f64::from(self.physical_height) / f64::from(self.shot_height.max(1));
        let x = ((f64::from(r.0) * sx).round() as u32).min(self.physical_width.saturating_sub(1));
        let y = ((f64::from(r.1) * sy).round() as u32).min(self.physical_height.saturating_sub(1));
        let w = ((f64::from(r.2) * sx).round() as u32)
            .max(1)
            .min(self.physical_width.saturating_sub(x).max(1));
        let h = ((f64::from(r.3) * sy).round() as u32)
            .max(1)
            .min(self.physical_height.saturating_sub(y).max(1));
        (x, y, w, h)
    }

    /// Map a logical window rectangle `(x, y, w, h)` to physical capture pixels.
    pub fn logical_to_physical_rect(&self, x: i32, y: i32, w: i32, h: i32) -> (u32, u32, u32, u32) {
        let sx = f64::from(self.physical_width) / f64::from(self.logical_width.max(1));
        let sy = f64::from(self.physical_height) / f64::from(self.logical_height.max(1));
        let px =
            ((f64::from(x.max(0)) * sx).round() as u32).min(self.physical_width.saturating_sub(1));
        let py =
            ((f64::from(y.max(0)) * sy).round() as u32).min(self.physical_height.saturating_sub(1));
        let pw = ((f64::from(w.max(1)) * sx).round() as u32)
            .max(1)
            .min(self.physical_width.saturating_sub(px).max(1));
        let ph = ((f64::from(h.max(1)) * sy).round() as u32)
            .max(1)
            .min(self.physical_height.saturating_sub(py).max(1));
        (px, py, pw, ph)
    }

    /// Ratio of logical display size to physical capture size (e.g. 0.5 on 2x Retina).
    pub fn display_scale(&self) -> f64 {
        f64::from(self.physical_width) / f64::from(self.logical_width.max(1))
    }
}

/// Parse `[x, y, width, height]` from tool args.
pub fn region_of(args: &Value, k: &str) -> anyhow::Result<Option<(u32, u32, u32, u32)>> {
    let Some(a) = args[k].as_array() else {
        return Ok(None);
    };
    let v: Vec<i64> = a.iter().filter_map(Value::as_i64).collect();
    anyhow::ensure!(
        v.len() == 4 && v[2] > 0 && v[3] > 0,
        "{k} is [x, y, width, height]"
    );
    Ok(Some((
        v[0].max(0) as u32,
        v[1].max(0) as u32,
        v[2] as u32,
        v[3] as u32,
    )))
}

/// Cut `r` out of a screenshot (clipped to image bounds).
pub fn crop_rgb(s: &Shot, r: (u32, u32, u32, u32)) -> anyhow::Result<image::RgbImage> {
    let img = image::RgbImage::from_raw(s.width, s.height, s.rgb.clone())
        .ok_or_else(|| anyhow::anyhow!("a broken screenshot"))?;
    let (x, y) = (r.0.min(s.width), r.1.min(s.height));
    let (w, h) = (r.2.min(s.width - x), r.3.min(s.height - y));
    anyhow::ensure!(w > 0 && h > 0, "that region is outside the screen");
    Ok(image::imageops::crop_imm(&img, x, y, w, h).to_image())
}

/// Shrink `img` to fit model vision limits; returns `(image, shrink_factor)`.
pub fn for_model(img: image::RgbImage) -> (image::RgbImage, f64) {
    let (w, h) = (f64::from(img.width()), f64::from(img.height()));
    let f = (SHOT_SIDE / w.max(h))
        .min((SHOT_PIXELS / (w * h)).sqrt())
        .min(1.0);
    if f >= 1.0 {
        return (img, 1.0);
    }
    let (nw, nh) = (
        (w * f).round().max(1.0) as u32,
        (h * f).round().max(1.0) as u32,
    );
    let small = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
    (small, f)
}

/// Encode an RGB image as JPEG at `quality` (1..=100).
pub fn encode_jpeg(img: &image::RgbImage, quality: u8) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::with_capacity((img.width() * img.height() / 6) as usize);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

/// Decode encoded PNG/JPEG/WebP image bytes into a [`Shot`].
pub fn decode_shot(bytes: &[u8]) -> anyhow::Result<Shot> {
    let dyn_img = image::load_from_memory(bytes)?;
    let rgb = dyn_img.to_rgb8();
    let (w, h) = rgb.dimensions();
    Ok(Shot::from_rgb(w, h, rgb.into_raw()))
}

/// Zoom a cropped region up to standard screenshot dimensions (max 4x).
pub fn zoom_image(img: &image::RgbImage) -> (image::RgbImage, f64) {
    let f = (1280.0 / f64::from(img.width().max(1)))
        .min(800.0 / f64::from(img.height().max(1)))
        .clamp(1.0, 4.0);
    let nw = (f64::from(img.width()) * f).round().max(1.0) as u32;
    let nh = (f64::from(img.height()) * f).round().max(1.0) as u32;
    let out = image::imageops::resize(img, nw, nh, image::imageops::FilterType::CatmullRom);
    (out, f)
}

/// Disposable temporary image path deleted automatically on drop (avoids pulling `tempfile` into
/// non-dev daemon dependencies).
pub struct TempImagePath(std::path::PathBuf);

impl TempImagePath {
    pub fn png() -> Self {
        let name = format!(
            "turnout-cua-{}-{:016x}.png",
            std::process::id(),
            rand::random::<u64>()
        );
        Self(std::env::temp_dir().join(name))
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempImagePath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retina_and_downscale_coordinates_map_accurately() {
        // 14-inch MacBook Pro Retina: 3024x1964 physical (2x), 1512x982 logical.
        let shot = Shot {
            width: 3024,
            height: 1964,
            logical_width: 1512,
            logical_height: 982,
            rgb: vec![],
        };
        assert_eq!(shot.scale_factor(), 2);
        // After for_model: ~1330x864.
        let t = CoordTransform::from_shot(&shot, 1330, 864);
        // Center of model screenshot must map to exact center of logical screen.
        let (lx, ly) = t.model_to_logical(665.0, 432.0);
        assert!((lx - 756.0).abs() < 0.5, "got lx={lx}");
        assert!((ly - 491.0).abs() < 0.5, "got ly={ly}");

        // Model region maps cleanly to physical pixels for zooming/cropping.
        let pr = t.model_to_physical_rect((665, 432, 100, 100));
        assert!((pr.0 as i32 - 1512).abs() <= 2);
        assert!((pr.1 as i32 - 982).abs() <= 2);
        assert!(pr.2 > 220 && pr.3 > 220);

        // Logical window rect doubles to physical pixels on 2x Retina.
        let wr = t.logical_to_physical_rect(100, 50, 400, 300);
        assert_eq!(wr, (200, 100, 800, 600));
    }

    #[test]
    fn identity_transform_clamps_out_of_bounds() {
        let t = CoordTransform::identity(1280, 800);
        assert_eq!(t.model_to_logical(-10.0, 9999.0), (0.0, 799.0));
        assert_eq!(t.model_to_logical(640.0, 400.0), (640.0, 400.0));
    }

    #[test]
    fn jpeg_encode_and_decode_roundtrip() {
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([120, 180, 240]));
        let bytes = encode_jpeg(&img, 80).unwrap();
        let shot = decode_shot(&bytes).unwrap();
        assert_eq!((shot.width, shot.height), (64, 48));
        assert_eq!(shot.rgb.len(), 64 * 48 * 3);
    }
}
