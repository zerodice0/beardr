//! Original, allocation-free terminal cell geometry; no font data or rasterizer is used.
//!
//! Every outward box arm reaches the supplied cell boundary exactly. Stroke widths
//! depend only on the cell dimensions, so equally sized neighbouring cells join.
//! Curves, diagonals and Powerline separators use at most one-pixel-high solid
//! strips rather than antialiasing. Shades use a screen-aligned 2×2 ordered pattern.
//! The caller supplies the foreground colour and any clipping outside the cell.

/// Whether this module owns the character, including the intentionally empty U+2800.
pub fn is_procedural(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259f | 0x2800..=0x28ff | 0xe0b0..=0xe0b3)
}

/// Emit solid foreground rectangles `[x, y, width, height]` inside `rect`.
///
/// Unsupported characters, empty braille and non-finite or non-positive cell
/// rectangles emit nothing. Emitted rectangles can overlap at stroke junctions.
pub fn draw(c: char, rect: [f32; 4], emit: impl FnMut([f32; 4])) {
    let [x, y, w, h] = rect;
    if !is_procedural(c)
        || !rect.iter().all(|v| v.is_finite())
        || w <= 0.0
        || h <= 0.0
        || !(x + w).is_finite()
        || !(y + h).is_finite()
    {
        return;
    }
    let thin = (w.min(h) / 8.0).max(1.0).min(w.min(h) / 3.0);
    let mut cell = Cell { x, y, w, h, thin, emit };
    match c as u32 {
        code @ 0x2500..=0x257f => draw_box(&mut cell, code),
        code @ 0x2580..=0x259f => draw_block(&mut cell, code),
        code @ 0x2800..=0x28ff => draw_braille(&mut cell, (code - 0x2800) as u8),
        code @ 0xe0b0..=0xe0b3 => draw_powerline(&mut cell, code),
        _ => unreachable!(),
    }
}

/// Rasterize the original rectangles at terminal pixel centers. The two
/// phase bits keep the screen-aligned shade pattern continuous between cells.
pub fn mask(c: char, width: usize, height: usize, phase: u8) -> Vec<u8> {
    let x = f32::from(phase & 1);
    let y = f32::from(phase >> 1);
    let mut pixels = vec![0; width * height];
    let pixel = |v: f32, limit: usize| ((v - 0.5).ceil() as usize).min(limit);
    draw(c, [x, y, width as f32, height as f32], |[left, top, w, h]| {
        let (l, r) = (pixel(left - x, width), pixel(left - x + w, width));
        for row in pixel(top - y, height)..pixel(top - y + h, height) {
            pixels[row * width + l..row * width + r].fill(255);
        }
    });
    pixels
}

struct Cell<F> {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    thin: f32,
    emit: F,
}

impl<F: FnMut([f32; 4])> Cell<F> {
    /// Local endpoint coordinates keep shared cell edges exact after clipping.
    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let left = self.x + x0.max(0.0);
        let top = self.y + y0.max(0.0);
        let right = self.x + x1.min(self.w);
        let bottom = self.y + y1.min(self.h);
        if right > left && bottom > top {
            (self.emit)([left, top, right - left, bottom - top]);
        }
    }

    fn width(&self, weight: u8) -> f32 {
        if weight == 2 { self.thin * 2.0 } else { self.thin }
    }
}

// Directions are left, right, up, down; weights are absent/light/heavy/double.
// This is a static transcription of Unicode's connection names, not font outlines.
const BOX_ARMS: [[u8; 4]; 128] = [
    [1, 1, 0, 0], // U+2500 light horizontal
    [2, 2, 0, 0], // U+2501 heavy horizontal
    [0, 0, 1, 1], // U+2502 light vertical
    [0, 0, 2, 2], // U+2503 heavy vertical
    [1, 1, 0, 0], // U+2504 light triple dash horizontal
    [2, 2, 0, 0], // U+2505 heavy triple dash horizontal
    [0, 0, 1, 1], // U+2506 light triple dash vertical
    [0, 0, 2, 2], // U+2507 heavy triple dash vertical
    [1, 1, 0, 0], // U+2508 light quadruple dash horizontal
    [2, 2, 0, 0], // U+2509 heavy quadruple dash horizontal
    [0, 0, 1, 1], // U+250A light quadruple dash vertical
    [0, 0, 2, 2], // U+250B heavy quadruple dash vertical
    [0, 1, 0, 1], // U+250C light down and right
    [0, 2, 0, 1], // U+250D down light and right heavy
    [0, 1, 0, 2], // U+250E down heavy and right light
    [0, 2, 0, 2], // U+250F heavy down and right
    [1, 0, 0, 1], // U+2510 light down and left
    [2, 0, 0, 1], // U+2511 down light and left heavy
    [1, 0, 0, 2], // U+2512 down heavy and left light
    [2, 0, 0, 2], // U+2513 heavy down and left
    [0, 1, 1, 0], // U+2514 light up and right
    [0, 2, 1, 0], // U+2515 up light and right heavy
    [0, 1, 2, 0], // U+2516 up heavy and right light
    [0, 2, 2, 0], // U+2517 heavy up and right
    [1, 0, 1, 0], // U+2518 light up and left
    [2, 0, 1, 0], // U+2519 up light and left heavy
    [1, 0, 2, 0], // U+251A up heavy and left light
    [2, 0, 2, 0], // U+251B heavy up and left
    [0, 1, 1, 1], // U+251C light vertical and right
    [0, 2, 1, 1], // U+251D vertical light and right heavy
    [0, 1, 2, 1], // U+251E up heavy and right down light
    [0, 1, 1, 2], // U+251F down heavy and right up light
    [0, 1, 2, 2], // U+2520 vertical heavy and right light
    [0, 2, 2, 1], // U+2521 down light and right up heavy
    [0, 2, 1, 2], // U+2522 up light and right down heavy
    [0, 2, 2, 2], // U+2523 heavy vertical and right
    [1, 0, 1, 1], // U+2524 light vertical and left
    [2, 0, 1, 1], // U+2525 vertical light and left heavy
    [1, 0, 2, 1], // U+2526 up heavy and left down light
    [1, 0, 1, 2], // U+2527 down heavy and left up light
    [1, 0, 2, 2], // U+2528 vertical heavy and left light
    [2, 0, 2, 1], // U+2529 down light and left up heavy
    [2, 0, 1, 2], // U+252A up light and left down heavy
    [2, 0, 2, 2], // U+252B heavy vertical and left
    [1, 1, 0, 1], // U+252C light down and horizontal
    [2, 1, 0, 1], // U+252D left heavy and right down light
    [1, 2, 0, 1], // U+252E right heavy and left down light
    [2, 2, 0, 1], // U+252F down light and horizontal heavy
    [1, 1, 0, 2], // U+2530 down heavy and horizontal light
    [2, 1, 0, 2], // U+2531 right light and left down heavy
    [1, 2, 0, 2], // U+2532 left light and right down heavy
    [2, 2, 0, 2], // U+2533 heavy down and horizontal
    [1, 1, 1, 0], // U+2534 light up and horizontal
    [2, 1, 1, 0], // U+2535 left heavy and right up light
    [1, 2, 1, 0], // U+2536 right heavy and left up light
    [2, 2, 1, 0], // U+2537 up light and horizontal heavy
    [1, 1, 2, 0], // U+2538 up heavy and horizontal light
    [2, 1, 2, 0], // U+2539 right light and left up heavy
    [1, 2, 2, 0], // U+253A left light and right up heavy
    [2, 2, 2, 0], // U+253B heavy up and horizontal
    [1, 1, 1, 1], // U+253C light vertical and horizontal
    [2, 1, 1, 1], // U+253D left heavy and right vertical light
    [1, 2, 1, 1], // U+253E right heavy and left vertical light
    [2, 2, 1, 1], // U+253F vertical light and horizontal heavy
    [1, 1, 2, 1], // U+2540 up heavy and down horizontal light
    [1, 1, 1, 2], // U+2541 down heavy and up horizontal light
    [1, 1, 2, 2], // U+2542 vertical heavy and horizontal light
    [2, 1, 2, 1], // U+2543 left up heavy and right down light
    [1, 2, 2, 1], // U+2544 right up heavy and left down light
    [2, 1, 1, 2], // U+2545 left down heavy and right up light
    [1, 2, 1, 2], // U+2546 right down heavy and left up light
    [2, 2, 2, 1], // U+2547 down light and up horizontal heavy
    [2, 2, 1, 2], // U+2548 up light and down horizontal heavy
    [2, 1, 2, 2], // U+2549 right light and left vertical heavy
    [1, 2, 2, 2], // U+254A left light and right vertical heavy
    [2, 2, 2, 2], // U+254B heavy vertical and horizontal
    [1, 1, 0, 0], // U+254C light double dash horizontal
    [2, 2, 0, 0], // U+254D heavy double dash horizontal
    [0, 0, 1, 1], // U+254E light double dash vertical
    [0, 0, 2, 2], // U+254F heavy double dash vertical
    [3, 3, 0, 0], // U+2550 double horizontal
    [0, 0, 3, 3], // U+2551 double vertical
    [0, 3, 0, 1], // U+2552 down single and right double
    [0, 1, 0, 3], // U+2553 down double and right single
    [0, 3, 0, 3], // U+2554 double down and right
    [3, 0, 0, 1], // U+2555 down single and left double
    [1, 0, 0, 3], // U+2556 down double and left single
    [3, 0, 0, 3], // U+2557 double down and left
    [0, 3, 1, 0], // U+2558 up single and right double
    [0, 1, 3, 0], // U+2559 up double and right single
    [0, 3, 3, 0], // U+255A double up and right
    [3, 0, 1, 0], // U+255B up single and left double
    [1, 0, 3, 0], // U+255C up double and left single
    [3, 0, 3, 0], // U+255D double up and left
    [0, 3, 1, 1], // U+255E vertical single and right double
    [0, 1, 3, 3], // U+255F vertical double and right single
    [0, 3, 3, 3], // U+2560 double vertical and right
    [3, 0, 1, 1], // U+2561 vertical single and left double
    [1, 0, 3, 3], // U+2562 vertical double and left single
    [3, 0, 3, 3], // U+2563 double vertical and left
    [3, 3, 0, 1], // U+2564 down single and horizontal double
    [1, 1, 0, 3], // U+2565 down double and horizontal single
    [3, 3, 0, 3], // U+2566 double down and horizontal
    [3, 3, 1, 0], // U+2567 up single and horizontal double
    [1, 1, 3, 0], // U+2568 up double and horizontal single
    [3, 3, 3, 0], // U+2569 double up and horizontal
    [3, 3, 1, 1], // U+256A vertical single and horizontal double
    [1, 1, 3, 3], // U+256B vertical double and horizontal single
    [3, 3, 3, 3], // U+256C double vertical and horizontal
    [0, 1, 0, 1], // U+256D light arc down and right
    [1, 0, 0, 1], // U+256E light arc down and left
    [1, 0, 1, 0], // U+256F light arc up and left
    [0, 1, 1, 0], // U+2570 light arc up and right
    [0, 0, 0, 0], // U+2571 light diagonal upper right to lower left
    [0, 0, 0, 0], // U+2572 light diagonal upper left to lower right
    [0, 0, 0, 0], // U+2573 light diagonal cross
    [1, 0, 0, 0], // U+2574 light left
    [0, 0, 1, 0], // U+2575 light up
    [0, 1, 0, 0], // U+2576 light right
    [0, 0, 0, 1], // U+2577 light down
    [2, 0, 0, 0], // U+2578 heavy left
    [0, 0, 2, 0], // U+2579 heavy up
    [0, 2, 0, 0], // U+257A heavy right
    [0, 0, 0, 2], // U+257B heavy down
    [1, 2, 0, 0], // U+257C light left and heavy right
    [0, 0, 1, 2], // U+257D light up and heavy down
    [2, 1, 0, 0], // U+257E heavy left and light right
    [0, 0, 2, 1], // U+257F heavy up and light down
];

fn draw_box<F: FnMut([f32; 4])>(cell: &mut Cell<F>, code: u32) {
    let arms = BOX_ARMS[(code - 0x2500) as usize];
    match code {
        0x2504..=0x250b | 0x254c..=0x254f => {
            let count = if code >= 0x254c { 2 } else if code >= 0x2508 { 4 } else { 3 };
            draw_dashes(cell, arms, count);
        }
        0x256d..=0x2570 => draw_rounded(cell, arms[1] != 0, arms[3] != 0),
        0x2571..=0x2573 => {
            if code != 0x2572 {
                draw_diagonal(cell, false);
            }
            if code != 0x2571 {
                draw_diagonal(cell, true);
            }
        }
        _ => {
            // Rotate the same arm algorithm for horizontal and vertical strokes.
            for direction in 0..4 {
                if arms[direction] != 0 {
                    draw_arm(cell, arms, direction);
                }
            }
        }
    }
}

fn draw_arm<F: FnMut([f32; 4])>(cell: &mut Cell<F>, arms: [u8; 4], direction: usize) {
    let horizontal = direction < 2;
    let positive = direction % 2 == 1;
    let along = if horizontal { cell.w } else { cell.h };
    let across = if horizontal { cell.h } else { cell.w };
    let middle = along / 2.0;
    let cross_middle = across / 2.0;
    let perpendicular = if horizontal { [arms[2], arms[3]] } else { [arms[0], arms[1]] };
    let weight = arms[direction];
    let thickness = cell.width(weight);
    let half = thickness / 2.0;
    let double = weight == 3;
    let lanes = if double { 2 } else { 1 };
    for lane in 0..lanes {
        let offset = if double {
            if lane == 0 { -cell.thin } else { cell.thin }
        } else {
            0.0
        };
        let end = if double {
            // Each double corner turns into the matching perpendicular lane.
            // With no perpendicular arm on this side, take the outer turn.
            // This also leaves the intentional central gaps in double tees/crosses.
            let toward = perpendicular[lane];
            let away = perpendicular[1 - lane];
            let sign = if positive { 1.0 } else { -1.0 };
            if toward == 3 {
                middle + sign * cell.thin
            } else if toward != 0 {
                middle
            } else if away == 3 {
                middle - sign * cell.thin
            } else {
                middle
            }
        } else if perpendicular.contains(&3) {
            // A single arm spans both lanes of an intersecting double arm.
            middle + if positive { -cell.thin } else { cell.thin }
        } else {
            middle
        };
        let joint_half = if perpendicular.iter().any(|&w| w != 0) {
            // Extend into the perpendicular stroke, but never beyond its edge.
            if double { cell.thin / 2.0 } else {
                perpendicular.iter().map(|&w| if w == 0 { 0.0 } else { cell.width(w) / 2.0 })
                    .fold(0.0, f32::max)
            }
        } else {
            0.0
        };
        let (start, end) = if positive { (end - joint_half, along) } else { (0.0, end + joint_half) };
        let lower = cross_middle + offset - half;
        let upper = cross_middle + offset + half;
        if horizontal {
            cell.rect(start, lower, end, upper);
        } else {
            cell.rect(lower, start, upper, end);
        }
    }
}

fn draw_dashes<F: FnMut([f32; 4])>(cell: &mut Cell<F>, arms: [u8; 4], count: usize) {
    let horizontal = arms[0] != 0;
    let thickness = cell.width(if horizontal { arms[0] } else { arms[2] });
    let length = if horizontal { cell.w } else { cell.h };
    let center = if horizontal { cell.h / 2.0 } else { cell.w / 2.0 };
    // Half dashes at either cell edge make the periodic pattern continuous
    // across cells, without introducing an extra gap at every cell boundary.
    let period = length / count as f32;
    let half_dash = period / 3.0;
    for i in 0..=count {
        let center_along = if i == count { length } else { i as f32 * period };
        if horizontal {
            cell.rect(center_along - half_dash, center - thickness / 2.0,
                center_along + half_dash, center + thickness / 2.0);
        } else {
            cell.rect(center - thickness / 2.0, center_along - half_dash,
                center + thickness / 2.0, center_along + half_dash);
        }
    }
}

/// Reflect canonical right/down corner coordinates around the cell centre.
fn corner_rect<F: FnMut([f32; 4])>(cell: &mut Cell<F>, right: bool, down: bool, r: [f32; 4]) {
    let [x0, y0, x1, y1] = r;
    let (x0, x1) = if right { (cell.w / 2.0 + x0, cell.w / 2.0 + x1) }
        else { (cell.w / 2.0 - x1, cell.w / 2.0 - x0) };
    let (y0, y1) = if down { (cell.h / 2.0 + y0, cell.h / 2.0 + y1) }
        else { (cell.h / 2.0 - y1, cell.h / 2.0 - y0) };
    cell.rect(x0, y0, x1, y1);
}

fn draw_rounded<F: FnMut([f32; 4])>(cell: &mut Cell<F>, right: bool, down: bool) {
    let radius = cell.w.min(cell.h) / 4.0;
    let half = cell.thin / 2.0;
    let (half_width, half_height) = (cell.w / 2.0, cell.h / 2.0);
    corner_rect(cell, right, down, [radius, -half, half_width, half]);
    corner_rect(cell, right, down, [-half, radius, half, half_height]);
    let outer = radius + half;
    let inner = (radius - half).max(0.0);
    let rows = (radius + half).ceil() as usize;
    let step = (radius + half) / rows as f32;
    for row in 0..rows {
        let y0 = -half + row as f32 * step;
        let y1 = if row + 1 == rows { radius } else { -half + (row + 1) as f32 * step };
        let dy = radius - (y0 + y1) / 2.0;
        let x0 = radius - (outer * outer - dy * dy).max(0.0).sqrt();
        let x1 = radius - (inner * inner - dy * dy).max(0.0).sqrt();
        corner_rect(cell, right, down, [x0, y0, x1, y1]);
    }
}

fn draw_diagonal<F: FnMut([f32; 4])>(cell: &mut Cell<F>, descending: bool) {
    let rows = cell.h.ceil() as usize;
    let step = cell.h / rows as f32;
    let slope = cell.w / cell.h;
    let half = cell.thin * (1.0 + slope * slope).sqrt() / 2.0;
    for row in 0..rows {
        let y0 = row as f32 * step;
        let y1 = if row + 1 == rows { cell.h } else { (row + 1) as f32 * step };
        let x0 = cell.w * (y0 / cell.h);
        let x1 = cell.w * (y1 / cell.h);
        if descending {
            cell.rect(x0 - half, y0, x1 + half, y1);
        } else {
            cell.rect(cell.w - x1 - half, y0, cell.w - x0 + half, y1);
        }
    }
}

fn draw_block<F: FnMut([f32; 4])>(cell: &mut Cell<F>, code: u32) {
    let (w, h) = (cell.w, cell.h);
    match code {
        0x2580 => cell.rect(0.0, 0.0, w, h / 2.0),
        0x2581..=0x2588 => cell.rect(0.0, h * (8 - (code - 0x2580)) as f32 / 8.0, w, h),
        0x2589..=0x258f => cell.rect(0.0, 0.0, w * (0x2590 - code) as f32 / 8.0, h),
        0x2590 => cell.rect(w / 2.0, 0.0, w, h),
        0x2591..=0x2593 => draw_shade(cell, code - 0x2590),
        0x2594 => cell.rect(0.0, 0.0, w, h / 8.0),
        0x2595 => cell.rect(w * 7.0 / 8.0, 0.0, w, h),
        0x2596..=0x259f => {
            // Bits: upper left, upper right, lower left, lower right.
            const QUADRANTS: [u8; 10] = [0b0100, 0b1000, 0b0001, 0b1101, 0b1001,
                0b0111, 0b1011, 0b0010, 0b0110, 0b1110];
            let mask = QUADRANTS[(code - 0x2596) as usize];
            for quadrant in 0..4 {
                if mask & (1 << quadrant) != 0 {
                    let x = (quadrant % 2) as f32 * w / 2.0;
                    let y = (quadrant / 2) as f32 * h / 2.0;
                    cell.rect(x, y, x + w / 2.0, y + h / 2.0);
                }
            }
        }
        _ => unreachable!(),
    }
}

fn draw_shade<F: FnMut([f32; 4])>(cell: &mut Cell<F>, level: u32) {
    // Global phase avoids resetting the stipple at odd-width/fractional cells.
    // Integer loop indices are local, keeping fractional translations intact.
    let base_x = cell.x.floor();
    let base_y = cell.y.floor();
    let columns = (cell.x + cell.w - base_x).ceil() as usize;
    let rows = (cell.y + cell.h - base_y).ceil() as usize;
    let phase_x = base_x.rem_euclid(2.0) as usize;
    let phase_y = base_y.rem_euclid(2.0) as usize;
    for row in 0..rows {
        let y = base_y - cell.y + row as f32;
        let odd_row = (row + phase_y) % 2 != 0;
        if level == 3 && !odd_row {
            cell.rect(0.0, y, cell.w, y + 1.0);
            continue;
        }
        if level == 1 && odd_row {
            continue;
        }
        let parity = if odd_row { 1 } else { 0 };
        let start = (parity + phase_x) % 2;
        for column in (start..columns).step_by(2) {
            let x = base_x - cell.x + column as f32;
            cell.rect(x, y, x + 1.0, y + 1.0);
        }
    }
}

fn draw_braille<F: FnMut([f32; 4])>(cell: &mut Cell<F>, mask: u8) {
    if mask == 0 {
        return;
    }
    // Unicode's bottom pair are dots 7/8, not dots 4/8 of a row-major bitmap.
    const DOTS: [(u8, u8); 8] = [(0, 0), (0, 1), (0, 2), (1, 0),
        (1, 1), (1, 2), (0, 3), (1, 3)];
    let radius = (cell.w * 0.12).min(cell.h * 0.08);
    let rows = (radius * 2.0).ceil() as usize;
    let step = radius * 2.0 / rows as f32;
    for (bit, &(column, row)) in DOTS.iter().enumerate() {
        if mask & (1 << bit) == 0 {
            continue;
        }
        let cx = cell.w * (0.25 + column as f32 * 0.5);
        let cy = cell.h * (0.125 + row as f32 * 0.25);
        for strip in 0..rows {
            let y0 = cy - radius + strip as f32 * step;
            let y1 = if strip + 1 == rows { cy + radius }
                else { cy - radius + (strip + 1) as f32 * step };
            let dy = (y0 + y1) / 2.0 - cy;
            let half = (radius * radius - dy * dy).max(0.0).sqrt();
            cell.rect(cx - half, y0, cx + half, y1);
        }
    }
}

fn draw_powerline<F: FnMut([f32; 4])>(cell: &mut Cell<F>, code: u32) {
    let left = code >= 0xe0b2;
    let outline = code % 2 == 1;
    let rows = cell.h.ceil() as usize;
    let step = cell.h / rows as f32;
    let slope = 2.0 * cell.w / cell.h;
    let half = cell.thin * (1.0 + slope * slope).sqrt() / 2.0;
    for row in 0..rows {
        let y0 = row as f32 * step;
        let y1 = if row + 1 == rows { cell.h } else { (row + 1) as f32 * step };
        let edge0 = cell.w * (1.0 - (2.0 * y0 / cell.h - 1.0).abs());
        let edge1 = cell.w * (1.0 - (2.0 * y1 / cell.h - 1.0).abs());
        // Include the exact apex when a strip straddles the cell midline.
        let edge_max = if y0 <= cell.h / 2.0 && y1 >= cell.h / 2.0 { cell.w }
            else { edge0.max(edge1) };
        let x0 = if outline { edge0.min(edge1) - half } else { 0.0 };
        let x1 = if outline { edge_max + half } else { edge_max };
        if left {
            cell.rect(cell.w - x1, y0, cell.w - x0, y1);
        } else {
            cell.rect(x0, y0, x1, y1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangles(c: char, rect: [f32; 4]) -> Vec<[f32; 4]> {
        let mut result = Vec::new();
        draw(c, rect, |r| result.push(r));
        result
    }

    fn covers(rects: &[[f32; 4]], x: f32, y: f32) -> bool {
        rects.iter().any(|r| x >= r[0] && x <= r[0] + r[2]
            && y >= r[1] && y <= r[1] + r[3])
    }

    #[test]
    fn every_owned_character_is_bounded_and_drawn_except_blank_braille() {
        for (first, last) in [(0x2500, 0x259f), (0x2800, 0x28ff), (0xe0b0, 0xe0b3)] {
            for code in first..=last {
                let c = char::from_u32(code).unwrap();
                assert!(is_procedural(c));
                let rects = rectangles(c, [3.25, -2.5, 11.5, 23.0]);
                assert_eq!(rects.is_empty(), code == 0x2800, "U+{code:04X}");
                for [x, y, w, h] in rects {
                    assert!(x.is_finite() && y.is_finite() && w > 0.0 && h > 0.0);
                    assert!(x >= 3.25 && y >= -2.5 && x + w <= 14.75 && y + h <= 20.5,
                        "U+{code:04X}: {x}, {y}, {w}, {h}");
                }
            }
        }
        for c in ['A', '\u{24ff}', '\u{25a0}', '\u{27ff}', '\u{2900}', '\u{e0af}', '\u{e0b4}'] {
            assert!(!is_procedural(c));
            assert!(rectangles(c, [0.0, 0.0, 10.0, 20.0]).is_empty());
        }
    }

    #[test]
    fn all_box_arms_reach_exact_cell_edges_with_matching_weight() {
        let (w, h) = (12.0, 24.0);
        let thin = 1.5;
        for code in 0x2500..=0x257f {
            let rects = rectangles(char::from_u32(code).unwrap(), [0.0, 0.0, w, h]);
            for (direction, weight) in BOX_ARMS[(code - 0x2500) as usize].into_iter().enumerate() {
                if weight == 0 {
                    continue;
                }
                let offsets: &[f32] = if weight == 3 { &[-thin, thin] } else { &[0.0] };
                for &offset in offsets {
                    let (x, y) = match direction {
                        0 => (0.0, h / 2.0 + offset),
                        1 => (w, h / 2.0 + offset),
                        2 => (w / 2.0 + offset, 0.0),
                        _ => (w / 2.0 + offset, h),
                    };
                    assert!(covers(&rects, x, y), "U+{code:04X}, direction {direction}");
                }
            }
        }
    }

    #[test]
    fn adjacent_double_and_dashed_cells_join_without_boundary_gaps() {
        for (c, horizontal) in [('═', true), ('║', false), ('┄', true), ('┇', false),
            ('┈', true), ('┋', false), ('╌', true), ('╏', false)] {
            let a = rectangles(c, [0.25, 0.5, 12.0, 24.0]);
            let b = rectangles(c, if horizontal { [12.25, 0.5, 12.0, 24.0] }
                else { [0.25, 24.5, 12.0, 24.0] });
            for offset in if c == '═' || c == '║' { [-1.5, 1.5] } else { [0.0, 0.0] } {
                let (x, y) = if horizontal { (12.25, 12.5 + offset) }
                    else { (6.25 + offset, 24.5) };
                assert!(covers(&a, x, y) && covers(&b, x, y), "{c}");
            }
        }
    }

    #[test]
    fn double_corner_keeps_two_separate_lanes() {
        let r = rectangles('╔', [0.0, 0.0, 16.0, 32.0]);
        assert!(covers(&r, 6.0, 14.0));
        assert!(covers(&r, 10.0, 18.0));
        assert!(!covers(&r, 8.0, 16.0));
        assert!(!covers(&r, 14.0, 16.0));
        assert!(!covers(&r, 8.0, 24.0));
    }

    #[test]
    fn blocks_use_exact_eighths_and_quadrants() {
        assert_eq!(rectangles('▀', [0.0, 0.0, 16.0, 32.0]), vec![[0.0, 0.0, 16.0, 16.0]]);
        assert_eq!(rectangles('▁', [0.0, 0.0, 16.0, 32.0]), vec![[0.0, 28.0, 16.0, 4.0]]);
        assert_eq!(rectangles('█', [0.0, 0.0, 16.0, 32.0]), vec![[0.0, 0.0, 16.0, 32.0]]);
        assert_eq!(rectangles('▏', [0.0, 0.0, 16.0, 32.0]), vec![[0.0, 0.0, 2.0, 32.0]]);
        let diagonal = rectangles('▚', [0.0, 0.0, 16.0, 32.0]);
        assert!(covers(&diagonal, 4.0, 8.0) && covers(&diagonal, 12.0, 24.0));
        assert!(!covers(&diagonal, 12.0, 8.0) && !covers(&diagonal, 4.0, 24.0));
    }

    #[test]
    fn shades_have_quarter_half_and_three_quarter_coverage() {
        for (c, expected) in [('░', 32.0), ('▒', 64.0), ('▓', 96.0)] {
            let area: f32 = rectangles(c, [0.0, 0.0, 8.0, 16.0]).iter().map(|r| r[2] * r[3]).sum();
            assert_eq!(area, expected);
        }
    }

    #[test]
    fn braille_bits_follow_unicode_dot_order() {
        let centers = [(4.0, 4.0), (4.0, 12.0), (4.0, 20.0), (12.0, 4.0),
            (12.0, 12.0), (12.0, 20.0), (4.0, 28.0), (12.0, 28.0)];
        for bit in 0..8 {
            let r = rectangles(char::from_u32(0x2800 + (1 << bit)).unwrap(), [0.0, 0.0, 16.0, 32.0]);
            for (dot, &(x, y)) in centers.iter().enumerate() {
                assert_eq!(covers(&r, x, y), bit == dot, "bit {bit}, dot {dot}");
            }
        }
    }

    #[test]
    fn separators_mirror_and_reach_the_apex() {
        for (right, left) in [('\u{e0b0}', '\u{e0b2}'), ('\u{e0b1}', '\u{e0b3}')] {
            let a = rectangles(right, [0.0, 0.0, 12.0, 24.0]);
            let b = rectangles(left, [0.0, 0.0, 12.0, 24.0]);
            assert!(covers(&a, 12.0, 12.0) && covers(&b, 0.0, 12.0));
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(&b) {
                assert!((12.0 - a[0] - a[2] - b[0]).abs() < 0.0001);
                assert_eq!([a[1], a[3]], [b[1], b[3]]);
                assert!((a[2] - b[2]).abs() < 0.0001);
            }
        }
    }

    #[test]
    fn invalid_rectangles_emit_nothing() {
        for rect in [[0.0, 0.0, 0.0, 20.0], [0.0, 0.0, 10.0, -1.0],
            [f32::NAN, 0.0, 10.0, 20.0], [0.0, 0.0, f32::INFINITY, 20.0]] {
            assert!(rectangles('█', rect).is_empty());
        }
    }
}
