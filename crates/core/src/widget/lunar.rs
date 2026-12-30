//! Âm lịch Việt Nam (múi giờ UTC+7) theo thuật toán thiên văn Hồ Ngọc Đức và ngày lễ cố định.

use std::f64::consts::PI;

use super::time::{date_of, day_number};

/// Hiệu giữa ngày Julius (JDN) và `day_number` (1/1/1970 = 0 = JDN 2440588).
const JDN_EPOCH: i64 = 2_440_588;
/// Múi giờ chuẩn của âm lịch Việt Nam (UTC+7).
const TZ_HOURS: f64 = 7.0;

const CAN: [&str; 10] = ["Giáp", "Ất", "Bính", "Đinh", "Mậu", "Kỷ", "Canh", "Tân", "Nhâm", "Quý"];
const CHI: [&str; 12] = ["Tý", "Sửu", "Dần", "Mão", "Thìn", "Tỵ", "Ngọ", "Mùi", "Thân", "Dậu", "Tuất", "Hợi"];

/// Một ngày âm lịch Việt Nam.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LunarDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub leap: bool,
}

impl LunarDate {
    /// Nhãn ngắn trong ô lịch tháng: riêng mùng 1 ghi cả tháng, còn lại chỉ ghi ngày.
    pub fn cell_label(self) -> String {
        if self.day == 1 {
            if self.leap {
                format!("1/{}N", self.month)
            } else {
                format!("1/{}", self.month)
            }
        } else {
            self.day.to_string()
        }
    }

    /// Nhãn gọn dạng `"17/11 âm"` (thêm `" nhuận"` khi rơi vào tháng nhuận).
    pub fn short_label(self) -> String {
        if self.leap {
            crate::tf!("{}/{} nhuận âm", "lunar {1}/{0} (leap)", self.day, self.month)
        } else {
            crate::tf!("{}/{} âm", "lunar {1}/{0}", self.day, self.month)
        }
    }
}

pub(crate) fn jdn(year: i32, month: u8, day: u8) -> i64 {
    day_number(year, month, day) + JDN_EPOCH
}

/// Thời điểm điểm Sóc thứ `k` kể từ đầu năm 1900 (tính bằng ngày Julius UTC), theo Meeus / Hồ Ngọc Đức.
pub(crate) fn new_moon_jd(k: i64) -> f64 {
    let kf = k as f64;
    let t = kf / 1236.85;
    let t2 = t * t;
    let t3 = t2 * t;
    let dr = PI / 180.0;
    let jd1 = 2_415_020.759_33
        + 29.530_588_68 * kf
        + 0.000_117_8 * t2
        - 0.000_000_155 * t3
        + 0.000_33 * ((166.56 + 132.87 * t - 0.009_173 * t2) * dr).sin();
    let m = 359.2242 + 29.105_356_08 * kf - 0.000_033_3 * t2 - 0.000_003_47 * t3;
    let mpr = 306.0253 + 385.816_918_06 * kf + 0.010_730_6 * t2 + 0.000_012_36 * t3;
    let f = 21.2964 + 390.670_506_46 * kf - 0.001_652_8 * t2 - 0.000_002_39 * t3;
    let c1 = (0.1734 - 0.000_393 * t) * (m * dr).sin()
        + 0.0021 * (2.0 * m * dr).sin()
        - 0.4068 * (mpr * dr).sin()
        + 0.0161 * (2.0 * mpr * dr).sin()
        - 0.0004 * (3.0 * mpr * dr).sin()
        + 0.0104 * (2.0 * f * dr).sin()
        - 0.0051 * ((m + mpr) * dr).sin()
        - 0.0074 * ((m - mpr) * dr).sin()
        + 0.0004 * ((2.0 * f + m) * dr).sin()
        - 0.0004 * ((2.0 * f - m) * dr).sin()
        - 0.0006 * ((2.0 * f + mpr) * dr).sin()
        + 0.0010 * ((2.0 * f - mpr) * dr).sin()
        + 0.0005 * ((2.0 * mpr + m) * dr).sin();
    let delta_t = if t < -11.0 {
        0.001 + 0.000_839 * t + 0.000_226_1 * t2 - 0.000_008_45 * t3 - 0.000_000_081 * t * t3
    } else {
        -0.000_278 + 0.000_265 * t + 0.000_262 * t2
    };
    jd1 + c1 - delta_t
}

/// Ngày Julius (địa phương UTC+7) chứa điểm Sóc thứ `k`.
fn new_moon_day(k: i64) -> i64 {
    (new_moon_jd(k) + 0.5 + TZ_HOURS / 24.0).floor() as i64
}

/// Cung hoàng đạo 30° (0..11) của Mặt Trời lúc 00:00 UTC+7 ngày `day_jdn`.
fn sun_longitude_sector(day_jdn: i64) -> i32 {
    let jd = day_jdn as f64 - 0.5 - TZ_HOURS / 24.0;
    let t = (jd - 2_451_545.0) / 36_525.0;
    let t2 = t * t;
    let dr = PI / 180.0;
    let m = 357.529_10 + 35_999.050_30 * t - 0.000_155_9 * t2 - 0.000_000_48 * t * t2;
    let l0 = 280.466_45 + 36_000.769_83 * t + 0.000_303_2 * t2;
    let dl = (1.914_600 - 0.004_817 * t - 0.000_014 * t2) * (dr * m).sin()
        + (0.019_993 - 0.000_101 * t) * (dr * 2.0 * m).sin()
        + 0.000_290 * (dr * 3.0 * m).sin();
    let mut l = (l0 + dl) * dr;
    l -= (l / (2.0 * PI)).floor() * 2.0 * PI;
    (l / PI * 6.0).floor() as i32
}

/// Ngày Sóc đầu tháng 11 âm lịch (tháng chứa Đông chí) của năm dương `yy`.
fn lunar_month_11(yy: i32) -> i64 {
    let off = jdn(yy, 12, 31) - 2_415_021;
    let k = (off as f64 / 29.530_588_853).floor() as i64;
    let mut nm = new_moon_day(k);
    if sun_longitude_sector(nm) >= 9 {
        nm = new_moon_day(k - 1);
    }
    nm
}

/// Vị trí tháng nhuận tính từ tháng 11 âm lịch `a11` (khi năm âm có 13 tháng).
fn leap_month_offset(a11: i64) -> i32 {
    let k = ((a11 as f64 - 2_415_021.076_998_695) / 29.530_588_853 + 0.5).floor() as i64;
    let mut last = 0;
    let mut i = 1;
    let mut arc = sun_longitude_sector(new_moon_day(k + i));
    while arc != last && i < 14 {
        last = arc;
        i += 1;
        arc = sun_longitude_sector(new_moon_day(k + i));
    }
    (i - 1) as i32
}

/// Đổi ngày dương lịch sang ngày âm lịch Việt Nam (UTC+7).
pub fn from_solar(year: i32, month: u8, day: u8) -> LunarDate {
    let day_num = jdn(year, month, day);
    let k = ((day_num as f64 - 2_415_021.076_998_695) / 29.530_588_853).floor() as i64;
    // `k` tính theo tháng trung bình nên có thể lệch một tháng về cả hai phía.
    let month_start = (k - 1..=k + 1).rev().map(new_moon_day).find(|&start| start <= day_num).unwrap_or(day_num);
    let mut a11 = lunar_month_11(year);
    let mut b11 = a11;
    let mut lunar_year = if a11 >= month_start {
        a11 = lunar_month_11(year - 1);
        year
    } else {
        b11 = lunar_month_11(year + 1);
        year + 1
    };
    let lunar_day = (day_num - month_start + 1) as u8;
    let diff = ((month_start - a11) / 29) as i32;
    let mut leap = false;
    let mut lunar_month = diff + 11;
    if b11 - a11 > 365 {
        let leap_off = leap_month_offset(a11);
        if diff >= leap_off {
            lunar_month = diff + 10;
            if diff == leap_off {
                leap = true;
            }
        }
    }
    if lunar_month > 12 {
        lunar_month -= 12;
    }
    if lunar_month >= 11 && diff < 4 {
        lunar_year -= 1;
    }
    LunarDate { year: lunar_year, month: lunar_month as u8, day: lunar_day, leap }
}

/// Đổi ngày âm lịch Việt Nam (UTC+7) sang ngày dương lịch. `None` nếu ngày âm không tồn tại.
pub fn to_solar(lunar: LunarDate) -> Option<(i32, u8, u8)> {
    if !(1..=12).contains(&lunar.month) || !(1..=30).contains(&lunar.day) {
        return None;
    }
    let (a11, b11) = if lunar.month < 11 {
        (lunar_month_11(lunar.year - 1), lunar_month_11(lunar.year))
    } else {
        (lunar_month_11(lunar.year), lunar_month_11(lunar.year + 1))
    };
    let k = (0.5 + (a11 as f64 - 2_415_021.076_998_695) / 29.530_588_853).floor() as i64;
    let mut off = i32::from(lunar.month) - 11;
    if off < 0 {
        off += 12;
    }
    if b11 - a11 > 365 {
        let leap_off = leap_month_offset(a11);
        let mut leap_month = leap_off - 2;
        if leap_month <= 0 {
            leap_month += 12;
        }
        if lunar.leap && i32::from(lunar.month) != leap_month {
            return None;
        }
        if lunar.leap || off >= leap_off {
            off += 1;
        }
    } else if lunar.leap {
        return None;
    }
    let month_start = new_moon_day(k + i64::from(off));
    let month_len = new_moon_day(k + i64::from(off) + 1) - month_start;
    if i64::from(lunar.day) > month_len {
        return None;
    }
    Some(date_of(month_start + i64::from(lunar.day) - 1 - JDN_EPOCH))
}

fn sexagenary(can: i64, chi: i64) -> String {
    format!("{} {}", CAN[can.rem_euclid(10) as usize], CHI[chi.rem_euclid(12) as usize])
}

/// Can chi của năm âm lịch, ví dụ `"Giáp Thìn"`.
pub fn year_sexagenary(lunar_year: i32) -> String {
    let y = i64::from(lunar_year);
    sexagenary(y + 6, y + 8)
}

/// Can chi của một ngày dương lịch, ví dụ `"Giáp Thìn"`.
pub fn day_sexagenary(year: i32, month: u8, day: u8) -> String {
    let j = jdn(year, month, day);
    sexagenary(j + 9, j + 1)
}

/// Tên ngày âm đầy đủ gồm ngày, tháng, năm can chi, ngày can chi.
pub fn full_description(year: i32, month: u8, day: u8, lunar: LunarDate) -> String {
    let month_name = match (lunar.month, lunar.leap) {
        (1, false) => crate::t!("tháng Giêng", "month 1").to_string(),
        (12, false) => crate::t!("tháng Chạp", "month 12").to_string(),
        (m, true) => crate::tf!("tháng {m} nhuận", "leap month {m}"),
        (m, false) => crate::tf!("tháng {m}", "month {m}"),
    };
    let day_prefix = if lunar.day <= 10 { crate::tf!("Mùng {}", "Day {}", lunar.day) } else { crate::tf!("Ngày {}", "Day {}", lunar.day) };
    crate::tf!(
        "{day_prefix} {month_name}, năm {} · ngày {}", "{day_prefix}, {month_name}, year {} · day {}",
        year_sexagenary(lunar.year),
        day_sexagenary(year, month, day),
    )
}

/// Ngày lễ cố định của Việt Nam (dương lịch và âm lịch) rơi vào ngày này.
pub fn holidays(year: i32, month: u8, day: u8, lunar: LunarDate) -> Vec<&'static str> {
    let mut out = Vec::new();
    match (month, day) {
        (1, 1) => out.push(crate::t!("Tết Dương lịch", "New Year’s Day")),
        (4, 30) => out.push(crate::t!("Ngày Giải phóng miền Nam", "Reunification Day")),
        (5, 1) => out.push(crate::t!("Quốc tế Lao động", "Labour Day")),
        (9, 2) => out.push(crate::t!("Quốc khánh", "National Day")),
        _ => {}
    }
    if !lunar.leap {
        match (lunar.month, lunar.day) {
            (1, 1) => out.push(crate::t!("Tết Nguyên Đán", "Lunar New Year")),
            (1, 2) => out.push(crate::t!("Mùng 2 Tết", "Tet, day 2")),
            (1, 3) => out.push(crate::t!("Mùng 3 Tết", "Tet, day 3")),
            (1, 15) => out.push(crate::t!("Rằm tháng Giêng", "First full moon")),
            (3, 3) => out.push(crate::t!("Tết Hàn Thực", "Cold Food Festival")),
            (3, 10) => out.push(crate::t!("Giỗ Tổ Hùng Vương", "Hung Kings’ Day")),
            (4, 15) => out.push(crate::t!("Lễ Phật Đản", "Buddha’s Birthday")),
            (5, 5) => out.push(crate::t!("Tết Đoan Ngọ", "Dragon Boat Festival")),
            (7, 15) => out.push(crate::t!("Lễ Vu Lan", "Vu Lan Festival")),
            (8, 15) => out.push(crate::t!("Tết Trung Thu", "Mid-Autumn Festival")),
            (12, 23) => out.push(crate::t!("Ông Công Ông Táo", "Kitchen Gods’ Day")),
            (12, 29 | 30) => {
                // Ngày cuối tháng Chạp (29 nếu tháng thiếu, 30 nếu tháng đủ) là Giao thừa.
                let (ny, nm, nd) = date_of(day_number(year, month, day) + 1);
                let next = from_solar(ny, nm, nd);
                if next.month == 1 && next.day == 1 && !next.leap {
                    out.push(crate::t!("Giao thừa", "Lunar New Year’s Eve"));
                }
            }
            _ => {}
        }
    }
    out
}

/// Thông tin pha mặt trăng vào buổi tối của một ngày dương lịch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoonPhase {
    pub name: &'static str,
    pub icon: &'static str,
    /// Phần trăm mặt sáng (0..=100).
    pub illumination: u8,
    /// Tuổi trăng tính bằng ngày kể từ điểm Sóc gần nhất.
    pub age_days: f64,
}

/// Tính pha mặt trăng vào tối ngày dương lịch (21:00 UTC+7).
pub fn moon_phase(year: i32, month: u8, day: u8) -> MoonPhase {
    // 21:00 UTC+7 tương ứng 14:00 UTC cùng ngày dương lịch.
    let jd = jdn(year, month, day) as f64 - 0.5 + 14.0 / 24.0;
    let mut k = ((jd - 2_415_020.759_33) / 29.530_588_68).floor() as i64;
    while new_moon_jd(k + 1) <= jd {
        k += 1;
    }
    while new_moon_jd(k) > jd {
        k -= 1;
    }
    let nm0 = new_moon_jd(k);
    let nm1 = new_moon_jd(k + 1);
    let age = (jd - nm0).max(0.0);
    let phase = (age / (nm1 - nm0)).clamp(0.0, 1.0);
    let illumination = (50.0 * (1.0 - (2.0 * PI * phase).cos())).round().clamp(0.0, 100.0) as u8;
    // Tám pha rộng bằng nhau, mỗi pha lấy mốc chính của nó làm giữa.
    let (name, icon) = if !(0.0625..0.9375).contains(&phase) {
        (crate::t!("Trăng mới", "New moon"), "k-w-moon-new")
    } else if phase < 0.1875 {
        (crate::t!("Trăng lưỡi liềm", "Waxing crescent"), "k-w-moon-waxing-crescent")
    } else if phase < 0.3125 {
        (crate::t!("Bán nguyệt đầu", "First quarter"), "k-w-moon-first-quarter")
    } else if phase < 0.4375 {
        (crate::t!("Trăng khuyết đầu", "Waxing gibbous"), "k-w-moon-waxing-gibbous")
    } else if phase < 0.5625 {
        (crate::t!("Trăng tròn", "Full moon"), "k-w-moon-full")
    } else if phase < 0.6875 {
        (crate::t!("Trăng khuyết cuối", "Waning gibbous"), "k-w-moon-waning-gibbous")
    } else if phase < 0.8125 {
        (crate::t!("Bán nguyệt cuối", "Last quarter"), "k-w-moon-last-quarter")
    } else {
        (crate::t!("Trăng tàn", "Waning crescent"), "k-w-moon-waning-crescent")
    };
    MoonPhase { name, icon, illumination, age_days: age }
}

/// Tìm ngày dương lịch gần nhất (từ hôm nay trở đi) rơi vào `target_lunar_day` (1 là mùng 1, 15 là rằm).
/// Trả về `(năm, tháng, ngày, số ngày nữa)`.
pub fn next_lunar_day(year: i32, month: u8, day: u8, target_lunar_day: u8) -> (i32, u8, u8, i64) {
    let start = day_number(year, month, day);
    for off in 0..=35i64 {
        let (y, m, d) = date_of(start + off);
        if from_solar(y, m, d).day == target_lunar_day {
            return (y, m, d, off);
        }
    }
    (year, month, day, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tet_dates_and_leap_month_match_vietnam_calendar() {
        assert_eq!(from_solar(2024, 2, 10), LunarDate { year: 2024, month: 1, day: 1, leap: false });
        assert_eq!(from_solar(2025, 1, 29), LunarDate { year: 2025, month: 1, day: 1, leap: false });
        assert_eq!(from_solar(2026, 2, 17), LunarDate { year: 2026, month: 1, day: 1, leap: false });
        // Mốc lệch ngày giữa giờ Việt Nam (+7) và giờ Trung Quốc (+8).
        assert_eq!(from_solar(1985, 1, 21), LunarDate { year: 1985, month: 1, day: 1, leap: false });
        // Tháng 6 nhuận năm 2025 bắt đầu ngày 25/7/2025.
        assert_eq!(from_solar(2025, 7, 25), LunarDate { year: 2025, month: 6, day: 1, leap: true });
        assert_eq!(from_solar(2025, 8, 22), LunarDate { year: 2025, month: 6, day: 29, leap: true });
        assert_eq!(from_solar(2025, 8, 23), LunarDate { year: 2025, month: 7, day: 1, leap: false });
        // Ví dụ trong mô tả: 25/12/2026 là 17/11 âm.
        assert_eq!(from_solar(2026, 12, 25), LunarDate { year: 2026, month: 11, day: 17, leap: false });
    }

    #[test]
    fn every_day_goes_to_lunar_and_back() {
        for day in day_number(1900, 1, 1)..day_number(2200, 1, 1) {
            let (y, m, d) = date_of(day);
            let l = from_solar(y, m, d);
            assert_eq!(to_solar(l), Some((y, m, d)), "{l:?}");
        }
    }

    #[test]
    fn lunar_round_trips_to_solar_and_rejects_invalid_leap() {
        for (y, m, d) in [(1985, 1, 21), (2024, 2, 10), (2025, 1, 29), (2025, 7, 25), (2026, 2, 17), (2026, 12, 25)] {
            let l = from_solar(y, m, d);
            assert_eq!(to_solar(l), Some((y, m, d)), "{y}-{m}-{d} -> {l:?}");
        }
        assert_eq!(to_solar(LunarDate { year: 2024, month: 6, day: 1, leap: true }), None);
        assert_eq!(to_solar(LunarDate { year: 2025, month: 6, day: 30, leap: true }), None);
    }

    #[test]
    fn sexagenary_and_vietnam_holidays() {
        assert_eq!(year_sexagenary(2024), "Giáp Thìn");
        assert_eq!(year_sexagenary(2025), "Ất Tỵ");
        assert_eq!(year_sexagenary(2026), "Bính Ngọ");
        assert_eq!(day_sexagenary(2024, 2, 10), "Giáp Thìn");
        assert_eq!(day_sexagenary(2025, 1, 29), "Mậu Tuất");

        let tet = from_solar(2026, 2, 17);
        assert!(holidays(2026, 2, 17, tet).contains(&"Tết Nguyên Đán"));
        // 16/2/2026 là 29 tháng Chạp (tháng Chạp năm 2025 thiếu), phải là Giao thừa.
        let eve = from_solar(2026, 2, 16);
        assert!(holidays(2026, 2, 16, eve).contains(&"Giao thừa"));
        let hung = to_solar(LunarDate { year: 2026, month: 3, day: 10, leap: false }).unwrap();
        assert!(holidays(hung.0, hung.1, hung.2, LunarDate { year: 2026, month: 3, day: 10, leap: false }).contains(&"Giỗ Tổ Hùng Vương"));
        let sep2 = from_solar(2026, 9, 2);
        assert!(holidays(2026, 9, 2, sep2).contains(&"Quốc khánh"));
    }

    #[test]
    fn moon_phase_matches_new_and_full_moon_and_finds_upcoming_days() {
        // 17/2/2026 là Mùng 1 Tết (trăng mới), 3/3/2026 là Rằm tháng Giêng (trăng tròn).
        let new_m = moon_phase(2026, 2, 17);
        assert_eq!(new_m.icon, "k-w-moon-new");
        assert!(new_m.illumination <= 5, "trăng mới: {}", new_m.illumination);

        let full_m = moon_phase(2026, 3, 3);
        assert_eq!(full_m.icon, "k-w-moon-full");
        assert!(full_m.illumination >= 95, "trăng tròn: {}", full_m.illumination);

        // Từ 25/12/2026 (17/11 âm): mùng 1 tiếp theo là 8/1/2027 (14 ngày nữa), rằm tiếp theo là 22/1/2027 (28 ngày nữa).
        let (my, mm, md, mdays) = next_lunar_day(2026, 12, 25, 1);
        assert_eq!(from_solar(my, mm, md).day, 1);
        assert!((1..=30).contains(&mdays));
        let (fy, fm, fd, fdays) = next_lunar_day(2026, 12, 25, 15);
        assert_eq!(from_solar(fy, fm, fd).day, 15);
        assert!((1..=30).contains(&fdays));
    }
}
