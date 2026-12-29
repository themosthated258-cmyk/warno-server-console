//! warno-agent HTTP 服务故障注入集成测试。
//!
//! 每个用例都在 127.0.0.1 临时端口上启动真实的 run_http_server_with_shutdown 服务
//! （TempDir 作为 meta_dir，AuditLogger 写临时目录），用原始 TCP 客户端注入故障：
//! - 声明超大 Content-Length 的 POST → 413（服务端不读取请求体）
//! - 无 Content-Length 的 chunked POST 流式超过 2MB → 413，且 /health 之后仍 200
//! - 脏 JSON（非法 JSON / 非对象 JSON）→ 400
//! - 带 Content-Length 但卡住不发完的慢速 POST → 408 JSON（注入短超时），且不阻塞 /health
//! - 优雅关闭：在途长轮询被排空、空闲 keep-alive 连接被关闭、关闭返回后端口拒绝新连接
//! - token 错误 401 与只读模式拒写 403 不影响 /health

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use warno_agent::ops::AuditLogger;
use warno_agent::server::{
    AppCtx, BODY_READ_TIMEOUT_S, GRACEFUL_SHUTDOWN_TIMEOUT_S, MAX_POST_BODY_BYTES,
    run_http_server_with_shutdown,
};
use warno_agent::state::new_shared_states;

const TEST_TOKEN: &str = "test-token";
const BODY_LIMIT_ERROR: &str = "请求体超过 2MB 上限";

fn free_port() -> u16 {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("探测空闲端口");
    probe.local_addr().expect("读取探测端口地址").port()
}

// ---------------------------------------------------------------------------
// 被测服务
// ---------------------------------------------------------------------------

struct RunningAgent {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    handle: tokio::task::JoinHandle<Result<(), i32>>,
    _dir: TempDir,
}

impl RunningAgent {
    async fn start(token: &str, allow_write: bool) -> Self {
        Self::start_with_body_timeout(token, allow_write, Duration::from_secs(BODY_READ_TIMEOUT_S))
            .await
    }

    /// 与 `start` 相同，但注入自定义的 POST 请求体整体读超时（供 408 慢速请求回归测试加速）。
    async fn start_with_body_timeout(
        token: &str,
        allow_write: bool,
        body_read_timeout: Duration,
    ) -> Self {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let audit = AuditLogger::new(dir.path().join("audit.log"));
        let mut ctx = AppCtx::new(
            new_shared_states(),
            token.to_string(),
            allow_write,
            dir.path().to_path_buf(),
            audit,
        );
        ctx.body_read_timeout = body_read_timeout;
        let port = free_port();
        let (tx, rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(run_http_server_with_shutdown(
            ctx,
            "127.0.0.1",
            port,
            None,
            async move {
                let _ = rx.await;
            },
        ));
        let addr: SocketAddr = format!("127.0.0.1:{port}")
            .parse()
            .expect("解析 agent 地址");
        let agent = Self {
            addr,
            shutdown: Some(tx),
            handle,
            _dir: dir,
        };
        agent.wait_ready().await;
        agent
    }

    async fn wait_ready(&self) {
        let started = Instant::now();
        loop {
            assert!(
                !self.handle.is_finished(),
                "agent 服务在 /health 就绪前退出（端口冲突或启动失败）"
            );
            if let Ok(resp) = agent_get(self.addr, "/health", None).await
                && resp.status == 200
            {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "agent /health 在 10s 内未就绪"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

// ---------------------------------------------------------------------------
// 原始 HTTP 客户端（支持 keep-alive 上的逐条响应解析）
// ---------------------------------------------------------------------------

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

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

/// 尝试从 buf 头部切出一条完整响应；数据不完整时返回 None。
/// 支持 Content-Length、chunked、以及 1xx/204/304 无 body 状态码。
fn try_parse_response(buf: &[u8]) -> Option<(HttpResponse, usize)> {
    let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&buf[..head_end]).ok()?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?;
    let status: u16 = status_line.split_whitespace().nth(1)?.parse().ok()?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    let body_start = head_end + 4;
    let rest = &buf[body_start..];
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    if status == 204 || status == 304 || (100..200).contains(&status) {
        return Some((
            HttpResponse {
                status,
                headers,
                body: Vec::new(),
            },
            body_start,
        ));
    }
    if header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        let mut out = Vec::new();
        let mut pos = 0usize;
        loop {
            let line_end = pos + rest[pos..].windows(2).position(|w| w == b"\r\n")?;
            let size_text = std::str::from_utf8(&rest[pos..line_end]).ok()?.trim();
            let size = usize::from_str_radix(size_text, 16).ok()?;
            pos = line_end + 2;
            if size == 0 {
                // 结束块；跳过可选 trailer，直到空行。
                let tail_end = pos + rest[pos..].windows(2).position(|w| w == b"\r\n")?;
                return Some((
                    HttpResponse {
                        status,
                        headers,
                        body: out,
                    },
                    body_start + tail_end + 2,
                ));
            }
            if rest.len() < pos + size + 2 {
                return None;
            }
            out.extend_from_slice(&rest[pos..pos + size]);
            pos += size + 2;
        }
    }
    let len = header("content-length").and_then(|v| v.parse::<usize>().ok())?;
    if rest.len() < len {
        return None;
    }
    Some((
        HttpResponse {
            status,
            headers,
            body: rest[..len].to_vec(),
        },
        body_start + len,
    ))
}

struct RawConn {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl RawConn {
    async fn connect(addr: SocketAddr) -> Result<Self, String> {
        let stream = TcpStream::connect(addr)
            .await
            .map_err(|e| format!("连接 {addr} 失败: {e}"))?;
        let _ = stream.set_nodelay(true);
        Ok(Self {
            stream,
            buf: Vec::new(),
        })
    }

    async fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stream
            .write_all(bytes)
            .await
            .map_err(|e| format!("发送请求失败: {e}"))
    }

    /// 读取一条完整 HTTP 响应；未消费字节留在内部缓冲给同连接的下一条响应。
    async fn read_response(&mut self, deadline: Duration) -> Result<HttpResponse, String> {
        let fut = async {
            loop {
                if let Some((resp, consumed)) = try_parse_response(&self.buf) {
                    self.buf.drain(..consumed);
                    return Ok(resp);
                }
                let mut tmp = [0u8; 8192];
                let n = self
                    .stream
                    .read(&mut tmp)
                    .await
                    .map_err(|e| format!("读取响应失败: {e}"))?;
                if n == 0 {
                    return Err(format!(
                        "响应不完整：连接提前关闭，已缓冲 {} 字节 ({:?})",
                        self.buf.len(),
                        String::from_utf8_lossy(&self.buf[..self.buf.len().min(200)])
                    ));
                }
                self.buf.extend_from_slice(&tmp[..n]);
            }
        };
        tokio::time::timeout(deadline, fut).await.map_err(|_| {
            format!(
                "等待响应超时（{deadline:?}），已缓冲 {} 字节",
                self.buf.len()
            )
        })?
    }

    /// 等待服务端关闭连接：Ok(true) = 读到 EOF（FIN），Ok(false) = 连接被重置/中止。
    async fn wait_closed(&mut self, deadline: Duration) -> Result<bool, String> {
        let fut = async {
            let mut tmp = [0u8; 256];
            loop {
                match self.stream.read(&mut tmp).await {
                    Ok(0) => return Ok(true),
                    Ok(_) => continue,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::ConnectionAborted
                                | std::io::ErrorKind::BrokenPipe
                        ) =>
                    {
                        return Ok(false);
                    }
                    Err(e) => return Err(format!("等待连接关闭时读取失败: {e}")),
                }
            }
        };
        tokio::time::timeout(deadline, fut)
            .await
            .map_err(|_| format!("连接在 {deadline:?} 内未被服务端关闭"))?
    }
}

/// 一次性请求：发完整请求字节，读一条响应后即断开。
async fn send_once(
    addr: SocketAddr,
    request: &[u8],
    deadline: Duration,
) -> Result<HttpResponse, String> {
    let mut conn = RawConn::connect(addr).await?;
    conn.send(request).await?;
    conn.read_response(deadline).await
}

async fn agent_get(
    addr: SocketAddr,
    path: &str,
    token: Option<&str>,
) -> Result<HttpResponse, String> {
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n");
    if let Some(token) = token {
        req.push_str("X-Agent-Token: ");
        req.push_str(token);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    send_once(addr, req.as_bytes(), Duration::from_secs(10)).await
}

async fn assert_health_ok(addr: SocketAddr, context: &str) {
    let health = agent_get(addr, "/health", None)
        .await
        .unwrap_or_else(|e| panic!("{context} 后 /health 请求失败: {e}"));
    assert_eq!(health.status, 200, "{context} 后 /health 应仍为 200");
    assert_eq!(
        health.json()["ok"],
        json!(true),
        "{context} 后 /health 应返回 ok:true"
    );
}

// ---------------------------------------------------------------------------
// 7. 超大 Content-Length → 413（不读取请求体）
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_oversized_content_length_rejected_413() {
    let agent = RunningAgent::start(TEST_TOKEN, true).await;
    let declared = MAX_POST_BODY_BYTES + 1024;
    assert_eq!(declared, 2_098_176);

    // 只发送请求头，声明超过 2MB 的 Content-Length，不发送请求体：
    // 服务端必须在鉴权/写开关预检后直接以 413 拒绝，而不是等待 2MB 数据到齐。
    let req = format!(
        "POST /vars HTTP/1.1\r\nHost: agent\r\nX-Agent-Token: {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {declared}\r\nConnection: close\r\n\r\n"
    );
    let started = Instant::now();
    let resp = send_once(agent.addr, req.as_bytes(), Duration::from_secs(10))
        .await
        .expect("声明超大 Content-Length 的 POST 应返回响应");
    let elapsed = started.elapsed();

    assert_eq!(
        resp.status, 413,
        "超大 Content-Length 应返回 413，实际 {}",
        resp.status
    );
    let body = resp.json();
    assert_eq!(
        body["ok"],
        json!(false),
        "413 响应应为 ok:false JSON: {body}"
    );
    assert_eq!(
        body["error"],
        json!(BODY_LIMIT_ERROR),
        "413 错误文本不符: {body}"
    );
    let content_type = resp.header("content-type").unwrap_or("");
    assert!(
        content_type.contains("application/json"),
        "413 应为 JSON Content-Type，实际 {content_type:?}"
    );
    println!("超大 Content-Length ({declared}) 在 {elapsed:?} 后返回 413: {body}");

    assert_health_ok(agent.addr, "413 (Content-Length) 之后").await;
}

// ---------------------------------------------------------------------------
// 8. 无 Content-Length 的 chunked 请求体超过 2MB → 413
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_oversized_chunked_body_rejected_413() {
    let agent = RunningAgent::start(TEST_TOKEN, true).await;

    let head = format!(
        "POST /vars HTTP/1.1\r\nHost: agent\r\nX-Agent-Token: {TEST_TOKEN}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    let chunk = vec![b'a'; 65536];
    let chunk_count = MAX_POST_BODY_BYTES / chunk.len(); // 32 块，恰好等于 2MB 上限
    assert_eq!(chunk_count * chunk.len(), MAX_POST_BODY_BYTES);

    let mut conn = RawConn::connect(agent.addr).await.expect("连接 agent");
    conn.send(head.as_bytes())
        .await
        .expect("发送 chunked 请求头");
    // 顺序写出 32 个 64KB 块（总量恰为 2MB，全部会被服务端消费），
    // 再写一个 1 字节块越过上限；故意不发送终止块 0，服务端只能靠 2MB 限制器拒绝。
    for i in 0..chunk_count {
        let mut frame = Vec::with_capacity(chunk.len() + 16);
        frame.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        frame.extend_from_slice(&chunk);
        frame.extend_from_slice(b"\r\n");
        tokio::time::timeout(Duration::from_secs(10), conn.send(&frame))
            .await
            .unwrap_or_else(|_| panic!("写第 {i} 个 chunk 在 10s 内未完成"))
            .unwrap_or_else(|e| panic!("写第 {i} 个 chunk 失败: {e}"));
    }
    tokio::time::timeout(Duration::from_secs(10), conn.send(b"1\r\nX\r\n"))
        .await
        .expect("发送越界 chunk 在 10s 内未完成")
        .expect("发送越界 chunk 失败");

    let resp = conn
        .read_response(Duration::from_secs(15))
        .await
        .expect("chunked 请求体超过 2MB 应收到 413 响应");
    assert_eq!(
        resp.status, 413,
        "chunked 超限应返回 413，实际 {}",
        resp.status
    );
    let body = resp.json();
    assert_eq!(
        body["ok"],
        json!(false),
        "413 响应应为 ok:false JSON: {body}"
    );
    assert_eq!(
        body["error"],
        json!(BODY_LIMIT_ERROR),
        "413 错误文本不符: {body}"
    );
    println!("chunked 请求体（2MB + 1 字节，无 Content-Length）返回 413: {body}");

    assert_health_ok(agent.addr, "413 (chunked) 之后").await;
}

// ---------------------------------------------------------------------------
// 9. 脏 JSON → 400
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_dirty_json_rejected_400() {
    let agent = RunningAgent::start(TEST_TOKEN, true).await;

    for dirty in ["{not json", "[1]"] {
        let req = format!(
            "POST /vars HTTP/1.1\r\nHost: agent\r\nX-Agent-Token: {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{dirty}",
            dirty.len()
        );
        let resp = send_once(agent.addr, req.as_bytes(), Duration::from_secs(10))
            .await
            .unwrap_or_else(|e| panic!("脏 JSON {dirty:?} 请求失败: {e}"));
        assert_eq!(
            resp.status, 400,
            "脏 JSON {dirty:?} 应返回 400，实际 {}",
            resp.status
        );
        let body = resp.json();
        assert_eq!(
            body["ok"],
            json!(false),
            "400 响应应为 ok:false JSON: {body}"
        );
        assert_eq!(
            body["error"],
            json!("请求体必须是合法 JSON 对象"),
            "脏 JSON {dirty:?} 的错误文本不符: {body}"
        );
        println!("脏 JSON {dirty:?} → 400: {body}");
    }

    assert_health_ok(agent.addr, "400 (脏 JSON) 之后").await;
}

// ---------------------------------------------------------------------------
// 10. 优雅关闭：排空在途请求、关闭空闲 keep-alive 连接、关闭后端口拒绝新连接
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_graceful_shutdown_drains_and_refuses_new_connections() {
    let mut agent = RunningAgent::start(TEST_TOKEN, true).await;
    let addr = agent.addr;

    // 1) 同一条 keep-alive TCP 连接上连续两次 GET /health 均 200。
    let mut keepalive = RawConn::connect(addr)
        .await
        .expect("连接 agent（keep-alive）");
    let health_req = b"GET /health HTTP/1.1\r\nHost: agent\r\nConnection: keep-alive\r\n\r\n";
    keepalive
        .send(health_req)
        .await
        .expect("发送第一次 /health");
    let r1 = keepalive
        .read_response(Duration::from_secs(5))
        .await
        .expect("第一次 /health 响应");
    assert_eq!(r1.status, 200, "第一次 /health 应 200");
    assert_eq!(r1.json()["ok"], json!(true));
    keepalive
        .send(health_req)
        .await
        .expect("发送第二次 /health");
    let r2 = keepalive
        .read_response(Duration::from_secs(5))
        .await
        .expect("第二次 /health 响应");
    assert_eq!(r2.status, 200, "第二次 /health 应 200（连接确实被复用）");
    assert_eq!(r2.json()["ok"], json!(true));

    // 2) 第二条连接上发起在途长轮询：初始 rev=1，带 If-None-Match "1" + wait=3 → 挂起 3s 后 304。
    let mut inflight = RawConn::connect(addr)
        .await
        .expect("连接 agent（在途长轮询）");
    inflight
        .send(
            format!(
                "GET /states?full=0&wait=3 HTTP/1.1\r\nHost: agent\r\nX-Agent-Token: {TEST_TOKEN}\r\nIf-None-Match: \"1\"\r\nConnection: keep-alive\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("发送在途长轮询 /states?wait=3");
    let poll_started = Instant::now();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!agent.handle.is_finished(), "收到停止信号前服务不应退出");
    assert!(
        poll_started.elapsed() < Duration::from_secs(2),
        "在途长轮询应仍在等待中（wait=3s）"
    );

    // 3) 触发优雅关闭信号。
    let tx = agent
        .shutdown
        .take()
        .expect("shutdown sender 只应被取用一次");
    tx.send(()).expect("发送停止信号");
    let shutdown_started = Instant::now();

    // 4) 在途长轮询必须被排空并拿到 304，而不是被粗暴掐断。
    let r3 = inflight
        .read_response(Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S))
        .await
        .expect("在途长轮询应被排空并返回响应");
    assert_eq!(r3.status, 304, "初始 rev=1 且期间无写入，长轮询应返回 304");
    assert_eq!(
        r3.header("x-agent-rev"),
        Some("1"),
        "304 应带 X-Agent-Rev: 1"
    );
    assert_eq!(r3.header("etag"), Some("\"1\""), "304 应带 ETag: \"1\"");
    println!(
        "在途长轮询被排空：304（等待约 {:?}）",
        poll_started.elapsed()
    );

    // 5) 已存在的空闲 keep-alive 连接应被服务端关闭：下一次读取得到 EOF。
    let closed = keepalive
        .wait_closed(Duration::from_secs(2))
        .await
        .expect("空闲 keep-alive 连接应在关闭信号后 2s 内被服务端关闭");
    assert!(closed, "keep-alive 连接应收到 EOF（FIN），而不是被重置");

    // 6) 服务应在 GRACEFUL_SHUTDOWN_TIMEOUT_S + 2s 的宽限期内返回 Ok(())，且确实等过在途请求。
    let code = match tokio::time::timeout(
        Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S + 2),
        agent.handle,
    )
    .await
    {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => panic!("agent 服务任务 panic: {e}"),
        Err(_) => panic!("run_http_server_with_shutdown 未在宽限期内返回"),
    };
    let elapsed = shutdown_started.elapsed();
    assert_eq!(code, Ok(()), "优雅关闭应返回 Ok(())，实际 {code:?}");
    assert!(
        elapsed >= Duration::from_secs(1),
        "关闭应等待在途长轮询完成，实际仅 {elapsed:?}"
    );
    assert!(
        elapsed <= Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S + 2),
        "关闭应在宽限期内完成，实际 {elapsed:?}"
    );
    println!("优雅关闭在 {elapsed:?} 内返回 Ok(())（含排空约 3s 的在途长轮询）");

    // 7) 关闭返回后端口不再监听：新连接必须失败。
    let attempts = 3;
    let mut refused = false;
    for attempt in 1..=attempts {
        match tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr)).await {
            Ok(Err(_)) => {
                refused = true;
                break;
            }
            Ok(Ok(stream)) => panic!(
                "优雅关闭返回后端口 {addr} 仍在接受新连接（attempt {attempt}，peer={:?}）",
                stream.peer_addr().ok()
            ),
            Err(_) => {
                // Windows 上拒绝连接可能因内核重试而超过 10s；再试一次确认。
                continue;
            }
        }
    }
    assert!(
        refused,
        "优雅关闭返回后新 TCP 连接应被拒绝（{attempts} 次尝试均未得到明确拒绝）"
    );
    println!("关闭后在 {addr} 上的新 TCP 连接被拒绝");
}

// ---------------------------------------------------------------------------
// 11. 鉴权与只读模式：401 / 403 JSON 且服务不崩溃
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_auth_and_readonly_rejects_write_without_crash() {
    // allow_write = false，模拟只读采集器。
    let agent = RunningAgent::start(TEST_TOKEN, false).await;

    // 错误 token 的 GET → 401 JSON。
    let wrong = agent_get(agent.addr, "/servers", Some("wrong-token"))
        .await
        .expect("错误 token GET 应返回响应");
    assert_eq!(
        wrong.status, 401,
        "错误 token 应 401，实际 {}",
        wrong.status
    );
    let wrong_body = wrong.json();
    assert_eq!(
        wrong_body["ok"],
        json!(false),
        "401 应为 ok:false JSON: {wrong_body}"
    );
    assert_eq!(
        wrong_body["error"],
        json!("token 无效"),
        "401 错误文本不符: {wrong_body}"
    );

    // 缺少 token 的 GET → 401。
    let missing = agent_get(agent.addr, "/servers", None)
        .await
        .expect("缺少 token GET 应返回响应");
    assert_eq!(
        missing.status, 401,
        "缺少 token 应 401，实际 {}",
        missing.status
    );
    assert_eq!(missing.json()["ok"], json!(false));

    // 正确 token 但服务只读：POST 写操作 → 403 JSON，而不是 500/断连。
    let write_req = format!(
        "POST /vars HTTP/1.1\r\nHost: agent\r\nX-Agent-Token: {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    let forbidden = send_once(agent.addr, write_req.as_bytes(), Duration::from_secs(10))
        .await
        .expect("只读模式 POST 应返回响应");
    assert_eq!(
        forbidden.status, 403,
        "只读模式写操作应 403，实际 {}",
        forbidden.status
    );
    let forbidden_body = forbidden.json();
    assert_eq!(
        forbidden_body["ok"],
        json!(false),
        "403 应为 ok:false JSON: {forbidden_body}"
    );
    assert!(
        forbidden_body["error"]
            .as_str()
            .is_some_and(|s| s.contains("写操作没开")),
        "403 错误文本应说明写操作未开启，实际: {forbidden_body}"
    );
    println!("只读模式写操作 → 403: {forbidden_body}");

    assert_health_ok(agent.addr, "401/403 之后").await;
}

// ---------------------------------------------------------------------------
// 慢速请求体整体读超时 → 408 JSON，且不阻塞 /health
// ---------------------------------------------------------------------------

#[tokio::test]
async fn agent_slow_body_read_times_out_408_and_does_not_block_health() {
    // 注入 350ms 读超时（生产默认 15s），让回归测试快速且稳定。
    let mut agent =
        RunningAgent::start_with_body_timeout(TEST_TOKEN, true, Duration::from_millis(350)).await;

    // 声明 Content-Length=100000，但只发请求头 + 半截 JSON 后卡住不发完、也不发 FIN。
    let req = format!(
        "POST /vars HTTP/1.1\r\nHost: agent\r\nX-Agent-Token: {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: 100000\r\nConnection: keep-alive\r\n\r\n{{\"room\":\"warno-1\",\"patch\":{{"
    );
    let mut slow = RawConn::connect(agent.addr).await.expect("连接 agent");
    slow.send(req.as_bytes()).await.expect("发送半截慢速请求体");
    let started = Instant::now();

    // 慢请求体占坑期间，/health 必须立刻 200，不被慢 body 阻塞。
    let t_normal = Instant::now();
    assert_health_ok(agent.addr, "慢请求体占坑期间").await;
    let normal_elapsed = t_normal.elapsed();
    assert!(
        normal_elapsed < Duration::from_millis(250),
        "/health 不应被慢请求体阻塞（应远小于 350ms 超时窗口），实际 {normal_elapsed:?}"
    );

    // 慢请求在超时窗口附近返回 408 JSON {"ok":false,"error":"请求体读取超时"}。
    let resp = slow
        .read_response(Duration::from_secs(5))
        .await
        .expect("慢速请求体应收到 408 响应");
    let elapsed = started.elapsed();
    assert_eq!(
        resp.status,
        408,
        "慢速请求体应返回 408，实际 {}: {}",
        resp.status,
        String::from_utf8_lossy(&resp.body)
    );
    let body = resp.json();
    assert_eq!(
        body["ok"],
        json!(false),
        "408 响应应为 ok:false JSON: {body}"
    );
    assert_eq!(
        body["error"],
        json!("请求体读取超时"),
        "408 错误文本不符: {body}"
    );
    let content_type = resp.header("content-type").unwrap_or("");
    assert!(
        content_type.contains("application/json"),
        "408 应为 JSON Content-Type，实际 {content_type:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(330),
        "408 不应早于 350ms 超时窗口返回，实际 {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "408 应在超时窗口附近返回，实际 {elapsed:?}"
    );
    println!(
        "agent 慢速请求体 {elapsed:?} 后返回 408: {body}；期间 /health 用时 {normal_elapsed:?}"
    );

    // 408 之后服务仍健康，并可正常优雅关闭。
    assert_health_ok(agent.addr, "408 之后").await;
    drop(slow);
    let tx = agent
        .shutdown
        .take()
        .expect("shutdown sender 只应被取用一次");
    tx.send(()).expect("发送停止信号");
    let code = match tokio::time::timeout(
        Duration::from_secs(GRACEFUL_SHUTDOWN_TIMEOUT_S + 2),
        agent.handle,
    )
    .await
    {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => panic!("agent 服务任务 panic: {e}"),
        Err(_) => panic!("agent 未在宽限期内退出"),
    };
    assert_eq!(code, Ok(()), "优雅关闭应返回 Ok(()): {code:?}");
}
