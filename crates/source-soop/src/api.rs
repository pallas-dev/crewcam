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
    tls::{TlsConfig, TlsProvider},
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
    fn malformed_bodies_are_parse_errors() {
        assert!(matches!(parse_live("<html>"), Err(LookupError::Parse(_))));
        assert!(matches!(parse_live("{}"), Err(LookupError::Parse(_))));
        assert!(matches!(parse_station("{}"), Err(LookupError::Parse(_))));
    }
}
