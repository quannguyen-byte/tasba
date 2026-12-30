//! Đăng nhập trên trình duyệt hệ thống. Không chuyển lỗi mạng hay phản hồi thô lên giao diện.
mod openrouter;
use pilune_core::t;
use crate::{
    google::{base64url_encode, sha256},
    http::{self, Redirects, percent_encode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

type Result<T> = std::result::Result<T, &'static str>;
fn bad() -> &'static str { t!("Máy chủ đăng nhập trả lời không hợp lệ", "Invalid sign-in response") }
pub(crate) fn needs_login(msg: &str) -> bool {
    matches!(msg, "Phiên đã hết hạn, bạn hãy đăng nhập lại" | "Session expired. Sign in again")
}

fn again() -> &'static str { t!("Phiên đã hết hạn, bạn hãy đăng nhập lại", "Session expired. Sign in again") }
fn login_cancelled() -> &'static str { t!("Đã huỷ đăng nhập", "Sign-in cancelled") }
static LOCK: Mutex<()> = Mutex::new(());
type SendRequest<'a> = dyn Fn(&str, Option<(&str, &str)>) -> Result<Value> + Sync + 'a;
pub fn request(url: &str, body: Option<(&str, &str)>) -> Result<Value> {
    let headers = body.map(|(ty, _)| [("Content-Type", ty)]);
    let r = http::send(
        if body.is_some() { "POST" } else { "GET" },
        url,
        headers.as_ref().map_or(&[], |h| h.as_slice()),
        body.map(|(_, b)| b.as_bytes()),
        65536,
        Duration::from_secs(15),
        Redirects::Never,
    )
    .map_err(|_| t!("Không kết nối được máy chủ đăng nhập", "Could not reach sign-in server"))?;
    if (200..300).contains(&r.status) && r.body.is_empty() {
        return Ok(Value::Null);
    }
    let v: Value = serde_json::from_slice(&r.body).map_err(|_| bad())?;
    match r.status {
        200..=299 => Ok(v),
        400 if v["error"] == "invalid_grant" => Ok(json!({"error":"invalid_grant"})),
        _ => Err(bad()),
    }
}
fn random() -> Result<String> {
    let mut bytes = [0; 32];
    // SAFETY: Windows ghi đúng độ dài vùng đệm, dùng bộ sinh số của hệ thống.
    unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .map_err(|_| t!("Không tạo được số ngẫu nhiên", "Random number failed"))?;
    Ok(base64url_encode(&bytes))
}
fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{k}={}", percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}
fn decode(s: &str) -> Option<String> {
    let mut bytes = s.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                ((bytes.next()? as char).to_digit(16)? * 16
                    + (bytes.next()? as char).to_digit(16)?) as u8
            }
            b'+' => b' ',
            _ => b,
        });
    }
    String::from_utf8(out).ok()
}
fn params(q: &str) -> Option<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=')?;
        if map.insert(decode(k)?, decode(v)?).is_some() {
            return None;
        }
    }
    Some(map)
}
fn callback(raw: &str, host: &str, path: &str, state: &str, issuer: &str) -> Option<Result<String>> {
    let mut lines = raw.split("\r\n");
    let query = lines
        .next()?
        .strip_prefix("GET ")?
        .strip_prefix(path)?
        .strip_prefix('?')?
        .strip_suffix(" HTTP/1.1")?;
    let mut hosts = lines
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"));
    if hosts.next()?.1.trim() != host || hosts.next().is_some() {
        return None;
    }
    let mut q = params(query)?;
    if q.get("state")? != state || q.get("iss").is_some_and(|v| v != issuer) {
        return None;
    }
    if q.contains_key("error") {
        return Some(Err(t!("Bạn đã từ chối đăng nhập", "Sign-in denied")));
    }
    Some(Ok(q.remove("code").filter(|s| !s.is_empty())?))
}
fn read_request(s: &mut TcpStream, end: Instant) -> Option<String> {
    let mut buf = [0; 16384];
    let mut n = 0;
    while n < buf.len() {
        s.set_read_timeout(Some(end.checked_duration_since(Instant::now())?))
            .ok()?;
        let count = s.read(&mut buf[n..]).ok()?;
        if count == 0 {
            return None;
        }
        n += count;
        if buf[..n].ends_with(b"\r\n\r\n") {
            return String::from_utf8(buf[..n].to_vec()).ok();
        }
    }
    None
}
fn wait(
    listener: TcpListener,
    redirect: &str,
    state: &str,
    issuer: &str,
    cancel: &AtomicBool,
    end: Instant,
) -> Result<(String, TcpStream)> {
    let (host, path) = redirect.strip_prefix("http://").and_then(|s| s.split_once('/')).ok_or(bad())?;
    let path = format!("/{path}");
    listener.set_nonblocking(true).map_err(|_| bad())?;
    while Instant::now() < end {
        if cancel.load(Ordering::Acquire) {
            return Err(login_cancelled());
        }
        let mut s = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(80));
                continue;
            }
            Err(_) => return Err(bad()),
        };
        s.set_nonblocking(false).map_err(|_| bad())?;
        s.set_write_timeout(Some(Duration::from_secs(1)))
            .map_err(|_| bad())?;
        match read_request(&mut s, end.min(Instant::now() + Duration::from_secs(2)))
            .and_then(|r| callback(&r, host, &path, state, issuer))
        {
            Some(Ok(code)) => return Ok((code, s)),
            Some(Err(e)) => {
                page(&mut s, e);
                return Err(e);
            }
            None => {
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
            }
        }
    }
    Err(t!("Đã hết 5 phút chờ đăng nhập", "Sign-in timed out after 5 min"))
}
fn page(s: &mut TcpStream, msg: &str) {
    let _ = write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{msg}"
    );
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(char::is_control))
        .ok_or(bad())
}
#[derive(Deserialize)]
struct Server {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    revocation_endpoint: Option<String>,
}
fn https(url: &str) -> bool {
    url.starts_with("https://")
        && !url.contains(['#', '\\', '{', '}', '"'])
        && http::parse_url(url).is_ok()
}
fn metadata(v: &Value, issuer: &str) -> Result<Server> {
    let m: Server = serde_json::from_value(v.clone()).map_err(|_| bad())?;
    if m.issuer != issuer
        || ![
            Some(&m.authorization_endpoint),
            Some(&m.token_endpoint),
            m.registration_endpoint.as_ref(),
            m.revocation_endpoint.as_ref(),
        ]
        .into_iter()
        .flatten()
        .all(|s| https(s))
    {
        return Err(bad());
    }
    Ok(m)
}
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    binding: String,
    session: String,
    id: String,
    secret: String,
    port: u16,
    access: String,
    refresh: String,
    until: u64,
}
/// Ứng dụng Desktop đã đăng ký sẵn. Các điểm cuối do mã ứng dụng xác định.
pub struct Fixed<'a> {
    pub id: &'a str,
    pub secret: &'a str,
    pub issuer: &'a str,
    pub authorize: &'a str,
    pub token: &'a str,
    pub scope: &'a str,
    pub localhost: bool,
    pub consent_offline: bool,
}

/// Chỉ cất mã làm mới. Mã truy cập Graph có thể vượt giới hạn một mục Credential Manager.
#[derive(Default)]
pub struct Access {
    token: String,
    until: u64,
}

impl Access {
    pub fn current(&self) -> Option<&str> {
        (self.until > now() + 60).then_some(&self.token)
    }
}

pub struct Flow<'a> {
    fixed: Option<&'a Fixed<'a>>,
    key: &'a str,
    issuer: &'a str,
    scopes: &'a [String],
    resource: &'a str,
    binding: String,
    desktop: Option<&'a str>,
    send: &'a SendRequest<'a>,
    #[cfg(test)]
    memory: Mutex<String>,
}
impl<'a> Flow<'a> {
    pub fn new(
        key: &'a str,
        issuer: &'a str,
        scopes: &'a [String],
        resource: &'a str,
        owner: &str,
        desktop: Option<&'a str>,
        send: &'a SendRequest<'a>,
    ) -> Self {
        let binding = json!([issuer, scopes, resource, owner, desktop]).to_string();
        Self {
            fixed: None,
            key,
            issuer,
            scopes,
            resource,
            binding,
            desktop,
            send,
            #[cfg(test)]
            memory: Mutex::default(),
        }
    }
    pub fn fixed(client: &'a Fixed<'a>, send: &'a SendRequest<'a>) -> Self {
        let mut flow = Self::new("", client.issuer, &[], "", "", Some(client.id), send);
        flow.binding = json!([client.issuer, client.id, client.scope]).to_string();
        flow.fixed = Some(client);
        flow
    }

    fn discover(&self) -> Result<Server> {
        if let Some(c) = self.fixed {
            if !https(c.authorize) || !https(c.token) || c.id.is_empty() {
                return Err(bad());
            }
            return Ok(Server {
                issuer: c.issuer.into(),
                authorization_endpoint: c.authorize.into(),
                token_endpoint: c.token.into(),
                registration_endpoint: None,
                revocation_endpoint: None,
            });
        }
        if !https(self.issuer)
            || self.issuer.contains('?')
            || (!self.resource.is_empty() && !https(self.resource))
        {
            return Err(bad());
        }
        let rest = self.issuer.strip_prefix("https://").ok_or(bad())?;
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let url = if self.desktop.is_some() {
            format!("{}/.well-known/openid-configuration", self.issuer)
        } else {
            format!("https://{host}/.well-known/oauth-authorization-server{path}")
        };
        metadata(&(self.send)(&url, None)?, self.issuer)
    }
    fn load(&self) -> Option<Saved> {
        if self.fixed.is_some() {
            return None;
        }
        #[cfg(not(test))]
        let raw = crate::secrets::get("login", self.key)?;
        #[cfg(test)]
        let raw = {
            let _ = self.key;
            self.memory.lock().ok()?.clone()
        };
        let s: Saved = serde_json::from_str(&raw).ok()?;
        (s.binding == self.binding).then_some(s)
    }
    fn save(&self, s: &Saved) -> Result<()> {
        let raw = serde_json::to_string(s).map_err(|_| bad())?;
        self.write(&raw)
    }
    fn write(&self, raw: &str) -> Result<()> {
        #[cfg(not(test))]
        {
            crate::secrets::set("login", self.key, raw)
                .map_err(|_| t!("Không cập nhật được thông tin đăng nhập trên Windows", "Could not update Windows credentials"))
        }
        #[cfg(test)]
        {
            *self.memory.lock().unwrap() = raw.into();
            Ok(())
        }
    }
    pub fn session(&self) -> Option<String> {
        self.load()
            .filter(|s| !s.access.is_empty())
            .map(|s| s.session)
    }
    pub fn connected(&self) -> bool {
        self.session().is_some()
    }
    fn post(&self, s: &Saved, url: &str, args: Vec<(&str, &str)>) -> Result<Value> {
        let mut fields = vec![("client_id", s.id.as_str())];
        if !s.secret.is_empty() {
            fields.push(("client_secret", &s.secret))
        }
        fields.extend(args);
        (self.send)(
            url,
            Some(("application/x-www-form-urlencoded", &form(&fields))),
        )
    }

    fn store_token(&self, s: &mut Saved, v: Value) -> Result<String> {
        if v["error"] == "invalid_grant" {
            s.access.clear();
            s.refresh.clear();
            self.save(s)?;
            return Err(again());
        }
        Self::update(s, &v)?;
        self.save(s)?;
        Ok(s.access.clone())
    }

    fn update(s: &mut Saved, v: &Value) -> Result<()> {
        s.access = field(v, "access_token")?.into();
        if v.get("refresh_token").is_some() {
            s.refresh = field(v, "refresh_token")?.into()
        }
        s.until = match v.get("expires_in") {
            Some(n) => now().saturating_add(n.as_u64().ok_or(bad())?),
            None => u64::MAX,
        };
        Ok(())
    }

    pub fn access(&self) -> Result<String> {
        let _guard = LOCK.lock().map_err(|_| bad())?;
        let mut s = self.load().ok_or(again())?;
        if s.access.is_empty() {
            return Err(again());
        }
        if s.until > now() + 60 {
            return Ok(s.access);
        }
        if s.refresh.is_empty() {
            s.access.clear();
            self.save(&s)?;
            return Err(again());
        }
        let v = self.refresh_request(&s)?;
        self.store_token(&mut s, v)
    }

    fn refresh_request(&self, s: &Saved) -> Result<Value> {
        let m = self.discover()?;
        let mut args = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", &s.refresh),
        ];
        if !self.resource.is_empty() {
            args.push(("resource", self.resource))
        }
        self.post(s, &m.token_endpoint, args)
    }

    fn refresh_value(&self, raw: &str) -> Result<String> {
        let (binding, token): (String, String) = serde_json::from_str(raw).map_err(|_| again())?;
        if binding != self.binding || token.is_empty() {
            return Err(again());
        }
        Ok(token)
    }

    fn grant(&self, s: Saved) -> Result<(Access, String)> {
        if s.refresh.is_empty() || s.until == u64::MAX || s.until <= now()
            || !s.access.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(bad());
        }
        Ok((Access { token: s.access, until: s.until }, json!([self.binding, s.refresh]).to_string()))
    }

    /// Bên gọi giữ khoá từ khi đọc đến khi ghi xong mã mới, kể cả khi gỡ tài khoản.
    pub fn refresh_fixed(&self, raw: &str) -> Result<(Access, String)> {
        let c = self.fixed.ok_or(bad())?;
        let mut s = Saved {
            id: c.id.into(), secret: c.secret.into(), refresh: self.refresh_value(raw)?, ..Saved::default()
        };
        let v = self.refresh_request(&s)?;
        if v["error"] == "invalid_grant" {
            return Err(again());
        }
        Self::update(&mut s, &v)?;
        self.grant(s)
    }
    pub fn logout(&self) -> Result<()> {
        let _guard = LOCK.lock().map_err(|_| bad())?;
        if self.issuer == "https://openrouter.ai" { return self.write(""); }
        if let Some(s) = self.load() {
            let revoked = self.discover().and_then(|m| {
                if let Some(url) = m.revocation_endpoint {
                    self.post(
                        &s,
                        &url,
                        vec![(
                            "token",
                            if s.refresh.is_empty() {
                                &s.access
                            } else {
                                &s.refresh
                            },
                        )],
                    )?;
                }
                Ok(())
            });
            self.write("")?;
            revoked.map_err(|_| t!("Đã xoá trên máy, hãy kiểm tra quyền trên dịch vụ", "Removed locally. Check service permissions"))?;
        }
        Ok(())
    }
    pub fn login(&self, cancel: &AtomicBool, open: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        if self.issuer == "https://openrouter.ai" { return self.openrouter(cancel, open); }
        if self.fixed.is_some() {
            return Err(bad());
        }
        self.authorize(cancel, open, |mut s, v| {
            let _guard = LOCK.lock().map_err(|_| bad())?;
            s.refresh.clear();
            s.session = random()?;
            self.store_token(&mut s, v).map(|_| ())
        })
    }

    /// Trả về trước khi cất để bên gọi xác minh đúng tài khoản và quyền.
    pub fn login_fixed(&self, cancel: &AtomicBool, open: impl FnOnce(&str) -> Result<()>) -> Result<(Access, String)> {
        self.fixed.ok_or(bad())?;
        self.authorize(cancel, open, |mut s, v| {
            Self::update(&mut s, &v)?;
            self.grant(s)
        })
    }

    fn authorize<T>(&self, cancel: &AtomicBool, open: impl FnOnce(&str) -> Result<()>,
        finish: impl FnOnce(Saved, Value) -> Result<T>) -> Result<T> {
        let m = self.discover()?;
        let mut s = self.load().unwrap_or_default();
        let listener = TcpListener::bind(("127.0.0.1", s.port))
            .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
            .map_err(|_| t!("Không mở được cổng đăng nhập", "Could not open login port"))?;
        let addr = listener.local_addr().map_err(|_| bad())?;
        let uri = match self.fixed {
            Some(c) if c.localhost => format!("http://localhost:{}/", addr.port()),
            Some(_) => format!("http://{addr}/"),
            None => format!("http://{addr}/done"),
        };
        if let Some(id) = self.desktop {
            s.id = id.into();
            if let Some(c) = self.fixed {
                s.secret = c.secret.into();
            }
        } else if s.id.is_empty() || s.port != addr.port() {
            let auth = if self.issuer == "https://api.supabase.com" { "client_secret_post" } else { "none" };
            let data = json!({"client_name":"Tasba","redirect_uris":[uri],"token_endpoint_auth_method":auth,"grant_types":["authorization_code","refresh_token"],"response_types":["code"]});
            let v = (self.send)(
                m.registration_endpoint.as_deref().ok_or(bad())?,
                Some(("application/json", &data.to_string())),
            )?;
            s.id = field(&v, "client_id")?.into();
            s.secret = v["client_secret"].as_str().unwrap_or_default().into();
        }
        s.binding = self.binding.clone();
        s.port = addr.port();
        // Giữ đăng ký nếu trình duyệt không mở được hoặc người dùng từ chối.
        if self.fixed.is_none() && s.access.is_empty() {
            self.save(&s)?;
        }
        let state = random()?;
        let verifier = random()?;
        let challenge = base64url_encode(&sha256(verifier.as_bytes()).ok_or(bad())?);
        let scope = self.fixed.map_or_else(|| self.scopes.join(" "), |c| c.scope.to_string());
        let mut fields = vec![
            ("response_type", "code"),
            ("client_id", &s.id),
            ("redirect_uri", &uri),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("scope", &scope),
        ];
        if !self.resource.is_empty() {
            fields.push(("resource", self.resource))
        }
        if let Some(c) = self.fixed {
            if c.consent_offline {
                fields.push(("access_type", "offline"));
                fields.push(("prompt", "consent select_account"));
            } else {
                fields.push(("prompt", "select_account"));
            }
        } else if self.desktop.is_some() {
            fields.push(("access_type", "offline"))
        }
        let sep = if m.authorization_endpoint.contains('?') {
            '&'
        } else {
            '?'
        };
        if cancel.load(Ordering::Acquire) {
            return Err(login_cancelled());
        }
        open(&format!(
            "{}{sep}{}",
            m.authorization_endpoint,
            form(&fields)
        ))?;
        let (code, mut socket) = wait(
            listener,
            &uri,
            &state,
            self.issuer,
            cancel,
            Instant::now() + Duration::from_secs(300),
        )?;
        let mut args = vec![
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &uri),
            ("code_verifier", &verifier),
        ];
        if !self.resource.is_empty() {
            args.push(("resource", self.resource))
        }
        let result = self.post(&s, &m.token_endpoint, args).and_then(|v| {
            if cancel.load(Ordering::Acquire) {
                return Err(login_cancelled());
            }
            finish(s, v)
        });
        page(
            &mut socket,
            result
                .as_ref().err().copied()
                .unwrap_or(t!("Đã đăng nhập, bạn đóng trang này được rồi", "Signed in. You can close this page")),
        );
        result
    }
}
/// Mã gọi chọn địa chỉ thu hồi, không lấy địa chỉ từ file cấu hình.
pub fn revoke_fixed(raw: &str, endpoint: &str) -> Result<()> {
    let (_, token): (String, String) = serde_json::from_str(raw).map_err(|_| bad())?;
    if !https(endpoint) {
        return Err(bad());
    }
    request(endpoint, Some(("application/x-www-form-urlencoded", &form(&[("token", &token)]))))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    #[test]
    fn callback_checks_origin_state_and_denial() {
        let parse = |host: &str, q: &str| {
            callback(
                &format!("GET /done?{q} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
                "local",
                "/done",
                "ok",
                "https://issuer",
            )
        };
        assert!(parse("other", "state=ok&code=a").is_none());
        for q in [
            "state=no&code=a",
            "state=ok&iss=other&code=a",
            "state=ok&state=no&code=a",
        ] {
            assert!(parse("local", q).is_none());
        }
        assert!(
            parse("local", "state=ok&error=access_denied")
                .unwrap()
                .is_err()
        );
        assert_eq!(
            parse("local", "state=ok&iss=https%3A%2F%2Fissuer&code=a%2Bb")
                .unwrap()
                .unwrap(),
            "a+b"
        );
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        assert!(wait(listener, "http://local/", "", "", &AtomicBool::new(false), Instant::now()).is_err());
    }
    #[test]
    fn rejects_garbage_and_redirects() {
        for status in ["200 OK", "307 Temporary Redirect"] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                read_request(&mut s, Instant::now() + Duration::from_secs(3)).unwrap();
                write!(s,"HTTP/1.1 {status}\r\nLocation: http://{addr}/more\r\nConnection: close\r\nContent-Length: 1\r\n\r\nx").unwrap();
                drop(s);
                listener.set_nonblocking(true).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                assert!(listener.accept().is_err());
            });
            assert!(request(&format!("http://{addr}"), None).is_err());
            server.join().unwrap();
        }
    }
    #[test]
    fn cancelled_browser_keeps_registration_for_retry() {
        let count = AtomicUsize::new(0);
        let mock = |url: &str, _: Option<(&str, &str)>| {
            if url.ends_with("/reg") {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"client_id":"app"}))
            } else {
                Ok(
                    json!({"issuer":"https://example.org","registration_endpoint":"https://example.org/reg",
                    "authorization_endpoint":"https://example.org/auth","token_endpoint":"https://example.org/token"}),
                )
            }
        };
        let flow = Flow::new("mock", "https://example.org", &[], "", "scope", None, &mock);
        for _ in 0..2 {
            assert!(
                flow.login(&AtomicBool::new(false), |_| Err(login_cancelled()))
                    .is_err()
            );
            assert!(!flow.connected());
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn fixed_desktop_checks_pkce_state_cancel_and_rotation() {
        for localhost in [true, false] {
            let client = Fixed {
                id: "desktop", secret: if localhost { "" } else { "public" },
                issuer: "https://example.org", authorize: "https://example.org/auth",
                token: "https://example.org/token", scope: "metadata", localhost, consent_offline: !localhost,
            };
            let challenge = Mutex::new(String::new());
            let mock = |url: &str, body: Option<(&str, &str)>| {
                assert_eq!(url, client.token);
                let form = params(body.unwrap().1).unwrap();
                assert_eq!(form.contains_key("client_secret"), !localhost);
                if let Some(refresh) = form.get("refresh_token") {
                    return Ok(match refresh.as_str() {
                        "one" => json!({"access_token":"b","refresh_token":"two","expires_in":3600}),
                        "two" => json!({"access_token":"c","expires_in":3600}),
                        _ => json!({"error":"invalid_grant"}),
                    });
                }
                let hash = sha256(form["code_verifier"].as_bytes()).unwrap();
                assert_eq!(*challenge.lock().unwrap(), base64url_encode(&hash));
                Ok(match form["code"].as_str() {
                    "valid" => json!({"access_token":"abc","refresh_token":"one","expires_in":3600}),
                    "no_refresh" => json!({"access_token":"abc","expires_in":3600}),
                    _ => json!({"access_token":"a\\r\\nb","refresh_token":null}),
                })
            };
            let flow = Flow::fixed(&client, &mock);
            let attempt = |reply: &str| {
                let cancel = AtomicBool::new(false);
                flow.login_fixed(&cancel, |url| {
                    let q = params(url.split_once('?').unwrap().1).unwrap();
                    assert_eq!(q["code_challenge_method"], "S256");
                    *challenge.lock().unwrap() = q["code_challenge"].clone();
                    let host = q["redirect_uri"].strip_prefix("http://").unwrap().trim_end_matches('/');
                    assert!(host.starts_with(if localhost { "localhost:" } else { "127.0.0.1:" }));
                    let port = host.split_once(':').unwrap().1.parse::<u16>().unwrap();
                    if reply == "cancel" {
                        cancel.store(true, Ordering::Release);
                        return Ok(());
                    }
                    for state in ["wrong", q["state"].as_str()] {
                        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                        write!(s, "GET /?state={state}&{reply} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
                    }
                    Ok(())
                })
            };
            for reply in ["cancel", "error=access_denied", "code=broken", "code=no_refresh"] {
                assert!(attempt(reply).is_err());
            }
            let (token, raw) = attempt("code=valid").unwrap();
            assert_eq!(token.current(), Some("abc"));
            assert!(!raw.contains("abc"));
            let (_, rotated) = flow.refresh_fixed(&raw).unwrap();
            assert_eq!(flow.refresh_value(&rotated).unwrap(), "two");
            let (_, same) = flow.refresh_fixed(&rotated).unwrap();
            assert_eq!(rotated, same);
            assert!(flow.refresh_fixed("bad").is_err());
        }
    }

    #[test]
    fn login_refresh_and_logout() {
        let calls = AtomicUsize::new(0);
        let mock = |url: &str, body: Option<(&str, &str)>| {
            let data = body.map(|b| b.1).unwrap_or("");
            let v = match url {
                "https://example.org/.well-known/oauth-authorization-server" => {
                    json!({"issuer":"https://example.org","registration_endpoint":"https://example.org/reg","authorization_endpoint":"https://example.org/auth","token_endpoint":"https://example.org/token","revocation_endpoint":"https://example.org/revoke"})
                }
                "https://example.org/reg" => {
                    assert!(data.contains("Tasba"));
                    json!({"client_id":"app","client_secret":"s"})
                }
                "https://example.org/token" if data.contains("code_verifier=") => {
                    json!({"access_token":"a","refresh_token":"one","expires_in":20})
                }
                "https://example.org/token" if data.contains("refresh_token=one") => {
                    calls.fetch_add(1, Ordering::SeqCst);
                    json!({"access_token":"b","refresh_token":"two","expires_in":3600})
                }
                "https://example.org/token" => {
                    assert!(data.contains("refresh_token=two"));
                    json!({"error":"invalid_grant"})
                }
                "https://example.org/revoke" => {
                    assert!(data.contains("token=two"));
                    Value::Null
                }
                _ => panic!(),
            };
            Ok(v)
        };
        let flow = Flow::new("mock", "https://example.org", &[], "", "scope", None, &mock);
        let browser = |url: &str| {
            let q = params(url.split_once('?').unwrap().1).unwrap();
            assert_eq!(q["code_challenge"].len(), 43);
            let host = q["redirect_uri"]
                .trim_start_matches("http://")
                .trim_end_matches("/done")
                .to_owned();
            let mut socket = TcpStream::connect(&host).unwrap();
            write!(
                socket,
                "GET /done?state={}&code=test HTTP/1.1\r\nHost: {host}\r\n\r\n",
                q["state"]
            )
            .unwrap();
            Ok(())
        };
        flow.login(&AtomicBool::new(false), browser).unwrap();
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| assert!(flow.access().unwrap() == "b"));
            }
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let mut saved = flow.load().unwrap();
        assert!(saved.refresh == "two");
        let addr = ([127, 0, 0, 1], saved.port).into();
        assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_err());
        flow.logout().unwrap();
        assert!(!flow.connected());
        saved.until = 0;
        flow.save(&saved).unwrap();
        assert!(flow.access().is_err());
        assert!(!flow.connected());
        assert!(metadata(&json!({"issuer":"http://bad"}), "https://example.org").is_err());
    }
}
