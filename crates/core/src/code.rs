//! Tìm mã đăng nhập (OTP 4–8 chữ số, hoặc 6 ký tự chữ hoa ASCII và số) trong tiêu đề và nội dung thông báo.

/// Khoảng cách tối đa (theo số ký tự) giữa từ khoá và dãy số mã đăng nhập.
const MAX_DISTANCE: usize = 80;

const NEGATIVE_PHRASES: &[&str] = &[
    "mã giảm giá",
    "mã khuyến mãi",
    "mã ưu đãi",
    "mã đơn hàng",
    "mã vận đơn",
    "mã giao dịch",
    "mã hóa đơn",
    "mã hoá đơn",
    "mã số thuế",
    "mã bưu chính",
    "mã vùng",
    "mã zip",
    "mã giới thiệu",
    "mã sản phẩm",
    "mã khách hàng",
    "mã màu",
    "mã biển số",
    "mã máy",
    "ma giam gia",
    "ma khuyen mai",
    "ma don hang",
    "ma van don",
    "ma mau",
    "ma bien so",
    "ma may",
    "promo code",
    "discount code",
    "coupon code",
    "voucher code",
    "gift code",
    "referral code",
    "zip code",
    "postal code",
    "area code",
    "country code",
    "order code",
    "tracking code",
    "error code",
    "status code",
    "exit code",
    "source code",
    "color code",
    "colour code",
    "hex code",
    "qr code",
    "bar code",
];

const POSITIVE_KEYWORDS: &[&str] = &[
    "mã xác minh",
    "mã xác thực",
    "mã đăng nhập",
    "mã bảo mật",
    "mã kích hoạt",
    "mã otp",
    "mã pin",
    "mã 2fa",
    "mã bí mật",
    "mã một lần",
    "ma xac minh",
    "ma xac thuc",
    "ma dang nhap",
    "ma otp",
    "xác minh",
    "xác thực",
    "xac minh",
    "xac thuc",
    "mã",
    "otp",
    "code",
    "passcode",
    "verification",
    "verify",
    "2fa",
    "mfa",
    "one-time",
    "onetime",
    "auth",
    "authentication",
    "security",
    "confirmation",
];

/// Tìm mã đăng nhập nằm gần từ khoá xác minh / OTP trong `title` và `body`:
/// 4–8 chữ số, hoặc đúng 6 ký tự chữ hoa ASCII và số (có ít nhất một chữ và một số, liền hoặc `XXX-XXX`).
pub fn find(title: &str, body: &str) -> Option<String> {
    let combined = match (title.is_empty(), body.is_empty()) {
        (true, true) => return None,
        (true, false) => body.to_string(),
        (false, true) => title.to_string(),
        (false, false) => format!("{title}\n{body}"),
    };
    let raw: Vec<char> = combined.chars().collect();
    if raw.is_empty() {
        return None;
    }
    // Ánh xạ 1-1 từng ký tự sang chữ thường để chỉ số khớp tuyệt đối với bản gốc `raw`.
    let lower: Vec<char> = raw.iter().map(|&c| c.to_lowercase().next().unwrap_or(c)).collect();

    // Che các cụm loại trừ như "mã giảm giá", "promo code" để không kích hoạt từ "mã"/"code".
    let mut blocked = vec![false; lower.len()];
    for phrase in NEGATIVE_PHRASES {
        let pat: Vec<char> = phrase.chars().collect();
        for (start, end) in find_word_matches(&lower, &pat) {
            for slot in &mut blocked[start..end] {
                *slot = true;
            }
        }
    }

    let mut keywords: Vec<(usize, usize)> = Vec::new();
    for kw in POSITIVE_KEYWORDS {
        let pat: Vec<char> = kw.chars().collect();
        for (start, end) in find_word_matches(&lower, &pat) {
            if !blocked[start..end].iter().any(|&b| b) {
                keywords.push((start, end));
            }
        }
    }
    if keywords.is_empty() {
        return None;
    }

    let mut candidates = find_numeric_candidates(&raw);
    candidates.extend(find_alnum_candidates(&raw));
    let mut best: Option<((bool, usize, bool, usize), String)> = None;

    for (start, end, code, is_alnum) in candidates {
        let Some(dist) = keywords.iter().map(|&(ks, ke)| span_distance(start, end, ks, ke)).min() else {
            continue;
        };
        if dist > MAX_DISTANCE {
            continue;
        }
        let likely_year = !is_alnum
            && code.len() == 4
            && code.parse::<u32>().ok().is_some_and(|y| (1900..=2099).contains(&y));
        // Mã toàn số (`is_alnum = false`) đứng trước mã có chữ khi cùng khoảng cách.
        let prefix: String = lower[start.saturating_sub(40)..start].iter().collect();
        let label = prefix.trim_end_matches([' ', ':', '\n', '\t']);
        let label = label.strip_suffix(" is").or_else(|| label.strip_suffix(" là")).unwrap_or(label).trim_end();
        let direct = ["otp", "mã đăng nhập", "verification code", "mã xác minh", "mã xác thực"]
            .iter().any(|key| label.strip_suffix(key).is_some_and(|rest| !rest.ends_with(char::is_alphanumeric)));
        if likely_year && !direct {
            continue;
        }
        let rank = (!direct, dist, is_alnum, start);
        if best.as_ref().is_none_or(|(b, _)| rank < *b) {
            best = Some((rank, code));
        }
    }

    best.map(|(_, code)| code)
}

fn find_word_matches(chars: &[char], pat: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let plen = pat.len();
    if plen == 0 || plen > chars.len() {
        return out;
    }
    for i in 0..=(chars.len() - plen) {
        if chars[i..i + plen] == *pat {
            let left_ok = i == 0 || !chars[i - 1].is_alphanumeric();
            let right_ok = i + plen == chars.len() || !chars[i + plen].is_alphanumeric();
            if left_ok && right_ok {
                out.push((i, i + plen));
            }
        }
    }
    out
}

fn find_numeric_candidates(chars: &[char]) -> Vec<(usize, usize, String, bool)> {
    let mut out = Vec::new();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }

        let start = i;
        // Bỏ nguyên cụm điện thoại trước khi xét từng nhóm như mã ngắn.
        let mut stop = i;
        let mut digits = 0;
        while stop < n && (chars[stop].is_ascii_digit() || matches!(chars[stop], ' ' | '(' | ')' | '-' | '+')) {
            digits += usize::from(chars[stop].is_ascii_digit());
            stop += 1;
        }
        if digits > 8 {
            i = stop;
            continue;
        }
        let mut g0_end = i;
        while g0_end < n && chars[g0_end].is_ascii_digit() {
            g0_end += 1;
        }

        if !valid_left_boundary(chars, start) {
            i = g0_end;
            continue;
        }

        // Thử gom các nhóm chữ số đều nhau ngăn bằng '-' hoặc ' ' (ví dụ 48-29-13, 482 913).
        let sep = if g0_end < n && matches!(chars[g0_end], '-' | ' ') { Some(chars[g0_end]) } else { None };
        let mut groups = vec![(start, g0_end)];
        if let Some(s) = sep {
            let mut pos = g0_end;
            while pos + 1 < n && chars[pos] == s && chars[pos + 1].is_ascii_digit() {
                let gs = pos + 1;
                let mut ge = gs;
                while ge < n && chars[ge].is_ascii_digit() {
                    ge += 1;
                }
                groups.push((gs, ge));
                pos = ge;
            }
        }

        if groups.len() >= 2 {
            let first_len = g0_end - start;
            let equal_groups = groups.iter().all(|&(a, b)| b - a == first_len);
            let total_digits: usize = groups.iter().map(|&(a, b)| b - a).sum();
            let last_end = groups.last().map_or(g0_end, |&(_, e)| e);

            if equal_groups && (4..=8).contains(&total_digits) && valid_right_boundary(chars, last_end) {
                let mut digits = String::with_capacity(total_digits);
                for (a, b) in groups {
                    for &c in &chars[a..b] {
                        digits.push(c);
                    }
                }
                out.push((start, last_end, digits, false));
                i = last_end;
                continue;
            }

            // Chuỗi nối bằng '-' nhưng khác độ dài (như ngày 2026-12-24): bỏ cả cụm để không cắt nhầm năm.
            if sep == Some('-') {
                i = last_end;
                continue;
            }
        }

        // Nhóm đơn 4–8 chữ số liền nhau.
        let len0 = g0_end - start;
        if (4..=8).contains(&len0) && valid_right_boundary(chars, g0_end) {
            let digits: String = chars[start..g0_end].iter().collect();
            out.push((start, g0_end, digits, false));
        }
        i = g0_end;
    }

    out
}

fn is_upper_or_digit(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit()
}

fn has_upper_and_digit(s: &str) -> bool {
    let mut upper = false;
    let mut digit = false;
    for c in s.chars() {
        upper |= c.is_ascii_uppercase();
        digit |= c.is_ascii_digit();
    }
    upper && digit
}

fn find_alnum_candidates(chars: &[char]) -> Vec<(usize, usize, String, bool)> {
    let mut out = Vec::new();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        if !is_upper_or_digit(chars[i]) {
            i += 1;
            continue;
        }

        let start = i;
        let mut g0_end = i;
        while g0_end < n && is_upper_or_digit(chars[g0_end]) {
            g0_end += 1;
        }

        if !valid_alnum_left(chars, start) {
            i = g0_end;
            continue;
        }

        let len0 = g0_end - start;
        // Dạng hai nhóm ba ký tự ngăn bằng dấu gạch ngang: `7KQ-2XM`.
        if len0 == 3 && g0_end + 1 < n && chars[g0_end] == '-' && is_upper_or_digit(chars[g0_end + 1]) {
            let g1_start = g0_end + 1;
            let mut g1_end = g1_start;
            while g1_end < n && is_upper_or_digit(chars[g1_end]) {
                g1_end += 1;
            }
            if g1_end - g1_start == 3 && valid_alnum_right(chars, g1_end) {
                let mut code = String::with_capacity(6);
                code.extend(&chars[start..g0_end]);
                code.extend(&chars[g1_start..g1_end]);
                if has_upper_and_digit(&code) {
                    out.push((start, g1_end, code, true));
                }
            }
            i = g1_end;
            continue;
        }

        // Chuỗi liền đúng 6 ký tự chữ hoa ASCII và số: `7KQ2XM`, `AB12CD`.
        if len0 == 6 && valid_alnum_right(chars, g0_end) {
            let code: String = chars[start..g0_end].iter().collect();
            if has_upper_and_digit(&code) {
                out.push((start, g0_end, code, true));
            }
        }
        i = g0_end;
    }

    out
}

fn valid_left_boundary(chars: &[char], start: usize) -> bool {
    if start == 0 {
        return true;
    }
    let prev = chars[start - 1];
    if prev.is_alphanumeric() || matches!(prev, '+' | '$' | '€' | '£' | '₫') {
        return false;
    }
    // Bỏ phần số sau tiền tố dài như biển số `30A-12345`, tên máy `DESKTOP-123456`; giữ mã một chữ như `G-482913`.
    if prev == '-' && start >= 3 && chars[start - 2].is_alphanumeric() && chars[start - 3].is_alphanumeric() {
        return false;
    }
    if matches!(prev, '.' | ',' | ':') && start >= 2 && chars[start - 2].is_ascii_digit() {
        return false;
    }
    true
}

fn valid_right_boundary(chars: &[char], end: usize) -> bool {
    if end >= chars.len() {
        return true;
    }
    let next = chars[end];
    if next.is_alphanumeric() {
        return false;
    }
    if matches!(next, '.' | ',' | ':') && end + 1 < chars.len() && chars[end + 1].is_ascii_digit() {
        return false;
    }
    true
}

fn valid_alnum_left(chars: &[char], start: usize) -> bool {
    if start == 0 {
        return true;
    }
    let prev = chars[start - 1];
    if prev.is_alphanumeric() || matches!(prev, '#' | '_' | '/' | '\\' | '+' | '$' | '€' | '£' | '₫') {
        return false;
    }
    if matches!(prev, '-' | '.' | ',') && start >= 2 && chars[start - 2].is_alphanumeric() {
        return false;
    }
    if prev == ':' && start >= 2 && chars[start - 2].is_ascii_digit() {
        return false;
    }
    true
}

fn valid_alnum_right(chars: &[char], end: usize) -> bool {
    if end >= chars.len() {
        return true;
    }
    let next = chars[end];
    if next.is_alphanumeric() || matches!(next, '_' | '/' | '\\') {
        return false;
    }
    if matches!(next, '-' | '.' | ',') && end + 1 < chars.len() && chars[end + 1].is_alphanumeric() {
        return false;
    }
    if next == ':' && end + 1 < chars.len() && chars[end + 1].is_ascii_digit() {
        return false;
    }
    true
}

fn span_distance(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> usize {
    if a_start >= b_end { a_start - b_end } else { b_start.saturating_sub(a_end) }
}

#[cfg(test)]
mod tests {
    use super::find;

    #[test]
    fn years_and_phone_numbers() {
        for s in ["Xác minh năm 2026", "Security report for 2026", "OTP liên hệ 0901 234 567",
                  "OTP call 555 123 4567", "OTP +1 (555) 123-4567", "OTP: 2026-12-21"] {
            assert_eq!(find("", s), None, "{s}");
        }
        for s in ["Mã OTP: 2026", "OTP: 2026, ref 123456", "Verification code is 2026", "Mã đăng nhập là 2026"] {
            assert_eq!(find("", s).as_deref(), Some("2026"), "{s}");
        }
    }

    #[test]
    fn finds_vietnamese_verification_code() {
        assert_eq!(find("", "Mã xác minh của bạn là 482913").as_deref(), Some("482913"));
    }

    #[test]
    fn finds_hyphen_and_space_grouped_code_near_keyword() {
        assert_eq!(find("", "Your code is 48-29-13").as_deref(), Some("482913"));
        assert_eq!(find("", "Your code is 482 913").as_deref(), Some("482913"));
        assert_eq!(find("Login code", "482 913").as_deref(), Some("482913"));
        assert_eq!(find("", "482 913 is your code").as_deref(), Some("482913"));
    }

    #[test]
    fn finds_short_otp_code() {
        assert_eq!(find("", "OTP: 7391").as_deref(), Some("7391"));
    }

    #[test]
    fn rejects_non_otp_numbers_and_promo_codes() {
        assert_eq!(find("", "Đơn hàng 482913 đã giao"), None);
        assert_eq!(find("", "Gọi 0912345678"), None);
        assert_eq!(find("", "Mã giảm giá SALE50"), None);
        assert_eq!(find("", "Mã giảm giá 482913"), None);
        assert_eq!(find("", "OTP: 123456789"), None);
        assert_eq!(find("Pin yếu", "Pin tai nghe còn 1200 mAh"), None);
        assert_eq!(find("", "Mã PIN: 7391").as_deref(), Some("7391"));
    }

    #[test]
    fn ignores_date_and_picks_code_with_unicode() {
        assert_eq!(
            find("Bảo mật 🔒", "Ngày 2026-12-24: mã xác thực 654321 của bạn").as_deref(),
            Some("654321")
        );
    }

    #[test]
    fn finds_six_char_uppercase_alphanumeric_code() {
        assert_eq!(find("", "Mã xác minh của bạn là 7KQ2XM").as_deref(), Some("7KQ2XM"));
        assert_eq!(find("Verification", "Your code is AB12CD").as_deref(), Some("AB12CD"));
        assert_eq!(find("", "OTP:7KQ2XM").as_deref(), Some("7KQ2XM"));
    }

    #[test]
    fn finds_hyphen_grouped_alphanumeric_code() {
        assert_eq!(find("", "Your code is 7KQ-2XM").as_deref(), Some("7KQ2XM"));
        assert_eq!(find("Mã đăng nhập", "AB1-2CD").as_deref(), Some("AB12CD"));
    }

    #[test]
    fn rejects_lowercase_mixed_case_and_all_letters() {
        assert_eq!(find("", "Your code is 7kq2xm"), None);
        assert_eq!(find("", "Your code is 7Kq2xm"), None);
        assert_eq!(find("", "Your code is 7kq-2xm"), None);
        assert_eq!(find("", "Your code is 7KQ-2xm"), None);
        assert_eq!(find("", "Your code is ABCDEF"), None);
    }

    #[test]
    fn prefers_numeric_code_over_alphanumeric_at_same_distance() {
        assert_eq!(find("", "7KQ2XM mã 482913").as_deref(), Some("482913"));
        assert_eq!(find("", "AB1-2CD code 918273").as_deref(), Some("918273"));
    }

    #[test]
    fn rejects_order_code() {
        assert_eq!(find("", "Mã đơn hàng: 7KQ2XM"), None);
        assert_eq!(find("", "Order code: AB12CD"), None);
        assert_eq!(find("", "Mã vận đơn 7KQ-2XM"), None);
    }

    #[test]
    fn rejects_hex_color_code() {
        assert_eq!(find("", "Mã màu #1A2B3C"), None);
        assert_eq!(find("", "Mã màu A1B2C3"), None);
        assert_eq!(find("", "Color code #FF00AA"), None);
        assert_eq!(find("", "Verify color #1A2B3C"), None);
    }

    #[test]
    fn rejects_machine_name() {
        assert_eq!(find("Security alert", "New sign-in on DESKTOP-7KQ2XM"), None);
        assert_eq!(find("Xác minh", "Đăng nhập mới từ LAPTOP-AB12CD"), None);
        assert_eq!(find("", "Tên máy: WIN11X"), None);
    }

    #[test]
    fn rejects_license_plate() {
        assert_eq!(find("", "Biển số 30A-123 đã vào bãi"), None);
        assert_eq!(find("", "Mã biển số 30A-123"), None);
        assert_eq!(find("", "Xác minh xe biển số 51F-123.45"), None);
        assert_eq!(find("", "Verify plate 30A-12345"), None);
    }

    #[test]
    fn rejects_longer_or_shorter_alphanumeric_strings() {
        assert_eq!(find("", "Mã xác minh: 7KQ2XM9"), None);
        assert_eq!(find("", "OTP: ABC12345"), None);
        assert_eq!(find("", "Code: 7KQ-2XM-9AB"), None);
        assert_eq!(find("", "Code: 7KQ2-XM9A"), None);
        assert_eq!(find("", "Code: AB12C"), None);
    }

    #[test]
    fn rejects_covid1_without_keyword() {
        assert_eq!(find("Tin tức", "Thông báo về COVID1 hôm nay"), None);
    }

    #[test]
    fn rejects_win11x_without_keyword() {
        assert_eq!(find("Hệ thống", "Bản cập nhật WIN11X đã sẵn sàng"), None);
    }
}
