//! English street names can occur without a road type ("turn onto 44th").
//! Expand standalone ordinals wherever they occur, leaving route numbers and distances alone.

pub(super) fn expand(text: &str) -> String {
    let boundary = |c: char| !c.is_alphanumeric() && c != '_';
    let mut out = String::with_capacity(text.len());
    for part in text.split_inclusive(boundary) {
        let word = part.trim_end_matches(boundary);
        if let Some(n) = parse_ordinal(word)
            // Don't expand just the last part of a number like 1,234th.
            && !out.strip_suffix(['.', ',']).is_some_and(|s| s.ends_with(|c: char| c.is_ascii_digit()))
        {
            spell_ordinal(n, &mut out);
            out.push_str(&part[word.len()..]);
        } else {
            out.push_str(part);
        }
    }
    out
}

/// Accept up to four digits, with the matching suffix (including 11th, 12th and 13th).
fn parse_ordinal(word: &str) -> Option<usize> {
    let suffix = word.trim_start_matches(|c: char| c.is_ascii_digit());
    let digits = &word[..word.len() - suffix.len()];
    if digits.len() > 4 || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    let n = digits.parse::<usize>().ok()?;
    let expected = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    suffix.eq_ignore_ascii_case(expected).then_some(n)
}

fn spell_ordinal(mut n: usize, out: &mut String) {
    const ONES: [&str; 10] = [
        "", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ];
    const SMALL: [&str; 20] = [
        "zeroth",
        "first",
        "second",
        "third",
        "fourth",
        "fifth",
        "sixth",
        "seventh",
        "eighth",
        "ninth",
        "tenth",
        "eleventh",
        "twelfth",
        "thirteenth",
        "fourteenth",
        "fifteenth",
        "sixteenth",
        "seventeenth",
        "eighteenth",
        "nineteenth",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];

    for (unit, name) in [(1000, " thousand"), (100, " hundred")] {
        if n >= unit {
            out.push_str(ONES[n / unit]);
            out.push_str(name);
            n %= unit;
            if n == 0 {
                out.push_str("th");
                return;
            }
            out.push(' ');
        }
    }
    if n < 20 {
        out.push_str(SMALL[n]);
    } else if n.is_multiple_of(10) {
        out.push_str(TENS[n / 10].trim_end_matches('y'));
        out.push_str("ieth");
    } else {
        out.push_str(TENS[n / 10]);
        out.push('-');
        out.push_str(SMALL[n % 10]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinals_keep_their_surrounding_punctuation() {
        assert_eq!(
            expand("NE 21ST/22nd, 103rd (111th), 112th & 113th."),
            "NE twenty-first/twenty-second, one hundred third (one hundred eleventh), one hundred twelfth & one hundred thirteenth."
        );
        assert_eq!(
            expand("5th, 8th, 9th, 12th, 40th, 100th, 1000th"),
            "fifth, eighth, ninth, twelfth, fortieth, one hundredth, one thousandth"
        );
    }

    #[test]
    fn leaves_other_numbers_and_embedded_digits_alone() {
        let text =
            "In 0.5 miles take I-5 to exit 44B. A1st 2ndX 3rd_ 11st 22th 1,234th 3.4th 12345th";
        assert_eq!(expand(text), text);
    }
}
