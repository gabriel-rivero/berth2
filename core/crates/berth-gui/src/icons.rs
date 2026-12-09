//! Chrome icons: Lucide 1.89.0 path data (ISC), rasterized to coverage masks.
//! `Icon` names the set and `mask` returns a cached alpha mask per size.
//! See `LICENSES/lucide.txt`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// A chrome icon, named after its Lucide source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Plus,
    X,
    SlidersHorizontal,
    PanelLeftClose,
    PanelLeftOpen,
    FolderPlus,
}

enum Shape {
    Path(&'static str),
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rx: f32,
    },
}

/// Lucide's view box and stroke width, in view-box units.
const GRID: f32 = 24.0;
const STROKE: f32 = 2.0;
/// A stroke never falls below this many pixels, so a 9px button still reads.
const MIN_STROKE_PX: f32 = 1.2;
const TAU: f32 = std::f32::consts::TAU;

fn shapes(icon: Icon) -> &'static [Shape] {
    match icon {
        Icon::Plus => &[Shape::Path("M5 12h14"), Shape::Path("M12 5v14")],
        Icon::X => &[Shape::Path("M18 6 6 18"), Shape::Path("m6 6 12 12")],
        Icon::SlidersHorizontal => &[
            Shape::Path("M10 5H3"),
            Shape::Path("M12 19H3"),
            Shape::Path("M14 3v4"),
            Shape::Path("M16 17v4"),
            Shape::Path("M21 12h-9"),
            Shape::Path("M21 19h-5"),
            Shape::Path("M21 5h-7"),
            Shape::Path("M8 10v4"),
            Shape::Path("M8 12H3"),
        ],
        Icon::PanelLeftClose => &[
            Shape::Rect {
                x: 3.0,
                y: 3.0,
                w: 18.0,
                h: 18.0,
                rx: 2.0,
            },
            Shape::Path("M9 3v18"),
            Shape::Path("m16 15-3-3 3-3"),
        ],
        Icon::PanelLeftOpen => &[
            Shape::Rect {
                x: 3.0,
                y: 3.0,
                w: 18.0,
                h: 18.0,
                rx: 2.0,
            },
            Shape::Path("M9 3v18"),
            Shape::Path("m14 9 3 3-3 3"),
        ],
        Icon::FolderPlus => &[
            Shape::Path("M12 10v6"),
            Shape::Path("M9 13h6"),
            Shape::Path(
                "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
            ),
        ],
    }
}

type Masks = HashMap<(Icon, usize, usize), Rc<Vec<u8>>>;

/// The coverage mask for `icon` at `width × height`, cached per size.
pub fn mask(icon: Icon, width: usize, height: usize) -> Rc<Vec<u8>> {
    thread_local! {
        static MASKS: RefCell<Masks> = RefCell::new(HashMap::new());
    }
    if let Some(cached) = MASKS.with(|cache| cache.borrow().get(&(icon, width, height)).cloned()) {
        return cached;
    }
    let mask = Rc::new(rasterize(icon, width, height));
    MASKS.with(|cache| {
        cache
            .borrow_mut()
            .insert((icon, width, height), Rc::clone(&mask));
    });
    mask
}

fn rasterize(icon: Icon, width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height];
    if width == 0 || height == 0 {
        return out;
    }
    let lines = flatten(icon);
    let scale = width.min(height) as f32 / GRID;
    if scale <= 0.0 {
        return out;
    }
    // Centre the square grid in a non-square button.
    let offset_x = (width as f32 - GRID * scale) / (2.0 * scale);
    let offset_y = (height as f32 - GRID * scale) / (2.0 * scale);
    let half = (STROKE * scale).max(MIN_STROKE_PX) / 2.0 / scale;
    for y in 0..height {
        for x in 0..width {
            let px = (x as f32 + 0.5) / scale - offset_x;
            let py = (y as f32 + 0.5) / scale - offset_y;
            let mut nearest = f32::MAX;
            for line in &lines {
                for segment in line.windows(2) {
                    let distance = segment_distance(px, py, segment[0], segment[1]);
                    if distance < nearest {
                        nearest = distance;
                    }
                }
            }
            let coverage = ((half - nearest) * scale + 0.5).clamp(0.0, 1.0);
            out[y * width + x] = (coverage * 255.0).round() as u8;
        }
    }
    out
}

fn segment_distance(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let wx = px - a.0;
    let wy = py - a.1;
    let length = vx * vx + vy * vy;
    let t = if length <= f32::EPSILON {
        0.0
    } else {
        ((wx * vx + wy * vy) / length).clamp(0.0, 1.0)
    };
    let dx = wx - vx * t;
    let dy = wy - vy * t;
    (dx * dx + dy * dy).sqrt()
}

fn flatten(icon: Icon) -> Vec<Vec<(f32, f32)>> {
    let mut out = Vec::new();
    for shape in shapes(icon) {
        match shape {
            Shape::Path(data) => parse_path(data, &mut out),
            Shape::Rect { x, y, w, h, rx } => rounded_rect(*x, *y, *w, *h, *rx, &mut out),
        }
    }
    out
}

/// A rounded rectangle as four edges and four corner arcs. They meet with round
/// caps, so a corner reads as one stroke.
fn rounded_rect(x: f32, y: f32, w: f32, h: f32, radius: f32, out: &mut Vec<Vec<(f32, f32)>>) {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let right = x + w;
    let bottom = y + h;
    out.push(vec![(x + r, y), (right - r, y)]);
    out.push(vec![(right, y + r), (right, bottom - r)]);
    out.push(vec![(right - r, bottom), (x + r, bottom)]);
    out.push(vec![(x, bottom - r), (x, y + r)]);
    if r <= 0.0 {
        return;
    }
    let steps = ((r / 0.5).ceil() as usize).clamp(2, 16);
    let corners = [
        (right - r, y + r, -TAU / 4.0, 0.0),
        (right - r, bottom - r, 0.0, TAU / 4.0),
        (x + r, bottom - r, TAU / 4.0, TAU / 2.0),
        (x + r, y + r, TAU / 2.0, TAU * 3.0 / 4.0),
    ];
    for (cx, cy, from, to) in corners {
        let mut line = Vec::with_capacity(steps + 1);
        for step in 0..=steps {
            let t = from + (to - from) * step as f32 / steps as f32;
            line.push((cx + r * t.cos(), cy + r * t.sin()));
        }
        out.push(line);
    }
}

fn parse_path(data: &str, out: &mut Vec<Vec<(f32, f32)>>) {
    let bytes = data.as_bytes();
    let mut at = 0usize;
    let mut command = b'M';
    let mut current = (0.0f32, 0.0f32);
    let mut origin = (0.0f32, 0.0f32);
    let mut line: Vec<(f32, f32)> = Vec::new();
    loop {
        skip(bytes, &mut at);
        if at >= bytes.len() {
            break;
        }
        if bytes[at].is_ascii_alphabetic() {
            command = bytes[at];
            at += 1;
        } else if command == b'M' {
            command = b'L';
        } else if command == b'm' {
            command = b'l';
        }
        let relative = command.is_ascii_lowercase();
        match command.to_ascii_uppercase() {
            b'M' => {
                let Some(point) = point(bytes, &mut at, current, relative) else {
                    break;
                };
                finish(&mut line, out);
                current = point;
                origin = point;
                line.push(point);
                command = if relative { b'l' } else { b'L' };
            }
            b'L' => {
                let Some(point) = point(bytes, &mut at, current, relative) else {
                    break;
                };
                line.push(point);
                current = point;
            }
            b'H' => {
                let Some(x) = number(bytes, &mut at) else {
                    break;
                };
                current.0 = if relative { current.0 + x } else { x };
                line.push(current);
            }
            b'V' => {
                let Some(y) = number(bytes, &mut at) else {
                    break;
                };
                current.1 = if relative { current.1 + y } else { y };
                line.push(current);
            }
            b'C' | b'Q' => {
                let cubic = command.eq_ignore_ascii_case(&b'C');
                let count = if cubic { 3 } else { 2 };
                let mut points = [(0.0f32, 0.0f32); 3];
                let mut ok = true;
                for slot in points.iter_mut().take(count) {
                    match point(bytes, &mut at, current, relative) {
                        Some(value) => *slot = value,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    break;
                }
                if cubic {
                    push_cubic(
                        line.last().copied().unwrap_or(current),
                        points[0],
                        points[1],
                        points[2],
                        &mut line,
                    );
                    current = points[2];
                } else {
                    push_quad(
                        line.last().copied().unwrap_or(current),
                        points[0],
                        points[1],
                        &mut line,
                    );
                    current = points[1];
                }
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rotation), Some(large), Some(sweep)) = (
                    number(bytes, &mut at),
                    number(bytes, &mut at),
                    number(bytes, &mut at),
                    number(bytes, &mut at),
                    number(bytes, &mut at),
                ) else {
                    break;
                };
                let Some(to) = point(bytes, &mut at, current, relative) else {
                    break;
                };
                let from = line.last().copied().unwrap_or(current);
                push_arc(
                    from,
                    rx,
                    ry,
                    rotation,
                    large != 0.0,
                    sweep != 0.0,
                    to,
                    &mut line,
                );
                current = to;
            }
            b'Z' => {
                if !line.is_empty() {
                    line.push(origin);
                    finish(&mut line, out);
                }
                current = origin;
            }
            _ => break,
        }
    }
    finish(&mut line, out);
}

fn finish(line: &mut Vec<(f32, f32)>, out: &mut Vec<Vec<(f32, f32)>>) {
    if line.len() >= 2 {
        out.push(std::mem::take(line));
    } else {
        line.clear();
    }
}

fn point(bytes: &[u8], at: &mut usize, current: (f32, f32), relative: bool) -> Option<(f32, f32)> {
    let x = number(bytes, at)?;
    let y = number(bytes, at)?;
    Some(if relative {
        (current.0 + x, current.1 + y)
    } else {
        (x, y)
    })
}

fn number(bytes: &[u8], at: &mut usize) -> Option<f32> {
    skip(bytes, at);
    let start = *at;
    if *at < bytes.len() && (bytes[*at] == b'-' || bytes[*at] == b'+') {
        *at += 1;
    }
    let mut digits = false;
    while *at < bytes.len() && bytes[*at].is_ascii_digit() {
        *at += 1;
        digits = true;
    }
    if *at < bytes.len() && bytes[*at] == b'.' {
        *at += 1;
        while *at < bytes.len() && bytes[*at].is_ascii_digit() {
            *at += 1;
            digits = true;
        }
    }
    if !digits {
        return None;
    }
    std::str::from_utf8(&bytes[start..*at]).ok()?.parse().ok()
}

fn skip(bytes: &[u8], at: &mut usize) {
    while *at < bytes.len() && (bytes[*at].is_ascii_whitespace() || bytes[*at] == b',') {
        *at += 1;
    }
}

fn push_cubic(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    line: &mut Vec<(f32, f32)>,
) {
    let length = distance(p0, p1) + distance(p1, p2) + distance(p2, p3);
    let steps = (length / 0.5).ceil().clamp(4.0, 48.0) as usize;
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let u = 1.0 - t;
        line.push((
            u * u * u * p0.0 + 3.0 * u * u * t * p1.0 + 3.0 * u * t * t * p2.0 + t * t * t * p3.0,
            u * u * u * p0.1 + 3.0 * u * u * t * p1.1 + 3.0 * u * t * t * p2.1 + t * t * t * p3.1,
        ));
    }
}

fn push_quad(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), line: &mut Vec<(f32, f32)>) {
    let length = distance(p0, p1) + distance(p1, p2);
    let steps = (length / 0.5).ceil().clamp(4.0, 32.0) as usize;
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let u = 1.0 - t;
        line.push((
            u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
            u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
        ));
    }
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    (dx * dx + dy * dy).sqrt()
}

/// An SVG elliptical arc from `from` to `to` (endpoint parameterization),
/// sampled into `line`.
#[allow(clippy::too_many_arguments)]
fn push_arc(
    from: (f32, f32),
    rx: f32,
    ry: f32,
    rotation: f32,
    large: bool,
    sweep: bool,
    to: (f32, f32),
    line: &mut Vec<(f32, f32)>,
) {
    let mut rx = rx.abs();
    let mut ry = ry.abs();
    if rx <= f32::EPSILON || ry <= f32::EPSILON {
        line.push(to);
        return;
    }
    let phi = rotation.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx = (from.0 - to.0) / 2.0;
    let dy = (from.1 - to.1) / 2.0;
    let x1 = cos_phi * dx + sin_phi * dy;
    let y1 = -sin_phi * dx + cos_phi * dy;
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let grow = lambda.sqrt();
        rx *= grow;
        ry *= grow;
    }
    let numerator = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let denominator = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let factor = if denominator <= f32::EPSILON {
        0.0
    } else {
        let magnitude = (numerator.max(0.0) / denominator).sqrt();
        if large == sweep {
            -magnitude
        } else {
            magnitude
        }
    };
    let cx1 = factor * rx * y1 / ry;
    let cy1 = -factor * ry * x1 / rx;
    let cx = cos_phi * cx1 - sin_phi * cy1 + (from.0 + to.0) / 2.0;
    let cy = sin_phi * cx1 + cos_phi * cy1 + (from.1 + to.1) / 2.0;
    let ux = (x1 - cx1) / rx;
    let uy = (y1 - cy1) / ry;
    let vx = (-x1 - cx1) / rx;
    let vy = (-y1 - cy1) / ry;
    let start = uy.atan2(ux);
    let mut span = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    if !sweep && span > 0.0 {
        span -= TAU;
    } else if sweep && span < 0.0 {
        span += TAU;
    }
    let steps = ((span.abs() * rx.max(ry) / 0.4).ceil() as usize).clamp(2, 64);
    for step in 1..steps {
        let t = start + span * step as f32 / steps as f32;
        let (sin_t, cos_t) = t.sin_cos();
        line.push((
            cx + cos_phi * rx * cos_t - sin_phi * ry * sin_t,
            cy + sin_phi * rx * cos_t + cos_phi * ry * sin_t,
        ));
    }
    line.push(to);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_the_plus_icon_then_the_crossing_is_solid_and_the_corner_is_empty() {
        let mask = mask(Icon::Plus, 24, 24);
        assert!(mask[12 * 24 + 12] > 200, "the crossing must be solid");
        assert_eq!(mask[0], 0, "the corner must be empty");
    }

    #[test]
    fn given_a_nine_pixel_button_then_the_stroke_stays_opaque() {
        let mask = mask(Icon::Plus, 9, 9);
        assert_eq!(mask[4 * 9 + 4], 255, "the 9px stroke is not fully inked");
    }

    #[test]
    fn given_the_same_icon_and_size_then_the_mask_is_reused() {
        let first = mask(Icon::X, 16, 16);
        let second = mask(Icon::X, 16, 16);
        assert!(Rc::ptr_eq(&first, &second));
    }

    #[test]
    fn given_every_icon_then_it_draws_inside_its_box() {
        for icon in [
            Icon::Plus,
            Icon::X,
            Icon::SlidersHorizontal,
            Icon::PanelLeftClose,
            Icon::PanelLeftOpen,
            Icon::FolderPlus,
        ] {
            let mask = mask(icon, 32, 32);
            let inked = mask.iter().filter(|&&alpha| alpha > 0).count();
            assert!(inked > 8, "{icon:?} drew only {inked} pixels");
        }
    }

    #[test]
    fn given_the_panel_icon_then_the_divider_column_is_inked() {
        let mask = mask(Icon::PanelLeftClose, 24, 24);
        assert!(mask[12 * 24 + 9] > 120, "the divider at x = 9 is not drawn");
    }

    /// Each toggle shows what its click does: the rail's chevron points into
    /// the panel and the expanded sidebar's points out of it.
    #[test]
    fn given_the_two_panel_icons_then_their_chevrons_point_opposite_ways() {
        let open = mask(Icon::PanelLeftOpen, 24, 24);
        let close = mask(Icon::PanelLeftClose, 24, 24);
        // The apex columns are 17 for open and 13 for close.
        assert!(open[12 * 24 + 17] > 60, "the open chevron is missing");
        assert_eq!(close[12 * 24 + 17], 0, "close points the same way as open");
        assert!(close[12 * 24 + 13] > 60, "the close chevron is missing");
        assert_eq!(open[12 * 24 + 13], 0, "open points the same way as close");
    }

    #[test]
    fn given_the_folder_arcs_then_the_top_edge_is_inked() {
        let mask = mask(Icon::FolderPlus, 24, 24);
        // Lucide's folder body starts at y = 6.
        assert!(mask[6 * 24 + 12] > 60, "the folder's top edge is missing");
        assert!(
            mask[20 * 24 + 4] > 60,
            "the folder's bottom edge is missing"
        );
    }

    #[test]
    fn given_a_relative_path_then_it_continues_from_the_current_point() {
        let mut lines = Vec::new();
        parse_path("M5 12h14", &mut lines);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0], vec![(5.0, 12.0), (19.0, 12.0)]);
    }
}
