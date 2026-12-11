//! SOOP Grid agent client.
//!
//! The Grid agent (`SOOPLiveViewer.exe`, started by `SOOPLiveLauncher.exe`)
//! does the P2P part and hands the stream to the web player over local
//! WebSockets. crewcam talks to it the same way the official web player does:
//!
//! 1. **Package socket** `ws://127.0.0.1:26737/Websocket` (subprotocol
//!    `package`): ask the launcher to start the agent; it replies with the
//!    agent's ports (`HTMLPORT`).
//! 2. **Agent socket** `ws://127.0.0.1:{HTMLPLAYER_PORT}/Websocket`
//!    (subprotocol `agent`), JSON control messages `{SVC, RESULT, DATA}`:
//!    gateway login (`GW_SVC_INIT` → `CERTTICKETEX`), join (`INIT_BROAD`),
//!    then `START`. After that the agent pushes media as binary frames.
//!
//! The message layout was read from the web player
//! (`liveplayer-core/dist/LivePlayer.js`, player version 2.5.24).

use crate::api::JoinInfo;
use serde_json::{Value, json};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use thiserror::Error;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// Launcher ("package") port the web player probes first.
pub const PACKAGE_PORT: u16 = 26737;
const PLAYER_ORIGIN: &str = "https://play.sooplive.com";
const PLAYER_VERSION: &str = "2.5.24";
/// Gateway client type the web player sends for an HTML5 page using the agent.
const GW_CLIENT_HTML5_AGENT: i64 = 42;

/// Agent service codes (`SVC`). Only the ones crewcam sends or waits for.
pub mod svc {
    pub const INIT_BROAD: i64 = 4;
    pub const START: i64 = 5;
    pub const CLOSECH: i64 = 6;
    pub const ERR: i64 = 16;
    pub const QUALITY: i64 = 18;
    pub const USERINFO: i64 = 30;
    /// `{"LOG": "trans\x06=\x06P"}`: `P` = P2P, otherwise CDN.
    pub const SEND_LOG: i64 = 32;
    pub const CERTTICKETEX: i64 = 39;
    pub const GW_INIT: i64 = 40;
    /// `{"quality", "status"}` stream status.
    pub const STREAM_STATUS: i64 = 50;
    pub const BUFFERING: i64 = 51;
    pub const BUFFER_LEFT: i64 = 52;
}

/// Stream protocol the agent should push (`SPROTOCOL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamProtocol {
    Rtmp = 0,
    Hls = 1,
    /// Binary frames over the agent WebSocket (what Chrome/Edge use).
    WebSocket = 2,
}

/// Agent quality codes (`QUALITY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    /// `HIGH` (720p-class).
    High = 1,
    /// `ORIGINAL`: the source as broadcast (1080p for a 1080p source).
    Original = 2,
    /// `NORMAL` (540p-class).
    Normal = 3,
    /// `LOW` (360p-class).
    Low = 4,
    /// `HIGH_4000`.
    High4000 = 10,
    /// `HIGH_8000`: the 1080p rung of a 1440p source.
    High8000 = 11,
}

impl Quality {
    /// The rung that gives 1080p (or the source itself when it is ≤1080p).
    ///
    /// A 1440p source (`S1440P=1`) offers a separate 1080p rung (`hd8k`,
    /// `HIGH_8000`); asking a ≤1080p source for `HIGH_8000` yields no media at
    /// all, so it gets `ORIGINAL`.
    pub fn for_1080p(info: &JoinInfo) -> Quality {
        if info.supports_1440p {
            Quality::High8000
        } else {
            Quality::Original
        }
    }
}

#[derive(Debug, Error)]
pub enum GridError {
    #[error(
        "SOOP 그리드 런처에 연결하지 못했어요 (127.0.0.1:{PACKAGE_PORT}). SOOP Live가 설치·실행 중인지 확인해 주세요: {0}"
    )]
    LauncherUnavailable(String),
    #[error(
        "SOOP 라이브 뷰어(그리드)가 설치돼 있지 않아요. sooplive.co.kr에서 설치한 뒤 다시 시도해 주세요"
    )]
    NotInstalled,
    #[error("그리드 에이전트 연결 실패: {0}")]
    Socket(String),
    #[error("그리드 에이전트가 오류를 보냈어요 (SVC {svc}, 코드 {code}): {data}")]
    Agent { svc: i64, code: i64, data: String },
    #[error("그리드 에이전트 응답 시간 초과: {0}")]
    Timeout(&'static str),
    #[error("방송이 종료됐어요")]
    BroadcastEnded,
}

impl From<tungstenite::Error> for GridError {
    fn from(e: tungstenite::Error) -> Self {
        GridError::Socket(e.to_string())
    }
}

/// Ports the launcher reported for the running agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentPorts {
    /// WebSocket port for player control + media.
    pub html: u16,
    /// Local HLS server port.
    pub hls: u16,
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

fn open(
    port: u16,
    path_suffix: &str,
    protocol: &str,
    timeout: Duration,
) -> Result<Socket, tungstenite::Error> {
    let mut req = format!("ws://127.0.0.1:{port}/Websocket{path_suffix}").into_client_request()?;
    let h = req.headers_mut();
    h.insert("Origin", HeaderValue::from_static(PLAYER_ORIGIN));
    h.insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(protocol).expect("ascii protocol"),
    );
    let stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), timeout)
        .map_err(tungstenite::Error::Io)?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_nodelay(true).ok();
    let (ws, _) = tungstenite::client(req, MaybeTlsStream::Plain(stream))
        .map_err(|e| tungstenite::Error::Io(std::io::Error::other(e.to_string())))?;
    Ok(ws)
}

fn set_read_timeout(ws: &mut Socket, t: Duration) {
    if let MaybeTlsStream::Plain(s) = ws.get_mut() {
        s.set_read_timeout(Some(t)).ok();
    }
}

fn is_timeout(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io)
        if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

/// Text (or binary) frame → JSON, if it is JSON.
fn as_json(msg: &Message) -> Option<Value> {
    match msg {
        Message::Text(t) => serde_json::from_str(t.as_str()).ok(),
        Message::Binary(b) if b.first() == Some(&b'{') => serde_json::from_slice(b).ok(),
        _ => None,
    }
}

fn svc_of(v: &Value) -> Option<i64> {
    v.get("SVC")
        .and_then(|s| s.as_i64().or_else(|| s.as_str()?.parse().ok()))
}

fn result_of(v: &Value) -> i64 {
    v.get("RESULT")
        .and_then(|s| s.as_i64().or_else(|| s.as_str()?.parse().ok()))
        .unwrap_or(0)
}

/// Asks the launcher to start the Grid agent and returns its ports.
/// Starts the launcher first if it is not running (see [`crate::launcher`]).
pub fn start_agent(timeout: Duration) -> Result<AgentPorts, GridError> {
    crate::launcher::ensure_launcher(Duration::from_secs(15))?;
    let mut ws = open(PACKAGE_PORT, "", "package", timeout)
        .map_err(|e| GridError::LauncherUnavailable(e.to_string()))?;
    ws.send(Message::text(
        json!({"SVC": "CAPTION", "RESULT": 1, "DATA": {"nCaption": 5}}).to_string(),
    ))?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if is_timeout(&e) => break,
            Err(e) => return Err(e.into()),
        };
        let Some(v) = as_json(&msg) else { continue };
        match v.get("SVC").and_then(Value::as_str) {
            Some("HTMLPORT") => {
                let port = |k: &str| {
                    v["DATA"][k]
                        .as_u64()
                        .or_else(|| v["DATA"][k].as_str()?.parse().ok())
                        .and_then(|p| u16::try_from(p).ok())
                        .filter(|&p| p > 0)
                };
                let ports = AgentPorts {
                    html: port("HTMLPLAYER_PORT").unwrap_or(15530),
                    hls: port("HLS_PORT").unwrap_or(2935),
                };
                ws.close(None).ok();
                return Ok(ports);
            }
            Some("USERERROR") => {
                return Err(GridError::Agent {
                    svc: 0,
                    code: v["DATA"]["ERRORCODE"].as_i64().unwrap_or(0),
                    data: v["DATA"].to_string(),
                });
            }
            _ => {}
        }
    }
    Err(GridError::Timeout("HTMLPORT"))
}

/// `\x06&\x06key\x06=\x06value…`, the player's log encoding.
fn encode_log(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("\x06&\x06{k}\x06=\x06{v}"))
        .collect()
}

/// The player's `JOINLOG`: two add-info entries (`log`, `liveualog`) whose
/// values are log-encoded pairs.
fn join_log(uuid: &str) -> String {
    let log = encode_log(&[
        ("uuid", uuid),
        ("geo_cc", "KR"),
        ("acpt_lang", "ko_KR"),
        ("svc_lang", "ko_KR"),
        ("is_iframeapi", "false"),
        ("content_lang", "ko_KR"),
        ("os", "win"),
        ("is_streamer", "true"),
        ("is_rejoin", "false"),
        ("is_auto", "false"),
        ("is_support_adaptive", "true"),
        ("uuid_3rd", uuid),
        ("player_mode", "landing"),
    ]);
    let ua = encode_log(&[
        ("is_clearmode", "false"),
        ("lowlatency", "0"),
        ("is_streamer", "true"),
        ("os", "win"),
    ]);
    encode_add_info(&[("log", &log), ("liveualog", &ua)])
}

/// `key\x11value\x12…`, the player's add-info encoding.
fn encode_add_info(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}\x11{v}\x12"))
        .collect()
}

/// A random 32-hex-digit viewer id, like the player's `szUID`.
pub fn random_guid() -> String {
    let mut out = String::with_capacity(32);
    for i in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        out.push_str(&format!("{:016X}", h.finish()));
    }
    out
}

/// Something the agent sent after `START`.
#[derive(Debug)]
pub enum GridEvent {
    Media(Vec<u8>),
    Control(Value),
}

/// One joined broadcast on the Grid agent.
pub struct GridSession {
    ws: Socket,
    last_report: Instant,
    buffer_left: f64,
}

/// Ticket fields from the gateway's `CERTTICKETEX` reply.
#[derive(Debug, Clone, Default)]
struct CertTicket {
    ticket: String,
    speed_ip: Value,
    speed_port: Value,
    append: String,
}

impl GridSession {
    /// Logs in through the gateway, joins `info`'s broadcast and starts the
    /// stream. Every control message seen on the way is passed to `trace`.
    pub fn join(
        ports: AgentPorts,
        info: &JoinInfo,
        quality: Quality,
        guid: &str,
        timeout: Duration,
        mut trace: impl FnMut(&str, &Value),
    ) -> Result<Self, GridError> {
        // The agent routes by the path suffix: without `/{bjid}` it accepts the
        // gateway login but never answers INIT_BROAD.
        let mut ws = open(ports.html, &format!("/{}", info.bj_id), "agent", timeout)?;
        let uuid = guid.to_ascii_lowercase();
        let log = join_log(&uuid);
        let add_info = encode_add_info(&[("ad_lang", "ko"), ("is_auto", "0")]);

        let gw_init = json!({
            "SVC": svc::GW_INIT, "RESULT": 0,
            "DATA": {
                "gate_ip": info.gateway.0, "gate_port": info.gateway.1,
                "center_ip": info.center.0, "center_port": info.center.1,
                "broadno": info.broadcast_no, "cookie": info.ticket, "guid": guid,
                "cli_type": GW_CLIENT_HTML5_AGENT, "passwd": "",
                "category": info.category, "JOINLOG": log, "BJID": info.bj_id,
                "fanticket": info.fan_ticket, "addinfo": add_info, "update_info": 0,
            }
        });
        trace("→", &gw_init);
        ws.send(Message::text(gw_init.to_string()))?;
        let cert = wait_for(&mut ws, svc::CERTTICKETEX, timeout, &mut trace)?;
        let d = &cert["DATA"];
        let cert = CertTicket {
            ticket: d["pcTicket"].as_str().unwrap_or_default().to_string(),
            speed_ip: d["uiIpAddr"].clone(),
            speed_port: d["iPort"].clone(),
            append: d["pcAppendDat"].as_str().unwrap_or_default().to_string(),
        };

        let init = json!({
            "SVC": svc::INIT_BROAD, "RESULT": 0,
            "DATA": {
                "CIP": info.center.0, "CPORT": info.center.1,
                "BNO": info.broadcast_no, "PARENTBNO": info.parent_broadcast_no,
                "SCRAPBJ": false, "PASSWORD": "", "GUID": guid,
                "TICKETLEN": cert.ticket.len(), "TICKET": cert.ticket,
                "QUALITY": quality as i64, "APPDATA": cert.append,
                "JOINLOG": log,
                "SIP": cert.speed_ip, "SPORT": cert.speed_port,
                "SPROTOCOL": StreamProtocol::WebSocket as i64,
                "BJID": info.bj_id, "SETBPS": info.bitrate_kbps, "SSBUF": 2,
                "BROWSER": "Chrome", "BROWSERVERSION": "147", "PLAYERVERSION": PLAYER_VERSION,
            }
        });
        // The player builds this object with `undefined` for missing values,
        // which JSON.stringify drops; mirror that instead of sending `null`.
        let mut init = init;
        if let Some(data) = init["DATA"].as_object_mut() {
            data.retain(|k, v| !v.is_null() || k == "SETBPS");
        }
        trace("→", &init);
        ws.send(Message::text(init.to_string()))?;
        wait_for(&mut ws, svc::INIT_BROAD, timeout, &mut trace)?;

        let start = json!({"SVC": svc::START, "RESULT": 0, "DATA": {}});
        trace("→", &start);
        ws.send(Message::text(start.to_string()))?;
        // What the player sends right after START.
        for msg in [
            json!({"SVC": svc::USERINFO, "RESULT": 0, "DATA": {"UID": ""}}),
            json!({"SVC": svc::BUFFERING, "RESULT": 0, "DATA": {"BUFFERING_CAUSE": "initializing"}}),
        ] {
            trace("→", &msg);
            ws.send(Message::text(msg.to_string()))?;
        }
        wait_for(&mut ws, svc::START, timeout, &mut trace)?;

        Ok(Self {
            ws,
            last_report: Instant::now(),
            buffer_left: 0.0,
        })
    }

    /// Seconds of media the consumer still has queued. Reported to the agent
    /// once a second (`BUFFER_LEFT`), as the web player does.
    pub fn set_buffer_left(&mut self, seconds: f64) {
        self.buffer_left = seconds.max(0.0);
    }

    /// Blocks for the next event, up to `timeout`. `Ok(None)` on timeout.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<GridEvent>, GridError> {
        if self.last_report.elapsed() >= Duration::from_secs(1) {
            self.last_report = Instant::now();
            self.ws.send(Message::text(
                json!({"SVC": svc::BUFFER_LEFT, "RESULT": 0, "DATA": {"BUFFER_LEFT": self.buffer_left}})
                    .to_string(),
            ))?;
        }
        set_read_timeout(&mut self.ws, timeout.min(Duration::from_secs(1)));
        let msg = match self.ws.read() {
            Ok(m) => m,
            Err(e) if is_timeout(&e) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if let Some(v) = as_json(&msg) {
            if svc_of(&v) == Some(svc::CLOSECH) {
                return Err(GridError::BroadcastEnded);
            }
            return Ok(Some(GridEvent::Control(v)));
        }
        Ok(match msg {
            Message::Binary(b) => Some(GridEvent::Media(b.to_vec())),
            Message::Close(_) => {
                return Err(GridError::Socket("에이전트가 연결을 닫았어요".into()));
            }
            _ => None,
        })
    }

    pub fn close(mut self) {
        self.ws.close(None).ok();
        let _ = self.ws.flush();
    }
}

/// Reads until a reply for `want` arrives. Agent errors (`RESULT < 0`) fail fast.
fn wait_for(
    ws: &mut Socket,
    want: i64,
    timeout: Duration,
    trace: &mut impl FnMut(&str, &Value),
) -> Result<Value, GridError> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(GridError::Timeout(match want {
                svc::CERTTICKETEX => "CERTTICKETEX",
                svc::INIT_BROAD => "INIT_BROAD",
                svc::START => "START",
                _ => "reply",
            }));
        }
        set_read_timeout(ws, left);
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if is_timeout(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        let Some(v) = as_json(&msg) else {
            let (kind, len) = match &msg {
                Message::Binary(b) => ("binary", b.len()),
                Message::Text(t) => ("text", t.len()),
                Message::Close(_) => {
                    return Err(GridError::Socket("에이전트가 연결을 닫았어요".into()));
                }
                _ => ("other", 0),
            };
            trace("←", &json!({ "non_json": kind, "len": len }));
            continue;
        };
        trace("←", &v);
        let svc = svc_of(&v).unwrap_or(0);
        let result = result_of(&v);
        if result < 0 && (svc == want || svc == svc::ERR || svc == svc::INIT_BROAD) {
            return Err(GridError::Agent {
                svc,
                code: v["DATA"]["ERRCODE"].as_i64().unwrap_or(result),
                data: v["DATA"].to_string(),
            });
        }
        if svc == want {
            return Ok(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_encoding_matches_player() {
        assert_eq!(
            encode_log(&[("a", "1"), ("skip", ""), ("b", "x")]),
            "\x06&\x06a\x06=\x061\x06&\x06b\x06=\x06x"
        );
        assert_eq!(encode_add_info(&[("k", "v")]), "k\x11v\x12");
    }

    #[test]
    fn picks_1080p_rung() {
        let mut info = JoinInfo {
            bj_id: "a".into(),
            broadcast_no: 1,
            parent_broadcast_no: 0,
            category: String::new(),
            center: ("1.1.1.1".into(), 1),
            gateway: ("1.1.1.1".into(), 1),
            fan_ticket: String::new(),
            ticket: String::new(),
            supports_1440p: false,
            bitrate_kbps: Some(8000),
        };
        assert_eq!(Quality::for_1080p(&info), Quality::Original);
        info.supports_1440p = true;
        assert_eq!(Quality::for_1080p(&info), Quality::High8000);
    }

    #[test]
    fn guid_shape() {
        let g = random_guid();
        assert_eq!(g.len(), 32);
        assert!(
            g.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
        );
    }
}
