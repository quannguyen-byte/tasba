//! OpenRouter đổi mã PKCE lấy khoá cá nhân, không cấp refresh token.
use super::*;

impl Flow<'_> {
    pub(super) fn openrouter(&self, cancel: &AtomicBool, open: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| bad())?;
        let uri = format!("http://{}/done", listener.local_addr().map_err(|_| bad())?);
        let state = random()?;
        let verifier = random()?;
        let challenge = base64url_encode(&sha256(verifier.as_bytes()).ok_or(bad())?);
        let query = form(&[
            ("callback_url", &uri), ("state", &state), ("code_challenge", &challenge),
            ("code_challenge_method", "S256"), ("limit", "0.01"), ("expiration", "30-days"),
        ]);
        if cancel.load(Ordering::Acquire) { return Err(login_cancelled()); }
        open(&format!("https://openrouter.ai/auth?{query}"))?;
        let (code, mut socket) = wait(listener, &uri, &state, self.issuer, cancel, Instant::now() + Duration::from_secs(300))?;
        let body = json!({"code":code,"code_verifier":verifier,"code_challenge_method":"S256"});
        let result = (self.send)("https://openrouter.ai/api/v1/auth/keys", Some(("application/json", &body.to_string())))
            .and_then(|v| {
                let _guard = LOCK.lock().map_err(|_| bad())?;
                if cancel.load(Ordering::Acquire) { return Err(login_cancelled()); }
                let mut s = Saved { binding: self.binding.clone(), session: random()?, ..Saved::default() };
                self.store_token(&mut s, json!({"access_token":field(&v, "key")?})).map(|_| ())
            });
        page(&mut socket, result.err().unwrap_or(t!("Đã đăng nhập, bạn có thể đóng trang này", "Signed in. You can close this page")));
        result
    }
}

#[test]
fn personal_key_with_pkce() {
    let mock = |url: &str, body: Option<(&str, &str)>| {
        assert_eq!(url, "https://openrouter.ai/api/v1/auth/keys");
        let v: Value = serde_json::from_str(body.unwrap().1).unwrap();
        assert_eq!(v["code"], "sample");
        assert_eq!(v["code_verifier"].as_str().unwrap().len(), 43);
        Ok(json!({"key":"fake-key"}))
    };
    let flow = Flow::new("openrouter", "https://openrouter.ai", &[], "", "openrouter", None, &mock);
    flow.login(&AtomicBool::new(false), |url| {
        let q = params(url.split_once('?').unwrap().1).unwrap();
        assert_eq!(q["limit"], "0.01");
        let host = q["callback_url"].trim_start_matches("http://").trim_end_matches("/done");
        let mut s = TcpStream::connect(host).unwrap();
        write!(s, "GET /done?code=sample&state={} HTTP/1.1\r\nHost: {host}\r\n\r\n", q["state"]).unwrap();
        Ok(())
    }).unwrap();
    assert_eq!(flow.access().unwrap(), "fake-key");
    flow.logout().unwrap();
    assert!(!flow.connected());
}
