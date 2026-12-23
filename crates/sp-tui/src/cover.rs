//! Turns a downloaded cover image into the cells the view draws.

use image::imageops::FilterType;

use crate::ui::Cover;

/// Width and height of the drawn cover in cells; each cell holds two pixels
/// stacked, so this is a square of 20 x 20 pixels.
pub const COLUMNS: u16 = 20;
pub const ROWS: u16 = 10;

/// Decodes `bytes` and scales it down. Slow enough to run off the UI loop.
pub fn decode(url: &str, bytes: &[u8]) -> Result<Cover, String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let (width, height) = (u32::from(COLUMNS), u32::from(ROWS) * 2);
    let pixels = image
        .resize_exact(width, height, FilterType::Triangle)
        .to_rgb8();
    let rows = (0..u32::from(ROWS))
        .map(|row| {
            (0..width)
                .map(|x| {
                    (
                        pixels.get_pixel(x, row * 2).0,
                        pixels.get_pixel(x, row * 2 + 1).0,
                    )
                })
                .collect()
        })
        .collect();
    Ok(Cover {
        url: url.to_string(),
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_becomes_a_grid_of_pixel_pairs() {
        // A 2 x 2 JPEG would be lossy; build one in memory and round-trip it.
        let mut source = image::RgbImage::new(40, 40);
        for (_, y, pixel) in source.enumerate_pixels_mut() {
            *pixel = if y < 20 {
                image::Rgb([250, 10, 10])
            } else {
                image::Rgb([10, 10, 250])
            };
        }
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(source)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let cover = decode("u", &bytes).unwrap();
        assert_eq!(cover.rows.len(), usize::from(ROWS));
        assert!(
            cover
                .rows
                .iter()
                .all(|row| row.len() == usize::from(COLUMNS))
        );
        // Red on top, blue at the bottom (JPEG is lossy, so roughly).
        let (top, _) = cover.rows[0][0];
        let (_, bottom) = cover.rows[usize::from(ROWS) - 1][0];
        assert!(top[0] > 200 && top[2] < 60, "{top:?}");
        assert!(bottom[2] > 200 && bottom[0] < 60, "{bottom:?}");
        assert!(decode("u", b"not an image").is_err());
    }
}
