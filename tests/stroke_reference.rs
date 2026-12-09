//! Checks the Rust port in `src/stroke.rs` against the original easystroke
//! `stroke.c`. The fixtures are produced by `tests/reference/`:
//!
//! ```sh
//! cd tests/reference
//! python3 gen_strokes.py > ../fixtures/strokes.txt
//! gcc -O2 -std=c11 -o /tmp/compute_costs compute_costs.c stroke.c -lm
//! /tmp/compute_costs < ../fixtures/strokes.txt > ../fixtures/costs_c.txt
//! ```

use restroke::stroke::Stroke;

fn load_strokes() -> Vec<(String, Stroke)> {
    include_str!("fixtures/strokes.txt")
        .lines()
        .map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next().unwrap().to_string();
            let pts: Vec<(f64, f64)> = parts
                .map(|p| {
                    let (x, y) = p.split_once(',').unwrap();
                    (x.parse().unwrap(), y.parse().unwrap())
                })
                .collect();
            (name, Stroke::new(&pts).unwrap())
        })
        .collect()
}

#[test]
fn matches_easystroke_c_implementation() {
    let strokes = load_strokes();
    let mut checked = 0;
    for line in include_str!("fixtures/costs_c.txt").lines() {
        let mut f = line.split_whitespace();
        let i: usize = f.next().unwrap().parse().unwrap();
        let j: usize = f.next().unwrap().parse().unwrap();
        let expected: f64 = f.next().unwrap().parse().unwrap();
        let got = Stroke::compare(&strokes[i].1, &strokes[j].1);
        assert!(
            (got - expected).abs() <= 1e-12 * expected.abs().max(1.0),
            "{} vs {}: rust {got} != c {expected}",
            strokes[i].0,
            strokes[j].0
        );
        checked += 1;
    }
    assert_eq!(checked, strokes.len() * strokes.len());
}
