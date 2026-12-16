//! Voice: the Hub's cloud provider (`GET|PUT /voice`) and `POST /voice/transcribe` against a fake
//! provider (`VoiceBaseUrl`), so the key stays on the Hub and the request has the provider's shape.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use axum::{
    Extension, Json, Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use turnout_hub::{
    api, config::HubConfig, db, git::RepoStore, state::AppState, transport::NodeRegistry,
    voice::VoiceBaseUrl,
};

const TOKEN: &str = "voice-test-token";

/// What the fake provider received: path, Authorization, Content-Type, body.
type Seen = Arc<Mutex<Vec<(String, String, String, Vec<u8>)>>>;

async fn fake_provider() -> (String, Seen) {
    let seen: Seen = Default::default();
    let handler = |path: &'static str| {
        let seen = seen.clone();
        move |headers: HeaderMap, body: Bytes| {
            let seen = seen.clone();
            async move {
                let h = |n: &str| {
                    headers
                        .get(n)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned()
                };
                let auth = h("authorization");
                seen.lock().unwrap().push((
                    path.into(),
                    auth.clone(),
                    h("content-type"),
                    body.to_vec(),
                ));
                if auth != "Bearer sk-good" {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"error": {"message": "Incorrect API key provided"}})),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({"text": "  hello from the mic \n"})),
                )
            }
        }
    };
    let app = Router::new()
        .route(
            "/audio/transcriptions",
            post(handler("/audio/transcriptions")),
        )
        .route("/stt", post(handler("/stt")));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

async fn hub(base: String) -> (SocketAddr, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = HubConfig {
        http_addr: "127.0.0.1:0".into(),
        data_dir: dir.path().to_path_buf(),
        database_url: "sqlite::memory:".into(),
        admin_user: "admin".into(),
        admin_password: "pw".into(),
        api_token: Some(TOKEN.into()),
        secret_key: "cd".repeat(32),
        github_token: None,
        origin_poll_secs: 45,
        web_dist: None,
        preview_domain: "turnout.local".into(),
        cors_origins: vec![],
        iroh_port: 0,
        guest_url: None,
        guest_daemon_dir: None,
    };
    let (events, _) = tokio::sync::broadcast::channel(16);
    let state = AppState {
        config: Arc::new(config),
        db: db::test_pool().await,
        events,
        nodes: NodeRegistry::new("hub-test-endpoint".into()),
        repos: RepoStore::new(dir.path().join("repos")),
        vault: turnout_cas::BlobStore::open(dir.path().join("vault"))
            .await
            .unwrap(),
        branches: Default::default(),
        live: Default::default(),
    };
    let app = api::router(state).layer(Extension(VoiceBaseUrl(base)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, dir)
}

struct C {
    addr: SocketAddr,
    http: reqwest::Client,
}

impl C {
    fn url(&self, p: &str) -> String {
        format!("http://{}/api/v1{p}", self.addr)
    }
    async fn get(&self) -> Value {
        let r = self
            .http
            .get(self.url("/voice"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        r.json().await.unwrap()
    }
    async fn put(&self, body: Value) -> (u16, Value) {
        let r = self
            .http
            .put(self.url("/voice"))
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn transcribe(&self, query: &str, audio: &[u8]) -> (u16, Value) {
        let r = self
            .http
            .post(self.url(&format!("/voice/transcribe{query}")))
            .bearer_auth(TOKEN)
            .body(audio.to_vec())
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
}

fn wav() -> Vec<u8> {
    let mut v = b"RIFF\x24\0\0\0WAVEfmt ".to_vec();
    v.extend_from_slice(&[0u8; 64]);
    v
}

#[tokio::test]
async fn voice_settings_keep_the_key_on_the_hub() {
    let (base, _) = fake_provider().await;
    let (addr, _dir) = hub(base).await;
    let c = C {
        addr,
        http: turnout_hub::tls::http().build().unwrap(),
    };

    let v = c.get().await;
    assert_eq!(v["provider"], Value::Null);
    assert_eq!(v["ready"], false);
    assert_eq!(v["providers"].as_array().unwrap().len(), 3);

    // Without a provider there is nothing to send to.
    let (s, e) = c.transcribe("", &wav()).await;
    assert_eq!(s, 409, "{e}");

    let (s, v) = c
        .put(json!({"provider": "openai", "model": "", "language": "EN", "key": "sk-good"}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["model"], "gpt-4o-mini-transcribe");
    assert_eq!(v["language"], "en");
    assert_eq!(v["key_set"], true);
    assert_eq!(v["ready"], true);
    assert!(
        !v.to_string().contains("sk-good"),
        "the key never comes back"
    );

    // Same provider, no key: the stored one stays.
    let (_, v) = c
        .put(json!({"provider": "openai", "model": "whisper-1"}))
        .await;
    assert_eq!(v["key_set"], true);
    assert_eq!(v["model"], "whisper-1");
    assert_eq!(v["language"], Value::Null);

    // Another provider: the key was for OpenAI, so it is gone.
    let (_, v) = c.put(json!({"provider": "xai"})).await;
    assert_eq!(v["key_set"], false);
    assert_eq!(v["model"], "grok-voice-transcribe-2.0");

    let (s, _) = c
        .put(json!({"provider": "xai", "language": "english"}))
        .await;
    assert_eq!(s, 400);

    let (_, v) = c.put(json!({"provider": null})).await;
    assert_eq!(v["provider"], Value::Null);
    assert_eq!(c.get().await["provider"], Value::Null);
}

#[tokio::test]
async fn transcribe_goes_through_the_hub() {
    let (base, seen) = fake_provider().await;
    let (addr, _dir) = hub(base).await;
    let c = C {
        addr,
        http: turnout_hub::tls::http().build().unwrap(),
    };

    c.put(json!({"provider": "openai", "model": "gpt-4o-transcribe", "language": "de", "key": "sk-good"}))
        .await;
    let (s, v) = c.transcribe("?language=fr", &wav()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["text"], "hello from the mic");
    assert_eq!(v["provider"], "openai");
    {
        let seen = seen.lock().unwrap();
        let (path, auth, ct, body) = seen.last().unwrap();
        assert_eq!(path, "/audio/transcriptions");
        assert_eq!(auth, "Bearer sk-good");
        assert!(ct.starts_with("multipart/form-data; boundary="));
        let body = String::from_utf8_lossy(body);
        assert!(body.contains("name=\"model\"\r\n\r\ngpt-4o-transcribe\r\n"));
        // The device's language wins over the Hub's.
        assert!(body.contains("name=\"language\"\r\n\r\nfr\r\n"));
        assert!(body.contains("filename=\"audio.wav\""));
        assert!(body.find("name=\"file\"").unwrap() > body.find("name=\"model\"").unwrap());
    }

    // Live dictation sends what was said before; OpenAI takes it as `prompt`.
    let (s, _) = c
        .transcribe("?prompt=Fix%20the%20login%20for%20Turnout.", &wav())
        .await;
    assert_eq!(s, 200);
    {
        let seen = seen.lock().unwrap();
        let body = String::from_utf8_lossy(&seen.last().unwrap().3).to_string();
        assert!(body.contains("name=\"prompt\"\r\n\r\nFix the login for Turnout.\r\n"));
        assert!(body.find("name=\"prompt\"").unwrap() < body.find("name=\"file\"").unwrap());
    }
    // Only the end of a long one, and an empty one is not sent at all.
    let long = "word%20".repeat(300);
    let (s, _) = c.transcribe(&format!("?prompt={long}"), &wav()).await;
    assert_eq!(s, 200);
    {
        let seen = seen.lock().unwrap();
        let body = String::from_utf8_lossy(&seen.last().unwrap().3).to_string();
        let at = body.find("name=\"prompt\"\r\n\r\n").unwrap() + "name=\"prompt\"\r\n\r\n".len();
        let prompt = &body[at..body[at..].find("\r\n").unwrap() + at];
        assert!(
            prompt.chars().count() <= 600 && prompt.starts_with("word"),
            "{prompt}"
        );
    }
    let (s, _) = c.transcribe("?prompt=%20%20", &wav()).await;
    assert_eq!(s, 200);
    assert!(
        !String::from_utf8_lossy(&seen.lock().unwrap().last().unwrap().3)
            .contains("name=\"prompt\"")
    );

    // xAI has its own path, and no prompt.
    c.put(json!({"provider": "xai", "key": "sk-good"})).await;
    let (s, _) = c.transcribe("?prompt=hello", &wav()).await;
    assert_eq!(s, 200);
    {
        let seen = seen.lock().unwrap();
        let (path, _, _, body) = seen.last().unwrap();
        assert_eq!(path, "/stt");
        assert!(!String::from_utf8_lossy(body).contains("name=\"prompt\""));
    }

    // A refused key says so, in the provider's words.
    c.put(json!({"provider": "openrouter", "key": "sk-bad"}))
        .await;
    let (s, e) = c.transcribe("", &wav()).await;
    assert_eq!(s, 409);
    let msg = e["message"].as_str().unwrap();
    assert!(msg.contains("OpenRouter refused the key"), "{msg}");
    assert!(msg.contains("Incorrect API key"), "{msg}");

    let (s, _) = c.transcribe("", b"").await;
    assert_eq!(s, 400);
}
