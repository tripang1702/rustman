//! Dynamic `{{$name}}` values: generated fresh on every substitution.

use std::time::{SystemTime, UNIX_EPOCH};

use uuid::Uuid;

/// A per-call pseudo-random number: the clock's nanoseconds mixed with a
/// counter, so repeated `{{$randomInt}}` in one request differ even when
/// the clock is coarse.
fn rand_u64() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut x = nanos ^ (count.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

fn pick<'a>(list: &'a [&'a str]) -> &'a str {
    list[index(rand_u64(), list.len())]
}

/// `random % len` as a `usize`, for any list length.
fn index(random: u64, len: usize) -> usize {
    let len = u64::try_from(len).unwrap_or(u64::MAX).max(1);
    usize::try_from(random % len).unwrap_or(0)
}

fn digits(n: usize) -> String {
    let mut out = String::with_capacity(n);
    for _ in 0..n {
        out.push((b'0' + (rand_u64() % 10) as u8) as char);
    }
    out
}

fn hex(n: usize) -> String {
    let mut out = String::with_capacity(n);
    for _ in 0..n {
        out.push(char::from_digit((rand_u64() % 16) as u32, 16).unwrap());
    }
    out
}

const FIRST_NAMES: &[&str] = &[
    "Ava", "Liam", "Mia", "Noah", "Zoe", "Ethan", "Iris", "Owen", "Luna", "Leo",
];
const LAST_NAMES: &[&str] = &[
    "Smith", "Patel", "Kim", "Garcia", "Silva", "Wang", "Khan", "Brown", "Sato", "Costa",
];
const CITIES: &[&str] = &[
    "Jakarta", "Bandung", "London", "Berlin", "Tokyo", "Lisbon", "Toronto", "Austin", "Seoul",
    "Oslo",
];
const COUNTRIES: &[&str] = &[
    "Indonesia",
    "Germany",
    "Japan",
    "Canada",
    "Brazil",
    "India",
    "Norway",
    "Spain",
    "Kenya",
    "Peru",
];
const WORDS: &[&str] = &[
    "alpha", "bravo", "cobalt", "delta", "ember", "flint", "grove", "harbor", "iris", "juno",
    "kite", "lumen", "meadow", "nimbus", "opal", "prism", "quartz", "river", "spruce", "tundra",
];
const COLORS: &[&str] = &[
    "red", "green", "blue", "cyan", "magenta", "yellow", "orange", "purple", "teal", "navy",
];
const AGENTS: &[&str] = &[
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36",
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36",
];

/// A value for the dynamic variable `name` (without the leading `$`), or
/// `None` when it isn't one we know.
pub fn generate(name: &str) -> Option<String> {
    let name = name.strip_prefix('$').unwrap_or(name);
    let value = match name {
        "guid" | "randomUUID" => Uuid::new_v4().to_string(),
        "timestamp" => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .to_string(),
        "isoTimestamp" => iso_timestamp(),
        "randomInt" => (rand_u64() % 1001).to_string(),
        "randomBoolean" => pick(&["true", "false"]).to_owned(),
        "randomAlphaNumeric" => {
            const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
            char::from(CHARS[index(rand_u64(), CHARS.len())]).to_string()
        }
        "randomEmail" => format!(
            "{}.{}@{}",
            pick(FIRST_NAMES).to_ascii_lowercase(),
            pick(LAST_NAMES).to_ascii_lowercase(),
            pick(&["example.com", "mail.test", "inbox.example"])
        ),
        "randomFirstName" => pick(FIRST_NAMES).to_owned(),
        "randomLastName" => pick(LAST_NAMES).to_owned(),
        "randomFullName" => format!("{} {}", pick(FIRST_NAMES), pick(LAST_NAMES)),
        "randomPhoneNumber" => format!("+1-555-{}-{}", digits(3), digits(4)),
        "randomCity" => pick(CITIES).to_owned(),
        "randomCountry" => pick(COUNTRIES).to_owned(),
        "randomDomainName" => format!("{}.{}", pick(WORDS), pick(&["com", "io", "dev", "test"])),
        "randomUrl" => format!("https://{}.example.com/{}", pick(WORDS), pick(WORDS)),
        "randomUserName" => format!("{}_{}", pick(FIRST_NAMES).to_ascii_lowercase(), digits(3)),
        "randomPassword" => format!("{}{}", pick(WORDS), hex(8)),
        "randomColor" => pick(COLORS).to_owned(),
        "randomHexColor" => format!("#{}", hex(6)),
        "randomIP" => format!(
            "{}.{}.{}.{}",
            1 + rand_u64() % 254,
            rand_u64() % 256,
            rand_u64() % 256,
            1 + rand_u64() % 254
        ),
        "randomIPV4" => format!(
            "{}.{}.{}.{}",
            1 + rand_u64() % 254,
            rand_u64() % 256,
            rand_u64() % 256,
            1 + rand_u64() % 254
        ),
        "randomIPV6" => (0..8).map(|_| hex(4)).collect::<Vec<_>>().join(":"),
        "randomMACAddress" => (0..6).map(|_| hex(2)).collect::<Vec<_>>().join(":"),
        "randomUserAgent" => pick(AGENTS).to_owned(),
        "randomSemver" => format!("{}.{}.{}", rand_u64() % 5, rand_u64() % 10, rand_u64() % 10),
        "randomWord" => pick(WORDS).to_owned(),
        "randomWords" => format!("{} {}", pick(WORDS), pick(WORDS)),
        "randomSentence" => format!("{} {} {}.", pick(WORDS), pick(WORDS), pick(WORDS)),
        "randomAvatarImage" => format!("https://picsum.photos/seed/{}/200", hex(6)),
        "randomImageUrl" => format!("https://picsum.photos/400/300?{}.jpg", hex(6)),
        "randomDataUri" => "data:text/plain;base64,cnVzdG1hbg==".to_owned(),
        _ => return None,
    };
    Some(value)
}

/// The current UTC time as `YYYY-MM-DDTHH:MM:SSZ` without pulling a date
/// library into the core crate.
fn iso_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(i64::try_from(days).unwrap_or(i64::MAX));
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Days since 1970-01-01 to a civil (year, month, day). Howard Hinnant's
/// algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::try_from(yoe).unwrap_or(i64::MAX) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_names_generate_and_unknown_ones_do_not() {
        for name in [
            "$guid",
            "$randomUUID",
            "$timestamp",
            "$isoTimestamp",
            "$randomInt",
            "$randomBoolean",
            "$randomEmail",
            "$randomFirstName",
            "$randomLastName",
            "$randomFullName",
            "$randomPhoneNumber",
            "$randomCity",
            "$randomCountry",
            "$randomUrl",
            "$randomDomainName",
            "$randomUserName",
            "$randomPassword",
            "$randomColor",
            "$randomHexColor",
            "$randomIP",
            "$randomIPV4",
            "$randomIPV6",
            "$randomMACAddress",
            "$randomUserAgent",
            "$randomSemver",
            "$randomWord",
            "$randomWords",
            "$randomSentence",
            "$randomAvatarImage",
            "$randomImageUrl",
            "$randomDataUri",
        ] {
            let value = generate(name).unwrap_or_else(|| panic!("{name} missing"));
            assert!(!value.is_empty(), "{name}");
        }
        assert_eq!(generate("$nope"), None);
    }

    #[test]
    fn shapes_are_what_their_names_promise() {
        let uuid = generate("$guid").unwrap();
        assert_eq!(uuid.len(), 36);
        let ts = generate("$timestamp").unwrap();
        assert!(ts.parse::<u64>().unwrap() > 1_700_000_000);
        let iso = generate("$isoTimestamp").unwrap();
        assert!(
            iso.starts_with("20") && iso.ends_with('Z') && iso.len() == 20,
            "{iso}"
        );
        let int = generate("$randomInt").unwrap().parse::<u64>().unwrap();
        assert!(int <= 1000);
        let email = generate("$randomEmail").unwrap();
        assert_eq!(email.matches('@').count(), 1);
        let color = generate("$randomHexColor").unwrap();
        assert_eq!(color.len(), 7);
        assert!(color.starts_with('#'));
        let mac = generate("$randomMACAddress").unwrap();
        assert_eq!(mac.split(':').count(), 6);
    }

    #[test]
    fn a_date_decodes_correctly() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_000), (2022, 1, 8));
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
    }
}
