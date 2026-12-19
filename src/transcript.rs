//! Text-only follow-ups. No speech output is used for routing or alert severity.
use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    Full,
    Concise,
}

// End punctuation must precede whitespace or EOF. Avoid splitting common
// abbreviations, decimal measurements, URLs and dotted times.
fn boundary(text: &str) -> bool {
    if text.ends_with(['!', '?']) {
        return true;
    }
    if !text.ends_with('.') {
        return false;
    }
    let last = text.split_whitespace().next_back().unwrap_or("");
    !matches!(last, "St." | "Mt." | "Dr." | "Mr." | "Mrs." | "Ft." | "No.")
        && !last.trim_end_matches('.').contains('.')
}

fn sentences(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        for (i, c) in rest.char_indices() {
            if c.is_whitespace() && boundary(&rest[..i]) {
                let sentence = &rest[..i];
                rest = &rest[i..];
                return Some(sentence);
            }
        }
        if rest.is_empty() {
            return None;
        }
        Some(std::mem::take(&mut rest))
    })
}

// Prefer whole sentences. For a single long sentence, break at a clause,
// a word, or as a last resort a UTF-8 boundary. Never drop content.
fn split(mut text: &str, cap: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    while text.len() > cap {
        let limit = text.floor_char_boundary(cap);
        let mut clause = None;
        let mut word = None;
        let mut sentence = None;
        for (i, c) in text[..text.ceil_char_boundary(limit + 1)]
            .char_indices()
            .rev()
        {
            if !c.is_whitespace() || i == 0 {
                continue;
            }
            let prefix = &text[..i];
            if boundary(prefix) {
                sentence = Some(i);
                break;
            }
            if i >= cap / 2 && prefix.ends_with([',', ';', ':']) {
                clause.get_or_insert(i);
            }
            word.get_or_insert(i);
        }
        // Avoid a nearly empty packet if the next sentence is too long
        // for even a fresh packet. In that case a split is unavoidable.
        let end = sentence
            .filter(|&i| {
                i >= cap / 2 || sentences(&text[i..]).next().is_some_and(|s| s.len() <= cap)
            })
            .or(clause)
            .or(word)
            .unwrap_or(limit);
        parts.push(&text[..end]);
        text = text[end..].trim_start();
    }
    if !text.is_empty() {
        parts.push(text);
    }
    parts
}

fn status(lower: &str) -> bool {
    [
        "cancel",
        "expired",
        "no longer",
        "lifted",
        "all clear",
        "discontinued",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

// Only remove an issuer introduction. Never trim a qualifier, location or time.
fn content(sentence: &str) -> &str {
    if let Some((office, message)) = sentence.split_once(" has issued ")
        && let Some(place) = office.strip_prefix("The National Weather Service in ")
        && !place.is_empty()
        && place.split_whitespace().count() <= 5
        && place
            .chars()
            .all(|c| c.is_alphabetic() || c == ' ' || c == '-')
    {
        return message;
    }
    sentence
}

pub fn candidate(text: &str, cap: usize) -> Option<&str> {
    // Require following speech. A decoder can add a period at a window edge.
    if status(&text.to_ascii_lowercase()) {
        return None;
    }
    let mut lines = sentences(text).peekable();
    while let Some(line) = lines.next() {
        let next = lines.peek()?;
        if next.split_whitespace().count() < 2 {
            return None;
        }
        let excerpt = content(line);
        if excerpt.len() <= cap
            && excerpt.split_whitespace().count() >= 3
            && !excerpts(excerpt, cap, None).is_empty()
        {
            return Some(excerpt);
        }
    }
    None
}

pub fn remaining(code: &str, text: &str, max: usize, early: &str) -> Vec<String> {
    let prefix = format!("{code} 1/1 [unverified excerpt] ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    excerpts(&text, max - prefix.len(), Some(early))
        .into_iter()
        .map(|line| format!("{prefix}{line}"))
        .collect()
}

fn excerpts<'a>(text: &'a str, cap: usize, early: Option<&str>) -> Vec<&'a str> {
    let mut choices = Vec::new();
    let mut latest_status = None;
    for (i, sentence) in sentences(text).enumerate() {
        let lower = sentence.to_ascii_lowercase();
        let has = |terms: &[&str]| terms.iter().any(|term| lower.contains(term));
        let status = status(&lower);
        if !boundary(sentence) || sentence.len() > cap {
            // Never omit a recognized cancellation and send older warning text.
            if status {
                return vec![];
            }
            continue;
        }
        if status {
            latest_status = Some(sentence);
            continue;
        }
        if early.is_some_and(|sent| content(sentence).eq_ignore_ascii_case(sent)) {
            continue;
        }
        let priority = if has(&[
            "take shelter",
            "seek shelter",
            "move to",
            "stay away",
            "evacuat",
            "do not",
            "turn around",
            "take cover",
            "higher ground",
            "go indoors",
            "remain indoors",
        ]) {
            1
        } else if has(&[
            "please stand by",
            "weather reports",
            "facebook",
            "www.",
            "report large",
            "report severe",
            "for more information",
        ]) {
            continue;
        } else if has(&["until ", "through ", "in effect", "extended"]) {
            // Prefer new information over a repeated expiry in the last slot.
            if early.is_some_and(|sent| {
                sent.split_once(" until ").is_some_and(|(_, time)| {
                    lower.contains(time.trim_end_matches('.').to_ascii_lowercase().as_str())
                })
            }) {
                5
            } else {
                2
            }
        } else if has(&[
            "located ",
            "moving ",
            "wind",
            "hail",
            "flood",
            "damage",
            "tornado",
            "miles per hour",
        ]) {
            3
        } else if has(&["warning", "watch", "emergency", "county", "counties"]) {
            4
        } else {
            continue;
        };
        choices.push((priority, i, sentence));
    }
    if let Some(status) = latest_status {
        return vec![status];
    }
    choices.sort_unstable_by_key(|&(priority, i, _)| (priority, i));
    let mut selected: Vec<(usize, &str)> = Vec::new();
    for (_, i, s) in choices {
        if !selected
            .iter()
            .any(|&(_, other)| s.eq_ignore_ascii_case(other))
        {
            selected.push((i, s));
        }
        if early.is_some() || selected.len() == 2 {
            break;
        }
    }
    selected.sort_unstable_by_key(|c| c.0);
    selected.into_iter().map(|(_, s)| s).collect()
}

pub fn packets(code: &str, text: &str, mode: Mode, max: usize) -> Vec<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let label = match mode {
        Mode::Full if text.len() + 32 <= max => "unverified transcript",
        Mode::Full => "unverified",
        Mode::Concise => "unverified excerpt",
    };
    let prefix = |i: usize, n: usize| format!("{code} {i}/{n} [{label}] ");
    // Reserve enough digits for the final count before splitting. The
    // receiver enforces 40..=200 bytes and a three-character event code.
    let mut estimate = 1;
    loop {
        let cap = max - prefix(estimate, estimate).len();
        let parts = match mode {
            Mode::Full => split(&text, cap),
            Mode::Concise => excerpts(&text, cap, None),
        };
        let n = parts.len();
        if n > estimate && n.ilog10() > estimate.ilog10() {
            estimate = n;
            continue;
        }
        return parts
            .into_iter()
            .enumerate()
            .map(|(i, s)| prefix(i + 1, n) + s)
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisional_requires_context_and_respects_budget() {
        let text = "Please stand by. The National Weather Service in Columbia has issued a flood warning until noon. At this time";
        let expected = "a flood warning until noon.";
        assert_eq!(candidate(text, expected.len()), Some(expected));
        assert_eq!(candidate(text, expected.len() - 1), None);
        assert_eq!(candidate("Take cover now.", 200), None);
        assert_eq!(
            candidate("Take cover now. The warning was cancelled.", 200),
            None
        );
        assert_eq!(candidate("Please stand by. More to follow.", 200), None);
    }

    #[test]
    fn last_slot_favors_actions_and_corrections() {
        let early = "Winds near 60 mph.";
        assert!(remaining("SVR", early, 200, early).is_empty());
        assert_eq!(
            remaining(
                "SVR",
                "Winds near 60 mph. Warning until noon. Take cover now!",
                200,
                early
            ),
            ["SVR 1/1 [unverified excerpt] Take cover now!"]
        );
        assert_eq!(
            remaining(
                "SVR",
                "Winds near 60 mph. This warning is cancelled.",
                200,
                early
            ),
            ["SVR 1/1 [unverified excerpt] This warning is cancelled."]
        );
    }

    #[test]
    fn normal_sentence_and_measurement_boundaries() {
        let line = "Flooding near St. Paul. Winds reached 68.5 mph! Take shelter now.";
        assert_eq!(
            sentences(line).collect::<Vec<_>>(),
            [
                "Flooding near St. Paul.",
                "Winds reached 68.5 mph!",
                "Take shelter now."
            ]
        );
        assert_eq!(
            split(line, 32),
            [
                "Flooding near St. Paul.",
                "Winds reached 68.5 mph!",
                "Take shelter now."
            ]
        );
    }

    #[test]
    fn numbers_and_utf8_fit_all_supported_budgets() {
        let text = "⚠️ Montréal – heavy rain. High winds at 6.5 mph. ".repeat(65);
        for max in 40..=200 {
            let parts = packets("FFW", &text, Mode::Full, max);
            assert!(parts.len() > 9);
            let mut rebuilt = Vec::new();
            for (i, part) in parts.iter().enumerate() {
                assert!(part.len() <= max);
                let prefix = format!("FFW {}/{} [unverified] ", i + 1, parts.len());
                rebuilt.push(part.strip_prefix(&prefix).unwrap());
            }
            assert_eq!(rebuilt.join(" "), text.trim());
        }
        let long = "🌪".repeat(350);
        let parts = packets("TOR", &long, Mode::Full, 40);
        assert!(parts.iter().all(|p| p.len() <= 40));
        assert_eq!(
            parts
                .iter()
                .map(|p| p.split_once("] ").unwrap().1)
                .collect::<String>(),
            long
        );
    }

    #[test]
    fn excerpts_are_complete_and_in_source_order() {
        let text = "Please stand by. Wind gusts are possible. Warning until 9 PM. Take shelter now! Take shelter now! Repeating.";
        assert_eq!(
            packets("SVR", text, Mode::Concise, 200),
            [
                "SVR 1/2 [unverified excerpt] Warning until 9 PM.",
                "SVR 2/2 [unverified excerpt] Take shelter now!"
            ]
        );
        assert!(packets("SVR", "Please stand by. Winds up to", Mode::Concise, 200).is_empty());
    }

    #[test]
    fn cancellation_is_never_truncated_to_an_earlier_warning() {
        let text = "Take cover! The warning has been cancelled for the entire area.";
        assert!(packets("TOR", text, Mode::Concise, 40).is_empty());
        assert!(packets("TOR", text.trim_end_matches('.'), Mode::Concise, 200).is_empty());
        assert_eq!(
            packets("TOR", text, Mode::Concise, 200),
            ["TOR 1/1 [unverified excerpt] The warning has been cancelled for the entire area."]
        );
    }
}
