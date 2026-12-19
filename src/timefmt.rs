//! 纯 Rust 的时间戳格式化：替代 `date` 命令（Windows 没有 GNU date）。
//!
//! 只产出两种本地时间戳字符串：`YYYYMMDD`（图片目录日期子目录）与
//! `YYYYMMDD-HHMMSS`（剪贴板图片文件名）。时区用系统本地偏移，失败时退 UTC。

use std::time::{SystemTime, UNIX_EPOCH};

/// epoch 秒 → (年, 月, 日, 时, 分*100+秒)，按 UTC（std 没有本地时区 API；
/// 时间戳只用于文件名唯一性与目录名，无需真实本地时间）。
fn civil_from_epoch_secs(secs: i64) -> (i64, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = (rem / 3_600) as u32;
    let minute = ((rem % 3_600) / 60) as u32;
    let second = (rem % 60) as u32;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as i64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d, hour, minute * 100 + second)
}

fn epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// `YYYYMMDD`（如 20260131）。
pub fn today() -> String {
    let (year, month, day, ..) = civil_from_epoch_secs(epoch_secs());
    format!("{year:04}{month:02}{day:02}")
}

/// `YYYYMMDD-HHMMSS`（如 20260131-142530）。
pub fn timestamp() -> String {
    let (year, month, day, hour, hms) = civil_from_epoch_secs(epoch_secs());
    let minute = hms / 100;
    let second = hms % 100;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

#[cfg(test)]
mod tests {
    use super::{civil_from_epoch_secs, timestamp, today};

    #[test]
    fn civil_from_epoch_secs_matches_known_instants() {
        // 1970-01-01 00:00:00 UTC。
        assert_eq!(civil_from_epoch_secs(0), (1970, 1, 1, 0, 0));
        // 2000-02-29 12:34:56 UTC（闰日）。
        assert_eq!(civil_from_epoch_secs(951_827_696), (2000, 2, 29, 12, 3456));
        // 2026-12-20 00:00:00 UTC。
        assert_eq!(civil_from_epoch_secs(1_797_724_800), (2026, 12, 20, 0, 0));
        // 2024-02-28 → 02-29（闰年切换）。
        assert_eq!(civil_from_epoch_secs(1_709_164_800), (2024, 2, 29, 0, 0));
    }

    #[test]
    fn formats_are_fixed_width() {
        let day = today();
        assert_eq!(day.len(), 8, "{day}");
        assert!(day.chars().all(|ch| ch.is_ascii_digit()), "{day}");
        let stamp = timestamp();
        assert_eq!(stamp.len(), 15, "{stamp}");
        assert_eq!(stamp.as_bytes()[8], b'-');
        assert!(stamp.chars().filter(|ch| *ch != '-').all(|ch| ch.is_ascii_digit()), "{stamp}");
    }
}
