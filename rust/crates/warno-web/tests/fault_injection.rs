//! 黑盒故障注入集成测试。
//!
//! 每个用例都通过 `run_web_with_shutdown` 在 127.0.0.1 的临时端口上启动真实的 warno-web
//! HTTP 服务，然后直接用 TCP 发送 HTTP/1.1 请求（不 mock 任何业务逻辑），覆盖：
//! 启动期配置/数据库故障、请求体超限（Content-Length 与 chunked）、脏 JSON、
//! 路径穿越与文件泄露、并发压力、优雅退出（SSE 收尾、数据不丢失）以及数据库写失败。

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use warno_web::db::{AuthDB, CreateUserInput};
use warno_web::server::{
    MAX_BODY_BYTES, WebConfig, run_web_with_shutdown, run_web_with_shutdown_and_body_timeouts,
};

/// 等待 GET /api/health 返回 200 的上限。
const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// 单次 HTTP 交互（连接 + 读完整个响应）的上限。
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(15);
/// 发出停止信号后等待服务退出的上限。
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

const TEST_USER: &str = "admin";
const TEST_PASSWORD: &str = "FaultInject-Pass-123";

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("read ephemeral port").port()
}

/// 构造一份完全隔离的配置：临时 config.json（空节点，不轮询任何站点）、临时 data_root、
/// 关闭 demo 与账号系统（db_path=None），轮询地址指向必然拒绝连接的 127.0.0.1:1。
fn base_config(temp: &TempDir, port: u16) -> WebConfig {
    let root = temp.path();
    let config_path = root.join("config.json");
    fs::write(&config_path, r#"{"groups":[]}"#).expect("write config.json");
    let data_root = root.join("data_root");
    fs::create_dir_all(data_root.join("meta")).expect("create data_root/meta");
    WebConfig {
        config_path,
        bind: "127.0.0.1".to_string(),
        port,
        interval: 3600.0,
        demo: false,
        db_path: None,
        secure_cookie: false,
        trust_proxy: String::new(),
        image_base_url: "/images".to_string(),
        data_root,
        static_dir: None,
        images_dir: None,
        data_feed_url: "http://127.0.0.1:1/manifest.json".to_string(),
        app_release_url: Some("http://127.0.0.1:1/release.json".to_string()),
        cert: None,
        key: None,
        auto_cert: None,
    }
}

/// 预置一个可用账号，返回时数据库连接已关闭（WAL 已落盘）。
fn create_user_db(db_path: &Path) {
    let db = AuthDB::open(db_path).expect("open auth db for seeding");
    db.create_user(CreateUserInput {
        username: TEST_USER.to_string(),
        password: TEST_PASSWORD.to_string(),
        role: "superadmin".to_string(),
        display_name: "Fault Injection Admin".to_string(),
        permissions: None,
        allowed_rooms: None,
        enabled: true,
        created_by: "fault-injection-test".to_string(),
    })
    .expect("seed test user");
}

#[derive(Debug)]
struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        let want = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == want)
            .map(|(_, v)| v.as_str())
    }

    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 组装原始 HTTP/1.1 请求字节。headers 里显式给出 Content-Length 或 Transfer-Encoding 时不再自动补 CL。
fn build_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(256 + body.len());
    payload.extend_from_slice(
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n").as_bytes(),
    );
    let mut has_framing = false;
    for (name, value) in headers {
        payload.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        let lower = name.to_ascii_lowercase();
        if lower == "content-length" || lower == "transfer-encoding" {
            has_framing = true;
        }
    }
    if !has_framing && (!body.is_empty() || matches!(method, "POST" | "PATCH" | "PUT")) {
        payload.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    payload.extend_from_slice(b"\r\n");
    payload.extend_from_slice(body);
    payload
}

enum Parsed {
    Incomplete,
    Done(HttpResponse),
    Invalid(String),
}

fn decode_chunked(mut rest: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = find_subslice(rest, b"\r\n") else {
            return Ok(None);
        };
        let size_line = String::from_utf8_lossy(&rest[..line_end]).into_owned();
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_text, 16) else {
            return Err(format!("bad chunk size line: {size_line:?}"));
        };
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(Some(out));
        }
        if rest.len() < size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

/// 增量解析响应：只有收齐完整响应（Content-Length 字节数或 chunked 终止块）才返回 Done。
/// 支持服务器在读完请求体之前就提前返回 413 并关闭连接的情况。
fn try_parse_response(buf: &[u8]) -> Parsed {
    let Some(head_end) = find_subslice(buf, b"\r\n\r\n") else {
        return Parsed::Incomplete;
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let Some(status) = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
    else {
        return Parsed::Invalid(format!("malformed status line: {status_line:?}"));
    };
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let chunked = headers
        .iter()
        .find(|(k, _)| k == "transfer-encoding")
        .map(|(_, v)| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    let content_length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .map(|(_, v)| v.clone());
    let body = &buf[head_end + 4..];
    if chunked {
        return match decode_chunked(body) {
            Ok(Some(decoded)) => Parsed::Done(HttpResponse {
                status,
                headers,
                body: decoded,
            }),
            Ok(None) => Parsed::Incomplete,
            Err(e) => Parsed::Invalid(e),
        };
    }
    if let Some(cl) = content_length {
        let Ok(len) = cl.parse::<usize>() else {
            return Parsed::Invalid(format!("bad content-length: {cl:?}"));
        };
        if body.len() < len {
            return Parsed::Incomplete;
        }
        return Parsed::Done(HttpResponse {
            status,
            headers,
            body: body[..len].to_vec(),
        });
    }
    if status == 204 || status == 304 {
        return Parsed::Done(HttpResponse {
            status,
            headers,
            body: Vec::new(),
        });
    }
    Parsed::Incomplete
}

/// 写请求与读响应并发进行，并且**绝不对写方向调用 shutdown / 不让写半部在结束时发送 FIN**：
/// hyper 的 HTTP/1 服务端默认 `half_close=false`（hyper::proto::h1::conn `allow_half_close: false`），
/// 客户端一发 FIN 就会被当作连接中断，响应可能还没写出就丢弃（表现为读到 0 字节 EOF）。
/// 因此用借用的 `TcpStream::split()`：读写在同一任务里 join 驱动，写半部 drop 时不会关闭写方向。
/// 大请求体在服务器提前回 413 并关闭后，写端可能遇到 RST/EPIPE，这是预期行为，忽略写端错误，
/// 以读到的响应为准。
async fn try_exchange(addr: SocketAddr, payload: Vec<u8>) -> std::io::Result<HttpResponse> {
    let mut stream = TcpStream::connect(addr).await?;
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.split();
    let write_fut = async {
        let _ = writer.write_all(&payload).await;
    };
    let read_fut = async {
        let mut buf: Vec<u8> = Vec::with_capacity(4096);
        let mut chunk = [0u8; 8192];
        loop {
            match try_parse_response(&buf) {
                Parsed::Done(resp) => break Ok(resp),
                Parsed::Invalid(msg) => {
                    break Err(std::io::Error::new(std::io::ErrorKind::InvalidData, msg));
                }
                Parsed::Incomplete => {}
            }
            match reader.read(&mut chunk).await {
                Ok(0) => {
                    break Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        format!(
                            "connection closed before a complete response arrived: {:?}",
                            String::from_utf8_lossy(&buf)
                        ),
                    ));
                }
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) => break Err(e),
            }
        }
    };
    tokio::pin!(write_fut);
    tokio::pin!(read_fut);
    tokio::select! {
        // 响应已完整收齐：直接返回，不再等写端（服务器提前关闭时写端可能仍卡在大请求体上）。
        r = &mut read_fut => r,
        // 请求体已写完（或写端已被服务器重置）：继续把响应读完。
        _ = &mut write_fut => read_fut.await,
    }
}

async fn exchange_raw(addr: SocketAddr, payload: Vec<u8>) -> HttpResponse {
    match tokio::time::timeout(EXCHANGE_TIMEOUT, try_exchange(addr, payload)).await {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => panic!("HTTP exchange with {addr} failed: {e}"),
        Err(_) => panic!("HTTP exchange with {addr} timed out after {EXCHANGE_TIMEOUT:?}"),
    }
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    exchange_raw(addr, build_request(addr, method, path, headers, body)).await
}

async fn post_json(addr: SocketAddr, path: &str, body: &str) -> HttpResponse {
    http_request(
        addr,
        "POST",
        path,
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await
}

/// 启动真实服务并轮询 /api/health 直到就绪；若服务提前退出则直接失败并打印退出结果。
async fn start_server(cfg: WebConfig) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<i32>) {
    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.port));
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let mut handle = tokio::spawn(async move {
        run_web_with_shutdown(cfg, async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_until_healthy(addr, &mut handle).await;
    (addr, shutdown_tx, handle)
}

/// 启动真实服务并注入较短的请求体整体读超时（生产常量 15s/60s 在测试里不可等，故用可注入入口）。
async fn start_server_with_body_timeouts(
    cfg: WebConfig,
    body_read_timeout: Duration,
    upload_body_read_timeout: Duration,
) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<i32>) {
    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.port));
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let mut handle = tokio::spawn(async move {
        run_web_with_shutdown_and_body_timeouts(
            cfg,
            async move {
                let _ = shutdown_rx.await;
            },
            body_read_timeout,
            upload_body_read_timeout,
        )
        .await
    });
    wait_until_healthy(addr, &mut handle).await;
    (addr, shutdown_tx, handle)
}

/// 慢速请求体客户端：发送带 Content-Length 的请求头 + 半截 body 后卡住不发完、也不发 FIN，
/// 等服务端在超时窗口内主动返回完整响应。
async fn stalled_body_exchange(addr: SocketAddr, head: String, deadline: Duration) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect slow client");
    let _ = stream.set_nodelay(true);
    stream
        .write_all(head.as_bytes())
        .await
        .expect("write partial request");
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let started = Instant::now();
    loop {
        if let Parsed::Done(resp) = try_parse_response(&buf) {
            return resp;
        }
        if started.elapsed() > deadline {
            panic!(
                "stalled request got no complete response within {deadline:?}; buffered: {:?}",
                String::from_utf8_lossy(&buf)
            );
        }
        match tokio::time::timeout(Duration::from_millis(200), stream.read(&mut chunk)).await {
            Ok(Ok(0)) => panic!(
                "connection closed before a complete response arrived: {:?}",
                String::from_utf8_lossy(&buf)
            ),
            Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
            Ok(Err(e)) => panic!("read response failed: {e}"),
            Err(_) => continue,
        }
    }
}

async fn wait_until_healthy(addr: SocketAddr, handle: &mut JoinHandle<i32>) {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if handle.is_finished() {
            let outcome = tokio::time::timeout(Duration::from_secs(2), &mut *handle).await;
            panic!("server at {addr} exited before becoming healthy: {outcome:?}");
        }
        let payload = build_request(addr, "GET", "/api/health", &[], b"");
        let attempt =
            tokio::time::timeout(Duration::from_secs(1), try_exchange(addr, payload)).await;
        if matches!(&attempt, Ok(Ok(resp)) if resp.status == 200) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("server at {addr} did not become healthy within {READY_TIMEOUT:?}");
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

async fn shutdown_and_join(shutdown: oneshot::Sender<()>, mut handle: JoinHandle<i32>) -> i32 {
    let _ = shutdown.send(());
    match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut handle).await {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => panic!("server task failed: {e:?}"),
        Err(_) => {
            handle.abort();
            panic!("server did not exit within {SHUTDOWN_TIMEOUT:?} after the shutdown signal");
        }
    }
}

#[tokio::test]
async fn missing_config_non_demo_fails_fast() {
    let temp = TempDir::new().expect("tempdir");
    let mut cfg = base_config(&temp, free_port());
    cfg.config_path = temp.path().join("does_not_exist.json");
    assert!(!cfg.config_path.exists());

    let started = Instant::now();
    let code = tokio::time::timeout(
        Duration::from_secs(3),
        run_web_with_shutdown(cfg, std::future::pending::<()>()),
    )
    .await
    .expect("missing config must fail fast instead of hanging");
    assert_eq!(
        code, 2,
        "non-demo server with a missing config file must exit with code 2"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn invalid_config_json_fails_fast() {
    let temp = TempDir::new().expect("tempdir");
    let cfg = base_config(&temp, free_port());
    fs::write(&cfg.config_path, b"{ this is not valid json ]").expect("write malformed config");

    let started = Instant::now();
    let code = tokio::time::timeout(
        Duration::from_secs(3),
        run_web_with_shutdown(cfg, std::future::pending::<()>()),
    )
    .await
    .expect("malformed config must fail fast instead of hanging");
    assert_eq!(code, 2, "malformed config.json must exit with code 2");
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn oversized_content_length_rejected_413() {
    let temp = TempDir::new().expect("tempdir");
    let cfg = base_config(&temp, free_port());
    let (addr, shutdown, handle) = start_server(cfg).await;

    // 声明一个远超 MAX_BODY_BYTES 的 Content-Length（300_000 > 262_144），并把完整 300KB 请求体发完。
    // 服务端按 Content-Length 预检直接回 413，但在返回前会有限排空请求体（≤1MB、≤500ms），
    // 这样连接关闭时接收缓冲区没有大量未读字节，客户端能稳定收到 413 JSON 而不是 Windows
    // RST（os error 10053 / ConnectionAborted）失去响应。
    let declared_len: usize = 300_000;
    assert!(declared_len > MAX_BODY_BYTES);
    let declared_len_header = declared_len.to_string();
    let body_prefix = br#"{"username":"admin","password":""#;
    let mut full_body = vec![b' '; declared_len];
    full_body[..body_prefix.len()].copy_from_slice(body_prefix);
    let payload = build_request(
        addr,
        "POST",
        "/api/auth/login",
        &[
            ("Content-Type", "application/json"),
            ("Content-Length", declared_len_header.as_str()),
        ],
        &full_body,
    );
    let resp = exchange_raw(addr, payload).await;
    assert_eq!(resp.status, 413, "body={}", resp.body_text());
    let v: serde_json::Value = serde_json::from_slice(&resp.body).expect("413 body must be JSON");
    assert_eq!(
        v.get("ok").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let err = v
        .get("error")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(
        err.contains("请求体超过大小上限"),
        "unexpected 413 error text: {err}"
    );

    let health = http_request(addr, "GET", "/api/health", &[], b"").await;
    assert_eq!(health.status, 200, "server must stay alive after 413");
    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}

#[tokio::test]
async fn oversized_chunked_body_without_content_length_rejected_413() {
    let temp = TempDir::new().expect("tempdir");
    let cfg = base_config(&temp, free_port());
    let (addr, shutdown, handle) = start_server(cfg).await;

    // 30 个 10_000 字节的 chunk = 300_000 字节 > MAX_BODY_BYTES，且不带 Content-Length。
    let chunk = vec![b'a'; 10_000];
    let mut chunked_body = Vec::new();
    for _ in 0..30 {
        chunked_body.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked_body.extend_from_slice(&chunk);
        chunked_body.extend_from_slice(b"\r\n");
    }
    chunked_body.extend_from_slice(b"0\r\n\r\n");
    assert!(chunked_body.len() > MAX_BODY_BYTES);

    let payload = build_request(
        addr,
        "POST",
        "/api/auth/login",
        &[
            ("Content-Type", "application/json"),
            ("Transfer-Encoding", "chunked"),
        ],
        &chunked_body,
    );
    let resp = exchange_raw(addr, payload).await;
    assert_eq!(resp.status, 413, "body={}", resp.body_text());
    let v: serde_json::Value = serde_json::from_slice(&resp.body).expect("413 body must be JSON");
    assert_eq!(
        v.get("ok").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let err = v
        .get("error")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(
        err.contains("请求体超过大小上限"),
        "unexpected 413 error text: {err}"
    );

    let health = http_request(addr, "GET", "/api/health", &[], b"").await;
    assert_eq!(health.status, 200, "server must stay alive after 413");
    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}

#[tokio::test]
async fn dirty_json_and_non_object_rejected_400() {
    let temp = TempDir::new().expect("tempdir");
    let cfg = base_config(&temp, free_port());
    let (addr, shutdown, handle) = start_server(cfg).await;

    for bad in ["{bad json", "[1,2,3]"] {
        let resp = post_json(addr, "/api/auth/login", bad).await;
        assert_eq!(
            resp.status,
            400,
            "body={bad:?} should be rejected with 400, got {}",
            resp.body_text()
        );
        let v: serde_json::Value =
            serde_json::from_slice(&resp.body).expect("400 body must be JSON");
        assert_eq!(
            v.get("ok").and_then(serde_json::Value::as_bool),
            Some(false)
        );
        let err = v
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        assert!(
            err.contains("请求体必须是合法 JSON 对象"),
            "unexpected 400 error text for {bad:?}: {err}"
        );
    }

    let health = http_request(addr, "GET", "/api/health", &[], b"").await;
    assert_eq!(health.status, 200, "server must stay alive after 400s");
    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}

#[tokio::test]
async fn illegal_paths_rejected_404_and_no_file_leak() {
    const SECRET: &str = "TOP-SECRET-DO-NOT-LEAK-7f3a";
    let temp = TempDir::new().expect("tempdir");
    let images_dir = temp.path().join("images");
    fs::create_dir_all(&images_dir).expect("create images dir");
    fs::write(images_dir.join("ok.txt"), b"hello-image-ok").expect("write ok.txt");
    // 与 images_dir 同级的秘密文件，不应通过任何路径穿越被读出。
    fs::write(temp.path().join("secret.txt"), SECRET.as_bytes()).expect("write secret.txt");
    fs::write(temp.path().join("Cargo.toml"), SECRET.as_bytes()).expect("write decoy Cargo.toml");

    let mut cfg = base_config(&temp, free_port());
    cfg.images_dir = Some(images_dir);
    let (addr, shutdown, handle) = start_server(cfg).await;

    let ok = http_request(addr, "GET", "/images/ok.txt", &[], b"").await;
    assert_eq!(ok.status, 200, "body={}", ok.body_text());
    assert_eq!(ok.body_text(), "hello-image-ok");

    let illegal = [
        "/images/..%2fsecret.txt",
        "/images/%2e%2e%2fsecret.txt",
        "/images/%00x",
        "/images/..%5csecret.txt",
        "/../Cargo.toml",
        "/images/./../../etc",
    ];
    for path in illegal {
        let resp = http_request(addr, "GET", path, &[], b"").await;
        assert_ne!(
            resp.status,
            200,
            "illegal path {path} unexpectedly succeeded: {}",
            resp.body_text()
        );
        assert!(
            !resp.body_text().contains(SECRET),
            "illegal path {path} leaked secret file content"
        );
    }

    let health = http_request(addr, "GET", "/api/health", &[], b"").await;
    assert_eq!(health.status, 200);
    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_10x_stress_all_succeed() {
    const CLIENTS: usize = 10;
    const REQUESTS_PER_CLIENT: usize = 10;
    let temp = TempDir::new().expect("tempdir");
    let cfg = base_config(&temp, free_port());
    let (addr, shutdown, handle) = start_server(cfg).await;

    let wall_start = Instant::now();
    let mut clients = Vec::with_capacity(CLIENTS);
    for client_id in 0..CLIENTS {
        clients.push(tokio::spawn(async move {
            let mut latencies_ms = Vec::with_capacity(REQUESTS_PER_CLIENT);
            for i in 0..REQUESTS_PER_CLIENT {
                let path = match (client_id + i) % 3 {
                    0 => "/api/health",
                    1 => "/api/poll",
                    _ => "/api/hello",
                };
                let started = Instant::now();
                let resp = http_request(addr, "GET", path, &[], b"").await;
                latencies_ms.push(started.elapsed().as_secs_f64() * 1000.0);
                assert_eq!(
                    resp.status,
                    200,
                    "client {client_id} req {i} {path} -> {} {}",
                    resp.status,
                    resp.body_text()
                );
                let v: serde_json::Value = serde_json::from_slice(&resp.body)
                    .unwrap_or_else(|e| panic!("client {client_id} req {i} {path}: bad JSON: {e}"));
                assert_eq!(
                    v.get("ok").and_then(serde_json::Value::as_bool),
                    Some(true),
                    "client {client_id} req {i} {path}: {}",
                    resp.body_text()
                );
            }
            latencies_ms
        }));
    }
    let mut latencies_ms: Vec<f64> = Vec::with_capacity(CLIENTS * REQUESTS_PER_CLIENT);
    for client in clients {
        latencies_ms.extend(client.await.expect("stress client task panicked"));
    }
    let wall_ms = wall_start.elapsed().as_secs_f64() * 1000.0;
    let total_requests = CLIENTS * REQUESTS_PER_CLIENT;
    assert_eq!(latencies_ms.len(), total_requests);

    latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let percentile = |sorted: &[f64], q: f64| -> f64 {
        let idx = ((sorted.len() - 1) as f64 * q).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    };
    let total_ms: f64 = latencies_ms.iter().sum();
    let p50 = percentile(&latencies_ms, 0.50);
    let p95 = percentile(&latencies_ms, 0.95);
    let p99 = percentile(&latencies_ms, 0.99);
    let max = *latencies_ms.last().expect("non-empty latencies");
    eprintln!(
        "[stress] ok={total_requests}/{total_requests} failed=0 total_ms={total_ms:.2} wall_ms={wall_ms:.2} p50_ms={p50:.2} p95_ms={p95:.2} p99_ms={p99:.2} max_ms={max:.2}"
    );

    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graceful_shutdown_drains_and_closes_sse() {
    let temp = TempDir::new().expect("tempdir");
    // db_path=None：匿名 view 被允许，因此可以直接建立 /api/events 的 SSE 连接。
    let cfg = base_config(&temp, free_port());
    let (addr, shutdown, mut handle) = start_server(cfg).await;

    let mut stream = TcpStream::connect(addr).await.expect("connect SSE");
    stream.set_nodelay(true).expect("set_nodelay");
    let request =
        format!("GET /api/events HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write SSE request");

    // 读到首个 `: connected` 事件，确认 SSE 已经真正建立。
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let connect_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if find_subslice(&buf, b": connected").is_some() {
            break;
        }
        let remaining = connect_deadline
            .checked_duration_since(Instant::now())
            .expect("SSE stream did not emit ': connected' within 10s");
        let n = tokio::time::timeout(remaining, stream.read(&mut chunk))
            .await
            .expect("timed out waiting for ': connected'")
            .expect("read SSE");
        assert!(n > 0, "SSE stream closed before ': connected'");
        buf.extend_from_slice(&chunk[..n]);
    }
    assert!(
        buf.starts_with(b"HTTP/1.1 200"),
        "unexpected SSE response head: {}",
        String::from_utf8_lossy(&buf[..buf.len().min(160)])
    );
    let head_text =
        String::from_utf8_lossy(&buf[..find_subslice(&buf, b"\r\n\r\n").unwrap_or(buf.len())])
            .to_ascii_lowercase();
    assert!(
        head_text.contains("text/event-stream"),
        "missing SSE content-type: {head_text}"
    );

    // 触发优雅退出。
    let shutdown_sent = Instant::now();
    let _ = shutdown.send(());

    // (a) SSE 流在限定时间内到达 EOF（服务器正常结束响应体并关闭连接，而不是挂起或被强砍）。
    let eof_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = eof_deadline
            .checked_duration_since(Instant::now())
            .expect("SSE stream did not reach EOF within 10s after shutdown");
        match tokio::time::timeout(remaining, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(_)) => continue,
            Ok(Err(e)) => panic!("SSE read error while waiting for EOF: {e}"),
            Err(_) => panic!("timed out waiting for SSE EOF after shutdown"),
        }
    }
    let eof_ms = shutdown_sent.elapsed().as_secs_f64() * 1000.0;

    // (b) run_web_with_shutdown 正常返回 0。
    let code = match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut handle).await {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => panic!("server task failed: {e:?}"),
        Err(_) => {
            handle.abort();
            panic!("server did not exit within {SHUTDOWN_TIMEOUT:?} after SSE EOF");
        }
    };
    assert_eq!(code, 0, "graceful shutdown must return exit code 0");
    eprintln!(
        "[sse-shutdown] eof_after_shutdown_ms={eof_ms:.2} total_shutdown_ms={:.2}",
        shutdown_sent.elapsed().as_secs_f64() * 1000.0
    );

    // (c) 返回之后端口不再接受新连接。
    let connect_attempt =
        tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr)).await;
    assert!(
        matches!(connect_attempt, Ok(Err(_))),
        "port {addr} must refuse new connections after shutdown, got: {connect_attempt:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graceful_shutdown_loses_no_committed_data() {
    let temp = TempDir::new().expect("tempdir");
    let db_path = temp.path().join("warno_web.db");
    create_user_db(&db_path);

    let login_body =
        serde_json::json!({ "username": TEST_USER, "password": TEST_PASSWORD }).to_string();

    // 第一个实例：登录并提交一条会话记录。
    let mut cfg1 = base_config(&temp, free_port());
    cfg1.db_path = Some(db_path.clone());
    let (addr1, shutdown1, handle1) = start_server(cfg1).await;

    let login1 = post_json(addr1, "/api/auth/login", &login_body).await;
    assert_eq!(
        login1.status,
        200,
        "login #1 failed: {}",
        login1.body_text()
    );
    let login1_json: serde_json::Value =
        serde_json::from_slice(&login1.body).expect("login #1 body must be JSON");
    assert_eq!(
        login1_json.get("ok").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let set_cookie = login1
        .header("set-cookie")
        .expect("login must return a Set-Cookie header")
        .to_string();
    assert!(
        set_cookie.starts_with("warno_sid="),
        "unexpected Set-Cookie: {set_cookie}"
    );
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    assert!(cookie_pair.len() > "warno_sid=".len());

    // 优雅退出第一个实例。
    assert_eq!(shutdown_and_join(shutdown1, handle1).await, 0);

    // 第二个实例：同一数据库文件，新端口。
    let mut cfg2 = base_config(&temp, free_port());
    cfg2.db_path = Some(db_path.clone());
    let (addr2, shutdown2, handle2) = start_server(cfg2).await;

    // 旧会话仍然有效（sessions 行在优雅退出后保留）。
    let me = http_request(
        addr2,
        "GET",
        "/api/auth/me",
        &[("Cookie", cookie_pair.as_str())],
        b"",
    )
    .await;
    assert_eq!(me.status, 200, "/api/auth/me failed: {}", me.body_text());
    let me_json: serde_json::Value =
        serde_json::from_slice(&me.body).expect("/api/auth/me body must be JSON");
    assert_eq!(
        me_json
            .get("auth_enabled")
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "auth must be enabled: {}",
        me.body_text()
    );
    assert_eq!(
        me_json
            .pointer("/user/username")
            .and_then(serde_json::Value::as_str),
        Some(TEST_USER),
        "session user missing after restart: {}",
        me.body_text()
    );

    // 同一密码仍可再次登录（users 行完整）。
    let login2 = post_json(addr2, "/api/auth/login", &login_body).await;
    assert_eq!(
        login2.status,
        200,
        "login #2 failed: {}",
        login2.body_text()
    );
    let login2_json: serde_json::Value =
        serde_json::from_slice(&login2.body).expect("login #2 body must be JSON");
    assert_eq!(
        login2_json.get("ok").and_then(serde_json::Value::as_bool),
        Some(true)
    );

    assert_eq!(shutdown_and_join(shutdown2, handle2).await, 0);
}

#[tokio::test]
async fn unwritable_db_dir_fails_cleanly_no_panic() {
    let temp = TempDir::new().expect("tempdir");
    // afile 是普通文件，afile/db.sqlite 的父路径不是目录 → 建库必然失败。
    let blocker = temp.path().join("afile");
    fs::write(&blocker, b"i am a regular file, not a directory").expect("write blocker file");
    let mut cfg = base_config(&temp, free_port());
    cfg.db_path = Some(blocker.join("db.sqlite"));

    let started = Instant::now();
    let code = tokio::time::timeout(
        Duration::from_secs(5),
        run_web_with_shutdown(cfg, std::future::pending::<()>()),
    )
    .await
    .expect("unwritable db path must fail fast, not hang");
    assert_eq!(code, 2, "unusable db path must exit with code 2");
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// 撤销数据库文件的只读属性。
///
/// Windows 上只读位就是 FILE_ATTRIBUTE_READONLY，`set_readonly(false)` 正好清掉它；
/// Unix 上改用 PermissionsExt 只补回属主写位，避免 `set_readonly(false)` 把文件变成全局可写
/// （clippy::permissions_set_readonly_false）。
fn restore_writable(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(perms.mode() | 0o200);
        }
        #[cfg(windows)]
        #[allow(clippy::permissions_set_readonly_false)]
        {
            perms.set_readonly(false);
        }
        let _ = fs::set_permissions(path, perms);
    }
}

/// 测试结束（包括断言失败展开时）把数据库文件恢复为可写，保证 TempDir 能正常清理。
struct RestoreWritable {
    path: PathBuf,
}

impl Drop for RestoreWritable {
    fn drop(&mut self) {
        restore_writable(&self.path);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readonly_db_write_failure_no_crash() {
    let temp = TempDir::new().expect("tempdir");
    let db_path = temp.path().join("warno_web.db");
    create_user_db(&db_path);

    // 把数据库文件设为只读，模拟写盘失败。
    let mut perms = fs::metadata(&db_path).expect("metadata db").permissions();
    perms.set_readonly(true);
    fs::set_permissions(&db_path, perms).expect("set db file readonly");
    let _restore = RestoreWritable {
        path: db_path.clone(),
    };

    let mut cfg = base_config(&temp, free_port());
    cfg.db_path = Some(db_path.clone());
    let (addr, shutdown, handle) = start_server(cfg).await;

    // Windows 实测（SQLite WAL 模式，文件带 FILE_ATTRIBUTE_READONLY）：
    // 只读属性的 .db 文件仍能被 SQLite 打开——AuthDB::open 成功、/api/health 200、auth=true；
    // 写失败发生在登录请求里：authenticate 的 last_login_at UPDATE 错误被忽略，接着
    // create_session 的 INSERT INTO sessions 失败，handler 返回 500 + JSON
    // {"ok":false,"error":"创建会话失败"}。服务不崩溃、不挂起，随后 /api/health 仍是 200。
    let body = serde_json::json!({ "username": TEST_USER, "password": TEST_PASSWORD }).to_string();
    let login = post_json(addr, "/api/auth/login", &body).await;
    assert!(
        (400..=599).contains(&login.status),
        "readonly db login must fail with 4xx/5xx, got {} body={}",
        login.status,
        login.body_text()
    );
    let login_json: serde_json::Value =
        serde_json::from_slice(&login.body).expect("readonly db login error must be JSON");
    assert_eq!(
        login_json.get("ok").and_then(serde_json::Value::as_bool),
        Some(false),
        "body={}",
        login.body_text()
    );
    assert!(
        login_json
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|e| !e.is_empty()),
        "JSON error message missing: {}",
        login.body_text()
    );

    let health = http_request(addr, "GET", "/api/health", &[], b"").await;
    assert_eq!(
        health.status, 200,
        "server must stay alive after a db write failure"
    );
    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}

// ---------------------------------------------------------------------------
// 请求体整体读超时 → 408 JSON，且不阻塞其他正常请求
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_body_read_returns_408_and_does_not_block_other_requests() {
    let temp = TempDir::new().expect("tempdir");
    let cfg = base_config(&temp, free_port());
    // 注入短超时加速测试：普通接口 400ms，16MB 上传接口（/api/admin/data-sync）1000ms。
    let body_timeout = Duration::from_millis(400);
    let upload_timeout = Duration::from_millis(1000);
    let (addr, shutdown, handle) =
        start_server_with_body_timeouts(cfg, body_timeout, upload_timeout).await;

    // 1) 慢速普通 POST：声明 Content-Length=100000，只发一部分 JSON 后挂起不发完。
    let head = format!(
        "POST /api/auth/login HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: 100000\r\nConnection: keep-alive\r\n\r\n{{\"username\":\"{TEST_USER}\",\"password\":\"partial"
    );
    let started = Instant::now();
    let slow = tokio::spawn(stalled_body_exchange(addr, head, Duration::from_secs(6)));

    // 2) 慢请求占坑期间，正常请求必须立刻得到 200，不被慢 body 阻塞。
    tokio::time::sleep(Duration::from_millis(80)).await;
    let normal_started = Instant::now();
    let health = http_request(addr, "GET", "/api/health", &[], b"").await;
    let normal_elapsed = normal_started.elapsed();
    assert_eq!(
        health.status,
        200,
        "慢请求期间 /api/health 应为 200: {}",
        health.body_text()
    );
    assert!(
        normal_elapsed < Duration::from_millis(250),
        "正常请求不应被慢请求体阻塞（应远小于 400ms 超时窗口），实际 {normal_elapsed:?}"
    );

    // 3) 慢请求在超时窗口附近返回 408 JSON {"ok":false,"error":"请求体读取超时"}。
    let slow = tokio::time::timeout(Duration::from_secs(8), slow)
        .await
        .expect("慢请求任务应在 8s 内结束")
        .expect("慢请求任务不应 panic");
    let slow_elapsed = started.elapsed();
    assert_eq!(
        slow.status,
        408,
        "慢速请求体应返回 408，实际 {}: {}",
        slow.status,
        slow.body_text()
    );
    assert!(
        slow.header("content-type")
            .unwrap_or("")
            .contains("application/json"),
        "408 应为 JSON Content-Type，实际 {:?}",
        slow.header("content-type")
    );
    let body: serde_json::Value =
        serde_json::from_slice(&slow.body).expect("408 响应体应为合法 JSON");
    assert_eq!(
        body["ok"],
        serde_json::json!(false),
        "408 响应应为 ok:false: {body}"
    );
    assert_eq!(
        body["error"],
        serde_json::json!("请求体读取超时"),
        "408 错误文本不符: {body}"
    );
    assert!(
        slow_elapsed >= Duration::from_millis(380),
        "408 不应早于 400ms 超时窗口返回，实际 {slow_elapsed:?}"
    );
    assert!(
        slow_elapsed < Duration::from_secs(3),
        "408 应在超时窗口附近返回，实际 {slow_elapsed:?}"
    );
    println!(
        "普通接口慢速请求体 {slow_elapsed:?} 后返回 408: {body}；期间 /api/health 用时 {normal_elapsed:?}"
    );

    // 4) 16MB 上传接口 /api/admin/data-sync（含 action=upload）走独立的 60s 档超时（测试注入 1000ms）：
    //    同样卡住 body，应在 upload 窗口返回 408，而不是普通接口的 400ms。
    let upload_head = format!(
        "POST /api/admin/data-sync HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: 5000000\r\nConnection: keep-alive\r\n\r\n{{\"action\":\"upload\",\"tx_id\":\"t1\",\"files\":["
    );
    let upload_started = Instant::now();
    let upload = tokio::time::timeout(
        Duration::from_secs(8),
        stalled_body_exchange(addr, upload_head, Duration::from_secs(6)),
    )
    .await
    .expect("上传接口慢请求应在 8s 内结束");
    let upload_elapsed = upload_started.elapsed();
    assert_eq!(
        upload.status,
        408,
        "data-sync 慢速请求体应返回 408，实际 {}: {}",
        upload.status,
        upload.body_text()
    );
    let upload_body: serde_json::Value =
        serde_json::from_slice(&upload.body).expect("408 响应体应为合法 JSON");
    assert_eq!(
        upload_body["ok"],
        serde_json::json!(false),
        "408 响应应为 ok:false: {upload_body}"
    );
    assert_eq!(
        upload_body["error"],
        serde_json::json!("请求体读取超时"),
        "408 错误文本不符: {upload_body}"
    );
    assert!(
        upload_elapsed >= Duration::from_millis(950),
        "上传接口应使用独立的更长超时（注入 1000ms，而不是普通接口 400ms），实际 {upload_elapsed:?}"
    );
    assert!(
        upload_elapsed < Duration::from_secs(4),
        "上传接口 408 应在超时窗口附近返回，实际 {upload_elapsed:?}"
    );
    println!(
        "上传接口（/api/admin/data-sync）慢速请求体 {upload_elapsed:?} 后返回 408: {upload_body}"
    );

    // 5) 408 之后服务仍健康且能正常优雅退出。
    let health2 = http_request(addr, "GET", "/api/health", &[], b"").await;
    assert_eq!(health2.status, 200);
    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}

#[tokio::test]
async fn request_id_header_and_observability_auth_isolation() {
    let temp = TempDir::new().expect("tempdir");
    let mut cfg = base_config(&temp, free_port());
    cfg.db_path = Some(temp.path().join("warno_web.db"));
    let (addr, shutdown, handle) = start_server(cfg).await;

    let health = http_request(addr, "GET", "/api/health", &[], b"").await;
    assert_eq!(health.status, 200);
    let req_id = health
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("x-request-id"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    assert!(!req_id.is_empty(), "/api/health 必须返回 X-Request-Id");
    let hbody: serde_json::Value = serde_json::from_slice(&health.body).expect("health json");
    assert!(
        hbody.get("observability").is_none() && hbody.get("p95_ms").is_none(),
        "/api/health 不得暴露内部延迟指标: {hbody}"
    );

    let obs_unauth = http_request(addr, "GET", "/api/admin/observability", &[], b"").await;
    assert_eq!(obs_unauth.status, 401, "未登录访问观测接口必须返回 401");
    let req_id2 = obs_unauth
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("x-request-id"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    assert!(!req_id2.is_empty() && req_id2 != req_id);

    assert_eq!(shutdown_and_join(shutdown, handle).await, 0);
}
