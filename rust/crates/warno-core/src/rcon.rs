//! Source / Eugen WARNO RCON 协议帧编解码与异步长连接客户端。

use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout};

use crate::{CoreError, CoreResult};

pub const PACKET_AUTH: u32 = 3;
pub const PACKET_AUTH_RESPONSE: u32 = 2;
pub const PACKET_EXEC: u32 = 2;
pub const PACKET_RESPONSE: u32 = 0;
pub const MAX_PACKET_BODY: usize = 1 << 20;

/// 编码 RCON 协议包：`<len:u32 LE><id:u32 LE><type:u32 LE><payload + \0>`。
/// 实测新旧 WARNO 镜像均接受单个 NUL 结尾字节。
pub fn pack_packet(id: u32, ptype: u32, payload: &str) -> Vec<u8> {
    let data = payload.as_bytes();
    let body_len = 8 + data.len() + 1;
    let mut buf = Vec::with_capacity(4 + body_len);
    buf.extend_from_slice(&(body_len as u32).to_le_bytes());
    buf.extend_from_slice(&id.to_le_bytes());
    buf.extend_from_slice(&ptype.to_le_bytes());
    buf.extend_from_slice(data);
    buf.push(0);
    buf
}

/// 解码 RCON 协议包体（不含前 4 字节长度头）。
pub fn decode_packet_body(body: &[u8]) -> CoreResult<(u32, u32, String)> {
    if body.len() < 8 {
        return Err(CoreError::Rcon(format!(
            "响应包体过短: {} 字节",
            body.len()
        )));
    }
    let id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    let ptype = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
    let mut text_bytes = &body[8..];
    while let Some(&0) = text_bytes.last() {
        text_bytes = &text_bytes[..text_bytes.len() - 1];
    }
    let text = String::from_utf8_lossy(text_bytes).into_owned();
    Ok((id, ptype, text))
}

/// 解析 `display_all_clients` 输出为 `[(player_id, name), ...]`。
pub fn parse_client_list(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low.starts_with("client list") {
            continue;
        }
        if low.starts_with("server is empty") {
            return Vec::new();
        }
        let (id, rest) = match line.split_once(' ') {
            Some((a, b)) => (a, b.trim()),
            None => (line, ""),
        };
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            out.push((id.to_string(), rest.to_string()));
        }
    }
    out
}

pub fn is_ok(reply: &str) -> bool {
    reply.trim().to_ascii_lowercase().starts_with("ok")
}

async fn read_packet(
    stream: &mut TcpStream,
    wait: Duration,
) -> CoreResult<Option<(u32, u32, String)>> {
    let mut head = [0u8; 4];
    match timeout(wait, stream.read_exact(&mut head)).await {
        Err(_) => return Ok(None),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(CoreError::Rcon("服务器关闭了连接".to_string()));
        }
        Ok(Err(e)) => return Err(CoreError::Rcon(format!("连接中断: {e}"))),
        Ok(Ok(_)) => {}
    }
    let body_len = u32::from_le_bytes(head) as usize;
    if !(8..=MAX_PACKET_BODY).contains(&body_len) {
        return Err(CoreError::Rcon(format!("响应包长度异常: {body_len}")));
    }
    let mut body = vec![0u8; body_len];
    match timeout(wait, stream.read_exact(&mut body)).await {
        Err(_) => return Err(CoreError::Rcon("读取超时".to_string())),
        Ok(Err(e)) => return Err(CoreError::Rcon(format!("连接中断: {e}"))),
        Ok(Ok(_)) => {}
    }
    decode_packet_body(&body).map(Some)
}

fn drain_stale(stream: &TcpStream) -> bool {
    let mut buf = [0u8; 65536];
    for _ in 0..16 {
        match stream.try_read(&mut buf) {
            Ok(0) => return false,
            Ok(_) => continue,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
            Err(_) => return false,
        }
    }
    true
}

/// 异步 WARNO RCON 客户端（支持 keepalive 长连接复用与自动重连一次）。
pub struct RconClient {
    host: String,
    port: u16,
    password: String,
    timeout: Duration,
    keepalive: bool,
    conn: Mutex<Option<TcpStream>>,
}

impl RconClient {
    pub fn new(
        host: impl Into<String>,
        port: u16,
        password: impl Into<String>,
        timeout: Duration,
        keepalive: bool,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            password: password.into(),
            timeout,
            keepalive,
            conn: Mutex::new(None),
        }
    }

    async fn connect_and_auth(&self) -> CoreResult<TcpStream> {
        let addr = format!("{}:{}", self.host, self.port);
        let connect_timeout = self.timeout;
        let addr_for_blocking = addr.clone();
        let std_stream = timeout(
            self.timeout,
            tokio::task::spawn_blocking(move || -> CoreResult<std::net::TcpStream> {
                use std::net::ToSocketAddrs;
                let addrs: Vec<_> = addr_for_blocking
                    .to_socket_addrs()
                    .map_err(|e| CoreError::Rcon(format!("连不上 {addr_for_blocking} —— {e}")))?
                    .collect();
                if addrs.is_empty() {
                    return Err(CoreError::Rcon(format!(
                        "连不上 {addr_for_blocking} —— 地址解析为空"
                    )));
                }
                let mut last_err = None;
                for sock_addr in addrs {
                    match std::net::TcpStream::connect_timeout(&sock_addr, connect_timeout) {
                        Ok(s) => {
                            s.set_nonblocking(true).map_err(|e| {
                                CoreError::Rcon(format!(
                                    "设置非阻塞失败 {addr_for_blocking} —— {e}"
                                ))
                            })?;
                            let _ = s.set_nodelay(true);
                            return Ok(s);
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                Err(CoreError::Rcon(format!(
                    "连不上 {addr_for_blocking} —— {}",
                    last_err.map_or_else(|| "未知错误".to_string(), |e| e.to_string())
                )))
            }),
        )
        .await
        .map_err(|_| CoreError::Rcon(format!("连接超时 {addr}")))?
        .map_err(|e| CoreError::Rcon(format!("连接任务失败 {addr} —— {e}")))??;
        let mut stream = TcpStream::from_std(std_stream)
            .map_err(|e| CoreError::Rcon(format!("注册异步连接失败 {addr} —— {e}")))?;

        let auth_pkt = pack_packet(1, PACKET_AUTH, &self.password);
        timeout(self.timeout, stream.write_all(&auth_pkt))
            .await
            .map_err(|_| CoreError::Rcon("发送认证包超时".to_string()))?
            .map_err(|e| CoreError::Rcon(format!("发送认证包失败: {e}")))?;

        let deadline = Instant::now() + self.timeout;
        while Instant::now() < deadline {
            match read_packet(&mut stream, Duration::from_millis(800)).await? {
                None => continue,
                Some((id, ptype, _)) if ptype == PACKET_AUTH_RESPONSE => {
                    if id == u32::MAX {
                        return Err(CoreError::Rcon("密码错误".to_string()));
                    }
                    return Ok(stream);
                }
                Some(_) => continue,
            }
        }
        Err(CoreError::Rcon("认证超时（服务器没回应）".to_string()))
    }

    async fn exec_on_stream(
        stream: &mut TcpStream,
        cmd: &str,
        wait: Duration,
    ) -> CoreResult<String> {
        let pkt = pack_packet(9, PACKET_EXEC, cmd);
        timeout(wait, stream.write_all(&pkt))
            .await
            .map_err(|_| CoreError::Rcon("发送命令超时".to_string()))?
            .map_err(|e| CoreError::Rcon(format!("发送命令失败: {e}")))?;

        let mut first = read_packet(stream, wait).await?;
        let Some(_) = first else {
            return Ok(String::new());
        };
        let mut parts = Vec::new();
        while let Some((id, ptype, text)) = first {
            if id == 9 && ptype == PACKET_RESPONSE && !text.is_empty() {
                parts.push(text);
            }
            // WARNO 只回一包不发结束包，留 30ms 尾窗兜住分片；
            // 若尾窗遇到 EOF 或读取错误，说明主响应已收完，直接返回已有内容避免误重发。
            match read_packet(stream, Duration::from_millis(30)).await {
                Ok(next) => first = next,
                Err(_) => break,
            }
        }
        Ok(parts.concat())
    }

    pub async fn close(&self) {
        let mut guard = self.conn.lock().await;
        if let Some(mut s) = guard.take() {
            let _ = s.shutdown().await;
        }
    }

    pub async fn command(&self, cmd: &str) -> CoreResult<String> {
        let wait = self.timeout.min(Duration::from_secs(2));
        if !self.keepalive {
            let mut stream = self.connect_and_auth().await?;
            let res = Self::exec_on_stream(&mut stream, cmd, wait).await;
            let _ = stream.shutdown().await;
            return res;
        }

        let mut guard = self.conn.lock().await;
        for attempt in 1..=2 {
            let reusable = guard.as_ref().is_some_and(drain_stale);
            if !reusable {
                *guard = None;
            }
            if guard.is_none() {
                match self.connect_and_auth().await {
                    Ok(s) => *guard = Some(s),
                    Err(e) => {
                        if attempt == 2 {
                            return Err(e);
                        }
                        continue;
                    }
                }
            }
            if let Some(stream) = guard.as_mut() {
                match Self::exec_on_stream(stream, cmd, wait).await {
                    Ok(reply) => return Ok(reply),
                    Err(e) => {
                        *guard = None;
                        if attempt == 2 {
                            return Err(e);
                        }
                    }
                }
            }
        }
        Ok(String::new())
    }

    pub async fn ping(&self) -> CoreResult<String> {
        self.command("display_all_clients").await
    }

    pub async fn online_players(&self) -> CoreResult<Vec<(String, String)>> {
        Ok(parse_client_list(
            &self.command("display_all_clients").await?,
        ))
    }

    pub async fn kick(&self, pid: &str) -> CoreResult<String> {
        self.command(&format!("kick {pid}")).await
    }

    pub async fn ban(&self, pid: &str, hours: i64) -> CoreResult<String> {
        self.command(&format!("ban {pid} {hours}")).await
    }

    pub async fn unban(&self, pid: &str) -> CoreResult<String> {
        self.command(&format!("unban {pid}")).await
    }

    pub async fn set_player(&self, pid: &str, key: &str, value: &str) -> CoreResult<String> {
        self.command(&format!("setpvar {pid} {key} {value}")).await
    }

    pub async fn set_server(&self, key: &str, value: &str) -> CoreResult<String> {
        self.command(&format!("setsvar {key} {value}")).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn pack_and_decode_and_parse_clients() {
        let raw = pack_packet(9, PACKET_EXEC, "display_all_clients");
        let len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        assert_eq!(len, raw.len() - 4);
        let (id, ptype, payload) = decode_packet_body(&raw[4..]).unwrap();
        assert_eq!((id, ptype, payload.as_str()), (9, 2, "display_all_clients"));

        let list = parse_client_list("Client List :\n1995290 #SOV_79 halalala23\n2443431 NoOne\n");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].0, "1995290");
        assert!(parse_client_list("Server is empty !").is_empty());
        assert!(is_ok("Ok."));
        assert!(!is_ok("Unknown command"));
    }

    #[tokio::test]
    async fn client_keepalive_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let auth = read_packet(&mut sock, Duration::from_secs(2))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(auth.1, PACKET_AUTH);
            assert_eq!(auth.2, "secret");
            sock.write_all(&pack_packet(auth.0, PACKET_AUTH_RESPONSE, ""))
                .await
                .unwrap();

            for expected in ["display_all_clients", "kick 12345"] {
                let cmd = read_packet(&mut sock, Duration::from_secs(2))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(cmd.2, expected);
                let reply = if expected == "display_all_clients" {
                    "Client List :\n12345 Tester\n"
                } else {
                    "Ok."
                };
                sock.write_all(&pack_packet(cmd.0, PACKET_RESPONSE, reply))
                    .await
                    .unwrap();
            }
        });

        let client = RconClient::new("127.0.0.1", port, "secret", Duration::from_secs(2), true);
        let players = client.online_players().await.unwrap();
        assert_eq!(players, vec![("12345".into(), "Tester".into())]);
        let reply = client.kick("12345").await.unwrap();
        assert!(is_ok(&reply));
        client.close().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn client_rejects_bad_password() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let auth = read_packet(&mut sock, Duration::from_secs(2))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(auth.1, PACKET_AUTH);
            sock.write_all(&pack_packet(u32::MAX, PACKET_AUTH_RESPONSE, ""))
                .await
                .unwrap();
        });

        let client = RconClient::new("127.0.0.1", port, "wrong", Duration::from_secs(2), false);
        let err = client.ping().await.unwrap_err().to_string();
        assert!(err.contains("密码错误"), "unexpected err: {err}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn client_keepalive_reconnects_after_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            // 第一条连接：认证成功并回复第一条命令后立刻断开
            let (mut sock1, _) = listener.accept().await.unwrap();
            let auth1 = read_packet(&mut sock1, Duration::from_secs(2))
                .await
                .unwrap()
                .unwrap();
            sock1
                .write_all(&pack_packet(auth1.0, PACKET_AUTH_RESPONSE, ""))
                .await
                .unwrap();
            let cmd1 = read_packet(&mut sock1, Duration::from_secs(2))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(cmd1.2, "display_all_clients");
            sock1
                .write_all(&pack_packet(cmd1.0, PACKET_RESPONSE, "Server is empty !"))
                .await
                .unwrap();
            drop(sock1);

            // 第二条连接：客户端自动重连并成功执行第二条命令
            let (mut sock2, _) = listener.accept().await.unwrap();
            let auth2 = read_packet(&mut sock2, Duration::from_secs(2))
                .await
                .unwrap()
                .unwrap();
            sock2
                .write_all(&pack_packet(auth2.0, PACKET_AUTH_RESPONSE, ""))
                .await
                .unwrap();
            let cmd2 = read_packet(&mut sock2, Duration::from_secs(2))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(cmd2.2, "kick 999");
            sock2
                .write_all(&pack_packet(cmd2.0, PACKET_RESPONSE, "Ok."))
                .await
                .unwrap();
        });

        let client = RconClient::new("127.0.0.1", port, "secret", Duration::from_secs(2), true);
        assert!(client.online_players().await.unwrap().is_empty());
        assert!(is_ok(&client.kick("999").await.unwrap()));
        client.close().await;
        server.await.unwrap();
    }
}
