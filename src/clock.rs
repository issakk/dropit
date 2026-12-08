//! 本地日期时间，以及文件名模板/日志需要的 .NET 风格格式化子集。
//!
//! 模板里的 `{date:yyyy-MM-dd}` 与 .NET 的 `DateTime.ToString(format)` 兼容到常用的数字形式：
//! `y` `M` `d` `H` `h` `m` `s` `f` `t`，以及 `\` 转义和单/双引号内的原样文本。
//! 月名（`MMM`/`MMMM`）和星期名（`ddd`/`dddd`）按数字输出，不依赖区域设置。

#[cfg(not(windows))]
use std::time::{SystemTime, UNIX_EPOCH};

/// 本地时间的一个时刻，精确到毫秒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct DateTime {
    /// 年份，例如 2026。
    pub year: i32,
    /// 月份 1–12。
    pub month: u32,
    /// 日 1–31。
    pub day: u32,
    /// 小时 0–23。
    pub hour: u32,
    /// 分钟 0–59。
    pub minute: u32,
    /// 秒 0–59。
    pub second: u32,
    /// 毫秒 0–999。
    pub millisecond: u32,
}

impl DateTime {
    /// 按 .NET 风格的 `format` 输出，例如 `yyyy-MM-dd HH:mm:ss`。
    pub fn format(&self, format: &str) -> String {
        let chars: Vec<char> = format.chars().collect();
        let mut out = String::with_capacity(format.len() + 8);
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            match c {
                '\\' => {
                    if let Some(&next) = chars.get(i + 1) {
                        out.push(next);
                        i += 2;
                    } else {
                        out.push('\\');
                        i += 1;
                    }
                }
                '\'' | '"' => {
                    let quote = c;
                    i += 1;
                    while i < chars.len() && chars[i] != quote {
                        out.push(chars[i]);
                        i += 1;
                    }
                    i += 1;
                }
                'y' | 'M' | 'd' | 'H' | 'h' | 'm' | 's' | 'f' | 't' => {
                    let mut run = 1;
                    while chars.get(i + run) == Some(&c) {
                        run += 1;
                    }
                    self.push_token(&mut out, c, run);
                    i += run;
                }
                _ => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        out
    }

    /// `yyyy-MM-dd`，日志文件名用。
    pub fn date(&self) -> String {
        self.format("yyyy-MM-dd")
    }

    /// `yyyy-MM-dd HH:mm:ss`，日志行首用。
    pub fn stamp(&self) -> String {
        self.format("yyyy-MM-dd HH:mm:ss")
    }

    fn push_token(&self, out: &mut String, token: char, run: usize) {
        let padded = |value: u32, digits: usize| format!("{:0digits$}", value, digits = digits);
        match token {
            'y' => match run {
                1 => out.push_str(&self.year.to_string()),
                2 => out.push_str(&padded(self.year.rem_euclid(100) as u32, 2)),
                _ => out.push_str(&padded(self.year.rem_euclid(10_000) as u32, 4)),
            },
            'M' => out.push_str(&if run == 1 {
                self.month.to_string()
            } else {
                padded(self.month, 2)
            }),
            'd' => out.push_str(&if run == 1 {
                self.day.to_string()
            } else {
                padded(self.day, 2)
            }),
            'H' => out.push_str(&if run == 1 {
                self.hour.to_string()
            } else {
                padded(self.hour, 2)
            }),
            'h' => {
                let hour = match self.hour % 12 {
                    0 => 12,
                    hour => hour,
                };
                out.push_str(&if run == 1 {
                    hour.to_string()
                } else {
                    padded(hour, 2)
                });
            }
            'm' => out.push_str(&if run == 1 {
                self.minute.to_string()
            } else {
                padded(self.minute, 2)
            }),
            's' => out.push_str(&if run == 1 {
                self.second.to_string()
            } else {
                padded(self.second, 2)
            }),
            'f' => {
                let millis = padded(self.millisecond, 3);
                if run <= 3 {
                    out.push_str(&millis[..run]);
                } else {
                    out.push_str(&millis);
                    out.extend(std::iter::repeat('0').take(run - 3));
                }
            }
            't' => out.push_str(match (run >= 2, self.hour < 12) {
                (true, true) => "AM",
                (true, false) => "PM",
                (false, true) => "A",
                (false, false) => "P",
            }),
            _ => {}
        }
    }
}

/// 当前的本地时间。
pub fn now() -> DateTime {
    #[cfg(windows)]
    {
        local_now()
    }
    #[cfg(not(windows))]
    {
        utc_now()
    }
}

/// 用系统接口取本地时间（考虑夏令时与用户时区）。
#[cfg(windows)]
fn local_now() -> DateTime {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    // SAFETY: GetLocalTime 只写传入的 SYSTEMTIME。
    let mut time = unsafe { std::mem::zeroed::<SYSTEMTIME>() };
    unsafe { GetLocalTime(&mut time) };
    DateTime {
        year: i32::from(time.wYear),
        month: u32::from(time.wMonth),
        day: u32::from(time.wDay),
        hour: u32::from(time.wHour),
        minute: u32::from(time.wMinute),
        second: u32::from(time.wSecond),
        millisecond: u32::from(time.wMilliseconds),
    }
}

/// 没有本地时区接口时的退路：用 UTC。
#[cfg(not(windows))]
fn utc_now() -> DateTime {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = elapsed.as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    DateTime {
        year,
        month,
        day,
        hour: (rest / 3_600) as u32,
        minute: (rest % 3_600 / 60) as u32,
        second: (rest % 60) as u32,
        millisecond: elapsed.subsec_millis(),
    }
}

/// 1970-01-01 起的天数转公历日期（Howard Hinnant 的算法）。
#[cfg(not(windows))]
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    (
        if month <= 2 { year + 1 } else { year } as i32,
        month as u32,
        day as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::DateTime;

    fn sample() -> DateTime {
        DateTime {
            year: 2026,
            month: 9,
            day: 7,
            hour: 15,
            minute: 4,
            second: 5,
            millisecond: 62,
        }
    }

    #[test]
    fn formats_dates_and_times() {
        let now = sample();
        assert_eq!(now.date(), "2026-09-07");
        assert_eq!(now.stamp(), "2026-09-07 15:04:05");
        assert_eq!(now.format("yyyyMMdd"), "20260907");
        assert_eq!(now.format("yy-M-d"), "26-9-7");
        assert_eq!(now.format("HH:mm:ss"), "15:04:05");
        assert_eq!(now.format("h tt"), "3 PM");
        assert_eq!(now.format("fff"), "062");
        assert_eq!(now.format("ffff"), "0620");
    }

    #[test]
    fn keeps_text_outside_tokens() {
        let now = sample();
        assert_eq!(now.format("'第'yyyy'年'"), "第2026年");
        assert_eq!(now.format(r"\d"), "d");
        assert_eq!(now.format("abc"), "abc");
    }

    #[test]
    fn midnight_is_twelve() {
        let midnight = DateTime {
            hour: 0,
            ..sample()
        };
        assert_eq!(midnight.format("h tt"), "12 AM");
    }
}
