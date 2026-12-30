//! Dò bằng tên miền. Chỉ gửi thông tin đăng nhập một lần, sau khi nối TLS thành công.
use super::*;
use crate::http;
use windows_sys::Win32::NetworkManagement::Dns::{
    DNS_QUERY_TREAT_AS_FQDN, DNS_TYPE_SRV, DnsFree, DnsFreeRecordList, DnsQuery_UTF8,
};

fn endpoint(host: &str, port: u16) -> Option<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if !matches!(mail::imap_endpoint(&host), Some((name, _)) if name == host) || port == 0 {
        return None;
    }
    Some(if port == 993 { host } else { format!("{host}:{port}") })
}

fn xml(bytes: &[u8]) -> Option<String> {
    let doc = roxmltree::Document::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    doc.descendants().filter(|n| n.has_tag_name("incomingServer") && n.attribute("type") == Some("imap")).find_map(
        |n| {
            let field = |key: &str| n.children().find(|c| c.has_tag_name(key))?.text().map(str::trim);
            if !field("socketType")?.eq_ignore_ascii_case("SSL") {
                return None;
            }
            endpoint(field("hostname")?, field("port")?.parse().ok()?)
        },
    )
}

fn config(url: &str) -> Option<String> {
    let r = http::send("GET", url, &[], None, 128 * 1024, Duration::from_secs(4), http::Redirects::Never).ok()?;
    if r.status != 200 {
        return None;
    }
    xml(&r.body)
}

fn srv(domain: &str) -> Option<String> {
    let name = std::ffi::CString::new(format!("_imaps._tcp.{domain}.")).ok()?;
    let mut first = std::ptr::null_mut();
    let mut targets = Vec::new();
    // SAFETY: Windows cấp danh sách, chỉ đọc nhánh SRV đúng loại trước khi trả bằng DnsFree.
    unsafe {
        if DnsQuery_UTF8(
            name.as_ptr().cast(),
            DNS_TYPE_SRV,
            DNS_QUERY_TREAT_AS_FQDN,
            std::ptr::null_mut(),
            &mut first,
            std::ptr::null_mut(),
        ) != 0
        {
            return None;
        }
        let mut cur = first;
        while let Some(record) = cur.as_ref() {
            if record.wType == DNS_TYPE_SRV {
                let data = record.Data.SRV;
                if !data.pNameTarget.is_null()
                    && let Ok(host) = std::ffi::CStr::from_ptr(data.pNameTarget.cast()).to_str()
                    && let Some(address) = endpoint(host, data.wPort)
                {
                    targets.push((data.wPriority, address));
                }
            }
            cur = record.pNext;
        }
        DnsFree(first.cast(), DnsFreeRecordList);
    }
    targets.into_iter().min().map(|(_, host)| host)
}

fn find<T>(
    domain: &str,
    mut get: impl FnMut(&str) -> Option<String>,
    dns: impl FnOnce(&str) -> Option<String>,
    mut probe: impl FnMut(&str) -> Option<T>,
) -> Option<(String, T)> {
    let mut seen = Vec::new();
    let mut attempt = |host: String| {
        if seen.contains(&host) {
            return None;
        }
        seen.push(host.clone());
        probe(&host).map(|stream| (host, stream))
    };
    for url in [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
    ] {
        if let Some(host) = get(&url)
            && let Some(pair) = attempt(host)
        {
            return Some(pair);
        }
    }
    // DNS thường không chứng minh quyền sở hữu tên miền khác. Không gửi mật khẩu sang đó.
    if let Some(host) = dns(domain)
        && let Some((name, _)) = mail::imap_endpoint(&host)
        && (name == domain || name.ends_with(&format!(".{domain}")))
        && let Some(pair) = attempt(host)
    {
        return Some(pair);
    }
    ["imap", "mail"].into_iter().find_map(|prefix| attempt(format!("{prefix}.{domain}")))
}

pub(super) fn offline() -> bool {
    use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation};
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else { return true };
    profile.GetNetworkConnectivityLevel().is_ok_and(|level| level == NetworkConnectivityLevel::None)
}

pub(super) fn check(
    email: String,
    password: String,
    host: Option<String>,
    cancel: &AtomicBool,
) -> Result<Verified, Failure> {
    if !mail::is_valid_email(&email) {
        return Err(t!("Kiểm tra địa chỉ email.", "Check the email address.").into());
    }
    let mut entry = host.map_or_else(|| email.clone(), |h| format!("{email} {h}"));
    let snapshot = match parse_box(&entry) {
        ParseBox::Ok(spec) if mail::imap_endpoint(&spec.host).is_some() => fetch_tls(&spec, &password)
            .map_err(|e| explain(&e, matches!(spec.provider.as_str(), "Gmail" | "iCloud" | "Yahoo")))?,
        ParseBox::NeedsHost { .. } => {
            let _ro = RoGuard::init().map_err(|_| Failure::Host)?;
            let domain = email.split_once('@').unwrap().1.to_ascii_lowercase();
            let active = || !cancel.load(Ordering::Acquire);
            let found = find(
                &domain,
                |url| active().then(|| config(url)).flatten(),
                |domain| active().then(|| srv(domain)).flatten(),
                |h| {
                    if !active() {
                        return None;
                    }
                    let (name, port) = mail::imap_endpoint(h)?;
                    WinRtTlsStream::connect(name, &port.to_string(), Instant::now() + Duration::from_secs(5)).ok()
                },
            );
            let Some((address, mut stream)) = found else {
                return Err(if offline() { super::no_network().into() } else { Failure::Host });
            };
            if !active() {
                return Err(Failure::Host);
            }
            entry = format!("{email} {address}");
            stream.deadline = Instant::now() + TURN_TIMEOUT;
            fetch_mailbox(&mut stream, &email, &password, MAX_SESSION_BYTES).map_err(|e| explain(&e, false))?
        }
        ParseBox::Unsupported { .. } => {
            return Err(t!("Chọn Outlook để đăng nhập Microsoft.", "Choose Outlook to sign in with Microsoft.").into());
        }
        _ => return Err(Failure::Host),
    };
    Ok(Verified { entry, secret: password, snapshot: Some(snapshot), ..Verified::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_is_ordered_private_and_tls_only() {
        let data = b"<clientConfig><incomingServer type='imap'><socketType>STARTTLS</socketType><hostname>bad.test</hostname><port>143</port></incomingServer><incomingServer type='imap'><hostname>mx.test</hostname><socketType>SSL</socketType><port>999</port></incomingServer></clientConfig>";
        assert_eq!(xml(data).as_deref(), Some("mx.test:999"));
        assert!(xml(b"<!DOCTYPE a><a/>").is_none());
        let mut urls = vec![];
        let mut probes = vec![];
        let result = find(
            "example.org",
            |url| {
                urls.push(url.to_owned());
                if urls.len() == 2 { xml(data) } else { None }
            },
            |_| Some("srv.example.org".into()),
            |host| {
                probes.push(host.to_owned());
                (host == "mail.example.org").then_some(())
            },
        );
        assert!(result.is_some());
        assert_eq!(
            urls,
            [
                "https://autoconfig.example.org/mail/config-v1.1.xml",
                "https://example.org/.well-known/autoconfig/mail/config-v1.1.xml"
            ]
        );
        assert_eq!(probes, ["mx.test:999", "srv.example.org", "imap.example.org", "mail.example.org"]);
        assert!(
            find(
                "example.org",
                |_| None,
                |_| Some("example.org.other.test".into()),
                |host| host.ends_with("other.test").then_some(())
            )
            .is_none()
        );
    }
}
