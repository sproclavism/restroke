//! Stroke normalisation and comparison.
//!
//! A faithful Rust port of easystroke's `stroke.c`, which is distributed under
//! the following license (it applies to this file):
//!
//! > Copyright (c) 2009, Thomas Jaeger <ThJaeger@gmail.com>
//! >
//! > Permission to use, copy, modify, and/or distribute this software for any
//! > purpose with or without fee is hereby granted, provided that the above
//! > copyright notice and this permission notice appear in all copies.
//! >
//! > THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! > WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! > MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
//! > SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! > WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
//! > OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
//! > CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
//!
//! A stroke is normalised for translation and scale, parametrised by arc
//! length, and compared to another stroke with dynamic programming that
//! minimises the integral of the squared angle difference over (roughly) all
//! reparametrisations whose slope stays between 1/2 and 2.
//!
//! `tests/stroke_reference.rs` checks this port against the original C code
//! (`tests/reference/stroke.c`).

/// Costs at or above this value mean "no match at all".
pub const STROKE_INFINITY: f64 = 0.2;
const EPS: f64 = 0.000001;

#[derive(Clone, Copy, Debug, Default)]
struct Pt {
    x: f64,
    y: f64,
    /// Normalised arc-length position in `[0, 1]`.
    t: f64,
    /// Direction of the segment to the next point, in units of π (`-1..=1`).
    alpha: f64,
}

#[derive(Clone, Debug)]
pub struct Stroke {
    p: Vec<Pt>,
}

impl Stroke {
    /// Builds a normalised stroke. Returns `None` for strokes that cannot be
    /// compared: fewer than two points, or no movement at all.
    pub fn new(points: &[(f64, f64)]) -> Option<Stroke> {
        if points.len() < 2 {
            return None;
        }
        let mut p: Vec<Pt> = points
            .iter()
            .map(|&(x, y)| Pt {
                x,
                y,
                ..Pt::default()
            })
            .collect();
        let n = p.len() - 1;

        let mut total = 0.0;
        p[0].t = 0.0;
        for i in 0..n {
            total += (p[i + 1].x - p[i].x).hypot(p[i + 1].y - p[i].y);
            p[i + 1].t = total;
        }
        if total < EPS {
            return None; // stroke.c would divide by zero here
        }
        for q in &mut p {
            q.t /= total;
        }

        let (mut min_x, mut min_y) = (p[0].x, p[0].y);
        let (mut max_x, mut max_y) = (min_x, min_y);
        for q in &p[1..] {
            min_x = min_x.min(q.x);
            max_x = max_x.max(q.x);
            min_y = min_y.min(q.y);
            max_y = max_y.max(q.y);
        }
        let mut scale = (max_x - min_x).max(max_y - min_y);
        if scale < 0.001 {
            scale = 1.0;
        }
        for q in &mut p {
            q.x = (q.x - (min_x + max_x) / 2.0) / scale + 0.5;
            q.y = (q.y - (min_y + max_y) / 2.0) / scale + 0.5;
        }

        for i in 0..n {
            p[i].alpha = (p[i + 1].y - p[i].y).atan2(p[i + 1].x - p[i].x) / std::f64::consts::PI;
        }
        Some(Stroke { p })
    }

    pub fn len(&self) -> usize {
        self.p.len()
    }

    pub fn is_empty(&self) -> bool {
        self.p.is_empty()
    }

    /// The normalised points (roughly within `[0, 1]`).
    pub fn points(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.p.iter().map(|q| (q.x, q.y))
    }

    /// Raw dissimilarity: `0.0` for identical shapes, `>= STROKE_INFINITY`
    /// for unrelated ones.
    pub fn compare(a: &Stroke, b: &Stroke) -> f64 {
        let mm = a.p.len();
        let nn = b.p.len();
        let m = mm - 1;
        let n = nn - 1;

        let mut dist = vec![STROKE_INFINITY; mm * nn];
        dist[0] = 0.0;

        for x in 0..m {
            for y in 0..n {
                if dist[x * nn + y] >= STROKE_INFINITY {
                    continue;
                }
                let tx = a.p[x].t;
                let ty = b.p[y].t;
                let (mut max_x, mut max_y) = (x, y);
                let mut k = 0;

                while k < 4 {
                    if a.p[max_x + 1].t - tx > b.p[max_y + 1].t - ty {
                        max_y += 1;
                        if max_y == n {
                            step(a, b, &mut dist, x, y, tx, ty, &mut k, m, n);
                            break;
                        }
                        for x2 in x + 1..=max_x {
                            step(a, b, &mut dist, x, y, tx, ty, &mut k, x2, max_y);
                        }
                    } else {
                        max_x += 1;
                        if max_x == m {
                            step(a, b, &mut dist, x, y, tx, ty, &mut k, m, n);
                            break;
                        }
                        for y2 in y + 1..=max_y {
                            step(a, b, &mut dist, x, y, tx, ty, &mut k, max_x, y2);
                        }
                    }
                }
            }
        }
        dist[mm * nn - 1]
    }

    /// easystroke's similarity score: `1.0` is a perfect match, `0.0` none.
    /// easystroke accepts a match when the score is above `0.7`.
    pub fn score(a: &Stroke, b: &Stroke) -> f64 {
        let cost = Self::compare(a, b);
        if cost >= STROKE_INFINITY {
            0.0
        } else {
            (1.0 - 2.5 * cost).max(0.0)
        }
    }
}

fn angle_difference(alpha: f64, beta: f64) -> f64 {
    let d = alpha - beta;
    if d < -1.0 {
        d + 2.0
    } else if d > 1.0 {
        d - 2.0
    } else {
        d
    }
}

#[allow(clippy::too_many_arguments)]
fn step(
    a: &Stroke,
    b: &Stroke,
    dist: &mut [f64],
    x: usize,
    y: usize,
    tx: f64,
    ty: f64,
    k: &mut i32,
    x2: usize,
    y2: usize,
) {
    let nn = b.p.len();
    let dtx = a.p[x2].t - tx;
    let dty = b.p[y2].t - ty;
    if dtx >= dty * 2.2 || dty >= dtx * 2.2 || dtx < EPS || dty < EPS {
        return;
    }
    *k += 1;

    let mut d = 0.0;
    let (mut i, mut j) = (x, y);
    let mut next_tx = (a.p[i + 1].t - tx) / dtx;
    let mut next_ty = (b.p[j + 1].t - ty) / dty;
    let mut cur_t = 0.0;

    loop {
        let ad = angle_difference(a.p[i].alpha, b.p[j].alpha).powi(2);
        let mut next_t = if next_tx < next_ty { next_tx } else { next_ty };
        let done = next_t >= 1.0 - EPS;
        if done {
            next_t = 1.0;
        }
        d += (next_t - cur_t) * ad;
        if done {
            break;
        }
        cur_t = next_t;
        if next_tx < next_ty {
            i += 1;
            next_tx = (a.p[i + 1].t - tx) / dtx;
        } else {
            j += 1;
            next_ty = (b.p[j + 1].t - ty) / dty;
        }
    }
    let new_dist = dist[x * nn + y] + d * (dtx + dty);
    debug_assert!(!new_dist.is_nan());
    if new_dist.is_nan() || new_dist >= dist[x2 * nn + y2] {
        return;
    }
    dist[x2 * nn + y2] = new_dist;
}

/// Resamples a polyline to `n` points evenly spaced along its arc length.
/// Keeps stored strokes compact and bounds the cost of [`Stroke::compare`],
/// which is quadratic in the number of points.
pub fn resample(points: &[(f64, f64)], n: usize) -> Vec<(f64, f64)> {
    if points.len() < 2 || n < 2 {
        return points.to_vec();
    }
    let mut cum = Vec::with_capacity(points.len());
    let mut total = 0.0;
    cum.push(0.0);
    for w in points.windows(2) {
        total += (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        cum.push(total);
    }
    if total <= 0.0 {
        return vec![points[0]];
    }
    let mut out = Vec::with_capacity(n);
    let mut seg = 0;
    for k in 0..n {
        let target = total * k as f64 / (n - 1) as f64;
        while seg + 2 < points.len() && cum[seg + 1] < target {
            seg += 1;
        }
        let len = cum[seg + 1] - cum[seg];
        let f = if len > 0.0 {
            ((target - cum[seg]) / len).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (a, b) = (points[seg], points[seg + 1]);
        out.push((a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(x0: f64, y0: f64, x1: f64, y1: f64, n: usize) -> Vec<(f64, f64)> {
        (0..=n)
            .map(|i| {
                let t = i as f64 / n as f64;
                (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t)
            })
            .collect()
    }

    #[test]
    fn degenerate_strokes_are_rejected() {
        assert!(Stroke::new(&[]).is_none());
        assert!(Stroke::new(&[(1.0, 1.0)]).is_none());
        assert!(Stroke::new(&[(1.0, 1.0), (1.0, 1.0)]).is_none());
    }

    #[test]
    fn same_shape_different_scale_matches() {
        let a = Stroke::new(&line(0.0, 0.0, 100.0, 0.0, 30)).unwrap();
        let b = Stroke::new(&line(5.0, 2.0, 405.0, 3.0, 40)).unwrap();
        assert!(Stroke::score(&a, &b) > 0.95);
    }

    #[test]
    fn opposite_directions_do_not_match() {
        let a = Stroke::new(&line(0.0, 0.0, 100.0, 0.0, 30)).unwrap();
        let b = Stroke::new(&line(100.0, 0.0, 0.0, 0.0, 30)).unwrap();
        assert_eq!(Stroke::score(&a, &b), 0.0);
    }

    #[test]
    fn resample_keeps_endpoints_and_spacing() {
        let pts = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        let r = resample(&pts, 5);
        assert_eq!(r.len(), 5);
        assert_eq!(r[0], (0.0, 0.0));
        assert_eq!(r[2], (10.0, 0.0));
        assert_eq!(r[4], (10.0, 10.0));
        assert_eq!(r[1], (5.0, 0.0));
    }
}
