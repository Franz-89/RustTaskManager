use crate::strings::{Key, Language};
use std::ptr::null;
use windows_sys::Win32::Globalization::{
    GetLocaleInfoEx, GetNumberFormatEx, LOCALE_SDECIMAL, LOCALE_SGROUPING, LOCALE_STHOUSAND,
};

pub const MIB: f64 = 1_048_576.0;
const GIB: f64 = 1024.0 * MIB;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumberFormat {
    decimal: String,
    thousands: String,
    groups: Vec<usize>,
    repeat_group: bool,
    language: Language,
}

impl NumberFormat {
    pub fn current(language: Language) -> Self {
        let mut sample = [0; 128];
        // SAFETY: Null selects the user's locale and default number format. Both buffers
        // are valid for the duration of the call and the input is NUL terminated.
        let len = unsafe {
            GetNumberFormatEx(
                null(),
                0,
                windows_sys::w!("111111111111117.8"),
                null(),
                sample.as_mut_ptr(),
                sample.len() as i32,
            )
        };
        let sample = String::from_utf16_lossy(&sample[..len.saturating_sub(1).max(0) as usize]);
        let decimal = separator_between(&sample, '7', '8')
            .unwrap_or_else(|| locale_info(LOCALE_SDECIMAL, "."));
        let thousands = sample
            .split('1')
            .find(|field| !field.is_empty() && field.chars().all(|c| !c.is_ascii_digit()))
            .map(str::to_owned)
            .unwrap_or_else(|| locale_info(LOCALE_STHOUSAND, ","));
        let grouping = locale_info(LOCALE_SGROUPING, "3;0");
        Self::new(decimal, thousands, &grouping, language)
    }

    fn new(decimal: String, thousands: String, grouping: &str, language: Language) -> Self {
        let groups = grouping
            .split(';')
            .filter_map(|s| s.parse::<usize>().ok())
            .take_while(|&n| n != 0)
            .collect();
        Self {
            decimal,
            thousands,
            groups,
            repeat_group: grouping.ends_with(";0"),
            language,
        }
    }

    pub fn integer(&self, value: u64) -> String {
        self.localize(&value.to_string(), true)
    }

    pub fn percent(&self, value: f64) -> String {
        let number = if value == 0.0 {
            "0".into()
        } else {
            self.fixed(value, 1, false)
        };
        format!("{number}{}", self.language.get(Key::Percent))
    }

    pub fn total_percent(&self, value: f64) -> String {
        format!(
            "{}{}",
            self.fixed(value, 0, false),
            self.language.get(Key::Percent)
        )
    }

    pub fn memory(&self, bytes: u64) -> String {
        let bytes = bytes as f64;
        if bytes > 10.0 * GIB {
            self.with_unit(self.fixed(bytes / GIB, 1, true), Key::Gigabytes)
        } else {
            self.with_unit(self.fixed(bytes / MIB, 0, true), Key::Megabytes)
        }
    }

    pub fn memory_total(&self, used: u64, total: u64) -> String {
        self.with_unit(
            format!(
                "{}/{}",
                self.compact(used as f64 / GIB),
                self.compact(total as f64 / GIB)
            ),
            Key::Gigabytes,
        )
    }

    pub fn rate(&self, bytes_per_sec: f64) -> String {
        let value = bytes_per_sec / MIB;
        let number = if value < 0.05 {
            "0".into()
        } else {
            self.fixed(value, 1, true)
        };
        self.with_unit(number, Key::MegabytesPerSecond)
    }

    pub fn seconds(&self, seconds: f64) -> String {
        self.with_unit(self.compact(seconds), Key::Seconds)
    }

    fn compact(&self, value: f64) -> String {
        let number = format!("{:.1}", nonnegative(value));
        self.localize(number.strip_suffix(".0").unwrap_or(&number), true)
    }

    fn with_unit(&self, number: String, unit: Key) -> String {
        format!("{number} {}", self.language.get(unit))
    }

    fn fixed(&self, value: f64, decimals: usize, group: bool) -> String {
        self.localize(&format!("{:.decimals$}", nonnegative(value)), group)
    }

    fn localize(&self, ascii: &str, group: bool) -> String {
        let (whole, fraction) = ascii.split_once('.').unwrap_or((ascii, ""));
        let mut result = String::with_capacity(ascii.len() + self.thousands.len());
        if group && !self.thousands.is_empty() {
            let mut separators = [0; 32];
            let mut count = 0;
            let mut right = whole.len();
            for size in self.groups.iter().copied().chain(
                self.groups
                    .last()
                    .copied()
                    .filter(|_| self.repeat_group)
                    .into_iter()
                    .cycle(),
            ) {
                if size >= right || count == separators.len() {
                    break;
                }
                right -= size;
                separators[count] = right;
                count += 1;
            }
            let mut start = 0;
            for &end in separators[..count].iter().rev() {
                result.push_str(&whole[start..end]);
                result.push_str(&self.thousands);
                start = end;
            }
            result.push_str(&whole[start..]);
        } else {
            result.push_str(whole);
        }
        if !fraction.is_empty() {
            result.push_str(&self.decimal);
            result.push_str(fraction);
        }
        result
    }
}

fn nonnegative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn separator_between(sample: &str, first: char, second: char) -> Option<String> {
    let tail = sample.rsplit_once(first)?.1;
    let separator = tail.split_once(second)?.0;
    (!separator.is_empty() && !separator.chars().any(|c| c.is_ascii_digit()))
        .then(|| separator.to_owned())
}

fn locale_info(field: u32, fallback: &str) -> String {
    let mut buffer = [0; 32];
    // SAFETY: The buffer is writable, and null asks for the user's locale.
    let len = unsafe { GetLocaleInfoEx(null(), field, buffer.as_mut_ptr(), buffer.len() as i32) };
    if len == 0 {
        return fallback.to_owned();
    }
    String::from_utf16_lossy(&buffer[..len as usize - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_values_with_local_separators_and_thresholds() {
        let fmt = NumberFormat::new(",".into(), ".".into(), "3;0", Language::Italian);
        assert_eq!(fmt.percent(3.1), "3,1%");
        assert_eq!(fmt.percent(0.0), "0%");
        assert_eq!(fmt.percent(0.01), "0,0%");
        assert_eq!(fmt.memory((1204.0 * MIB) as u64), "1.204 MB");
        assert_eq!(fmt.memory((10.0 * GIB) as u64), "10.240 MB");
        assert_eq!(fmt.memory((10.5 * GIB) as u64), "10,5 GB");
        assert_eq!(
            fmt.memory_total((9.8 * GIB) as u64, (16.0 * GIB) as u64),
            "9,8/16 GB"
        );
        assert_eq!(fmt.rate(0.01 * MIB), "0 MB/s");
        assert_eq!(fmt.rate(0.2 * MIB), "0,2 MB/s");
    }

    #[test]
    fn respects_grouping_patterns_and_disabled_grouping() {
        let make = |grouping| {
            NumberFormat::new(".".into(), "\u{202f}".into(), grouping, Language::English)
        };
        assert_eq!(
            make("3;2;0").integer(123456789),
            "12\u{202f}34\u{202f}56\u{202f}789"
        );
        assert_eq!(make("3").integer(123456789), "123456\u{202f}789");
        assert_eq!(make("0").integer(123456789), "123456789");
    }
}
