//! The team's `time:` lines. An agent's commit message ends with a line such as `time: 0.5h`,
//! the time the work took. Every line of the message is read, not only git's trailer block,
//! because a `Co-Authored-By:` paragraph or a blank line after it moves it out of that block.

/// Hours in a day of `time: 0.2d`: a working day.
pub const DAY_HOURS: f64 = 8.0;

/// The values of the message's `time:` lines (any case), in order.
pub fn values(message: &str) -> Vec<&str> {
    message
        .lines()
        .filter_map(|line| {
            let (key, value) = line.trim().split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case("time")
                .then(|| value.trim())
        })
        .filter(|v| !v.is_empty())
        .collect()
}

/// Hours in one `time:` value, or None when it is not a duration.
///
/// Read: `0.5h`, `1.5 h`, `1h 30m`, `90m`, `45 min`, a bare `2` (hours), `1 day`, `~0.2d`
/// (a day is [`DAY_HOURS`]), a decimal comma (`0,5h`), and the Ukrainian `год`, `хв`, `д`.
pub fn hours(value: &str) -> Option<f64> {
    let value = value.trim().trim_start_matches(['~', '≈']).to_lowercase();
    let mut chars = value.chars().peekable();
    let mut total = 0.0;
    let mut any = false;
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut number = String::new();
        while let Some(c) = chars.next_if(|c| c.is_ascii_digit() || *c == '.' || *c == ',') {
            number.push(if c == ',' { '.' } else { c });
        }
        let n: f64 = number.parse().ok().filter(|n: &f64| n.is_finite())?;
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut unit = String::new();
        while let Some(c) = chars.next_if(|c| c.is_alphabetic()) {
            unit.push(c);
        }
        // "1.5 hrs." and "30 min." end with a full stop.
        chars.next_if_eq(&'.');
        let factor = match unit.as_str() {
            "" | "h" | "hr" | "hrs" | "hour" | "hours" | "год" | "г" => 1.0,
            "m" | "min" | "mins" | "minute" | "minutes" | "хв" => 1.0 / 60.0,
            "d" | "day" | "days" | "д" | "дн" | "день" | "дні" | "днів" => DAY_HOURS,
            _ => return None,
        };
        total += n * factor;
        any = true;
    }
    any.then_some(total)
}

/// The hours of a commit's `time:` values (one per line), and the values that are not a
/// duration.
pub fn total(spent: &str) -> (f64, Vec<&str>) {
    let mut sum = 0.0;
    let mut unread = Vec::new();
    for value in spent.lines() {
        match hours(value) {
            Some(h) => sum += h,
            None => unread.push(value),
        }
    }
    (sum, unread)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() < 1e-9)
    }

    #[test]
    fn finds_time_lines_anywhere_in_the_message() {
        let message = "feat: x\n\nbody\ntime: 0.5h\n\nCo-Authored-By: A <a@x>\n";
        assert_eq!(values(message), vec!["0.5h"]);
        assert_eq!(
            values("Time:1h\n  TIME : 2 \nruntime: 3h\ntime:"),
            vec!["1h", "2"]
        );
        assert!(values("no time here").is_empty());
    }

    #[test]
    fn reads_the_forms_the_team_writes() {
        for (value, h) in [
            ("0.5h", 0.5),
            ("2.5h", 2.5),
            ("1.5 h", 1.5),
            ("2", 2.0),
            ("4.0", 4.0),
            ("1h 30m", 1.5),
            ("1h30m", 1.5),
            ("90m", 1.5),
            ("45 min", 0.75),
            ("2 hours", 2.0),
            ("1 day", 8.0),
            ("~0.2d", 1.6),
            ("~1d", 8.0),
            ("0,5h", 0.5),
            ("1,5 год", 1.5),
            ("30 хв", 0.5),
            ("2 hrs.", 2.0),
            ("1H", 1.0),
        ] {
            assert!(close(hours(value), h), "{value} -> {:?}", hours(value));
        }
    }

    #[test]
    fn rejects_what_is_not_a_duration() {
        for value in [
            "",
            "soon",
            "1.5h (with review)",
            "h",
            "1 week",
            ".",
            "1..2h",
        ] {
            assert_eq!(hours(value), None, "{value}");
        }
    }

    #[test]
    fn totals_a_commit_and_keeps_what_it_could_not_read() {
        let (sum, unread) = total("0.5h\nabout an hour\n1h");
        assert!((sum - 1.5).abs() < 1e-9);
        assert_eq!(unread, vec!["about an hour"]);
    }
}
