//! 统一时间与时区工具（基于 `jiff`，零 `unsafe`、零 `unwrap`，原生支持 Windows 与 Linux 静态 musl）。

use jiff::tz::{Offset, TimeZone};
use jiff::{Timestamp, ZonedDateTime};
use std::time::SystemTime;

/// 返回当前 UTC 的 RFC 3339 字符串。
pub fn utc_now_rfc3339() -> String {
    Timestamp::now().to_string()
}

/// 返回当前 UTC 秒级时间戳。
pub fn utc_now_timestamp() -> i64 {
    Timestamp::now().as_second()
}

/// 将 `SystemTime` 转为 UTC RFC 3339 字符串；超出可表示范围时返回 `None`。
pub fn utc_from_system_time_rfc3339(st: SystemTime) -> Option<String> {
    Timestamp::try_from(st).ok().map(|t| t.to_string())
}

/// 返回当前 UTC 紧凑时间格式（`YYYYMMDD-HHMMSS`）。
pub fn utc_now_compact() -> String {
    Timestamp::now().strftime("%Y%m%d-%H%M%S").to_string()
}

/// 返回北京时间（UTC+8）当天日期（`YYYY-MM-DD`）。
pub fn beijing_today_ymd() -> String {
    let tz = TimeZone::fixed(Offset::constant(8));
    Timestamp::now()
        .to_zoned_datetime(tz)
        .strftime("%Y-%m-%d")
        .to_string()
}

/// 解析 RFC 3339 字符串为浮点秒时间戳（含纳秒精度）。
pub fn parse_rfc3339_epoch_f64(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ts: Timestamp = trimmed.parse().ok()?;
    Some(ts.as_second() as f64 + (ts.subsec_nanosecond() as f64) / 1e9)
}

/// 返回当前本地时间的 `(秒时间戳, YYYY-MM-DD, HH:MM:SS, YYYYMMDD-HHMMSS)`。
pub fn local_now_parts() -> (i64, String, String, String) {
    let now = ZonedDateTime::now();
    (
        now.timestamp().as_second(),
        now.strftime("%Y-%m-%d").to_string(),
        now.strftime("%H:%M:%S").to_string(),
        now.strftime("%Y%m%d-%H%M%S").to_string(),
    )
}

/// 返回当前本地时间 `YYYY-MM-DD HH:MM:SS`。
pub fn local_now_ymd_hms() -> String {
    ZonedDateTime::now()
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// 返回当前本地日期 `YYYY-MM-DD`。
pub fn local_now_ymd() -> String {
    ZonedDateTime::now().strftime("%Y-%m-%d").to_string()
}

/// 返回当前本地紧凑时间 `YYYYMMDD-HHMMSS`。
pub fn local_now_compact() -> String {
    ZonedDateTime::now().strftime("%Y%m%d-%H%M%S").to_string()
}

/// 将 `SystemTime` 转为本地时区 `(秒时间戳, YYYY-MM-DD, HH:MM:SS)`；转换失败时安全回退当前本地时间。
pub fn local_from_system_time_parts(st: SystemTime) -> (i64, String, String) {
    let zoned = Timestamp::try_from(st)
        .map(|ts| ts.to_zoned_datetime(TimeZone::system()))
        .unwrap_or_else(|_| ZonedDateTime::now());
    (
        zoned.timestamp().as_second(),
        zoned.strftime("%Y-%m-%d").to_string(),
        zoned.strftime("%H:%M:%S").to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parse_handles_z_and_offset() {
        let z = parse_rfc3339_epoch_f64("2026-12-30T00:00:00Z");
        let cn = parse_rfc3339_epoch_f64("2026-12-30T08:00:00+08:00");
        assert!(z.is_some());
        assert_eq!(z, cn);
        assert!(parse_rfc3339_epoch_f64("").is_none());
        assert!(parse_rfc3339_epoch_f64("not-a-date").is_none());
    }

    #[test]
    fn formatters_return_expected_shapes() {
        assert_eq!(beijing_today_ymd().len(), 10);
        assert_eq!(local_now_ymd().len(), 10);
        assert_eq!(local_now_ymd_hms().len(), 19);
        assert_eq!(local_now_compact().len(), 15);
        assert_eq!(utc_now_compact().len(), 15);
        assert!(utc_now_rfc3339().ends_with('Z'));
        assert!(
            utc_from_system_time_rfc3339(SystemTime::UNIX_EPOCH).as_deref()
                == Some("1970-01-01T00:00:00Z")
        );
        let (ts, d, t) = local_from_system_time_parts(SystemTime::UNIX_EPOCH);
        assert_eq!(ts, 0);
        assert_eq!(d.len(), 10);
        assert_eq!(t.len(), 8);
    }
}
