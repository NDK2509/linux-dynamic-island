use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use image::imageops::FilterType;
use image::GenericImageView;
use tokio::sync::mpsc;
use tracing::{debug, warn};
use url::Url;

const ART_TARGET_SIZE: u32 = 128;
const ART_CACHE_CAPACITY: usize = 16;
const ART_CHANNEL_CAPACITY: usize = 16;
const HTTP_TIMEOUT: Duration = Duration::from_secs(3);
const HTTP_MAX_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_ACCENT_RGB: (f64, f64, f64) = (0.22, 0.74, 0.97);

#[derive(Debug, Clone)]
pub struct DecodedArt {
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub argb32: Vec<u8>,
    pub accent_rgb: (f64, f64, f64),
}

#[derive(Debug, Clone)]
pub struct ArtLoaded {
    pub url: String,
    pub art: Option<Arc<DecodedArt>>,
}

#[derive(Debug, Clone)]
pub struct ArtHandle {
    tx: mpsc::Sender<String>,
}

impl ArtHandle {
    /// Enqueues an artwork URL for asynchronous fetch and decoding without blocking.
    pub fn request(&self, url: String) {
        if url.is_empty() {
            return;
        }
        if let Err(err) = self.tx.try_send(url) {
            debug!(error = %err, "art request channel full or closed; dropping request");
        }
    }
}

struct LruArtCache {
    capacity: usize,
    order: VecDeque<String>,
    entries: HashMap<String, Option<Arc<DecodedArt>>>,
}

impl LruArtCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::with_capacity(capacity.max(1)),
            entries: HashMap::with_capacity(capacity.max(1)),
        }
    }

    fn get(&mut self, key: &str) -> Option<Option<Arc<DecodedArt>>> {
        let value = self.entries.get(key)?.clone();
        self.touch(key);
        Some(value)
    }

    fn insert(&mut self, key: String, value: Option<Arc<DecodedArt>>) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), value);
            self.touch(&key);
            return;
        }
        while self.entries.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            if let Some(k) = self.order.remove(pos) {
                self.order.push_back(k);
            }
        }
    }
}

pub struct ArtService;

impl ArtService {
    /// Spawns the background artwork worker on the current Tokio runtime.
    pub fn spawn<F>(enable_http_art: bool, on_loaded: F) -> ArtHandle
    where
        F: Fn(ArtLoaded) + Send + Sync + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<String>(ART_CHANNEL_CAPACITY);

        tokio::spawn(async move {
            let mut cache = LruArtCache::new(ART_CACHE_CAPACITY);
            let mut client: Option<reqwest::Client> = None;
            while let Some(url) = rx.recv().await {
                if let Some(cached) = cache.get(&url) {
                    on_loaded(ArtLoaded { url, art: cached });
                    continue;
                }

                let loaded = fetch_and_decode(&url, enable_http_art, &mut client).await;
                let arc_art = loaded.map(Arc::new);
                cache.insert(url.clone(), arc_art.clone());
                on_loaded(ArtLoaded { url, art: arc_art });
            }
        });

        ArtHandle { tx }
    }
}

async fn fetch_and_decode(
    raw_url: &str,
    enable_http_art: bool,
    client_slot: &mut Option<reqwest::Client>,
) -> Option<DecodedArt> {
    let bytes = if let Some(path) = parse_local_path(raw_url) {
        match tokio::fs::read(&path).await {
            Ok(data) => {
                if data.len() > HTTP_MAX_BYTES * 4 {
                    warn!(path = %path.display(), "local artwork file exceeds size cap");
                    return None;
                }
                data
            }
            Err(err) => {
                debug!(path = %path.display(), error = %err, "failed to read local artwork");
                return None;
            }
        }
    } else if enable_http_art && (raw_url.starts_with("http://") || raw_url.starts_with("https://"))
    {
        if client_slot.is_none() {
            *client_slot = reqwest::Client::builder()
                .timeout(HTTP_TIMEOUT)
                .user_agent("kali-dynamic-island/0.1")
                .build()
                .ok();
        }
        let client = client_slot.as_ref()?;
        fetch_http_bytes(client, raw_url).await?
    } else {
        return None;
    };

    match tokio::task::spawn_blocking(move || decode_and_process_bytes(&bytes)).await {
        Ok(res) => res,
        Err(err) => {
            warn!(error = %err, "artwork decode worker panicked");
            None
        }
    }
}

async fn fetch_http_bytes(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let mut resp = match client.get(url).send().await {
        Ok(r) => r,
        Err(err) => {
            debug!(url, error = %err, "http artwork request failed");
            return None;
        }
    };

    if !resp.status().is_success() {
        debug!(url, status = %resp.status(), "http artwork returned non-success status");
        return None;
    }

    if let Some(len) = resp.content_length() {
        if len > HTTP_MAX_BYTES as u64 {
            warn!(
                url,
                content_length = len,
                "http artwork exceeds 4 MiB limit"
            );
            return None;
        }
    }

    let mut out = Vec::with_capacity(64 * 1024);
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if out.len().saturating_add(chunk.len()) > HTTP_MAX_BYTES {
                    warn!(url, "http artwork stream exceeded 4 MiB limit");
                    return None;
                }
                out.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(err) => {
                debug!(url, error = %err, "error reading http artwork body");
                return None;
            }
        }
    }
    Some(out)
}

/// Parses a `file://` URL (including percent-encoded characters) or plain absolute path.
pub fn parse_local_path(raw: &str) -> Option<PathBuf> {
    if raw.starts_with("file://") {
        let parsed = Url::parse(raw).ok()?;
        parsed.to_file_path().ok()
    } else if raw.starts_with('/') {
        Some(PathBuf::from(raw))
    } else {
        None
    }
}

/// Decodes encoded image bytes, center-crops and resizes to 128x128, converts to Cairo
/// premultiplied ARGB32, and extracts the HSV-weighted dominant accent color.
pub fn decode_and_process_bytes(bytes: &[u8]) -> Option<DecodedArt> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }

    let side = w.min(h);
    let crop_x = (w - side) / 2;
    let crop_y = (h - side) / 2;
    let cropped = img.crop_imm(crop_x, crop_y, side, side);
    let resized = cropped.resize_exact(ART_TARGET_SIZE, ART_TARGET_SIZE, FilterType::Triangle);
    let rgba_img = resized.to_rgba8();
    let rgba = rgba_img.as_raw();

    let accent_rgb = extract_accent_rgb(rgba);
    let argb32 = rgba_to_premultiplied_argb32(rgba, ART_TARGET_SIZE, ART_TARGET_SIZE);

    let width = ART_TARGET_SIZE as i32;
    let height = ART_TARGET_SIZE as i32;
    let stride = width * 4;

    Some(DecodedArt {
        width,
        height,
        stride,
        argb32,
        accent_rgb,
    })
}

/// Converts packed RGBA8 pixels into native-endian premultiplied Cairo `Format::ARgb32`.
pub fn rgba_to_premultiplied_argb32(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    let len = rgba.len().min(expected);
    let mut out = Vec::with_capacity(len);

    for px in rgba[..len].as_chunks::<4>().0 {
        let r = px[0] as u16;
        let g = px[1] as u16;
        let b = px[2] as u16;
        let a = px[3] as u16;

        let pr = ((r * a + 127) / 255) as u32;
        let pg = ((g * a + 127) / 255) as u32;
        let pb = ((b * a + 127) / 255) as u32;
        let pa = a as u32;

        let word = (pa << 24) | (pr << 16) | (pg << 8) | pb;
        out.extend_from_slice(&word.to_ne_bytes());
    }
    out
}

/// Extracts an HSV-weighted dominant accent color `(r, g, b)` in `0.0..=1.0`.
pub fn extract_accent_rgb(rgba: &[u8]) -> (f64, f64, f64) {
    const HUE_BINS: usize = 24;
    let mut bin_weights = [0.0_f64; HUE_BINS];
    let mut bin_rgb_sum = [(0.0_f64, 0.0_f64, 0.0_f64); HUE_BINS];

    for px in rgba.as_chunks::<4>().0 {
        let a = px[3] as f64 / 255.0;
        if a < 0.25 {
            continue;
        }
        let r = px[0] as f64 / 255.0;
        let g = px[1] as f64 / 255.0;
        let b = px[2] as f64 / 255.0;

        let (h, s, v) = rgb_to_hsv(r, g, b);
        if s < 0.16 || v < 0.14 || v > 0.98 && s < 0.25 {
            continue;
        }

        let weight = a * (s * s) * (0.35 + 0.65 * v);
        let bin = ((h / 360.0) * HUE_BINS as f64).floor() as usize % HUE_BINS;
        bin_weights[bin] += weight;
        bin_rgb_sum[bin].0 += r * weight;
        bin_rgb_sum[bin].1 += g * weight;
        bin_rgb_sum[bin].2 += b * weight;
    }

    let mut best_bin = None;
    let mut best_weight = 0.0;
    for (idx, &w) in bin_weights.iter().enumerate() {
        if w > best_weight {
            best_weight = w;
            best_bin = Some(idx);
        }
    }

    let Some(idx) = best_bin else {
        return DEFAULT_ACCENT_RGB;
    };
    if best_weight <= 1e-6 {
        return DEFAULT_ACCENT_RGB;
    }

    let avg_r = (bin_rgb_sum[idx].0 / best_weight).clamp(0.0, 1.0);
    let avg_g = (bin_rgb_sum[idx].1 / best_weight).clamp(0.0, 1.0);
    let avg_b = (bin_rgb_sum[idx].2 / best_weight).clamp(0.0, 1.0);

    let (h, s, v) = rgb_to_hsv(avg_r, avg_g, avg_b);
    hsv_to_rgb(h, s.clamp(0.55, 0.92), v.clamp(0.62, 0.96))
}

fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let h = if delta <= 1e-9 {
        0.0
    } else if (max - r).abs() <= 1e-9 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-9 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };

    let s = if max <= 1e-9 { 0.0 } else { delta / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match (h / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    #[test]
    fn percent_decoded_file_url_is_parsed() {
        let p = parse_local_path("file:///tmp/my%20album%20cover.png").expect("valid file url");
        assert_eq!(p, PathBuf::from("/tmp/my album cover.png"));
        assert!(parse_local_path("https://example.com/art.png").is_none());
    }

    #[test]
    fn premultiplied_argb32_matches_native_word_layout() {
        // One pixel: R=200, G=100, B=50, A=128
        let rgba = [200_u8, 100, 50, 128];
        let argb = rgba_to_premultiplied_argb32(&rgba, 1, 1);
        assert_eq!(argb.len(), 4);

        let word = u32::from_ne_bytes([argb[0], argb[1], argb[2], argb[3]]);
        let a = (word >> 24) & 0xFF;
        let r = (word >> 16) & 0xFF;
        let g = (word >> 8) & 0xFF;
        let b = word & 0xFF;

        assert_eq!(a, 128);
        assert_eq!(r, 100);
        assert_eq!(g, 50);
        assert_eq!(b, 25);
    }

    #[test]
    fn decode_and_extract_dominant_accent() {
        let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(32, 16);
        for (x, _y, px) in img.enumerate_pixels_mut() {
            if x < 24 {
                *px = Rgba([20, 180, 240, 255]); // vivid cyan-blue
            } else {
                *px = Rgba([10, 10, 10, 255]); // near black
            }
        }
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .expect("encode png");

        let decoded = decode_and_process_bytes(&png_bytes).expect("decode png");
        assert_eq!(decoded.width, 128);
        assert_eq!(decoded.height, 128);
        assert_eq!(decoded.stride, 128 * 4);
        assert_eq!(decoded.argb32.len(), 128 * 128 * 4);
        // Dominant accent should be strongly blue/cyan (b > r).
        assert!(decoded.accent_rgb.2 > decoded.accent_rgb.0 + 0.3);
        assert!(decoded.accent_rgb.1 > decoded.accent_rgb.0 + 0.2);
    }

    #[test]
    fn lru_cache_evicts_oldest_and_refreshes_on_hit() {
        let mut cache = LruArtCache::new(2);
        cache.insert("a".into(), None);
        cache.insert("b".into(), None);
        assert!(cache.get("a").is_some()); // refreshes "a", making "b" oldest
        cache.insert("c".into(), None);
        assert!(cache.get("a").is_some());
        assert!(cache.get("b").is_none());
        assert!(cache.get("c").is_some());
    }
}
