//! Parses durations such as `90s`, `15m` or `1h30m` into seconds.

/// Seconds in `input`, a sequence of `<number><unit>` parts with unit `h`,
/// `m` or `s`. A bare trailing number counts as seconds.
pub fn parse_duration(input: &str) -> Result<u64, String> {
    if input.is_empty() {
        return Err("empty duration".to_string());
    }
    let mut total: u64 = 0;
    let mut num: u64 = 0;
    let mut digits = 0;
    for c in input.chars() {
        match c {
            '0'..='9' => {
                num = num * 10 + u64::from(c.to_digit(10).expect("is a digit"));
                digits += 1;
            }
            'h' | 'm' | 's' => {
                if digits == 0 {
                    return Err(format!("unit {c} without a number in {input:?}"));
                }
                let unit = match c {
                    'h' => 3600,
                    'm' => 60,
                    _ => 1,
                };
                total += num * unit;
                digits = 0;
            }
            _ => return Err(format!("unexpected {c:?} in {input:?}")),
        }
    }
    if digits > 0 {
        total += num;
    }
    Ok(total)
}
