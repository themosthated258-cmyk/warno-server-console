//! warno-web 远端依赖故障注入集成测试。
//!
//! 全部依赖都是测试进程内 127.0.0.1 上的本地 mock TCP 节点，不访问外网、不依赖真实 agent：
//! - 节点接受连接但永不响应 → AgentClient 超时 Err（传输错误自动重试 0..2 共两轮）
//! - 节点返回 HTTP 500 JSON → 立即 Err（status=Some(500)，message 取 error 字段）
//! - 节点慢响应超过客户端超时 → 超时 Err
//! - 节点先不可达、恢复后同一客户端自愈（无中毒的连接池复用）
//! - fetch_url_bytes 超时 / HTTP 500 / 响应体超过 max_bytes 上限（声明长度与流式两种）
//! - 真实 warno-web 服务在远端 agent 故障时把依赖错误暴露为 JSON 错误响应（传输类故障为 502，
//!   上游节点 5xx 统一映射为 502 Bad Gateway 并保留节点错误详情），
//!   /api/health 仍 200，依赖恢复后房间接口自动回到 200。

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use warno_web::agent_client::{AgentClient, fetch_url_bytes};
use warno_web::{WebConfig, run_web_with_shutdown};

// ---------------------------------------------------------------------------
// 本地 mock TCP 节点
// ---------------------------------------------------------------------------

/// mock 节点对一条已读完请求头的连接要做的动作。
enum MockAction {
    /// 接受连接并读走请求，但永不写响应（模拟节点卡死）。
    NeverReply,
    /// 直接关闭连接不返回任何字节（模拟链路中断）。
    DropConnection,
    /// 延迟后写出预构造的原始 HTTP 响应字节。
    Respond { delay: Duration, bytes: Vec<u8> },
}

impl MockAction {
    fn reply(bytes: Vec<u8>) -> Self {
        Self::Respond {
            delay: Duration::ZERO,
            bytes,
        }
    }

    fn reply_after(delay: Duration, bytes: Vec<u8>) -> Self {
        Self::Respond { delay, bytes }
    }
}

/// 拼装一条原始 HTTP/1.1 响应；始终带 Connection: close（避免被连接池复用），
/// 非 304 状态自动补 Content-Length。
fn raw_http_response(status_line: &str, extra_headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {status_line}\r\nConnection: close\r\n");
    for (name, value) in extra_headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    if !status_line.starts_with("304") {
        head.push_str("Content-Length: ");
        head.push_str(&body.len().to_string());
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

fn json_response(status_line: &str, body: &Value) -> Vec<u8> {
    let encoded = serde_json::to_vec(body).expect("序列化 mock JSON 响应");
    raw_http_response(
        status_line,
        &[("Content-Type", "application/json")],
        &encoded,
    )
}

/// 读取到请求头结束（CRLF CRLF）为止，返回请求头文本。
async fn read_request_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            return Some(String::from_utf8_lossy(&buf[..pos + 4]).into_owned());
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }
}

fn request_target(head: &str) -> &str {
    head.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("")
}

/// 在给定监听器上启动 mock 节点：每条连接读请求头后按 script 动作执行。
fn spawn_mock<F>(listener: TcpListener, script: F) -> tokio::task::JoinHandle<()>
where
    F: Fn(&str) -> MockAction + Send + Sync + 'static,
{
    let script = Arc::new(script);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _peer)) = listener.accept().await else {
                break;
            };
            let script = script.clone();
            tokio::spawn(async move {
                let Some(head) = read_request_head(&mut stream).await else {
                    return;
                };
                match script(&head) {
                    MockAction::DropConnection => drop(stream),
                    MockAction::NeverReply => {
                        // 保持连接但绝不写响应，直到对端放弃关闭或任务被中止。
                        let mut buf = [0u8; 256];
                        loop {
                            match stream.read(&mut buf).await {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {}
                            }
                        }
                    }
                    MockAction::Respond { delay, bytes } => {
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        let _ = stream.write_all(&bytes).await;
                        let _ = stream.shutdown().await;
                    }
                }
            });
        }
    })
}

async fn start_scripted_mock<F>(script: F) -> (SocketAddr, tokio::task::JoinHandle<()>)
where
    F: Fn(&str) -> MockAction + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定 mock 端口");
    let addr = listener.local_addr().expect("读取 mock 本地地址");
    let handle = spawn_mock(listener, script);
    (addr, handle)
}

fn base_url(addr: SocketAddr) -> String {
    format!("http://{addr}")
}

// ---------------------------------------------------------------------------
// 1. AgentClient：永不响应 → 超时
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_timeout_when_server_never_replies() {
    let (addr, mock) = start_scripted_mock(|_| MockAction::NeverReply).await;
    let client = AgentClient::new(&base_url(addr), "tok", "", 1).expect("构造 AgentClient");

    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(6), client.health()).await;
    let elapsed = started.elapsed();
    mock.abort();

    let err = match result {
        Ok(Ok(value)) => panic!("永不响应的节点不应返回成功: {value}"),
        Ok(Err(err)) => err,
        Err(_) => panic!("health() 在 6s 内没有返回（超时保护失效）"),
    };
    assert!(
        elapsed <= Duration::from_secs(6),
        "超时 Err 应在 6s 内返回，实际 {elapsed:?}"
    );
    assert!(
        err.status.is_none(),
        "传输层超时不应携带 HTTP 状态码: status={:?} message={}",
        err.status,
        err.message
    );
    assert!(
        err.message.contains("超时"),
        "超时 Err 的错误文本应包含 超时，实际: {}",
        err.message
    );
    println!(
        "never-reply health() 在 {elapsed:?} 后返回 Err: {}",
        err.message
    );
}

// ---------------------------------------------------------------------------
// 2. AgentClient：HTTP 500 立即透出状态与 message
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_http_500_surfaces_status() {
    let bytes = json_response("500 Internal Server Error", &json!({"error": "boom"}));
    let (addr, mock) = start_scripted_mock(move |_| MockAction::reply(bytes.clone())).await;
    let client = AgentClient::new(&base_url(addr), "tok", "", 1).expect("构造 AgentClient");

    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(6), client.health()).await;
    let elapsed = started.elapsed();
    mock.abort();

    let err = match result {
        Ok(Ok(value)) => panic!("HTTP 500 不应被当作成功: {value}"),
        Ok(Err(err)) => err,
        Err(_) => panic!("HTTP 500 响应应在 6s 内返回 Err"),
    };
    assert_eq!(
        err.status,
        Some(500),
        "AgentError.status 应保留上游状态码: {err:?}"
    );
    assert!(
        err.message.contains("boom"),
        "message 应包含上游 JSON 的 error 文本，实际: {}",
        err.message
    );
    assert_eq!(
        err.data
            .as_ref()
            .and_then(|d| d.get("error"))
            .and_then(Value::as_str),
        Some("boom"),
        "data 应保留上游 JSON 响应体"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "HTTP 错误不应触发传输重试，实际耗时 {elapsed:?}"
    );
    println!(
        "HTTP 500 在 {elapsed:?} 后返回 Err(status={:?}, message={})",
        err.status, err.message
    );
}

// ---------------------------------------------------------------------------
// 3. AgentClient：慢响应超过客户端超时
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_slow_response_times_out() {
    let bytes = json_response("200 OK", &json!({"ok": true}));
    let (addr, mock) = start_scripted_mock(move |_| {
        MockAction::reply_after(Duration::from_secs(3), bytes.clone())
    })
    .await;
    let client = AgentClient::new(&base_url(addr), "tok", "", 1).expect("构造 AgentClient");

    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(6), client.get_json("/health")).await;
    let elapsed = started.elapsed();
    mock.abort();

    let err = match result {
        Ok(Ok(value)) => panic!("3s 慢响应不应在客户端 1s 超时下成功: {value}"),
        Ok(Err(err)) => err,
        Err(_) => panic!("慢响应场景 get_json 在 6s 内未返回"),
    };
    assert!(
        elapsed < Duration::from_secs(6),
        "慢响应 Err 应在 6s 内返回，实际 {elapsed:?}"
    );
    assert!(
        err.status.is_none(),
        "超时不应携带 HTTP 状态码: status={:?} message={}",
        err.status,
        err.message
    );
    assert!(
        err.message.contains("超时"),
        "慢响应超时错误应包含 超时，实际: {}",
        err.message
    );
    println!("3s 慢响应在 {elapsed:?} 后返回 Err: {}", err.message);
}

// ---------------------------------------------------------------------------
// 4. AgentClient：节点先不可达，恢复后同一客户端自愈
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_network_down_then_recovers() {
    // 先在 127.0.0.1 上占一个空闲端口再释放，保证后续能重新绑定同一端口。
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("占用探测端口");
        probe.local_addr().expect("读取探测端口地址").port()
    };
    let client = AgentClient::new(&format!("http://127.0.0.1:{port}"), "tok", "", 2)
        .expect("构造 AgentClient");

    let down = tokio::time::timeout(Duration::from_secs(10), client.health())
        .await
        .expect("无监听端口时 health() 应在 10s 内返回")
        .expect_err("端口无人监听时 health() 必须返回 Err");
    assert!(
        down.status.is_none(),
        "断网错误不应带 HTTP 状态码: status={:?} message={}",
        down.status,
        down.message
    );
    assert!(
        down.message.contains("连接") || down.message.contains("超时"),
        "断网错误应说明连接失败/连接超时，实际: {}",
        down.message
    );
    println!("依赖不可达时 health() 返回 Err: {}", down.message);

    // 依赖恢复：同一端口起一个健康 mock 节点。
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("恢复阶段应能重新绑定原端口");
    let bytes = json_response("200 OK", &json!({"ok": true}));
    let mock = spawn_mock(listener, move |_| MockAction::reply(bytes.clone()));

    let started = Instant::now();
    let mut recovered = false;
    while started.elapsed() < Duration::from_secs(5) {
        if let Ok(Ok(value)) =
            tokio::time::timeout(Duration::from_millis(500), client.health()).await
        {
            assert_eq!(
                value.get("ok").and_then(Value::as_bool),
                Some(true),
                "恢复后响应异常: {value}"
            );
            recovered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    mock.abort();
    assert!(recovered, "节点恢复后同一 AgentClient 应在 5s 内自愈");
    println!("依赖恢复后同一客户端在 {:?} 内自愈", started.elapsed());
}

// ---------------------------------------------------------------------------
// 5. fetch_url_bytes：超时 / HTTP 500 / 响应体超过 max_bytes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fetch_url_bytes_timeout_500_and_oversize() {
    // (a) 节点永不响应 → 超时 Err（fetch_url_bytes 最短超时为 2s）。
    let (addr, mock) = start_scripted_mock(|_| MockAction::NeverReply).await;
    let url = format!("http://{addr}/data.json");
    let started = Instant::now();
    let res = tokio::time::timeout(Duration::from_secs(4), fetch_url_bytes(&url, 1, 1024)).await;
    let elapsed = started.elapsed();
    mock.abort();
    let err = match res {
        Ok(Ok(bytes)) => panic!("永不响应的节点不应下载成功: {} 字节", bytes.len()),
        Ok(Err(err)) => err,
        Err(_) => panic!("fetch_url_bytes 超时场景在 4s 内未返回"),
    };
    assert!(
        elapsed <= Duration::from_secs(4),
        "超时应 <=4s 返回，实际 {elapsed:?}"
    );
    assert!(err.contains("超时"), "超时错误文本应包含 超时，实际: {err}");
    println!("fetch_url_bytes 永不响应在 {elapsed:?} 后返回 Err: {err}");

    // (b) HTTP 500 → 错误包含 "HTTP 500"。
    let bytes = json_response("500 Internal Server Error", &json!({"error": "boom"}));
    let (addr, mock) = start_scripted_mock(move |_| MockAction::reply(bytes.clone())).await;
    let url = format!("http://{addr}/data.json");
    let err = tokio::time::timeout(Duration::from_secs(4), fetch_url_bytes(&url, 2, 1024))
        .await
        .expect("HTTP 500 应在 4s 内返回")
        .expect_err("HTTP 500 必须返回 Err");
    mock.abort();
    assert!(err.contains("HTTP 500"), "错误应包含 HTTP 500，实际: {err}");
    println!("fetch_url_bytes HTTP 500 返回 Err: {err}");

    // (c1) 声明 Content-Length 的响应体 4096 > max_bytes 1024 → 超过上限。
    let big = vec![b'x'; 4096];
    let bytes = raw_http_response("200 OK", &[("Content-Type", "application/json")], &big);
    let (addr, mock) = start_scripted_mock(move |_| MockAction::reply(bytes.clone())).await;
    let url = format!("http://{addr}/big.json");
    let err = tokio::time::timeout(Duration::from_secs(4), fetch_url_bytes(&url, 2, 1024))
        .await
        .expect("超限响应应在 4s 内返回")
        .expect_err("响应体超过 max_bytes 必须返回 Err");
    mock.abort();
    assert!(err.contains("超过上限"), "错误应包含 超过上限，实际: {err}");
    println!("fetch_url_bytes 声明长度超限返回 Err: {err}");

    // (c2) 无 Content-Length、由连接关闭界定响应体的流式超限（4096 > 1024）。
    let mut streaming =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
            .to_vec();
    streaming.extend_from_slice(&big);
    let (addr, mock) = start_scripted_mock(move |_| MockAction::reply(streaming.clone())).await;
    let url = format!("http://{addr}/stream.bin");
    let err = tokio::time::timeout(Duration::from_secs(4), fetch_url_bytes(&url, 2, 1024))
        .await
        .expect("流式超限响应应在 4s 内返回")
        .expect_err("流式响应体超过 max_bytes 必须返回 Err");
    mock.abort();
    assert!(err.contains("超过上限"), "错误应包含 超过上限，实际: {err}");
    println!("fetch_url_bytes 流式超限返回 Err: {err}");
}

// ---------------------------------------------------------------------------
// 6. 真实 warno-web 服务：远端依赖故障暴露为 JSON 错误响应并自动恢复
// ---------------------------------------------------------------------------

const MODE_OK_ENABLED: u8 = 0;
const MODE_DROP: u8 = 1;
const MODE_HTTP_500: u8 = 2;
const MODE_NEVER_REPLY: u8 = 3;
const MODE_OK_RECOVERED: u8 = 4;

fn states_snapshot_200() -> Vec<u8> {
    let body = serde_json::to_vec(&json!({
        "ok": true,
        "agent_version": "0.2.4",
        "rev": 1,
        "containers": { "warno-1": { "container": "warno-1" } },
        "deckguard": { "ok": true, "config": {} }
    }))
    .expect("序列化 /states 响应");
    raw_http_response(
        "200 OK",
        &[
            ("Content-Type", "application/json"),
            ("ETag", "\"1\""),
            ("X-Agent-Rev", "1"),
        ],
        &body,
    )
}

fn states_not_modified_304() -> Vec<u8> {
    raw_http_response(
        "304 Not Modified",
        &[("ETag", "\"1\""), ("X-Agent-Rev", "1")],
        &[],
    )
}

/// web 视角下的 mock agent：/states 支持首轮快照与后续长轮询 304；/deckguard 按 mode 故障切换。
fn spawn_web_mock_agent(listener: TcpListener, mode: Arc<AtomicU8>) -> tokio::task::JoinHandle<()> {
    spawn_mock(listener, move |head| {
        let target = request_target(head);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        match path {
            "/states" => {
                let since = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("since_rev="))
                    .and_then(|v| v.parse::<u64>().ok());
                if since.is_some() {
                    // 长轮询：短暂挂起后回 304（与已持有 rev 相同），避免 web 轮询器立即重试造成忙循环。
                    MockAction::reply_after(Duration::from_millis(300), states_not_modified_304())
                } else {
                    MockAction::reply(states_snapshot_200())
                }
            }
            "/deckguard" => match mode.load(Ordering::SeqCst) {
                MODE_OK_ENABLED => MockAction::reply(json_response(
                    "200 OK",
                    &json!({"ok": true, "config": {"warno-1": {"enabled": true, "banned": []}}}),
                )),
                MODE_OK_RECOVERED => MockAction::reply(json_response(
                    "200 OK",
                    &json!({"ok": true, "config": {"warno-1": {"enabled": false, "banned": ["76561198000000000"]}}}),
                )),
                MODE_HTTP_500 => MockAction::reply(json_response(
                    "500 Internal Server Error",
                    &json!({"ok": false, "error": "boom"}),
                )),
                MODE_DROP => MockAction::DropConnection,
                _ => MockAction::NeverReply,
            },
            _ => MockAction::reply(json_response(
                "404 Not Found",
                &json!({"ok": false, "error": "mock agent: 未实现的路径"}),
            )),
        }
    })
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "响应体不是合法 JSON: {e}; status={}; body={}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

fn decode_chunked(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "chunked 响应缺少长度行".to_string())?;
        let size_text = std::str::from_utf8(&rest[..line_end])
            .map_err(|e| format!("chunked 长度行不是 UTF-8: {e}"))?
            .trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|e| format!("chunked 长度非法 ({size_text}): {e}"))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            break;
        }
        if rest.len() < size + 2 {
            return Err("chunked 响应体不完整".to_string());
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
    Ok(out)
}

fn parse_response(buf: &[u8]) -> Result<HttpResponse, String> {
    let head_end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "响应缺少头部终止符".to_string())?;
    let head =
        std::str::from_utf8(&buf[..head_end]).map_err(|e| format!("响应头不是 UTF-8: {e}"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| "响应缺少状态行".to_string())?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("状态行缺少状态码: {status_line}"))?
        .parse()
        .map_err(|e| format!("状态码非法 ({status_line}): {e}"))?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect();
    let mut body = buf[head_end + 4..].to_vec();
    if status == 204 || status == 304 || (100..200).contains(&status) {
        body.clear();
    } else if headers
        .iter()
        .any(|(k, v)| k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked"))
    {
        body = decode_chunked(&body)?;
    } else if let Some(cl) = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
    {
        if body.len() < cl {
            return Err(format!(
                "响应体不完整：Content-Length={cl}，实际仅 {} 字节",
                body.len()
            ));
        }
        body.truncate(cl);
    }
    Ok(HttpResponse { status, body })
}

/// 发一条原始 GET 请求（Connection: close，读完整个响应）。
async fn web_get(addr: SocketAddr, path: &str) -> Result<HttpResponse, String> {
    let fut = async {
        let mut stream = TcpStream::connect(addr)
            .await
            .map_err(|e| format!("连接 {addr} 失败: {e}"))?;
        let _ = stream.set_nodelay(true);
        let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("发送请求失败: {e}"))?;
        let mut buf = Vec::new();
        stream
            .read_to_end(&mut buf)
            .await
            .map_err(|e| format!("读取响应失败: {e}"))?;
        parse_response(&buf)
    };
    tokio::time::timeout(Duration::from_secs(30), fut)
        .await
        .map_err(|_| format!("GET {path} 在 30s 内未返回"))?
}

async fn poll_web_health(
    addr: SocketAddr,
    web: &tokio::task::JoinHandle<i32>,
    budget: Duration,
) -> HttpResponse {
    let started = Instant::now();
    let mut last = String::from("尚未请求");
    loop {
        assert!(
            !web.is_finished(),
            "warno-web 服务在就绪前退出，最后结果: {last}"
        );
        match web_get(addr, "/api/health").await {
            Ok(resp) if resp.status == 200 => return resp,
            Ok(resp) => last = format!("HTTP {}", resp.status),
            Err(e) => last = e,
        }
        assert!(
            started.elapsed() < budget,
            "warno-web 在 {budget:?} 内未就绪，最后结果: {last}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 轮询房间接口直到状态码与 JSON 断言都满足（用于等待站点轮询器发现房间 / 依赖恢复）。
async fn wait_for_guard(
    addr: SocketAddr,
    web: &tokio::task::JoinHandle<i32>,
    path: &str,
    expected_status: u16,
    mut accept: impl FnMut(&Value) -> bool,
    budget: Duration,
) -> (HttpResponse, Value) {
    let started = Instant::now();
    let mut last = String::from("尚未请求");
    loop {
        assert!(
            !web.is_finished(),
            "warno-web 服务在等待 {path} 期间退出，最后结果: {last}"
        );
        match web_get(addr, path).await {
            Ok(resp) => {
                let text = String::from_utf8_lossy(&resp.body).into_owned();
                if resp.status == expected_status {
                    match serde_json::from_str::<Value>(&text) {
                        Ok(value) if accept(&value) => return (resp, value),
                        Ok(value) => last = format!("HTTP {} body={value}", resp.status),
                        Err(e) => last = format!("HTTP {} 非 JSON ({e}) body={text}", resp.status),
                    }
                } else {
                    last = format!("HTTP {} body={text}", resp.status);
                }
            }
            Err(e) => last = e,
        }
        assert!(
            started.elapsed() < budget,
            "等待 {path} 达到期望状态超时（{budget:?}），最后结果: {last}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn web_api_reports_dependency_faults_as_502_and_recovers() {
    let dir = tempfile::tempdir().expect("创建临时目录");

    // mock agent（房间依赖）。
    let mock_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定 mock agent 端口");
    let mock_addr = mock_listener.local_addr().expect("读取 mock agent 地址");
    let mode = Arc::new(AtomicU8::new(MODE_OK_ENABLED));
    let mock = spawn_web_mock_agent(mock_listener, Arc::clone(&mode));

    // 临时 config.json：一个分组、一台站点 node-a，agent_url 指向 mock。
    let cfg_path = dir.path().join("config.json");
    let config = json!({
        "groups": [{
            "name": "测试组",
            "servers": [{
                "name": "node-a",
                "agent_url": format!("http://{mock_addr}"),
                "agent_token": "tok",
                "agent_fingerprint": ""
            }]
        }]
    });
    std::fs::write(
        &cfg_path,
        serde_json::to_vec_pretty(&config).expect("序列化测试配置"),
    )
    .expect("写入临时 config.json");

    let data_root = dir.path().join("data_root");
    std::fs::create_dir_all(&data_root).expect("创建临时 data_root");

    let web_port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("探测 web 空闲端口");
        probe.local_addr().expect("读取 web 探测端口").port()
    };
    let web_addr: SocketAddr = format!("127.0.0.1:{web_port}")
        .parse()
        .expect("解析 web 地址");

    let cfg = WebConfig {
        config_path: cfg_path,
        bind: "127.0.0.1".to_string(),
        port: web_port,
        interval: 0.2,
        demo: false,
        db_path: None,
        secure_cookie: false,
        trust_proxy: String::new(),
        image_base_url: String::new(),
        data_root,
        static_dir: None,
        images_dir: None,
        data_feed_url: "http://127.0.0.1:1/data_feed.json".to_string(),
        app_release_url: Some("http://127.0.0.1:1/app_release.json".to_string()),
        cert: None,
        key: None,
        auto_cert: None,
    };
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let web = tokio::spawn(run_web_with_shutdown(cfg, async move {
        let _ = shutdown_rx.await;
    }));

    // 0) web 服务就绪
    let health = poll_web_health(web_addr, &web, Duration::from_secs(10)).await;
    assert_eq!(
        health.json().get("ok").and_then(Value::as_bool),
        Some(true),
        "/api/health 应返回 ok:true"
    );

    // 1) 依赖健康：站点轮询器发现 node-a/warno-1 后，guard 路由 200 且反映 mock 的 enabled=true
    let guard_path = "/api/rooms/node-a/warno-1/guard";
    let (first, first_body) = wait_for_guard(
        web_addr,
        &web,
        guard_path,
        200,
        |v| v.get("enabled").and_then(Value::as_bool) == Some(true),
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(first.status, 200);
    assert_eq!(first_body["ok"], json!(true));
    assert_eq!(first_body["container"], json!("warno-1"));
    assert_eq!(first_body["enabled"], json!(true));
    println!("依赖健康时 {guard_path} 返回 200: {first_body}");

    // 2) 依赖断链（对端直接关闭连接，无任何响应）→ 502 JSON，且 web 自身 /api/health 仍 200
    mode.store(MODE_DROP, Ordering::SeqCst);
    let resp = web_get(web_addr, guard_path)
        .await
        .expect("依赖断链时 web 仍应返回响应");
    let body = resp.json();
    assert_eq!(
        resp.status, 502,
        "传输类依赖故障应映射为 502，响应体: {body}"
    );
    assert_eq!(
        body["ok"],
        json!(false),
        "502 响应应是 ok:false 的 JSON: {body}"
    );
    assert!(
        body["error"].as_str().is_some_and(|s| !s.is_empty()),
        "502 响应应带有非空 error 文本: {body}"
    );
    let health_after_drop = web_get(web_addr, "/api/health")
        .await
        .expect("故障期间 /api/health");
    assert_eq!(
        health_after_drop.status, 200,
        "依赖故障不应影响 /api/health"
    );
    assert_eq!(health_after_drop.json()["ok"], json!(true));
    println!("依赖断链 → 502: {body}");

    // 3) 依赖永不响应 → 客户端超时（DEFAULT_AGENT_TIMEOUT_S=6s，传输重试共两轮）→ 502 JSON
    mode.store(MODE_NEVER_REPLY, Ordering::SeqCst);
    let started = Instant::now();
    let resp = web_get(web_addr, guard_path)
        .await
        .expect("依赖超时时 web 仍应返回响应");
    let elapsed = started.elapsed();
    let body = resp.json();
    assert_eq!(resp.status, 502, "依赖超时应映射为 502，响应体: {body}");
    assert_eq!(body["ok"], json!(false));
    assert!(
        body["error"].as_str().is_some_and(|s| s.contains("超时")),
        "502 错误文本应体现超时，实际: {body}"
    );
    let health_after_timeout = web_get(web_addr, "/api/health")
        .await
        .expect("超时期间 /api/health");
    assert_eq!(
        health_after_timeout.status, 200,
        "依赖超时不应影响 /api/health"
    );
    println!("依赖永不响应 → {elapsed:?} 后 502: {body}");
    assert!(
        elapsed <= Duration::from_secs(25),
        "依赖超时链路应在 25s 内返回 502，实际 {elapsed:?}"
    );

    // 4) 依赖返回 HTTP 500 JSON → 统一映射为 502 Bad Gateway（保留节点错误详情，与主控自身 500 区分）。
    mode.store(MODE_HTTP_500, Ordering::SeqCst);
    let resp = web_get(web_addr, guard_path)
        .await
        .expect("依赖 500 时 web 仍应返回响应");
    let body = resp.json();
    assert_eq!(
        resp.status, 502,
        "上游 HTTP 500 应统一映射为 502 Bad Gateway，实际 {}: {body}",
        resp.status
    );
    assert_eq!(
        body["ok"],
        json!(false),
        "502 响应应为 ok:false JSON: {body}"
    );
    assert_eq!(
        body["error"],
        json!("boom"),
        "应保留上游 error 详情: {body}"
    );
    println!("上游 HTTP 500 → web 响应 {}: {body}", resp.status);

    // 5) 依赖恢复（mock 改为返回另一份配置）→ 同一 web 实例的 guard 路由自动回到 200 且内容更新
    mode.store(MODE_OK_RECOVERED, Ordering::SeqCst);
    let recovered_at = Instant::now();
    let (recovered, recovered_body) = wait_for_guard(
        web_addr,
        &web,
        guard_path,
        200,
        |v| v.get("enabled").and_then(Value::as_bool) == Some(false),
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(recovered.status, 200);
    assert_eq!(recovered_body["ok"], json!(true));
    assert_eq!(recovered_body["container"], json!("warno-1"));
    assert_eq!(recovered_body["enabled"], json!(false));
    assert_eq!(recovered_body["banned"], json!(["76561198000000000"]));
    println!(
        "依赖恢复：{:?} 后 {guard_path} 回到 200: {recovered_body}",
        recovered_at.elapsed()
    );

    // 6) 优雅停止 web 服务
    let _ = shutdown_tx.send(());
    let code = match tokio::time::timeout(Duration::from_secs(12), web).await {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => panic!("warno-web 任务 panic: {e}"),
        Err(_) => panic!("warno-web 未在 12s 内退出"),
    };
    mock.abort();
    assert_eq!(code, 0, "warno-web 优雅退出应返回 0");
}
