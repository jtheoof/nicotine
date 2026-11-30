//! Read the overview from a crop of it, for the grid scan: which tab is
//! selected, and how many entries does it list?
//!
//! The crop is a box from the tab labels down over the list:
//!
//! - The selected tab has a thin light grey line under its label (1 px at
//!   100% UI scale, about 176 grey on a dark background), much brighter
//!   than the pixels two rows above and below it. It is the topmost such
//!   line in the box with a label above its middle: the window's border
//!   and the separator can be as bright over something bright in space.
//!   The tabs stay at one height in the box: once the region is set up,
//!   the line is looked for at the row it was found then and nowhere
//!   else, so a bright line further down (the column header's, a row's)
//!   is never taken for it.
//! - Which tab it is comes from where the line is across the strip, and
//!   its label (`Label`) tells whether the tabs changed since: where the
//!   label's text is, on a grid scaled to the label, and its colour.
//!   Labels differ between overview setups (font, bold, colours) but are
//!   the same in every client of one: the user's own labels are learned,
//!   not read.
//! - Every entry is a row of white text (its distance, and its name and
//!   type when the box is wider), whatever its colour tag: a row's
//!   background or standing flag may be red, orange, purple or blinking,
//!   its text stays white (about 232). Rows are counted as bands of
//!   bright, grey, sharp-edged pixels about a text line high. The column
//!   header under the line is skipped by its place. An entry also starts
//!   at the overview's left edge, with its ship icon under the first tab's
//!   label: "Nothing Found", centred in the window when the list is empty,
//!   isn't one, even when something bright behind the translucent window
//!   lifts it to entry brightness (212 seen, entries are about 232). The
//!   icon and distance are sharp there: a bright hull behind the window,
//!   often blurred, doesn't pass for them.

use image::RgbImage;

/// The selected tab's line: grey (its channels at most this far apart)...
const LINE_GREY: u8 = 24;
/// ...at least this bright...
const LINE_MIN: u8 = 110;
/// ...and this much brighter than two pixels above and below it.
const LINE_CONTRAST: u8 = 50;
/// The line is at least this long (about 80 px at 100% UI scale).
const LINE_MIN_LEN: u32 = 24;
/// Gaps this wide (a star, a speck) don't break the line.
const LINE_GAP: u32 = 2;
/// Once set up, the line is looked for this many rows above and below
/// the row it was found at.
const LINE_ROWS: u32 = 3;
/// The middles of the line and of its label are this close.
const LINE_CENTRE: u32 = 6;
/// How far above the line the tab labels are looked for.
const LABEL_SPAN: u32 = 32;
/// A label pixel: coloured (channels this far apart)...
const LABEL_COLOUR: u8 = 80;
/// ...and this bright, or white of at least `LABEL_WHITE`.
const LABEL_MIN: u8 = 140;
const LABEL_WHITE: u8 = 170;
/// A column with this many label pixels is part of a label (stars are a
/// pixel or two).
const LABEL_COLUMN: u32 = 3;
/// Label columns at most this far apart are one label (letters, and the
/// words of a name); tabs are much further apart.
const LABEL_GAP: u32 = 10;
/// A label is at least this wide (the "+" new-tab button isn't one).
const LABEL_MIN_W: u32 = 10;
/// Labels' text tops and bottoms are this close to the selected one's
/// (descenders, as in "Targets", reach a little lower).
const LABEL_ALIGN: u32 = 4;

/// Entry text: its darkest channel at least this bright (white text is
/// about 232; the column header about 150, "Nothing Found" 160 at most)...
const TEXT_MIN: u8 = 195;
/// ...grey (channels at most this far apart)...
const TEXT_GREY: u8 = 60;
/// ...and next to a pixel this much darker (within 2 px across): a glyph's
/// edge, not a soft glow behind the window.
const TEXT_EDGE: u8 = 50;
/// The list starts this many tenths of the distance from the label's top
/// to the line below the line: the column header ends at about 14 of them,
/// the first entry starts at 18 to 20.
const LIST_START: u32 = 16;
/// An entry has at least this many sharp label-coloured pixels (icon,
/// distance) at the overview's left edge: 62 or more seen; a star has 1
/// to 4, a blurred hull behind the window none.
const LEFT_PIXELS: usize = 16;
/// ...on at least this many rows: an icon and digits are a text line high
/// (8 rows or more seen); the window's bottom border seam lit by what's
/// behind it is 2, a bright bar without text 4.
const LEFT_ROWS: usize = 5;
/// A sharp pixel is this much brighter than one at most 2 px across or
/// down (see `sharp`).
const EDGE_STEP: u8 = 40;
/// A text row has at least this many text pixels.
const ROW_PIXELS: u32 = 2;
/// A row of text is this high (10 px at 100% UI scale); taller bands are
/// something bright behind the window, shorter ones specks.
const ROW_MIN_H: u32 = 8;
const ROW_MAX_H: u32 = 30;

/// A band of the crop: rows `y..y + height`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Band {
    pub y: u32,
    pub height: u32,
}

/// The selected tab's line: row `y`, columns `x..x + width`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub x: u32,
    pub y: u32,
    pub width: u32,
}

/// What the crop shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// No selected tab's line in the box.
    NoTab,
    /// A tab is selected: its line, and the entries it lists, top to
    /// bottom.
    Tab { line: Line, entries: Vec<Band> },
}

/// A tab label's look: where its text is on a `GRID_W` x `GRID_H` grid
/// stretched over the text, and the text's average colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label {
    pub bits: [u64; 4],
    pub colour: [u8; 3],
}

/// How labels are read: saved looks read another way don't compare.
/// 1: specks and blobs off the text line left out.
pub const LABEL_VERSION: u32 = 1;

const GRID_W: u32 = 32;
const GRID_H: u32 = 8;
/// Labels this close are the same one: about 1 cell in 256 differs
/// between captures of a label (the space behind it shows through), 100
/// or more between two labels.
const SAME_BITS: u32 = 32;
/// And their colours this close, in each channel.
const SAME_COLOUR: u8 = 40;
/// A label has at least this many text pixels.
const LABEL_PIXELS: usize = 20;
/// Blobs of label pixels smaller than this are specks (a star seen
/// through the window, 1 to 4 pixels), not letters.
const LABEL_SPECK: usize = 5;
/// The text's outer rows and columns have at least this many text
/// pixels: a star touching a letter adds 1 or 2.
const LABEL_EDGE: u32 = 3;

impl Label {
    /// How many grid cells differ.
    pub fn distance(&self, other: &Label) -> u32 {
        self.bits
            .iter()
            .zip(other.bits)
            .map(|(a, b)| (a ^ b).count_ones())
            .sum()
    }

    /// Whether `other` is the same label.
    pub fn matches(&self, other: &Label) -> bool {
        self.distance(other) <= SAME_BITS && self.same_colour(other)
    }

    /// Whether `other` has this label's colour.
    pub fn same_colour(&self, other: &Label) -> bool {
        self.colour
            .iter()
            .zip(other.colour)
            .all(|(a, b)| a.abs_diff(b) <= SAME_COLOUR)
    }

    /// The grid as 64 hex digits, for config.toml.
    pub fn grid_hex(&self) -> String {
        self.bits.iter().map(|b| format!("{b:016x}")).collect()
    }

    pub fn from_hex(grid: &str, colour: [u8; 3]) -> Option<Label> {
        if grid.len() != 64 || !grid.is_ascii() {
            return None;
        }
        let mut bits = [0; 4];
        for (i, b) in bits.iter_mut().enumerate() {
            *b = u64::from_str_radix(&grid[i * 16..i * 16 + 16], 16).ok()?;
        }
        Some(Label { bits, colour })
    }
}

fn min3(p: &image::Rgb<u8>) -> u8 {
    p[0].min(p[1]).min(p[2])
}

fn max3(p: &image::Rgb<u8>) -> u8 {
    p[0].max(p[1]).max(p[2])
}

/// Whether a pixel is coloured or white, and bright, as tab label text
/// and an entry's icon are.
fn label_ink(p: &image::Rgb<u8>) -> bool {
    let (lo, hi) = (min3(p), max3(p));
    hi >= LABEL_MIN && (hi - lo >= LABEL_COLOUR || lo >= LABEL_WHITE)
}

/// Whether the pixel at (`x`, `y`) is an edge: brighter by `EDGE_STEP`
/// than a pixel at most 2 px across or down. Text and icons are drawn
/// sharp; a ship or structure behind the translucent window, bright or
/// coloured as it may be, is mostly smooth (and blurred in some clients).
fn sharp(crop: &RgbImage, x: u32, y: u32) -> bool {
    let (w, h) = (crop.width() as i64, crop.height() as i64);
    let hi = max3(crop.get_pixel(x, y));
    let darker = |nx: i64, ny: i64| {
        (0..w).contains(&nx)
            && (0..h).contains(&ny)
            && hi.saturating_sub(max3(crop.get_pixel(nx as u32, ny as u32))) >= EDGE_STEP
    };
    [-2i64, -1, 1, 2]
        .iter()
        .any(|d| darker(x as i64 + d, y as i64) || darker(x as i64, y as i64 + d))
}

/// Whether the pixel at (`x`, `y`) is drawn text or icon: label-coloured
/// and sharp.
pub fn label_text(crop: &RgbImage, x: u32, y: u32) -> bool {
    label_ink(crop.get_pixel(x, y)) && sharp(crop, x, y)
}

/// Read the overview in `crop`, its selected tab's line at row `at`
/// (within `LINE_ROWS`), or anywhere when the tabs aren't set up yet
/// (`None`).
pub fn read(crop: &RgbImage, at: Option<u32>) -> Reading {
    let Some(line) = selected_line(crop, at) else {
        return Reading::NoTab;
    };
    Reading::Tab {
        line,
        entries: entries(crop, &line),
    }
}

/// The label of the tab whose line is `line`: the text above the line,
/// within its width. `None` when there is none (the box starts below the
/// labels).
pub fn label(crop: &RgbImage, line: &Line) -> Option<Label> {
    label_at(crop, line).map(|(label, _)| label)
}

/// Every tab label in the strip above the selected tab's `line`, selected
/// or not, left to right: each as the stretch of the strip it covers (a
/// `Line` to give `label` and `label_picture`). Labels are text on the
/// selected one's line: something bright behind the strip that isn't
/// (a lit structure, a nebula) is left out.
pub fn tab_labels(crop: &RgbImage, line: &Line) -> Vec<Line> {
    let Some((_, [_, sel_y, _, sel_h])) = label_at(crop, line) else {
        return Vec::new();
    };
    let on_the_line = |l: &Line| {
        label_at(crop, l).is_some_and(|(_, [_, y, _, h])| {
            y.abs_diff(sel_y) <= LABEL_ALIGN && (y + h).abs_diff(sel_y + sel_h) <= LABEL_ALIGN
        })
    };
    let top = line.y.saturating_sub(LABEL_SPAN);
    let inked = |x: u32| {
        (top..line.y.saturating_sub(1))
            .filter(|&y| label_text(crop, x, y))
            .count() as u32
            >= LABEL_COLUMN
    };
    let mut groups: Vec<(u32, u32)> = Vec::new();
    for x in (0..crop.width()).filter(|&x| inked(x)) {
        match groups.last_mut() {
            Some((_, last)) if x - *last <= LABEL_GAP => *last = x,
            _ => groups.push((x, x)),
        }
    }
    groups
        .into_iter()
        .filter(|&(x0, x1)| x1 - x0 + 1 >= LABEL_MIN_W)
        .map(|(x0, x1)| Line {
            x: x0.saturating_sub(2),
            y: line.y,
            width: (x1 + 3).min(crop.width()) - x0.saturating_sub(2),
        })
        .filter(on_the_line)
        .collect()
}

/// The label's picture, a little margin around its text, for the panel.
pub fn label_picture(crop: &RgbImage, line: &Line) -> Option<RgbImage> {
    let (_, [x, y, w, h]) = label_at(crop, line)?;
    let (x0, y0) = (x.saturating_sub(3), y.saturating_sub(3));
    let x1 = (x + w + 3).min(crop.width());
    let y1 = (y + h + 3).min(line.y);
    Some(image::imageops::crop_imm(crop, x0, y0, x1 - x0, y1 - y0).to_image())
}

/// `label`, and where its text is in the crop: (x, y, width, height).
fn label_at(crop: &RgbImage, line: &Line) -> Option<(Label, [u32; 4])> {
    let (top, bottom) = (line.y.saturating_sub(LABEL_SPAN), line.y.saturating_sub(1));
    let (x0, x1) = (line.x, (line.x + line.width).min(crop.width()));
    if bottom <= top || x1 <= x0 {
        return None;
    }
    let (rw, rh) = (x1 - x0, bottom - top);
    let at = |x: u32, y: u32| ((y - top) * rw + (x - x0)) as usize;
    let mut inked: Vec<bool> = (top..bottom)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .map(|(x, y)| label_text(crop, x, y))
        .collect();

    // The label's text: its connected blobs of label pixels, without the
    // specks (stars seen through the window) and anything off the text
    // line, so neither stretches the grid.
    let mut blobs: Vec<Vec<(u32, u32)>> = Vec::new();
    let mut queue = std::collections::VecDeque::new();
    for y in top..bottom {
        for x in x0..x1 {
            if !std::mem::take(&mut inked[at(x, y)]) {
                continue;
            }
            let mut blob = Vec::new();
            queue.push_back((x, y));
            while let Some((px, py)) = queue.pop_front() {
                blob.push((px, py));
                for ny in py.saturating_sub(1)..=(py + 1).min(bottom - 1) {
                    for nx in px.saturating_sub(1).max(x0)..=(px + 1).min(x1 - 1) {
                        if ny >= top && std::mem::take(&mut inked[at(nx, ny)]) {
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }
            if blob.len() >= LABEL_SPECK {
                blobs.push(blob);
            }
        }
    }
    let rows = |b: &[(u32, u32)]| {
        let ys = b.iter().map(|p| p.1);
        (ys.clone().min().unwrap_or(0), ys.max().unwrap_or(0))
    };
    let (my0, my1) = rows(blobs.iter().max_by_key(|b| b.len())?);
    let ink: Vec<(u32, u32)> = blobs
        .iter()
        .filter(|b| {
            let (y0, y1) = rows(b);
            y1 >= my0 && y0 <= my1
        })
        .flatten()
        .copied()
        .collect();
    if ink.len() < LABEL_PIXELS {
        return None;
    }
    let mut text = vec![false; (rw * rh) as usize];
    for &(x, y) in &ink {
        text[at(x, y)] = true;
    }

    // The text's edges: the outer rows and columns with a few text pixels,
    // so a star touching a letter doesn't move them.
    let edges = |counts: &[u32], from: u32| {
        let full = |c: &&u32| **c >= LABEL_EDGE;
        let first = counts.iter().position(|c| full(&c));
        let last = counts.iter().rposition(|c| full(&c));
        first
            .zip(last)
            .map(|(a, b)| (from + a as u32, from + b as u32))
    };
    let mut cols = vec![0u32; rw as usize];
    let mut rows_n = vec![0u32; rh as usize];
    for &(x, y) in &ink {
        cols[(x - x0) as usize] += 1;
        rows_n[(y - top) as usize] += 1;
    }
    let (lx0, lx1) = edges(&cols, x0)?;
    let (ly0, ly1) = edges(&rows_n, top)?;
    let (w, h) = (lx1 - lx0 + 1, ly1 - ly0 + 1);
    let mut bits = [0u64; 4];
    for gy in 0..GRID_H {
        let (ya, yb) = (ly0 + h * gy / GRID_H, ly0 + h * (gy + 1) / GRID_H);
        for gx in 0..GRID_W {
            let (xa, xb) = (lx0 + w * gx / GRID_W, lx0 + w * (gx + 1) / GRID_W);
            // A cell at least one pixel wide and high, even on a small label.
            let (xb, yb) = (xb.max(xa + 1), yb.max(ya + 1));
            let cells = (xb - xa) * (yb - ya);
            let filled = (ya..yb)
                .flat_map(|y| (xa..xb).map(move |x| (x, y)))
                .filter(|&(x, y)| text[at(x, y)])
                .count() as u32;
            if filled * 2 >= cells {
                let i = gy * GRID_W + gx;
                bits[(i / 64) as usize] |= 1 << (i % 64);
            }
        }
    }
    let mut sum = [0u64; 3];
    for &(x, y) in &ink {
        let p = crop.get_pixel(x, y);
        for c in 0..3 {
            sum[c] += p[c] as u64;
        }
    }
    let n = ink.len() as u64;
    let label = Label {
        bits,
        colour: [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8],
    };
    Some((label, [lx0, ly0, w, h]))
}

/// The topmost selected tab's line in `crop`, at row `at` if given.
fn selected_line(crop: &RgbImage, at: Option<u32>) -> Option<Line> {
    let (w, h) = crop.dimensions();
    if h < 5 {
        return None;
    }
    let on_line = |x: u32, y: u32| {
        let p = crop.get_pixel(x, y);
        let lo = min3(p);
        lo >= LINE_MIN
            && max3(p) - lo <= LINE_GREY
            && lo.saturating_sub(min3(crop.get_pixel(x, y - 2))) >= LINE_CONTRAST
            && lo.saturating_sub(min3(crop.get_pixel(x, y + 2))) >= LINE_CONTRAST
    };
    let rows = match at {
        Some(at) => at.saturating_sub(LINE_ROWS).max(2)..(at + LINE_ROWS + 1).min(h - 2),
        None => 2..h - 2,
    };
    for y in rows {
        // The runs of line pixels, bridging small gaps.
        let mut runs: Vec<Line> = Vec::new();
        for x in (0..w).filter(|&x| on_line(x, y)) {
            match runs.last_mut() {
                Some(r) if x - (r.x + r.width - 1) <= LINE_GAP + 1 => r.width = x - r.x + 1,
                _ => runs.push(Line { x, y, width: 1 }),
            }
        }
        let line = runs
            .into_iter()
            .find(|l| l.width >= LINE_MIN_LEN && under_a_label(crop, l));
        if line.is_some() {
            return line;
        }
    }
    None
}

/// Whether a tab label is above `line`, on its middle (wherever it is when
/// the box cuts the line).
fn under_a_label(crop: &RgbImage, line: &Line) -> bool {
    let cut = line.x == 0 || line.x + line.width == crop.width();
    label_at(crop, line).is_some_and(|(_, [x, _, w, _])| {
        cut || (2 * x + w).abs_diff(2 * line.x + line.width) <= 2 * LINE_CENTRE
    })
}

/// The entries listed below the line, without the column header.
fn entries(crop: &RgbImage, line: &Line) -> Vec<Band> {
    let (w, h) = crop.dimensions();
    let text_row = |y: u32, min: u8| {
        (0..w)
            .filter(|&x| {
                let p = crop.get_pixel(x, y);
                let lo = min3(p);
                lo >= min
                    && max3(p) - lo <= TEXT_GREY
                    && [-2i64, -1, 1, 2].iter().any(|d| {
                        let nx = x as i64 + d;
                        (0..w as i64).contains(&nx)
                            && lo.saturating_sub(min3(crop.get_pixel(nx as u32, y))) >= TEXT_EDGE
                    })
            })
            .count() as u32
            >= ROW_PIXELS
    };
    // Skip the column header by its place, whatever is behind it.
    let Some((_, [_, label_top, _, _])) = label_at(crop, line) else {
        return Vec::new();
    };
    let start = line.y + (line.y - label_top) * LIST_START / 10;
    // An entry starts at the overview's left edge, with its ship icon
    // under the first tab's label; "Nothing Found" is centred.
    let left = tab_labels(crop, line)
        .first()
        .map_or(w * 3 / 10, |first| first.x + first.width);
    // Its icon and distance there are sharp (see `sharp`).
    let at_left = |b: &Band| {
        let per_row: Vec<usize> = (b.y..b.y + b.height)
            .map(|y| (0..left.min(w)).filter(|&x| label_text(crop, x, y)).count())
            .collect();
        per_row.iter().sum::<usize>() >= LEFT_PIXELS
            && per_row.iter().filter(|&&n| n > 0).count() >= LEFT_ROWS
    };
    bands(start..h, |y| text_row(y, TEXT_MIN))
        .into_iter()
        .filter(|b| (ROW_MIN_H..=ROW_MAX_H).contains(&b.height) && at_left(b))
        .collect()
}

/// The runs of rows in `rows` for which `is_text` holds, bridging 1-row
/// gaps (a glyph's thin middle).
fn bands(rows: std::ops::Range<u32>, mut is_text: impl FnMut(u32) -> bool) -> Vec<Band> {
    let mut out: Vec<Band> = Vec::new();
    let mut last_text: Option<u32> = None;
    for y in rows {
        if !is_text(y) {
            continue;
        }
        match (out.last_mut(), last_text) {
            (Some(b), Some(last)) if y - last <= 2 => b.height = y - b.y + 1,
            _ => out.push(Band { y, height: 1 }),
        }
        last_text = Some(y);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    const SPACE: Rgb<u8> = Rgb([20, 30, 33]);
    const LINE: Rgb<u8> = Rgb([176, 176, 176]);
    const RED: Rgb<u8> = Rgb([230, 80, 80]);
    const YELLOW: Rgb<u8> = Rgb([230, 230, 60]);
    const WHITE: Rgb<u8> = Rgb([225, 225, 225]);
    const HEADER: Rgb<u8> = Rgb([150, 150, 150]);

    /// A tab label: `letters` letter-like glyphs (5x10 strokes, each with a
    /// gap at its own place), 2 px apart; a `None` is a word space.
    fn glyphs(img: &mut RgbImage, x: u32, y: u32, letters: &[Option<u32>], c: Rgb<u8>) {
        for (i, k) in letters.iter().enumerate() {
            let Some(k) = k else { continue };
            let lx = x + i as u32 * 7;
            for dy in 0..10 {
                for dx in 0..5 {
                    let hole = dx == 1 + k % 3 && (2 + k % 5..5 + k % 5).contains(&dy);
                    if !hole {
                        img.put_pixel(lx + dx, y + dy, c);
                    }
                }
            }
        }
    }

    const COMBAT: [Option<u32>; 7] = [
        Some(0),
        Some(1),
        Some(2),
        Some(3),
        Some(4),
        Some(5),
        Some(6),
    ];

    /// Glyph-like strokes: every other pixel of a 10-row band.
    fn text(img: &mut RgbImage, x: u32, y: u32, len: u32, c: Rgb<u8>) {
        for dy in 0..10 {
            for dx in (0..len).step_by(2) {
                if (dx + dy) % 3 != 0 {
                    img.put_pixel(x + dx, y + dy, c);
                }
            }
        }
    }

    fn fill(img: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, c: Rgb<u8>) {
        for yy in y..y + h {
            for xx in x..x + w {
                img.put_pixel(xx, yy, c);
            }
        }
    }

    /// A 300-wide overview: tabs "Combat" at 20, "Targets" at 130, the
    /// line under `selected` (0 or 1), the header, and `rows` entries.
    fn overview(selected: u32, rows: u32) -> RgbImage {
        let mut img = RgbImage::from_pixel(300, 250, SPACE);
        glyphs(&mut img, 20, 10, &COMBAT, RED);
        glyphs(&mut img, 130, 10, &COMBAT, YELLOW);
        // The dim separator all along, the selected tab's line over it.
        fill(&mut img, 0, 30, 300, 1, Rgb([45, 52, 55]));
        fill(&mut img, 8 + selected * 110, 30, 71, 1, LINE);
        text(&mut img, 30, 44, 60, HEADER);
        for i in 0..rows {
            text(&mut img, 10, 70 + 24 * i, 90, WHITE);
        }
        img
    }

    fn crop(img: &RgbImage, x: u32, w: u32) -> RgbImage {
        image::imageops::crop_imm(img, x, 0, w, img.height()).to_image()
    }

    /// The tabs not set up: the line anywhere.
    fn read(crop: &RgbImage) -> Reading {
        super::read(crop, None)
    }

    /// The entries of the selected tab, if one is.
    fn count(r: &Reading) -> Option<u32> {
        match r {
            Reading::Tab { entries, .. } => Some(entries.len() as u32),
            Reading::NoTab => None,
        }
    }

    #[test]
    fn counts_the_selected_tab_entries() {
        for n in [0, 1, 5] {
            let r = read(&crop(&overview(0, n), 5, 110));
            assert_eq!(count(&r), Some(n), "{r:?}");
        }
        let Reading::Tab { line, entries, .. } = read(&crop(&overview(0, 2), 5, 110)) else {
            panic!("no tab");
        };
        assert_eq!((line.x, line.y, line.width), (3, 30, 71));
        assert_eq!(entries[1], Band { y: 94, height: 10 });
    }

    #[test]
    fn another_tab_is_read() {
        // The line under Targets, in a wide box that has both labels.
        let Reading::Tab { line, entries } = read(&overview(1, 3)) else {
            panic!("no tab");
        };
        assert_eq!(line.x, 118);
        assert_eq!(entries.len(), 3);
        // No line in the box at all.
        assert_eq!(read(&crop(&overview(1, 3), 5, 110)), Reading::NoTab);
        // With Combat selected, the wide box counts.
        assert_eq!(count(&read(&overview(0, 3))), Some(3));
    }

    #[test]
    fn labels_tell_the_tabs_apart() {
        let combat = overview(0, 0);
        let targets = overview(1, 0);
        let line = |img: &RgbImage| match read(img) {
            Reading::Tab { line, .. } => line,
            r => panic!("{r:?}"),
        };
        let a = label(&combat, &line(&combat)).unwrap();
        let b = label(&targets, &line(&targets)).unwrap();
        assert!(a.matches(&a) && !a.matches(&b), "{a:?} {b:?}");
        // The same label in a box at another place and size of client.
        let moved = crop(&overview(0, 4), 3, 200);
        let c = label(&moved, &line(&moved)).unwrap();
        assert!(a.matches(&c));
        // Same colour, other text: told apart by where the text is.
        let mut other = overview(0, 0);
        fill(&mut other, 20, 10, 50, 10, SPACE);
        glyphs(
            &mut other,
            20,
            10,
            &[Some(7), None, None, Some(8), None, None, Some(9)],
            RED,
        );
        let d = label(&other, &line(&other)).unwrap();
        assert!(!a.matches(&d), "distance {}", a.distance(&d));
        // Through config.toml.
        assert_eq!(Label::from_hex(&a.grid_hex(), a.colour), Some(a));
        assert_eq!(Label::from_hex("zz", a.colour), None);
        // Every label in the strip, selected or not: the same looks. A
        // bright blob behind the strip, taller than the text, isn't one.
        let mut targets = targets;
        fill(&mut targets, 240, 2, 40, 26, Rgb([180, 190, 200]));
        let strip = tab_labels(&targets, &line(&targets));
        assert_eq!(strip.len(), 2, "{strip:?}");
        let looks: Vec<Label> = strip.iter().filter_map(|l| label(&targets, l)).collect();
        assert!(looks[0].matches(&a) && looks[1].matches(&b));
        // Its picture: the text with a margin, above the line.
        let pic = label_picture(&combat, &line(&combat)).unwrap();
        assert_eq!((pic.width(), pic.height()), (53, 16));
        // Stars seen through the window, around and inside the label,
        // leave its look alone.
        for (x, y) in [(40, 21), (35, 7), (17, 14), (72, 11), (44, 15)] {
            let mut starry = combat.clone();
            fill(&mut starry, x, y, 2, 2, Rgb([235, 238, 240]));
            let s = label(&starry, &line(&starry)).unwrap();
            assert!(
                s.matches(&a),
                "star at {x},{y}: distance {}",
                s.distance(&a)
            );
        }
    }

    #[test]
    fn nothing_found_is_not_an_entry() {
        let mut img = overview(0, 0);
        text(&mut img, 140, 72, 100, Rgb([160, 160, 160]));
        assert_eq!(count(&read(&img)), Some(0));
        // As bright as an entry (a lit structure behind the window), but
        // centred: nothing at the left edge.
        text(&mut img, 140, 96, 100, Rgb([212, 212, 212]));
        assert_eq!(count(&read(&img)), Some(0));
        // Nor with a bright, blurred hull behind the left of its row.
        for y in 90..112u32 {
            for x in 0..60u32 {
                let v = (150 + (x + y) % 8 * 3) as u8;
                img.put_pixel(x, y, Rgb([v, v + 10, v + 30]));
            }
        }
        assert_eq!(count(&read(&img)), Some(0));
        // A real entry next to it still counts.
        text(&mut img, 10, 120, 90, WHITE);
        assert_eq!(count(&read(&img)), Some(1));
    }

    #[test]
    fn a_line_needs_a_label_above_its_middle() {
        // A box below the labels: the line alone isn't a tab's.
        let img = overview(0, 2);
        let below = image::imageops::crop_imm(&img, 5, 25, 110, 225).to_image();
        assert_eq!(read(&below), Reading::NoTab);
        // The window's border, lit by something behind it, 57 px above
        // the tab line as in the game: the tab row isn't an entry.
        for (x, w) in [(0, 300), (10, 80), (200, 40)] {
            let mut lit = RgbImage::from_pixel(300, 290, SPACE);
            image::imageops::replace(&mut lit, &overview(0, 0), 0, 34);
            fill(&mut lit, x, 7, w, 1, Rgb([208, 210, 206]));
            assert_eq!(count(&read(&lit)), Some(0), "border at {x}");
        }
        // The separator lit on the tab line's own row, longer than it.
        for x in [84, 170] {
            let mut lit = overview(0, 2);
            fill(&mut lit, x, 30, 300 - x, 1, Rgb([208, 210, 206]));
            assert_eq!(count(&read(&lit)), Some(2), "separator from {x}");
        }
        // A box that cuts the line short still finds it.
        assert_eq!(count(&read(&crop(&img, 22, 110))), Some(2));
    }

    #[test]
    fn once_set_up_the_line_is_only_looked_for_at_its_row() {
        // The tab line hidden (something bright on the strip), and a lit
        // line under the first entry's name, as under a selected row.
        let mut img = overview(0, 3);
        fill(&mut img, 0, 30, 300, 1, Rgb([45, 52, 55]));
        glyphs(&mut img, 20, 70, &COMBAT, WHITE);
        fill(&mut img, 8, 90, 71, 1, LINE);
        // Anywhere, the row is taken for a tab strip...
        let r = read(&img);
        assert!(
            matches!(r, Reading::Tab { line, .. } if line.y == 90),
            "{r:?}"
        );
        // ...at the tab row, there's no tab.
        assert_eq!(super::read(&img, Some(30)), Reading::NoTab);
        // Back, the line is found a row or two off, as when the client is
        // a pixel taller.
        fill(&mut img, 8, 30, 71, 1, LINE);
        for at in [28, 30, 33] {
            assert_eq!(count(&super::read(&img, Some(at))), Some(3), "at {at}");
        }
        assert_eq!(super::read(&img, Some(26)), Reading::NoTab);
    }

    #[test]
    fn a_lit_header_under_specks_is_not_an_entry() {
        // A bright cloud behind the header: specks right under the line,
        // and the header as bright as an entry.
        for n in [0, 3] {
            let mut img = overview(0, n);
            for x in (20..200).step_by(9) {
                fill(&mut img, x, 37, 2, 2, Rgb([150, 155, 160]));
            }
            text(&mut img, 10, 44, 60, Rgb([225, 225, 225]));
            assert_eq!(count(&read(&img)), Some(n));
        }
    }

    #[test]
    fn a_lit_border_seam_is_not_an_entry() {
        // The window's bottom border: two grey lines with a 2 px gap,
        // lit by ice behind it, and ice at the box's right edge below.
        let mut img = overview(0, 1);
        fill(&mut img, 0, 238, 300, 1, Rgb([57, 65, 71]));
        fill(&mut img, 0, 241, 300, 1, Rgb([57, 65, 71]));
        for x in [20, 70, 150] {
            fill(&mut img, x, 239, 30, 2, Rgb([200, 225, 235]));
        }
        fill(&mut img, 297, 239, 3, 11, Rgb([215, 220, 225]));
        assert_eq!(count(&read(&img)), Some(1));
    }

    #[test]
    fn a_cluster_of_stars_is_not_an_entry() {
        let mut img = overview(0, 1);
        // Seven stars in a row at the left, more to the right.
        for i in 0..7 {
            fill(&mut img, 8 + 9 * i, 121 + i, 1, 2, Rgb([235, 238, 240]));
            fill(&mut img, 120 + 9 * i, 121 + i, 2, 2, Rgb([235, 238, 240]));
        }
        assert_eq!(count(&read(&img)), Some(1));
    }

    #[test]
    fn coloured_rows_still_count() {
        let mut img = overview(0, 0);
        // Purple (fleet) and red (hostile) row backgrounds, white text.
        fill(&mut img, 0, 67, 300, 16, Rgb([110, 50, 170]));
        fill(&mut img, 0, 91, 300, 16, Rgb([150, 20, 20]));
        text(&mut img, 10, 70, 90, WHITE);
        text(&mut img, 10, 94, 90, WHITE);
        assert_eq!(count(&read(&crop(&img, 5, 110))), Some(2));
    }

    #[test]
    fn a_soft_glow_behind_the_list_is_not_an_entry() {
        let mut img = overview(0, 1);
        // A blurred light: bright, grey, but no sharp edges.
        for y in 120..200u32 {
            for x in 0..300u32 {
                let d = ((x as i64 - 60).pow(2) + (y as i64 - 160).pow(2)) as f64;
                let v = (230.0 - d.sqrt() * 2.0).max(30.0) as u8;
                img.put_pixel(x, y, Rgb([v, v, v]));
            }
        }
        assert_eq!(count(&read(&crop(&img, 5, 110))), Some(1));
    }

    #[test]
    fn a_star_on_the_separator_doesnt_make_a_line() {
        let mut img = overview(1, 0);
        fill(&mut img, 40, 30, 2, 1, LINE);
        assert_eq!(read(&crop(&img, 5, 110)), Reading::NoTab);
    }
}
