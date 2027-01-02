//! SOOP web API: live status and station (broadcaster) info.
//!
//! Endpoints are the ones the official web player uses:
//! - `POST live.sooplive.com/afreeca/player_live_api.php` → live status, nickname,
//!   broadcast number, resolution and quality presets (only while live).
//! - `GET chapi.sooplive.co.kr/api/{id}/station` → nickname and whether the
//!   station exists (used when the station is offline).
//!
//! Response parsing is split from HTTP so it can be unit-tested with fixtures.

use serde_json::Value;
use std::time::Duration;
use thiserror::Error;
use ureq::{
    Agent,
    tls::{RootCerts, TlsConfig, TlsProvider},
};

const LIVE_API: &str = "https://live.sooplive.com/afreeca/player_live_api.php";
const STATION_API: &str = "https://chapi.sooplive.co.kr/api";
const PLAYER_ORIGIN: &str = "https://play.sooplive.com";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) crewcam";

/// `CHANNEL.RESULT` while the station is broadcasting.
const RESULT_LIVE: i64 = 1;
/// `CHANNEL.RESULT` when the broadcast needs a logged-in viewer (e.g. age-restricted).
const RESULT_LOGIN_REQUIRED: i64 = -6;
/// Station API `code` for an unknown station id.
const STATION_NOT_FOUND: i64 = 9000;

/// A quality option the player offers, e.g. `{label: "1080p", name: "original"}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewPreset {
    pub label: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveInfo {
    pub broadcast_no: u64,
    pub title: String,
    /// Source resolution as `(width, height)`, when reported.
    pub resolution: Option<(u32, u32)>,
    pub presets: Vec<ViewPreset>,
    pub password_protected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Broadcast {
    Offline,
    Live(LiveInfo),
    /// Broadcasting, but the API only reveals details to logged-in viewers.
    LoginRequired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationStatus {
    pub id: String,
    pub nickname: Option<String>,
    pub broadcast: Broadcast,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LookupError {
    #[error("없는 방송국이에요")]
    NotFound,
    #[error("네트워크 오류: {0}")]
    Network(String),
    #[error("응답을 해석하지 못했어요: {0}")]
    Parse(String),
}

impl From<ureq::Error> for LookupError {
    fn from(e: ureq::Error) -> Self {
        LookupError::Network(e.to_string())
    }
}

/// What the live API told us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveProbe {
    pub result: i64,
    pub nickname: Option<String>,
    pub live: Option<LiveInfo>,
}

fn int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn resolution(v: &Value) -> Option<(u32, u32)> {
    let (w, h) = v.as_str()?.split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Parses a `player_live_api.php` response body.
pub fn parse_live(body: &str) -> Result<LiveProbe, LookupError> {
    let json: Value = serde_json::from_str(body).map_err(|e| LookupError::Parse(e.to_string()))?;
    let ch = json
        .get("CHANNEL")
        .ok_or_else(|| LookupError::Parse("CHANNEL 필드가 없어요".into()))?;
    let result = ch
        .get("RESULT")
        .and_then(int)
        .ok_or_else(|| LookupError::Parse("RESULT 필드가 없어요".into()))?;
    let nickname = ch.get("BJNICK").and_then(text);

    let live = if result == RESULT_LIVE {
        let broadcast_no = ch
            .get("BNO")
            .and_then(int)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| LookupError::Parse("BNO 필드가 없어요".into()))?;
        let presets = ch
            .get("VIEWPRESET")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|p| {
                        Some(ViewPreset {
                            label: text(p.get("label")?)?,
                            name: text(p.get("name")?)?,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(LiveInfo {
            broadcast_no,
            title: ch.get("TITLE").and_then(text).unwrap_or_default(),
            resolution: ch.get("RESOLUTION").and_then(resolution),
            presets,
            password_protected: ch.get("BPWD").and_then(Value::as_str) == Some("Y"),
        })
    } else {
        None
    };

    Ok(LiveProbe {
        result,
        nickname,
        live,
    })
}

/// Server addresses and tickets the Grid agent needs to join a live broadcast.
/// All of it comes from the same `player_live_api.php` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinInfo {
    pub bj_id: String,
    pub broadcast_no: u64,
    pub parent_broadcast_no: u64,
    /// Category code, e.g. `"00040019"`.
    pub category: String,
    /// Relay ("center") server the agent pulls the stream from.
    pub center: (String, u16),
    /// Gateway server that issues the viewing ticket.
    pub gateway: (String, u16),
    pub fan_ticket: String,
    /// Login ticket; empty for guests.
    pub ticket: String,
    /// Source supports a separate 1440p→1080p ladder (`S1440P`).
    pub supports_1440p: bool,
    /// Broadcaster's configured bitrate in kbps (`BPS`). The agent needs it
    /// (`SETBPS`) to start relaying; without it INIT_BROAD never completes.
    pub bitrate_kbps: Option<u32>,
}

/// Parses the join fields from a `player_live_api.php` response. `None` when
/// the broadcast is not live (or the fields are missing).
pub fn parse_join(body: &str) -> Result<Option<JoinInfo>, LookupError> {
    let json: Value = serde_json::from_str(body).map_err(|e| LookupError::Parse(e.to_string()))?;
    let Some(ch) = json.get("CHANNEL") else {
        return Err(LookupError::Parse("CHANNEL 필드가 없어요".into()));
    };
    if ch.get("RESULT").and_then(int) != Some(RESULT_LIVE) {
        return Ok(None);
    }
    let s = |k: &str| ch.get(k).and_then(text);
    let n = |k: &str| ch.get(k).and_then(int);
    let port = |k: &str| n(k).and_then(|p| u16::try_from(p).ok());
    let join = (|| {
        Some(JoinInfo {
            bj_id: s("BJID")?,
            broadcast_no: u64::try_from(n("BNO")?).ok()?,
            parent_broadcast_no: n("PBNO").and_then(|p| u64::try_from(p).ok()).unwrap_or(0),
            category: s("CATE").unwrap_or_default(),
            center: (s("CTIP")?, port("CTPT")?),
            gateway: (s("GWIP")?, port("GWPT")?),
            fan_ticket: s("FTK").unwrap_or_default(),
            ticket: s("TK").unwrap_or_default(),
            supports_1440p: n("S1440P").is_some_and(|v| v > 0),
            bitrate_kbps: n("BPS")
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0),
        })
    })();
    join.map(Some)
        .ok_or_else(|| LookupError::Parse("접속 정보(CTIP/GWIP 등)가 없어요".into()))
}

/// Parses a station API response body into the station's nickname.
pub fn parse_station(body: &str) -> Result<Option<String>, LookupError> {
    let json: Value = serde_json::from_str(body).map_err(|e| LookupError::Parse(e.to_string()))?;
    if json.get("code").and_then(int) == Some(STATION_NOT_FOUND) {
        return Err(LookupError::NotFound);
    }
    let station = json
        .get("station")
        .ok_or_else(|| LookupError::Parse("station 필드가 없어요".into()))?;
    Ok(station.get("user_nick").and_then(text))
}

/// Blocking HTTP client for the SOOP web API. Cheap to clone. Call it from a
/// background thread.
#[derive(Clone)]
pub struct SoopClient {
    agent: Agent,
}

impl Default for SoopClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SoopClient {
    pub fn new() -> Self {
        let config = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            // The station API answers unknown ids with a non-2xx status and a JSON body.
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    // Windows' own certificates; the default ones miss some sites.
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Self {
            agent: Agent::new_with_config(config),
        }
    }

    fn live_raw(&self, id: &str) -> Result<String, LookupError> {
        let form = [
            ("bid", id),
            ("bno", ""),
            ("type", "live"),
            ("pwd", ""),
            ("player_type", "html5"),
            ("stream_type", "common"),
            ("mode", "landing"),
            ("from_api", "0"),
        ];
        Ok(self
            .agent
            .post(LIVE_API)
            .header("Origin", PLAYER_ORIGIN)
            .header("Referer", format!("{PLAYER_ORIGIN}/{id}"))
            .send_form(form)?
            .body_mut()
            .read_to_string()?)
    }

    fn station_raw(&self, id: &str) -> Result<String, LookupError> {
        Ok(self
            .agent
            .get(format!("{STATION_API}/{id}/station"))
            .call()?
            .body_mut()
            .read_to_string()?)
    }

    /// Fetches what the Grid agent needs to join `id`'s live broadcast.
    /// `Ok(None)` when the station is not live.
    pub fn join_info(&self, id: &str) -> Result<Option<JoinInfo>, LookupError> {
        parse_join(&self.live_raw(id)?)
    }

    /// Fetches a station's live status and nickname.
    pub fn lookup(&self, id: &str) -> Result<StationStatus, LookupError> {
        let probe = parse_live(&self.live_raw(id)?)?;
        let (nickname, broadcast) = match (probe.result, probe.live) {
            (RESULT_LIVE, Some(info)) => (probe.nickname, Broadcast::Live(info)),
            (RESULT_LOGIN_REQUIRED, _) => {
                let nick = probe.nickname.or(parse_station(&self.station_raw(id)?)?);
                (nick, Broadcast::LoginRequired)
            }
            _ => (parse_station(&self.station_raw(id)?)?, Broadcast::Offline),
        };
        Ok(StationStatus {
            id: id.to_string(),
            nickname,
            broadcast,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from real responses (2026-12).
    const LIVE_ON: &str = r#"{"CHANNEL":{"geo_cc":"KR","RESULT":1,"BNO":"299241905","BJID":"abc123",
        "BJNICK":"방송인.","TITLE":"오늘의 방송","BPWD":"N","RESOLUTION":"1920x1080",
        "VIEWPRESET":[{"label":"360p","name":"sd"},{"label":"1080p","name":"original"},{"label":"자동","name":"auto"}]}}"#;
    const LIVE_OFF: &str =
        r#"{"CHANNEL":{"geo_cc":"KR","geo_rc":"41","ISSP":0,"RESULT":0,"GDPR":false}}"#;
    const LIVE_LOGIN: &str = r#"{"CHANNEL":{"RESULT":-6}}"#;
    const STATION_OK: &str =
        r#"{"station":{"user_id":"abc123","user_nick":"방송인."},"broad":null}"#;
    const STATION_MISSING: &str = r#"{"code":9000,"message":"The channel does not exist."}"#;

    #[test]
    fn live_response() {
        let p = parse_live(LIVE_ON).unwrap();
        assert_eq!(p.result, 1);
        assert_eq!(p.nickname.as_deref(), Some("방송인."));
        let live = p.live.unwrap();
        assert_eq!(live.broadcast_no, 299241905);
        assert_eq!(live.resolution, Some((1920, 1080)));
        assert_eq!(live.title, "오늘의 방송");
        assert!(!live.password_protected);
        assert!(
            live.presets
                .iter()
                .any(|v| v.label == "1080p" && v.name == "original")
        );
    }

    #[test]
    fn offline_and_login_required() {
        let p = parse_live(LIVE_OFF).unwrap();
        assert_eq!((p.result, p.nickname, p.live), (0, None, None));
        assert_eq!(parse_live(LIVE_LOGIN).unwrap().result, -6);
    }

    #[test]
    fn result_as_string_is_accepted() {
        let p = parse_live(r#"{"CHANNEL":{"RESULT":"0"}}"#).unwrap();
        assert_eq!(p.result, 0);
    }

    #[test]
    fn station_response() {
        assert_eq!(
            parse_station(STATION_OK).unwrap().as_deref(),
            Some("방송인.")
        );
        assert_eq!(parse_station(STATION_MISSING), Err(LookupError::NotFound));
    }

    #[test]
    fn join_fields() {
        let body = r#"{"CHANNEL":{"RESULT":1,"BNO":"299241905","PBNO":"0","BJID":"abc123",
            "CATE":"00040019","CTIP":"118.222.182.142","CTPT":"19000","GWIP":"118.218.125.114",
            "GWPT":"3456","FTK":"f00_abc123_299241905_html5_1","S1440P":-1,"BPS":"8000"}}"#;
        let j = parse_join(body).unwrap().unwrap();
        assert_eq!(j.bj_id, "abc123");
        assert_eq!(j.broadcast_no, 299241905);
        assert_eq!(j.center, ("118.222.182.142".into(), 19000));
        assert_eq!(j.gateway, ("118.218.125.114".into(), 3456));
        assert_eq!(j.ticket, "");
        assert!(!j.supports_1440p);
        assert_eq!(j.bitrate_kbps, Some(8000));
        assert_eq!(parse_join(LIVE_OFF).unwrap(), None);
        assert!(matches!(parse_join(LIVE_ON), Err(LookupError::Parse(_))));
    }

    #[test]
    fn malformed_bodies_are_parse_errors() {
        assert!(matches!(parse_live("<html>"), Err(LookupError::Parse(_))));
        assert!(matches!(parse_live("{}"), Err(LookupError::Parse(_))));
        assert!(matches!(parse_station("{}"), Err(LookupError::Parse(_))));
    }
}
