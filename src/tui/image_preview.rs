//! Small transcript thumbnails for attached images.
//!
//! Truecolor mode draws one half block per cell pair; a monochrome terminal
//! gets a luminance ramp instead. Decoding is bounded and cached by path,
//! modification time, width, and color mode.

use anyhow::{bail, Context, Result};
use image::imageops::FilterType;
use image::{ImageReader, Limits};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

const MAX_CELLS: u32 = 24;
const MAX_ROWS: u32 = 10;
const MAX_SIDE: u32 = 4096;
const MAX_ALLOC: u64 = 64 * 1024 * 1024;
const MAX_CACHE: usize = 32;
const RAMP: [char; 5] = [' ', '░', '▒', '▓', '█'];

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Key {
    path: PathBuf,
    modified: Option<SystemTime>,
    cells: u32,
    monochrome: bool,
}

thread_local! {
    static CACHE: RefCell<HashMap<Key, Rc<Vec<Line<'static>>>>> = RefCell::new(HashMap::new());
}

/// Renders at most `max_cells` wide and `MAX_ROWS` tall. A decode failure or a
/// file over the limits returns `None`, so the transcript keeps the label only.
pub fn preview(path: &Path, max_cells: u32, monochrome: bool) -> Option<Rc<Vec<Line<'static>>>> {
    let cells = max_cells.clamp(4, MAX_CELLS);
    let modified = std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok();
    let key = Key {
        path: path.to_path_buf(),
        modified,
        cells,
        monochrome,
    };
    if let Some(hit) = CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return Some(hit);
    }
    let lines = Rc::new(render(path, cells, monochrome).ok()?);
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_CACHE {
            cache.clear();
        }
        cache.insert(key, lines.clone());
    });
    Some(lines)
}

fn render(path: &Path, cells: u32, monochrome: bool) -> Result<Vec<Line<'static>>> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::open(path)
        .with_context(|| format!("cannot open {}", path.display()))?
        .with_guessed_format()
        .context("cannot read the image format")?;
    reader.limits(limits);
    let image = reader.decode().context("cannot decode the image")?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        bail!("image has no pixels");
    }
    let rows =
        (((cells as f32) * (height as f32 / width as f32) * 0.5).round() as u32).clamp(1, MAX_ROWS);
    let resized = image
        .resize_exact(cells, rows * 2, FilterType::Triangle)
        .to_rgb8();
    let mut lines = Vec::with_capacity(rows as usize);
    for row in 0..rows {
        let mut spans = Vec::with_capacity(cells as usize);
        for column in 0..cells {
            let top = resized.get_pixel(column, row * 2).0;
            let bottom = resized.get_pixel(column, row * 2 + 1).0;
            if monochrome {
                let luminance = |pixel: [u8; 3]| {
                    0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32
                };
                let average = (luminance(top) + luminance(bottom)) / 2.0;
                let index = ((average / 255.0) * (RAMP.len() - 1) as f32).round() as usize;
                spans.push(Span::styled(
                    RAMP[index].to_string(),
                    Style::default().fg(super::COLORS.text),
                ));
            } else {
                spans.push(Span::styled(
                    "▀",
                    Style::default()
                        .fg(Color::Rgb(top[0], top[1], top[2]))
                        .bg(Color::Rgb(bottom[0], bottom[1], bottom[2])),
                ));
            }
        }
        lines.push(Line::from(spans));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn quadrants(cells: u32, monochrome: bool) -> Rc<Vec<Line<'static>>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quadrants.png");
        let mut image = RgbImage::new(2, 2);
        image.put_pixel(0, 0, Rgb([255, 0, 0]));
        image.put_pixel(1, 0, Rgb([0, 255, 0]));
        image.put_pixel(0, 1, Rgb([0, 0, 255]));
        image.put_pixel(1, 1, Rgb([255, 255, 255]));
        image.save(&path).unwrap();
        preview(&path, cells, monochrome).unwrap()
    }

    #[test]
    fn truecolor_preview_draws_half_blocks_with_both_colors() {
        let lines = quadrants(4, false);
        let first = &lines[0];
        assert!(!first.spans.is_empty());
        let span = &first.spans[0];
        assert_eq!(span.content, "▀");
        assert!(matches!(span.style.fg, Some(Color::Rgb(..))));
        assert!(matches!(span.style.bg, Some(Color::Rgb(..))));
        assert_ne!(span.style.fg, span.style.bg);
    }

    #[test]
    fn monochrome_preview_uses_the_ramp() {
        let lines = quadrants(4, true);
        for line in lines.iter() {
            for span in &line.spans {
                let character = span.content.chars().next().unwrap();
                assert!(RAMP.contains(&character), "{character:?}");
                assert_eq!(span.style.fg, Some(super::super::COLORS.text));
            }
        }
    }

    #[test]
    fn a_corrupt_image_has_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.png");
        std::fs::write(&path, b"not a png").unwrap();
        assert!(preview(&path, 8, false).is_none());
    }

    #[test]
    fn an_image_over_the_side_limit_has_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.png");
        RgbImage::new(MAX_SIDE + 1, 1).save(&path).unwrap();
        assert!(preview(&path, 8, false).is_none());
    }

    #[test]
    fn the_preview_width_never_exceeds_the_requested_cells() {
        let lines = quadrants(6, false);
        assert!(lines
            .iter()
            .all(|line| line.spans.len() <= MAX_CELLS as usize));
        assert!(lines[0].spans.len() <= 6);
    }
}
