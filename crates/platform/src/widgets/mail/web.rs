//! Hai API chỉ đọc. Không theo chuyển hướng khi gửi mã truy cập.
use super::*;
use crate::{http, oauth};
use pilune_core::config::MailConfig;
use pilune_core::settings::mail::Provider;
use pilune_core::widget::mail::{GOOGLE, MAX_PREVIEW, MICROSOFT, MailItem};
use serde_json::Value;

const GOOGLE_REVOKE: &str = "https://oauth2.googleapis.com/revoke";
const GMAIL: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const GRAPH: &str = "https://graph.microsoft.com/v1.0/me";

fn client<'a>(config: &'a MailConfig, host: &str) -> Option<oauth::Fixed<'a>> {
    match host {
        GOOGLE => {
            let (id, secret) = config.google()?;
            Some(oauth::Fixed {
                id,
                secret,
                issuer: "https://accounts.google.com",
                authorize: "https://accounts.google.com/o/oauth2/v2/auth",
                token: "https://oauth2.googleapis.com/token",
                scope: "https://www.googleapis.com/auth/gmail.metadata",
                localhost: false,
                consent_offline: true,
            })
        }
        MICROSOFT => Some(oauth::Fixed {
            id: config.microsoft()?,
            secret: "",
            issuer: "https://login.microsoftonline.com/common/v2.0",
            authorize: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            token: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            scope: "Mail.ReadBasic User.Read offline_access",
            localhost: true,
            consent_offline: false,
        }),
        _ => None,
    }
}

pub(super) fn revoke(raw: &str) -> Result<(), &'static str> {
    oauth::revoke_fixed(raw, GOOGLE_REVOKE).map_err(|_| {
        t!(
            "Đã gỡ trên máy. Hãy xoá quyền Tasba trong Tài khoản Google.",
            "Removed locally. Revoke Tasba access in your Google Account."
        )
    })
}

fn invalid() -> MailError {
    MailError::Protocol(String::new())
}

fn get(url: &str, token: &str) -> Result<Value, MailError> {
    let response = http::send(
        "GET",
        url,
        &[("Authorization", &format!("Bearer {token}"))],
        None,
        256 * 1024,
        Duration::from_secs(12),
        http::Redirects::Never,
    )
    .map_err(|_| MailError::Io(String::new()))?;
    match response.status {
        200 => serde_json::from_slice(&response.body).map_err(|_| invalid()),
        401 => Err(MailError::AuthFailed),
        429 => Err(MailError::Busy),
        _ => Err(invalid()),
    }
}

fn count(v: &Value) -> Result<u32, MailError> {
    v.as_u64().and_then(|n| n.try_into().ok()).ok_or_else(invalid)
}

fn label(v: &Value, fallback: &str) -> String {
    v.as_str().filter(|s| !s.is_empty()).unwrap_or(fallback).chars().filter(|c| !c.is_control()).take(1000).collect()
}

fn inbox(
    host: &str,
    email: &str,
    mut read: impl FnMut(&str) -> Result<Value, MailError>,
) -> Result<MailboxSnapshot, MailError> {
    let mut messages = Vec::new();
    let unknown = t!("(Không rõ người gửi)", "(Unknown sender)");
    let empty = t!("(Không tiêu đề)", "(No subject)");
    let (unread, total) = if host == GOOGLE {
        // resultSizeEstimate của messages.list chỉ là ước tính.
        let folder = read("/labels/INBOX?fields=messagesUnread,messagesTotal")?;
        let unread = count(&folder["messagesUnread"])?;
        if unread > 0 {
            let list = read("/messages?labelIds=INBOX&labelIds=UNREAD&maxResults=8&fields=messages(id)")?;
            for item in list["messages"].as_array().ok_or_else(invalid)?.iter().take(MAX_PREVIEW) {
                let id = item["id"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
                    .ok_or_else(invalid)?;
                let v = read(&format!(
                    "/messages/{id}?format=metadata&metadataHeaders=From&metadataHeaders=Subject&metadataHeaders=Date&fields=payload(headers),internalDate"
                ))?;
                let headers = v["payload"]["headers"].as_array().ok_or_else(invalid)?;
                let header = |key: &str, fallback: &str| {
                    headers
                        .iter()
                        .find(|h| h["name"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(key)))
                        .map_or_else(|| fallback.into(), |h| label(&h["value"], fallback))
                };
                let date = v["internalDate"].as_str().and_then(|s| s.parse::<i64>().ok()).ok_or_else(invalid)? / 1000;
                messages.push(MailItem {
                    uid: (MAX_PREVIEW - messages.len()) as u32,
                    box_email: email.into(),
                    date,
                    from: mail::parse_from_header(&header("From", unknown)),
                    subject: mail::decode_rfc2047(&header("Subject", empty)),
                });
            }
        }
        (unread, count(&folder["messagesTotal"])?)
    } else {
        let folder = read("/mailFolders/inbox?$select=unreadItemCount,totalItemCount")?;
        let unread = count(&folder["unreadItemCount"])?;
        if unread > 0 {
            // Graph yêu cầu đặt trường sắp xếp ở đầu bộ lọc.
            let list = read(
                "/mailFolders/inbox/messages?$select=from,subject,receivedDateTime&$top=8&$filter=receivedDateTime%20ge%201970-01-01T00:00:00Z%20and%20isRead%20eq%20false&$orderby=receivedDateTime%20desc",
            )?;
            for item in list["value"].as_array().ok_or_else(invalid)?.iter().take(MAX_PREVIEW) {
                let from = &item["from"]["emailAddress"];
                let date = item["receivedDateTime"]
                    .as_str()
                    .and_then(pilune_core::quota::parse_iso_unix)
                    .ok_or_else(invalid)?;
                messages.push(MailItem {
                    uid: (MAX_PREVIEW - messages.len()) as u32,
                    box_email: email.into(),
                    date,
                    from: label(&from["name"], &label(&from["address"], unknown)),
                    subject: label(&item["subject"], empty),
                });
            }
        }
        (unread, count(&folder["totalItemCount"])?)
    };
    Ok(MailboxSnapshot { unread, total, messages })
}

fn root(host: &str) -> &'static str {
    if host == GOOGLE { GMAIL } else { GRAPH }
}

pub(super) fn login(
    config: &MailConfig,
    provider: Provider,
    expected: Option<String>,
    cancel: &AtomicBool,
) -> Result<Verified, Failure> {
    let host = if provider == Provider::Gmail { GOOGLE } else { MICROSOFT };
    let client =
        client(config, host).ok_or(t!("Bản này chưa bật đăng nhập.", "Sign-in is unavailable in this build."))?;
    let flow = oauth::Flow::fixed(&client, &oauth::request);
    let (mut access, mut secret) = flow.login_fixed(cancel, |url| {
        crate::system::open_url(url).map_err(|_| t!("Không mở được trình duyệt", "Could not open browser"))
    })?;
    let token = access.current().ok_or(t!("Hãy đăng nhập lại.", "Sign in again."))?.to_owned();
    let refresh = || {
        (access, secret) = flow.refresh_fixed(&secret).map_err(|_| MailError::AuthFailed)?;
        access.current().map(str::to_owned).ok_or(MailError::AuthFailed)
    };
    let mut get = reader(token, refresh, root(host));
    let mut read = move |path: &str| {
        if cancel.load(Ordering::Acquire) {
            return Err(invalid());
        }
        get(path)
    };
    let message = |e: MailError| match e {
        MailError::AuthFailed => t!("Phiên đã hết hạn. Hãy đăng nhập lại.", "Session expired. Sign in again."),
        _ => explain(&e, false),
    };
    let profile = read(if host == GOOGLE { "/profile?fields=emailAddress" } else { "?$select=mail,userPrincipalName" })
        .map_err(message)?;
    let email = ["emailAddress", "mail", "userPrincipalName"]
        .iter()
        .filter_map(|k| profile[*k].as_str())
        .find(|s| mail::is_valid_email(s))
        .ok_or(t!("Không lấy được địa chỉ email.", "Could not get the email address."))?;
    if expected.is_some_and(|s| !s.eq_ignore_ascii_case(email)) {
        return Err(t!("Hãy chọn đúng tài khoản cần đăng nhập lại.", "Choose the same account to reconnect.").into());
    }
    let snapshot = inbox(host, email, read).map_err(message)?;
    Ok(Verified { entry: format!("{email} {host}"), secret, snapshot: Some(snapshot), access })
}

fn reader<'a>(
    mut token: String,
    mut refresh: impl FnMut() -> Result<String, MailError> + 'a,
    base: &'a str,
) -> impl FnMut(&str) -> Result<Value, MailError> + 'a {
    let mut retried = false;
    move |path| {
        let url = format!("{base}{path}");
        match get(&url, &token) {
            Err(MailError::AuthFailed) if !retried => {
                retried = true;
                token = refresh()?;
                get(&url, &token)
            }
            result => result,
        }
    }
}

pub(super) fn fetch(
    config: &MailConfig,
    spec: &BoxSpec,
    key: &str,
    access: &mut oauth::Access,
) -> Result<MailboxSnapshot, MailError> {
    let client = client(config, &spec.host).ok_or(MailError::AuthFailed)?;
    let flow = oauth::Flow::fixed(&client, &oauth::request);
    let cached = access.current().map(str::to_owned);
    let mut refresh = || {
        let _guard = WRITE.lock().map_err(|_| invalid())?;
        let raw = secrets::get(settings::MAIL, key).ok_or(MailError::AuthFailed)?;
        let (next, rotated) = flow
            .refresh_fixed(&raw)
            .map_err(|e| if oauth::needs_login(e) { MailError::AuthFailed } else { MailError::Io(String::new()) })?;
        if rotated != raw {
            secrets::set(settings::MAIL, key, &rotated).map_err(|_| invalid())?;
        }
        *access = next;
        access.current().map(str::to_owned).ok_or_else(invalid)
    };
    let token = match cached {
        Some(token) => token,
        None => refresh()?,
    };
    inbox(&spec.host, &spec.email, reader(token, refresh, root(&spec.host)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;

    fn server(replies: Vec<(u16, String)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let join = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let (mut peer, _) = socket.accept().unwrap();
                peer.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                let mut data = Vec::new();
                while !data.ends_with(b"\r\n\r\n") {
                    let mut buf = [0; 1024];
                    let n = peer.read(&mut buf).unwrap();
                    assert_ne!(n, 0);
                    data.extend(&buf[..n]);
                }
                requests.push(String::from_utf8(data).unwrap());
                write!(
                    peer,
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            requests
        });
        (format!("http://{addr}"), join)
    }

    fn folder(host: &str, n: u32) -> String {
        if host == GOOGLE {
            json!({"messagesUnread":n,"messagesTotal":100})
        } else {
            json!({"unreadItemCount":n,"totalItemCount":100})
        }
        .to_string()
    }

    #[test]
    fn graph_and_gmail_fetch_at_most_eight_headers_without_writes() {
        for host in [MICROSOFT, GOOGLE] {
            let mut replies = vec![(200, folder(host, 12))];
            if host == GOOGLE {
                replies.push((200, json!({"messages":vec![json!({"id":"abc"});12]}).to_string()));
                let message = json!({"internalDate":"1700000000000","payload":{"headers":[
                    {"name":"From","value":"An <an@example.org>"},{"name":"Subject","value":"Thư mới"}]}});
                replies.extend(vec![(200, message.to_string()); 8]);
            } else {
                let item = json!({"from":{"emailAddress":{"name":"An"}},"subject":"Thư mới","receivedDateTime":"2023-11-14T22:13:20Z"});
                replies.push((200, json!({"value":vec![item;12]}).to_string()));
            }
            let (url, join) = server(replies);
            let snap = inbox(host, "a@example.org", reader("first".into(), || panic!(), &url)).unwrap();
            assert_eq!((snap.unread, snap.total, snap.messages.len()), (12, 100, 8));
            let first = &snap.messages[0];
            assert_eq!((first.subject.as_str(), first.date), ("Thư mới", 1700000000));
            let req = join.join().unwrap();
            assert!(req.iter().all(|r| r.starts_with("GET ") && !r.contains("body")));
            if host == GOOGLE {
                assert!(req[1].contains("labelIds=INBOX&labelIds=UNREAD"));
                assert!(req[2..].iter().all(|r| r.contains("format=metadata")));
            } else {
                assert!(req[1].contains("isRead%20eq%20false"));
            }
        }
    }

    #[test]
    fn graph_and_gmail_retry_once_and_handle_bad_replies() {
        for host in [GOOGLE, MICROSOFT] {
            let (url, join) = server(vec![(401, String::new()), (200, folder(host, 0))]);
            let snap = inbox(host, "a@example.org", reader("old".into(), || Ok("new".into()), &url)).unwrap();
            assert_eq!(snap.unread, 0);
            assert!(snap.messages.is_empty());
            let requests = join.join().unwrap();
            assert!(requests[0].contains("Bearer old") && requests[1].contains("Bearer new"));
            for (responses, expected) in [
                (vec![(401, String::new()); 2], MailError::AuthFailed),
                (vec![(429, String::new())], MailError::Busy),
                (vec![(200, "invalid".into())], invalid()),
                (vec![(200, "{}".into())], invalid()),
            ] {
                let (url, join) = server(responses);
                assert_eq!(
                    inbox(host, "a@example.org", reader("old".into(), || Ok("new".into()), &url)),
                    Err(expected)
                );
                join.join().unwrap();
            }
        }
    }
}
