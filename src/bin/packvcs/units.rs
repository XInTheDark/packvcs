//! Parsing durations (`90s`, `15m`, `72h`, `14d`) and sizes (`256K`, `4M`, `1G`).

fn scaled(text: &str, units: &[(char, u64)], what: &str) -> Result<u64, String> {
    let (digits, factor) = match text.chars().last() {
        Some(last) if !last.is_ascii_digit() => {
            let unit = units.iter().find(|(u, _)| u.eq_ignore_ascii_case(&last));
            let factor = unit
                .ok_or_else(|| format!("unknown {what} unit `{last}`"))?
                .1;
            (&text[..text.len() - last.len_utf8()], factor)
        }
        _ => (text, 1),
    };
    let number: u64 = digits
        .parse()
        .map_err(|_| format!("`{text}` is not a {what}"))?;
    number
        .checked_mul(factor)
        .ok_or_else(|| format!("`{text}` is too large"))
}

pub fn duration(text: &str) -> Result<u64, String> {
    let units = [('s', 1), ('m', 60), ('h', 3_600), ('d', 86_400)];
    scaled(text, &units, "duration")
}

pub fn size(text: &str) -> Result<u64, String> {
    let units = [('k', 1 << 10), ('m', 1 << 20), ('g', 1 << 30)];
    scaled(text, &units, "size")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_scale() {
        assert_eq!(duration("90"), Ok(90));
        assert_eq!(duration("15m"), Ok(900));
        assert_eq!(duration("14d"), Ok(1_209_600));
        assert_eq!(size("4M"), Ok(4 << 20));
        assert_eq!(size("256k"), Ok(256 << 10));
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in ["", "d", "1w", "-1", "1.5h", "99999999999999999999"] {
            assert!(duration(bad).is_err(), "{bad}");
        }
    }
}
