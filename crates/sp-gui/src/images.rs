//! Pictures by address: fetched and decoded off the UI thread, kept as
//! textures, and dropped again when too many have piled up.

use std::collections::HashMap;
use std::sync::mpsc;

use eframe::egui::{self, Color32, TextureHandle};
use sp_app::covers::Covers;

/// Longest edge a picture is kept at. Enough for a card or the side panel.
const EDGE: u32 = 320;
/// Longest edge of the pictures asked for with [`Images::get_large`].
const LARGE_EDGE: u32 = 640;
/// Textures kept before the least recently used are dropped.
const MAX_TEXTURES: usize = 160;

enum Entry {
    Loading,
    Ready {
        texture: TextureHandle,
        tint: Color32,
        used: u64,
    },
    Failed,
}

struct Loaded {
    key: String,
    image: Result<(egui::ColorImage, Color32), String>,
}

pub struct Images {
    source: Option<(Covers, tokio::runtime::Handle)>,
    entries: HashMap<String, Entry>,
    done_tx: mpsc::Sender<Loaded>,
    done_rx: mpsc::Receiver<Loaded>,
    frame: u64,
    /// Make up a picture for every address instead of fetching one.
    #[cfg(test)]
    painted: bool,
}

/// Decodes, scales down, and works out the picture's average colour.
fn decode(bytes: &[u8], edge: u32) -> Result<(egui::ColorImage, Color32), String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let image = if image.width().max(image.height()) > edge {
        image.thumbnail(edge, edge)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for pixel in rgba.pixels().step_by(7) {
        r += u64::from(pixel[0]);
        g += u64::from(pixel[1]);
        b += u64::from(pixel[2]);
        n += 1;
    }
    let n = n.max(1);
    let tint = Color32::from_rgb((r / n) as u8, (g / n) as u8, (b / n) as u8);
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((
        egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        tint,
    ))
}

/// An abstract cover made from the address alone: a two-colour slope with
/// a few soft discs, different for every address and the same every time.
#[cfg(test)]
fn made_up(url: &str, edge: usize) -> (egui::ColorImage, Color32) {
    use egui::ecolor::Hsva;
    let mut seed = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 10_000) as f32 / 10_000.0
    };
    let hue = next();
    let colour = |h: f32, s: f32, v: f32| Hsva::new(h.rem_euclid(1.0), s, v, 1.0).to_rgb();
    let from = colour(hue, 0.55 + next() * 0.25, 0.80);
    let to = colour(hue + 0.10 + next() * 0.18, 0.70, 0.30);
    let discs: Vec<([f32; 2], f32, [f32; 3])> = (0..3)
        .map(|n| {
            let centre = [next(), next()];
            let radius = 0.18 + next() * 0.30;
            let tone = colour(hue - 0.08 * (n as f32 + 1.0), 0.45, 0.95);
            (centre, radius, tone)
        })
        .collect();
    let mut pixels = Vec::with_capacity(edge * edge);
    let mut sum = [0.0_f32; 3];
    for y in 0..edge {
        for x in 0..edge {
            let (u, v) = (x as f32 / edge as f32, y as f32 / edge as f32);
            let t = (u * 0.45 + v * 0.55).clamp(0.0, 1.0);
            let mut c = [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * t);
            for (centre, radius, tone) in &discs {
                let d = ((u - centre[0]).powi(2) + (v - centre[1]).powi(2)).sqrt();
                let a = ((radius - d) / 0.02).clamp(0.0, 1.0) * 0.22;
                c = [0, 1, 2].map(|i| c[i] + (tone[i] - c[i]) * a);
            }
            for i in 0..3 {
                sum[i] += c[i];
            }
            let byte = |f: f32| (f.clamp(0.0, 1.0) * 255.0) as u8;
            pixels.push(Color32::from_rgb(byte(c[0]), byte(c[1]), byte(c[2])));
        }
    }
    let n = (edge * edge) as f32;
    let tint = Color32::from_rgb(
        (sum[0] / n * 255.0) as u8,
        (sum[1] / n * 255.0) as u8,
        (sum[2] / n * 255.0) as u8,
    );
    (egui::ColorImage::new([edge, edge], pixels), tint)
}

impl Images {
    pub fn new(covers: Option<Covers>, runtime: tokio::runtime::Handle) -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        Self {
            source: covers.map(|covers| (covers, runtime)),
            entries: HashMap::new(),
            done_tx,
            done_rx,
            frame: 0,
            #[cfg(test)]
            painted: false,
        }
    }

    /// A store that never loads anything: every picture stays a plain tile.
    /// For tests, and for when the image cache directory is unavailable.
    #[cfg(test)]
    pub fn disabled() -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        Self {
            source: None,
            entries: HashMap::new(),
            done_tx,
            done_rx,
            frame: 0,
            painted: false,
        }
    }

    /// A store that makes up a picture for every address, so that the
    /// screenshots show covers without fetching anybody's artwork.
    #[cfg(test)]
    pub fn painted() -> Self {
        Self {
            painted: true,
            ..Self::disabled()
        }
    }

    fn lookup(&mut self, ctx: &egui::Context, url: &str, edge: u32) -> Option<TextureHandle> {
        let key = format!("{edge}:{url}");
        match self.entries.get_mut(&key) {
            Some(Entry::Ready { texture, used, .. }) => {
                *used = self.frame;
                return Some(texture.clone());
            }
            Some(Entry::Loading | Entry::Failed) => return None,
            None => {}
        }
        #[cfg(test)]
        if self.painted {
            let (image, tint) = made_up(url, edge.min(240) as usize);
            let texture = ctx.load_texture(&key, image, egui::TextureOptions::LINEAR);
            let ready = Entry::Ready {
                texture: texture.clone(),
                tint,
                used: self.frame,
            };
            self.entries.insert(key, ready);
            return Some(texture);
        }
        let (covers, runtime) = self.source.clone()?;
        self.entries.insert(key.clone(), Entry::Loading);
        let (done, ctx, url) = (self.done_tx.clone(), ctx.clone(), url.to_string());
        runtime.spawn(async move {
            let image = match covers.fetch(&url).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || decode(&bytes, edge))
                    .await
                    .unwrap_or_else(|error| Err(error.to_string())),
                Err(error) => Err(error),
            };
            let _ = done.send(Loaded { key, image });
            ctx.request_repaint();
        });
        None
    }

    /// The picture at `url`, once it has loaded; asking starts the loading.
    pub fn get(&mut self, ctx: &egui::Context, url: &str) -> Option<TextureHandle> {
        self.lookup(ctx, url, EDGE)
    }

    /// Like [`Self::get`] at twice the resolution, for a picture shown large.
    pub fn get_large(&mut self, ctx: &egui::Context, url: &str) -> Option<TextureHandle> {
        self.lookup(ctx, url, LARGE_EDGE)
    }

    /// The average colour of a picture that has loaded (at either size).
    pub fn tint(&self, url: &str) -> Option<Color32> {
        [EDGE, LARGE_EDGE].iter().find_map(|edge| {
            match self.entries.get(&format!("{edge}:{url}")) {
                Some(Entry::Ready { tint, .. }) => Some(*tint),
                _ => None,
            }
        })
    }

    /// Takes in what finished loading and drops what has not been shown for
    /// longest. Call once a frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        while let Ok(loaded) = self.done_rx.try_recv() {
            let entry = match loaded.image {
                Ok((image, tint)) => Entry::Ready {
                    texture: ctx.load_texture(&loaded.key, image, egui::TextureOptions::LINEAR),
                    tint,
                    used: self.frame,
                },
                Err(error) => {
                    tracing::debug!(%error, "a picture did not load");
                    Entry::Failed
                }
            };
            self.entries.insert(loaded.key, entry);
        }
        let ready = |entry: &Entry| matches!(entry, Entry::Ready { .. });
        let count = self.entries.values().filter(|e| ready(e)).count();
        if count > MAX_TEXTURES {
            let mut ages: Vec<(u64, String)> = self
                .entries
                .iter()
                .filter_map(|(key, entry)| match entry {
                    Entry::Ready { used, .. } => Some((*used, key.clone())),
                    _ => None,
                })
                .collect();
            ages.sort();
            for (_, key) in ages.into_iter().take(count - MAX_TEXTURES) {
                self.entries.remove(&key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_scaled_down_and_its_average_colour_found() {
        let mut source = image::RgbImage::new(800, 400);
        for pixel in source.pixels_mut() {
            *pixel = image::Rgb([200, 100, 50]);
        }
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(source)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let (image, tint) = decode(&bytes, 320).unwrap();
        assert_eq!([image.width(), image.height()], [320, 160]);
        assert_eq!(tint, Color32::from_rgb(200, 100, 50));
        assert!(decode(b"junk", 320).is_err());
    }

    #[test]
    fn a_disabled_store_never_has_a_picture() {
        let mut images = Images::disabled();
        let ctx = egui::Context::default();
        assert!(images.get(&ctx, "https://i.scdn.co/image/abc").is_none());
        assert!(images.tint("https://i.scdn.co/image/abc").is_none());
        images.poll(&ctx);
    }
}
