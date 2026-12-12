//! T5 exchange tests with an injected transport.
use contracts::ProviderError;
use providers::openrouter_auth::{exchange, exchange_at, EXCHANGE_ENDPOINT};
use providers::{HttpRequest, HttpResponse, HttpTransport, Secret};
use std::io::Cursor;
use std::sync::Mutex;

type Check = fn(&ProviderError) -> bool;

struct Fake {
    status: u16,
    body: &'static str,
    seen: Mutex<Option<(String, String)>>,
}
impl HttpTransport for Fake {
    fn post(&self, req: HttpRequest) -> Result<HttpResponse, ProviderError> {
        *self.seen.lock().unwrap() = Some((req.url.clone(), String::from_utf8(req.body.clone()).unwrap()));
        Ok(HttpResponse {
            status: self.status,
            headers: vec![],
            body: Box::new(Cursor::new(self.body.as_bytes().to_vec())),
        })
    }
}
fn fake(status: u16, body: &'static str) -> Fake {
    Fake { status, body, seen: Mutex::new(None) }
}
fn run(f: &Fake) -> Result<Secret, ProviderError> {
    exchange(&Secret::new("CODE1"), &Secret::new("VERIF1"), f)
}

#[test]
fn success_returns_key_and_posts_expected_body() {
    let f = fake(200, r#"{"key":"sk-or-v1-SECRETKEY"}"#);
    let key = run(&f).unwrap();
    assert_eq!(key.expose(), "sk-or-v1-SECRETKEY");
    assert!(!format!("{key:?}").contains("SECRETKEY"));
    let (url, body) = f.seen.lock().unwrap().clone().unwrap();
    assert_eq!(url, EXCHANGE_ENDPOINT);
    assert!(url.starts_with("https://"));
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["code"], "CODE1");
    assert_eq!(v["code_verifier"], "VERIF1");
    assert_eq!(v["code_challenge_method"], "S256");
}

#[test]
fn error_mapping_never_copies_provider_text() {
    let evil = r#"{"error":{"message":"PROVIDER_TEXT_LEAK sk-or-xyz"}}"#;
    let cases: &[(u16, Check)] = &[
        (401, |e| matches!(e, ProviderError::Auth)),
        (403, |e| matches!(e, ProviderError::Auth)),
        (400, |e| matches!(e, ProviderError::BadRequest(_))),
        (429, |e| matches!(e, ProviderError::RateLimited { .. })),
        (503, |e| matches!(e, ProviderError::Server { status: 503 })),
        (302, |e| matches!(e, ProviderError::Other(_))),
    ];
    for (status, ok) in cases {
        let e = run(&fake(*status, evil)).unwrap_err();
        assert!(ok(&e), "status {status}: {e:?}");
        let text = format!("{e} {e:?}");
        assert!(!text.contains("PROVIDER_TEXT_LEAK") && !text.contains("sk-or"), "{text}");
    }
}

#[test]
fn malformed_or_keyless_success_is_error() {
    for body in ["not json", "{}", r#"{"key":""}"#, r#"{"key":5}"#] {
        let e = run(&fake(200, body)).unwrap_err();
        assert!(matches!(e, ProviderError::Other(_)), "{body}: {e:?}");
        assert!(!format!("{e}").contains(body) || body.len() < 3);
    }
}

#[test]
fn transport_error_passes_through() {
    struct Down;
    impl HttpTransport for Down {
        fn post(&self, _: HttpRequest) -> Result<HttpResponse, ProviderError> {
            Err(ProviderError::Network("Timeout".into()))
        }
    }
    let e = exchange(&Secret::new("c"), &Secret::new("v"), &Down).unwrap_err();
    assert!(matches!(e, ProviderError::Network(_)));
}

#[test]
fn endpoint_must_be_https_and_openrouter() {
    for url in [
        "http://openrouter.ai/api/v1/auth/keys",
        "https://evil.example/api/v1/auth/keys",
        "https://openrouter.ai.evil.example/api/v1/auth/keys",
        "https://user@openrouter.ai/api/v1/auth/keys",
        "https://evil.example/openrouter.ai",
        "ftp://openrouter.ai/x",
        "",
    ] {
        let f = fake(200, r#"{"key":"k"}"#);
        let e = exchange_at(url, &Secret::new("c"), &Secret::new("v"), &f).unwrap_err();
        assert!(matches!(e, ProviderError::Other(_)), "{url}: {e:?}");
        assert!(f.seen.lock().unwrap().is_none(), "transport must not be called for {url}");
    }
    let f = fake(200, r#"{"key":"k"}"#);
    assert!(exchange_at(EXCHANGE_ENDPOINT, &Secret::new("c"), &Secret::new("v"), &f).is_ok());
}
