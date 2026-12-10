use std::time::{SystemTime, UNIX_EPOCH};

/// Stable 64-bit FNV-1a. Fingerprints are compared across runs and machines, so this must never
/// depend on a randomly seeded hasher.
pub fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;

    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }

    format!("{hash:016x}")
}

/// A name a model or a state file gave, made safe to print as a heading or as link text: one line, no
/// characters that would open a link, a tag or a code span, at most `max` characters.
pub fn plain_title(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '[' | ']' | '<' | '>' | '`'))
        .collect::<String>()
        .trim()
        .chars()
        .take(max)
        .collect()
}

/// Whether `text` is a full git object id, the only thing a stored commit may be: it is handed to git
/// as an argument, and a state file can arrive from anywhere.
pub fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Lowercase `[a-z0-9-]` slug. Slugs become file names, so nothing else may survive.
/// Longest slug [`slugify`] keeps; anything that adds to a slug must stay within it.
pub const MAX_SLUG: usize = 60;

pub fn slugify(text: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;

    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }

    let trimmed = slug.trim_matches('-');
    let capped: String = trimmed.chars().take(MAX_SLUG).collect();
    let capped = capped.trim_matches('-').to_string();

    if capped.is_empty() {
        "entry".to_string()
    } else {
        capped
    }
}

/// Milliseconds in a UTC day.
pub const DAY_MS: u64 = 86_400_000;

pub fn today() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    civil_date(secs / 86_400)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Days since 1970-01-01 → `YYYY-MM-DD` (Howard Hinnant's civil-from-days).
pub fn civil_date(days_since_epoch: u64) -> String {
    let z = days_since_epoch as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_is_stable_and_sensitive() {
        assert_eq!(fnv1a_hex(b"abc"), fnv1a_hex(b"abc"));
        assert_ne!(fnv1a_hex(b"abc"), fnv1a_hex(b"abd"));
        assert_eq!(fnv1a_hex(b""), "cbf29ce484222325");
    }

    #[test]
    fn titles_and_commit_ids_are_made_safe() {
        assert_eq!(plain_title("  Goals](javascript:x) <b>`now`\nnext  ", 80), "Goals(javascript:x) bnownext");
        assert_eq!(plain_title("abcdef", 3), "abc");
        assert!(is_commit_id(&"a1".repeat(20)) && is_commit_id(&"0f".repeat(32)));
        assert!(!is_commit_id("--output=/tmp/x") && !is_commit_id("main") && !is_commit_id(&"g".repeat(40)));
    }

    #[test]
    fn slugify_strips_traversal_and_symbols() {
        assert_eq!(slugify("../../etc/passwd"), "etc-passwd");
        assert_eq!(slugify("Due-date Reminders!"), "due-date-reminders");
        assert_eq!(slugify("///"), "entry");
        assert_eq!(slugify("Über Sync"), "ber-sync");
    }

    #[test]
    fn civil_date_known_days() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(20_795), "2026-12-08");
        assert_eq!(civil_date(11_016), "2000-02-29");
    }
}
