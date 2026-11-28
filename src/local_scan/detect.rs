//! Count the hostile standing flags in a crop of the Local member list.
//!
//! EVE draws a small coloured flag next to each pilot whose standing it
//! knows, coloured by the overview's colortag settings. With the defaults,
//! hostile flags are red, orange, amber, yellow or teal and friendly ones
//! green, blue or purple (see `hostile_hue`). Every hostile flag is one
//! threat.
//!
//! The Local window is translucent, so the space scene shows through it:
//! a nebula, a sun, a structure's lights, a glow behind a name. Coloured
//! pixels are therefore only a flag when they form one: a square
//! (`FLAG_MIN`..=`FLAG_MAX` a side, 12 px at 100% UI scale) with hard,
//! fully coloured edges, mostly filled with a single hue, and with a
//! white symbol (star, minus, skull...) inside. That symbol can split the
//! coloured pixels apart, so pixels up to `JOIN` apart are one blob. Rows
//! are further apart than that.

use image::RgbImage;
use std::collections::VecDeque;

/// Coloured pixels at most this far apart (in x and in y) belong to the
/// same blob.
const JOIN: i64 = 2;
/// A flag's side, in pixels: 12 at 100% UI scale.
const FLAG_MIN: u32 = 8;
const FLAG_MAX: u32 = 24;
/// The share of a flag's bounding box its colour covers: about 0.82 (the
/// symbol and the corners are the rest).
const MIN_FILL: f32 = 0.6;
/// How far, on average, a flag's pixels stray from its median hue, in
/// degrees: within 5 even on a bright background.
const MAX_HUE_SPREAD: f32 = 10.0;
/// The share of each edge of a flag's bounding box that is coloured: all
/// of it but a corner pixel on a square, a few pixels on a round glow.
const MIN_EDGE: f32 = 0.75;
/// White pixels inside a flag: its symbol, 12 or more at 100% UI scale.
const MIN_SYMBOL: usize = 4;

/// A flag's bounding box in the crop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flag {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Hue in degrees, saturation and value (0..=1) of an RGB pixel.
fn hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let saturation = if max == 0.0 { 0.0 } else { delta / max };
    (hue, saturation, max)
}

/// The hue of a clearly coloured pixel, in -60..300 degrees (reds stay
/// together around 0), or `None` for names (white, grey) and the dark
/// window background. Flags are drawn fairly dark (0.29-0.77 in value), so
/// dim pixels count as long as they are saturated.
fn coloured(r: u8, g: u8, b: u8) -> Option<f32> {
    let (hue, saturation, value) = hsv(r, g, b);
    (saturation >= 0.55 && value >= 0.28).then_some(if hue >= 300.0 { hue - 360.0 } else { hue })
}

/// Whether a flag of this hue is hostile. EVE's default colortags split
/// cleanly by hue: every hostile one is red (war, terrible standing,
/// criminal, security below -5), orange (bad standing, kill right, war
/// with your militia), amber or yellow (suspect, retribution, security
/// below 0, no standing) or teal (limited engagement, 175), while every
/// friendly one is green (corporation, 120), blue (alliance, good and
/// excellent standing, allies, agents: 215-225) or purple (fleet,
/// militia: 275); neutral standing is white.
fn hostile_hue(hue: f32) -> bool {
    (-25.0..=55.0).contains(&hue) || (160.0..=195.0).contains(&hue)
}

#[cfg(test)]
fn is_hostile(r: u8, g: u8, b: u8) -> bool {
    coloured(r, g, b).is_some_and(hostile_hue)
}

/// Every hostile flag in `crop`, top to bottom.
pub fn hostile_flags(crop: &RgbImage) -> Vec<Flag> {
    let (w, h) = (crop.width() as i64, crop.height() as i64);
    let idx = |x: i64, y: i64| (y * w + x) as usize;
    let mut hues: Vec<Option<f32>> = crop.pixels().map(|p| coloured(p[0], p[1], p[2])).collect();
    let mut flags = Vec::new();
    let mut queue = VecDeque::new();
    let mut blob = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let Some(hue) = hues[idx(x, y)].take() else {
                continue;
            };
            blob.clear();
            queue.push_back((x, y, hue));
            let (mut x0, mut y0, mut x1, mut y1) = (x, y, x, y);
            while let Some((px, py, hue)) = queue.pop_front() {
                blob.push((px as u32, py as u32, hue));
                (x0, y0, x1, y1) = (x0.min(px), y0.min(py), x1.max(px), y1.max(py));
                for ny in (py - JOIN).max(0)..=(py + JOIN).min(h - 1) {
                    for nx in (px - JOIN).max(0)..=(px + JOIN).min(w - 1) {
                        if let Some(hue) = hues[idx(nx, ny)].take() {
                            queue.push_back((nx, ny, hue));
                        }
                    }
                }
            }
            let flag = Flag {
                x: x0 as u32,
                y: y0 as u32,
                width: (x1 - x0 + 1) as u32,
                height: (y1 - y0 + 1) as u32,
            };
            if flag_hue(crop, &flag, &mut blob).is_some_and(hostile_hue) {
                flags.push(flag);
            }
        }
    }
    flags.sort_by_key(|f| (f.y, f.x));
    flags
}

/// The hue of the flag a blob of coloured pixels (x, y, hue) with this
/// bounding box is, or `None` when it isn't shaped and coloured like one.
fn flag_hue(crop: &RgbImage, bounds: &Flag, blob: &mut [(u32, u32, f32)]) -> Option<f32> {
    let Flag {
        x,
        y,
        width: w,
        height: h,
    } = *bounds;
    let sized = |side| (FLAG_MIN..=FLAG_MAX).contains(&side);
    if !sized(w) || !sized(h) || w.abs_diff(h) > 2 {
        return None;
    }
    if (blob.len() as f32) < MIN_FILL * (w * h) as f32 {
        return None;
    }
    // Square, hard edges.
    let (mut top, mut bottom, mut left, mut right) = (0, 0, 0, 0);
    for &(px, py, _) in blob.iter() {
        top += (py == y) as u32;
        bottom += (py == y + h - 1) as u32;
        left += (px == x) as u32;
        right += (px == x + w - 1) as u32;
    }
    let full = |n: u32, side: u32| n as f32 >= MIN_EDGE * side as f32;
    if !(full(top, w) && full(bottom, w) && full(left, h) && full(right, h)) {
        return None;
    }
    // A white symbol inside.
    let symbol = (y + 1..y + h - 1)
        .flat_map(|py| (x + 1..x + w - 1).map(move |px| (px, py)))
        .filter(|&(px, py)| {
            let p = crop.get_pixel(px, py);
            let (_, saturation, value) = hsv(p[0], p[1], p[2]);
            saturation < 0.25 && value > 0.75
        })
        .count();
    if symbol < MIN_SYMBOL {
        return None;
    }
    // One hue.
    blob.sort_by(|a, b| a.2.total_cmp(&b.2));
    let median = blob[blob.len() / 2].2;
    let spread = blob.iter().map(|b| (b.2 - median).abs()).sum::<f32>() / blob.len() as f32;
    (spread <= MAX_HUE_SPREAD).then_some(median)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    const BACKGROUND: Rgb<u8> = Rgb([18, 20, 22]);
    const ORANGE: Rgb<u8> = Rgb([255, 128, 0]);
    const RED: Rgb<u8> = Rgb([200, 20, 20]);
    const BLUE: Rgb<u8> = Rgb([40, 90, 220]);
    const GREEN: Rgb<u8> = Rgb([40, 180, 60]);
    const PURPLE: Rgb<u8> = Rgb([150, 60, 200]);
    const WHITE: Rgb<u8> = Rgb([230, 230, 230]);

    /// A 10x10 flag at row `row` (18 px rows) with a white minus sign
    /// across its middle.
    fn flag(img: &mut RgbImage, row: u32, color: Rgb<u8>) {
        let top = row * 18 + 4;
        for y in top..top + 10 {
            for x in 2..12 {
                img.put_pixel(x, y, color);
            }
        }
        for x in 4..10 {
            img.put_pixel(x, top + 4, WHITE);
            img.put_pixel(x, top + 5, WHITE);
        }
    }

    fn list(colors: &[Rgb<u8>]) -> RgbImage {
        let mut img = RgbImage::from_pixel(120, colors.len() as u32 * 18, BACKGROUND);
        for (row, color) in colors.iter().enumerate() {
            flag(&mut img, row as u32, *color);
            // The name: grey text to the right of the flag.
            for x in 16..90 {
                img.put_pixel(x, row as u32 * 18 + 9, Rgb([170, 170, 170]));
            }
        }
        img
    }

    #[test]
    fn classifies_colors() {
        assert!(is_hostile(ORANGE[0], ORANGE[1], ORANGE[2]));
        assert!(is_hostile(RED[0], RED[1], RED[2]));
        for c in [BLUE, GREEN, PURPLE, WHITE, BACKGROUND] {
            assert!(!is_hostile(c[0], c[1], c[2]), "{c:?}");
        }
        // A flag drawn as dark as EVE's blue ones still counts.
        assert!(is_hostile(110, 60, 16));
        // EVE's default colortags, measured from the overview settings.
        let hostile = [
            [104, 11, 13],  // at war, security below -5, terrible standing
            [3, 111, 101],  // limited engagement
            [136, 56, 13],  // at war with your militia, kill right, bad standing
            [150, 4, 4],    // criminal
            [170, 123, 41], // retribution timer, suspect
            [136, 99, 11],  // security below 0, no standing
        ];
        for [r, g, b] in hostile {
            assert!(is_hostile(r, g, b), "{:?}", [r, g, b]);
        }
        let friendly = [
            [120, 35, 178], // fleet
            [24, 120, 25],  // corporation
            [5, 34, 121],   // alliance, excellent standing, war ally
            [43, 101, 197], // good standing, agent
            [62, 6, 102],   // militia
        ];
        for [r, g, b] in friendly {
            assert!(!is_hostile(r, g, b), "{:?}", [r, g, b]);
        }
        // Near-black or washed-out orange (skin, wood) is not a flag.
        assert!(!is_hostile(60, 35, 12));
        assert!(!is_hostile(230, 190, 160));
    }

    #[test]
    fn counts_one_per_hostile_row() {
        let img = list(&[BLUE, ORANGE, GREEN, RED, PURPLE, ORANGE]);
        let flags = hostile_flags(&img);
        assert_eq!(flags.len(), 3);
        assert_eq!(flags[0].y, 18 + 4);
        assert_eq!((flags[0].width, flags[0].height), (10, 10));
    }

    #[test]
    fn ignores_friendly_list_and_specks() {
        let mut img = list(&[BLUE, GREEN, PURPLE]);
        img.put_pixel(100, 5, ORANGE);
        img.put_pixel(101, 5, ORANGE);
        assert!(hostile_flags(&img).is_empty());
    }

    #[test]
    fn counts_teal_limited_engagement() {
        let teal = Rgb([3, 111, 101]);
        let alliance = Rgb([5, 34, 121]);
        assert_eq!(hostile_flags(&list(&[alliance, teal, alliance])).len(), 1);
    }

    /// An orange nebula seen through the translucent window, as measured
    /// in a client: a big soft gradient and a sparse patch next to it.
    #[test]
    fn ignores_a_nebula_behind_the_window() {
        let mut img = list(&[BLUE, ORANGE, BLUE, BLUE]);
        for y in 0..27 {
            for x in 60..108 {
                let v = 70 + (x + y) % 50;
                img.put_pixel(x, y, Rgb([v as u8, (v / 2) as u8, (v * 3 / 10) as u8]));
            }
        }
        for y in 40..50 {
            for x in 60..73 {
                if (x + y) % 3 == 0 {
                    img.put_pixel(x, y, Rgb([79, 29, 18]));
                }
            }
        }
        let flags = hostile_flags(&img);
        assert_eq!(flags.len(), 1, "{flags:?}");
        assert_eq!(flags[0].y, 18 + 4);
    }

    #[test]
    fn a_flag_needs_one_hue() {
        // Square and full, but half orange, half yellow-green.
        let mut img = RgbImage::from_pixel(30, 30, BACKGROUND);
        for y in 5..17 {
            for x in 5..17 {
                let c = if x < 11 { ORANGE } else { Rgb([150, 200, 20]) };
                img.put_pixel(x, y, c);
            }
        }
        for x in 8..14 {
            img.put_pixel(x, 10, WHITE);
            img.put_pixel(x, 11, WHITE);
        }
        assert!(hostile_flags(&img).is_empty());
    }

    /// A round orange light (a structure's lamp) behind the window: flag
    /// sized, filled and of one hue, but round, and with no symbol.
    #[test]
    fn ignores_a_round_glow() {
        let mut img = RgbImage::from_pixel(40, 40, BACKGROUND);
        for y in 0..40i32 {
            for x in 0..40i32 {
                if (x - 20).pow(2) + (y - 20).pow(2) <= 49 {
                    img.put_pixel(x as u32, y as u32, Rgb([150, 80, 20]));
                }
            }
        }
        assert!(hostile_flags(&img).is_empty());
        // Even with white text across it.
        for x in 15..26 {
            img.put_pixel(x, 20, WHITE);
        }
        assert!(hostile_flags(&img).is_empty());
    }

    /// An orange square without a symbol: a lit window, not a flag.
    #[test]
    fn a_flag_needs_a_symbol() {
        let mut img = RgbImage::from_pixel(30, 30, BACKGROUND);
        for y in 5..17 {
            for x in 5..17 {
                img.put_pixel(x, y, ORANGE);
            }
        }
        assert!(hostile_flags(&img).is_empty());
    }
}
