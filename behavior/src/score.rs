//! What a child of a Best Score card is worth: a memory value, or a fixed
//! number, read through a curve.

/// The score of a value `x` under `curve`, a line through its points, flat
/// before the first and after the last. No points leave `x` as it is. The
/// points are in the order of their first number.
pub fn at(curve: &[[f64; 2]], x: f64) -> f64 {
    let (Some(first), Some(last)) = (curve.first(), curve.last()) else {
        return x;
    };
    if x <= first[0] {
        return first[1];
    }
    for pair in curve.windows(2) {
        let ([x0, y0], [x1, y1]) = (pair[0], pair[1]);
        if x <= x1 {
            return if x1 > x0 {
                y0 + (y1 - y0) * (x - x0) / (x1 - x0)
            } else {
                y1
            };
        }
    }
    last[1]
}

/// A curve as its author types it: `0:0, 50:0.2, 100:1`.
pub fn text(curve: &[[f64; 2]]) -> String {
    let points = curve
        .iter()
        .map(|[x, y]| format!("{}:{}", crate::edit::number(*x), crate::edit::number(*y)));
    points.collect::<Vec<_>>().join(", ")
}

/// What [`text`] writes, in the order of the first numbers; nothing for text
/// that is not a curve.
pub fn parse(text: &str) -> Option<Vec<[f64; 2]>> {
    let points = text.split(',').filter(|point| !point.trim().is_empty());
    let mut curve = points
        .map(|point| {
            let (x, y) = point.split_once(':')?;
            let number = |text: &str| {
                let number = text.trim().parse::<f64>().ok();
                number.filter(|number| number.is_finite())
            };
            Some([number(x)?, number(y)?])
        })
        .collect::<Option<Vec<_>>>()?;
    curve.sort_by(|a, b| a[0].total_cmp(&b[0]));
    Some(curve)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curve_is_a_line_through_its_points() {
        let curve = parse("100:1, 0:0, 50:0.2").unwrap();
        assert_eq!(at(&curve, -5.0), 0.0);
        assert_eq!(at(&curve, 25.0), 0.1);
        assert!((at(&curve, 75.0) - 0.6).abs() < 1e-9);
        assert_eq!(at(&curve, 500.0), 1.0);
        assert_eq!(at(&[], 7.0), 7.0);
        assert_eq!(parse(&text(&curve)), Some(curve));
        assert_eq!(parse("1, 2"), None);
    }
}
