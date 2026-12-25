//! Numbers, sizes, dates and durations as text.

use chrono::{DateTime, Local, TimeZone};

use crate::i18n::Lang;

const NBSP: char = '\u{a0}';

impl Lang {
    /// Groups digits by three.
    pub fn number(self, n: u64) -> String {
        let digits = n.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(self.pick(NBSP, ','));
            }
            out.push(c);
        }
        out
    }

    pub fn bytes(self, n: u64) -> String {
        let units = self.pick(["Б", "КБ", "МБ", "ГБ", "ТБ"], ["B", "KB", "MB", "GB", "TB"]);
        let mut value = n as f64;
        let mut unit = 0;
        // 999.95 would be printed as 1000.0, so the next unit starts a bit earlier.
        while value >= 999.95 && unit + 1 < units.len() {
            value /= 1000.0;
            unit += 1;
        }
        let text = if unit == 0 || value >= 99.95 {
            format!("{value:.0}")
        } else {
            format!("{value:.1}")
        };
        format!(
            "{}{NBSP}{}",
            self.pick(text.replace('.', ","), text),
            units[unit]
        )
    }

    /// Progress in one unit: `1,2 из 3,4 ГБ`.
    pub fn bytes_of(self, done: u64, total: u64) -> String {
        let of = self.pick("из", "of");
        format!("{} {of} {}", self.bytes(done), self.bytes(total))
    }

    pub fn count_of(self, done: u64, total: u64) -> String {
        let of = self.pick("из", "of");
        format!("{} {of} {}", self.number(done), self.number(total))
    }

    pub fn speed(self, bytes_per_second: f64) -> String {
        format!(
            "{}/{}",
            self.bytes(bytes_per_second as u64),
            self.pick("с", "s")
        )
    }

    pub fn duration(self, seconds: f64) -> String {
        let (h, min, s) = self.pick(("ч", "мин", "с"), ("h", "min", "s"));
        let total = seconds.round() as u64;
        match total {
            0..60 => format!("{total}{NBSP}{s}"),
            60..3600 => format!("{}{NBSP}{min}", total.div_ceil(60)),
            _ => format!("{}{NBSP}{h} {}{NBSP}{min}", total / 3600, total % 3600 / 60),
        }
    }

    fn date(self, time: DateTime<Local>) -> String {
        time.format(self.pick("%d.%m.%Y %H:%M", "%Y-%m-%d %H:%M"))
            .to_string()
    }

    /// Formats Unix time in seconds.
    pub fn date_from_seconds(self, seconds: i64) -> String {
        let time = Local.timestamp_opt(seconds, 0);
        time.earliest().map(|t| self.date(t)).unwrap_or_default()
    }

    /// Formats Unix time in nanoseconds.
    pub fn date_from_nanos(self, nanos: i64) -> String {
        self.date(Local.timestamp_nanos(nanos))
    }
}

/// Folder name for files replaced in a run that starts now.
pub fn run_name() -> String {
    Local::now().format("%Y-%m-%d_%H-%M-%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lang::{En, Ru};

    fn plain(s: String) -> String {
        s.replace(NBSP, " ")
    }

    #[test]
    fn sizes_and_numbers() {
        assert_eq!(plain(Ru.number(1_234_567)), "1 234 567");
        assert_eq!(En.number(999), "999");
        assert_eq!(En.number(1000), "1,000");
        assert_eq!(plain(Ru.bytes(0)), "0 Б");
        assert_eq!(plain(Ru.bytes(1_540)), "1,5 КБ");
        assert_eq!(plain(En.bytes(154_000_000)), "154 MB");
        assert_eq!(plain(En.bytes(999_999)), "1.0 MB");
        assert_eq!(plain(En.bytes(5_000_000_000_000_000)), "5000 TB");
        assert_eq!(plain(Ru.bytes_of(1, 2)), "1 Б из 2 Б");
        assert_eq!(En.count_of(1, 2), "1 of 2");
        assert_eq!(plain(Ru.speed(2e6)), "2,0 МБ/с");
    }

    #[test]
    fn durations() {
        assert_eq!(plain(Ru.duration(5.4)), "5 с");
        assert_eq!(plain(Ru.duration(61.0)), "2 мин");
        assert_eq!(plain(En.duration(3700.0)), "1 h 1 min");
    }

    #[test]
    fn dates() {
        let time = Local.with_ymd_and_hms(2026, 12, 25, 9, 5, 0).unwrap();
        assert_eq!(Ru.date_from_seconds(time.timestamp()), "25.12.2026 09:05");
        let nanos = time.timestamp_nanos_opt().unwrap();
        assert_eq!(En.date_from_nanos(nanos), "2026-12-25 09:05");
        assert_eq!(Ru.date_from_seconds(i64::MAX), "");
        assert_eq!(run_name().len(), 19);
    }
}
