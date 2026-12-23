//! Turns a downloaded cover image into the cells the view draws.
//!
//! Each cell shows four pixels, two by two, using the quadrant block
//! characters. A cell has only a foreground and a background colour, so its
//! four pixels are reduced to the two colours that fit them best.

use image::imageops::FilterType;

use crate::ui::{Cover, CoverCell};

/// A cover size in cells. It is square on screen, because a cell is about
/// twice as tall as it is wide, and holds twice as many pixels each way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

/// 64 x 32 pixels: every pixel column of Spotify's 64-pixel cover.
pub const LARGE: Size = Size {
    columns: 32,
    rows: 16,
};
/// 40 x 20 pixels, for a narrow sidebar or a short terminal.
pub const SMALL: Size = Size {
    columns: 20,
    rows: 10,
};

/// Quadrant glyph by which quarters take the foreground colour: bit 0 upper
/// left, bit 1 upper right, bit 2 lower left, bit 3 lower right.
const QUADRANTS: [char; 16] = [
    ' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
];

fn distance(a: [u8; 3], b: [u8; 3]) -> u32 {
    (0..3).map(|i| u32::from(a[i].abs_diff(b[i])).pow(2)).sum()
}

fn mean(pixels: &[[u8; 3]]) -> [u8; 3] {
    let count = u32::try_from(pixels.len()).unwrap_or(1).max(1);
    let mut out = [0u8; 3];
    for (channel, value) in out.iter_mut().enumerate() {
        let sum: u32 = pixels.iter().map(|p| u32::from(p[channel])).sum();
        *value = u8::try_from(sum / count).unwrap_or(u8::MAX);
    }
    out
}

/// Reduces four pixels (upper left, upper right, lower left, lower right) to
/// a glyph and two colours: the two pixels furthest apart seed two groups,
/// every pixel joins the nearer one, and each group is drawn in its average.
fn cell(pixels: [[u8; 3]; 4]) -> CoverCell {
    let (mut first, mut second, mut widest) = (0, 0, 0);
    for a in 0..4 {
        for b in a + 1..4 {
            let apart = distance(pixels[a], pixels[b]);
            if apart > widest {
                (first, second, widest) = (a, b, apart);
            }
        }
    }
    let (mut foreground, mut background) = (Vec::with_capacity(4), Vec::with_capacity(4));
    let mut mask = 0;
    for (index, pixel) in pixels.iter().enumerate() {
        if widest > 0 && distance(*pixel, pixels[first]) <= distance(*pixel, pixels[second]) {
            mask |= 1 << index;
            foreground.push(*pixel);
        } else {
            background.push(*pixel);
        }
    }
    let background = mean(&background);
    CoverCell {
        glyph: QUADRANTS[mask],
        // An empty group (a flat cell) takes the other's colour.
        foreground: if foreground.is_empty() {
            background
        } else {
            mean(&foreground)
        },
        background,
    }
}

fn grid(image: &image::DynamicImage, size: Size) -> Vec<Vec<CoverCell>> {
    let (width, height) = (u32::from(size.columns) * 2, u32::from(size.rows) * 2);
    let pixels = image
        .resize_exact(width, height, FilterType::Triangle)
        .to_rgb8();
    (0..u32::from(size.rows))
        .map(|row| {
            (0..u32::from(size.columns))
                .map(|column| {
                    let (x, y) = (column * 2, row * 2);
                    cell([
                        pixels.get_pixel(x, y).0,
                        pixels.get_pixel(x + 1, y).0,
                        pixels.get_pixel(x, y + 1).0,
                        pixels.get_pixel(x + 1, y + 1).0,
                    ])
                })
                .collect()
        })
        .collect()
}

/// Decodes `bytes` and reduces it to both sizes, once per track and off the
/// UI loop; drawing a frame afterwards only copies cells.
pub fn decode(url: &str, bytes: &[u8]) -> Result<Cover, String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    Ok(Cover {
        url: url.to_string(),
        large: grid(&image, LARGE),
        small: grid(&image, SMALL),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 3] = [250, 10, 10];
    const BLUE: [u8; 3] = [10, 10, 250];

    #[test]
    fn four_pixels_become_a_quadrant_glyph_and_two_colours() {
        // Flat: one colour, no shape.
        let flat = cell([RED; 4]);
        assert_eq!((flat.glyph, flat.background), (' ', RED));
        // Left half red, right half blue.
        let halves = cell([RED, BLUE, RED, BLUE]);
        assert_eq!(
            (halves.glyph, halves.foreground, halves.background),
            ('▌', RED, BLUE)
        );
        // A single odd corner, and a diagonal.
        assert_eq!(cell([BLUE, BLUE, BLUE, RED]).glyph, '▛');
        assert_eq!(cell([RED, BLUE, BLUE, RED]).glyph, '▚');
        // Near-equal pixels are averaged into their group.
        let blended = cell([[250, 10, 10], [240, 20, 10], BLUE, BLUE]);
        assert_eq!((blended.glyph, blended.foreground), ('▀', [245, 15, 10]));
    }

    #[test]
    fn an_image_becomes_a_grid_that_keeps_vertical_and_horizontal_detail() {
        // Left half red, right half blue, with the boundary inside a cell
        // column, so only the doubled horizontal resolution can show it.
        let mut source = image::RgbImage::new(40, 40);
        for (x, _, pixel) in source.enumerate_pixels_mut() {
            *pixel = image::Rgb(if x < 21 { RED } else { BLUE });
        }
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(source)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let started = std::time::Instant::now();
        let cover = decode("u", &bytes).unwrap();
        // Generous: this takes well under a millisecond even unoptimised.
        assert!(started.elapsed() < std::time::Duration::from_millis(250));
        for (grid, size) in [(&cover.large, LARGE), (&cover.small, SMALL)] {
            assert_eq!(grid.len(), usize::from(size.rows));
            assert!(
                grid.iter()
                    .all(|row| row.len() == usize::from(size.columns))
            );
        }
        // The large grid is 64 pixels wide: the 40-pixel source is stretched,
        // and its edges are still pure colour.
        assert_eq!(cover.large[8][0].background, RED);
        assert_eq!(cover.large[8][31].background, BLUE);
        let row = &cover.small[4];
        assert_eq!((row[0].glyph, row[0].background), (' ', RED));
        assert_eq!((row[19].glyph, row[19].background), (' ', BLUE));
        // Column 10 holds pixels 20 (red) and 21 (blue): split down the middle.
        assert_eq!(
            (row[10].glyph, row[10].foreground, row[10].background),
            ('▌', RED, BLUE)
        );
        assert!(decode("u", b"not an image").is_err());
    }
}
