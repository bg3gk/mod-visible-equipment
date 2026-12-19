//! Detect a six-row weapon menu with one of its five choices marked in a full-HD frame.
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;

fn decode(bytes: &[u8]) -> Result<Vec<u32>, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(WIDTH as u32);
    limits.max_image_height = Some(HEIGHT as u32);
    reader.limits(limits);
    let image = reader.decode().map_err(|e| e.to_string())?;
    if image.width() != WIDTH as u32 || image.height() != HEIGHT as u32 {
        return Err(format!("expected {WIDTH}x{HEIGHT}"));
    }
    Ok(image
        .into_rgb8()
        .pixels()
        .map(|&image::Rgb([r, g, b])| u32::from_be_bytes([0, r, g, b]))
        .collect())
}

fn rgb(pixel: u32) -> [i32; 3] {
    [
        (pixel >> 16 & 255) as i32,
        (pixel >> 8 & 255) as i32,
        (pixel & 255) as i32,
    ]
}
fn border(pixel: u32) -> bool {
    let [r, g, b] = rgb(pixel);
    // A 4K capture reduced to full HD blends the gold border with the panel.
    r >= 70 && r > g + 20 && g > b + 13 && b < 120
}
fn tick(pixel: u32) -> bool {
    let [r, g, b] = rgb(pixel);
    // The game tone-maps the warm check mark to near-white in SDR.
    r >= 222 && g >= 192 && b >= 90 && r.abs_diff(g) < 62 && g >= b + 10
}
fn ink(pixel: u32) -> bool {
    let [r, g, b] = rgb(pixel);
    r >= 194 && g >= 178 && b >= 140 && r.abs_diff(g) <= 38 && g.abs_diff(b) <= 55
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Menu {
    x: usize,
    centres: [usize; 6],
    selected: Option<usize>,
}

fn verify(pixels: &[u32], left: usize, top: usize, bottom: usize) -> Option<Menu> {
    let count = |x: usize, y: usize, w: usize, h: usize, test: fn(u32) -> bool| {
        (y..y + h)
            .map(|j| {
                pixels[j * WIDTH + x..j * WIDTH + x + w]
                    .iter()
                    .filter(|&&p| test(p))
                    .count()
            })
            .sum::<usize>()
    };
    let mut marks = 0u8;
    let step = (bottom - top - 32) as f32 / 6.;
    let centres = std::array::from_fn(|i| top + 18 + ((i as f32 + 0.5) * step).round() as usize);
    for (index, &y) in centres.iter().enumerate() {
        // All six captions start beside the check column. Text farther
        // across the panel can belong to the Installed list behind it.
        if count(left + 42, y - 10, 56, 20, ink) < 24 {
            return None;
        }
        if count(left + 17, y - 7, 18, 15, tick) >= 20 {
            marks |= 1 << index;
        }
    }
    Some(Menu {
        x: left + 65,
        centres,
        selected: (marks.count_ones() == 1 && marks < 32).then(|| marks.trailing_zeros() as usize),
    })
}

fn menu(pixels: &[u32]) -> Option<Menu> {
    let mut borders = Vec::new();
    let mut previous = vec![0usize; WIDTH];
    for (y, row) in pixels.as_chunks::<WIDTH>().0.iter().enumerate() {
        for (x, &pixel) in row.iter().enumerate() {
            if border(pixel) {
                previous[x] += 1;
            } else {
                if (170..=390).contains(&previous[x]) {
                    borders.push((x, y - previous[x], y));
                }
                previous[x] = 0;
            }
        }
    }
    for &(left, top, bottom) in &borders {
        for &(right, other, end) in &borders {
            if (left + 172..=left + 440).contains(&right)
                && top.abs_diff(other) < 12
                && bottom.abs_diff(end) < 12
                && let Some(m) = verify(pixels, left, top.saturating_sub(9), bottom + 7)
            {
                return Some(m);
            }
        }
    }
    None
}
fn main() -> Result<(), String> {
    let mut args = env::args_os().skip(1).peekable();
    let mut absent = false;
    let expected = match args.peek().and_then(|s| s.to_str()) {
        Some("--absent") => {
            args.next();
            absent = true;
            None
        }
        Some("--mode") => {
            args.next();
            Some(
                args.next()
                    .and_then(|value| value.to_str()?.parse::<usize>().ok())
                    .filter(|n| *n < 5)
                    .ok_or("--mode expects a row number from 0 to 4")?,
            )
        }
        _ => None,
    };
    if args.peek().is_none() {
        return Err("usage: inventory [--absent | --mode N] <screenshot.png> ...".into());
    }
    let mut failed = false;
    for path in args {
        let path = Path::new(&path);
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let hash = Sha256::digest(&bytes);
        let found = menu(&decode(&bytes)?);
        println!("{} sha256={hash:x} menu={found:?}", path.display());
        failed |= match found {
            None => !absent,
            Some(m) => {
                absent
                    || m.selected
                        .is_none_or(|selected| expected.is_some_and(|n| n != selected))
            }
        }
    }
    if failed {
        return Err("unexpected inventory popup".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_panel_is_not_a_visibility_popup() {
        let pixels = decode(include_bytes!("../tests/fixtures/installed-empty.png")).unwrap();
        assert_eq!(pixels.len(), WIDTH * HEIGHT);
        assert!(menu(&pixels).is_none());
    }

    #[test]
    fn require_six_labels_and_exactly_one_tick_on_a_mode() {
        let mut pixels = vec![0; WIDTH * HEIGHT];
        for y in 109..306 {
            for x in [150, 420] {
                pixels[y * WIDTH + x] = if x == 150 { 0x754419 } else { 0xe59543 };
            }
        }
        for n in 0..5 {
            let y = 132 + n * 30;
            for i in y..y + 4 {
                pixels[i * WIDTH + 220..i * WIDTH + 289].fill(0xffeee7);
            }
        }
        assert!(menu(&pixels).is_none());
        for y in 282..286 {
            pixels[y * WIDTH + 220..y * WIDTH + 289].fill(0xffeee7);
        }
        assert_eq!(menu(&pixels).unwrap().selected, None);
        for n in [4, 3] {
            for y in (132 + n * 30)..(136 + n * 30) {
                pixels[y * WIDTH + 170..y * WIDTH + 178].fill(0xffd680);
            }
            if n == 4 {
                assert_eq!(menu(&pixels).unwrap().selected, Some(4))
            }
        }
        assert_eq!(menu(&pixels).unwrap().selected, None);
        pixels[220 * WIDTH..230 * WIDTH].fill(0);
        assert!(menu(&pixels).is_none());
    }
}
