//! Letters made of strokes, for a text that is drawn with lines.

/// Units a letter is high, and from one to the next.
pub const HEIGHT: f64 = 6.0;
pub const STEP: f64 = 5.5;

/// The strokes of a letter: each a pen's way over a grid of 5 by 7 points, two
/// digits a point, right and up. What is not here is a box.
fn ways(letter: char) -> &'static str {
    match plain(letter) {
        ' ' => "",
        'A' => "00 04 26 44 40, 03 43",
        'B' => "00 06 36 45 44 33 03, 33 42 41 30 00",
        'C' => "45 36 16 05 01 10 30 41",
        'D' => "00 06 26 44 42 20 00",
        'E' => "40 00 06 46, 03 33",
        'F' => "00 06 46, 03 33",
        'G' => "45 36 16 05 01 10 30 41 43 23",
        'H' => "00 06, 40 46, 03 43",
        'I' => "10 30, 16 36, 20 26",
        'J' => "01 10 30 41 46",
        'K' => "00 06, 46 03 40",
        'L' => "06 00 40",
        'M' => "00 06 23 46 40",
        'N' => "00 06 40 46",
        'O' => "10 01 05 16 36 45 41 30 10",
        'P' => "00 06 36 45 44 33 03",
        'Q' => "10 01 05 16 36 45 41 30 10, 22 40",
        'R' => "00 06 36 45 44 33 03, 23 40",
        'S' => "01 10 30 41 42 33 13 04 05 16 36 45",
        'T' => "20 26, 06 46",
        'U' => "06 01 10 30 41 46",
        'V' => "06 20 46",
        'W' => "06 10 23 30 46",
        'X' => "00 46, 06 40",
        'Y' => "06 23 46, 23 20",
        'Z' => "06 46 00 40",
        '0' => "10 01 05 16 36 45 41 30 10, 01 45",
        '1' => "10 30, 20 26 15",
        '2' => "05 16 36 45 44 00 40",
        '3' => "05 16 36 45 44 33 13, 33 42 41 30 10 01",
        '4' => "30 36 02 42",
        '5' => "46 06 04 34 43 41 30 10 01",
        '6' => "45 36 16 05 01 10 30 41 42 33 03",
        '7' => "06 46 10",
        '8' => "13 04 05 16 36 45 44 33 13 02 01 10 30 41 42 33",
        '9' => "01 10 30 41 45 36 16 05 04 13 43",
        '.' => "20 21",
        ',' => "10 21",
        ':' => "21 22, 24 25",
        '-' => "13 33",
        '_' => "00 40",
        '\'' | '`' => "25 26",
        '>' => "05 43 01",
        '/' => "00 46",
        '(' => "30 21 25 36",
        ')' => "10 21 25 16",
        '+' => "03 43, 21 25",
        '!' => "20 21, 22 26",
        '?' => "05 16 36 45 44 23 22, 20 21",
        _ => "00 06 46 40 00",
    }
}

/// The large letter without its accent.
fn plain(letter: char) -> char {
    match letter.to_uppercase().next().unwrap_or(letter) {
        'À'..='Å' => 'A',
        'Ç' => 'C',
        'È'..='Ë' => 'E',
        'Ì'..='Ï' => 'I',
        'Ñ' => 'N',
        'Ò'..='Ö' => 'O',
        'Ù'..='Ü' => 'U',
        letter => letter,
    }
}

pub fn strokes(letter: char) -> impl Iterator<Item = [[f64; 2]; 2]> {
    let point = |digits: &str| {
        let mut digits = digits.bytes().map(|digit| f64::from(digit - b'0'));
        [digits.next().unwrap_or(0.0), digits.next().unwrap_or(0.0)]
    };
    ways(letter).split(", ").flat_map(move |way| {
        let points: Vec<[f64; 2]> = way.split_whitespace().map(point).collect();
        let ends: Vec<_> = points.windows(2).map(|ends| [ends[0], ends[1]]).collect();
        ends
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_is_on_its_grid() {
        for letter in ('!'..='~').chain(['é']) {
            let all: Vec<_> = strokes(letter).flatten().collect();
            assert!(all.len() >= 2, "{letter} is empty");
            let fits = |&[x, y]: &[f64; 2]| x <= 4.0 && y <= HEIGHT;
            assert!(all.iter().all(fits), "{letter}: {all:?}");
        }
        assert_eq!(strokes(' ').count(), 0);
        assert!(strokes('ã').eq(strokes('A')));
    }
}
