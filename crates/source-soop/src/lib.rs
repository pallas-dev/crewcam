//! SOOP integration for crewcam.
//!
//! - [`parse_station`] turns whatever the user pastes (a station URL, a player
//!   URL or a bare id) into a [`StationRef`].
//! - [`SoopClient`] looks up live status and nicknames.
//!
//! - [`grid`] receives the stream through the SOOP Grid agent.

mod api;
pub mod grid;
pub mod launcher;
pub mod media;

pub use api::{
    Broadcast, JoinInfo, LiveInfo, LiveProbe, LookupError, SoopClient, StationStatus, ViewPreset,
    parse_join, parse_live, parse_station as parse_station_response,
};
use thiserror::Error;

/// Hosts whose URLs carry a station id. Legacy AfreecaTV hosts are accepted
/// because old links are still shared around.
const KNOWN_DOMAINS: &[&str] = &["sooplive.co.kr", "sooplive.com", "afreecatv.com"];

/// A reference to a SOOP station parsed from user input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationRef {
    /// Station (broadcaster) id, lower-cased.
    pub id: String,
    /// Broadcast number, present only for player URLs like
    /// `play.sooplive.com/{id}/{bno}`.
    pub broadcast_no: Option<u64>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("입력이 비어 있어요")]
    Empty,
    #[error("SOOP 주소가 아니에요: {0}")]
    UnknownHost(String),
    #[error("주소에서 방송국 아이디를 찾지 못했어요")]
    MissingId,
    #[error("방송국 아이디에 쓸 수 없는 문자가 있어요: {0}")]
    InvalidId(String),
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parses a station URL or bare id.
///
/// Accepted forms include `ch.sooplive.co.kr/{id}`, `www.sooplive.com/station/{id}`,
/// `play.sooplive.com/{id}/{bno}`, `bj.afreecatv.com/{id}` and a plain `{id}`,
/// with or without scheme, query string or fragment.
pub fn parse_station(input: &str) -> Result<StationRef, ParseError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(ParseError::Empty);
    }

    // Bare id.
    if !input.contains(['/', '.', ':']) {
        return if valid_id(input) {
            Ok(StationRef {
                id: input.to_ascii_lowercase(),
                broadcast_no: None,
            })
        } else {
            Err(ParseError::InvalidId(input.to_string()))
        };
    }

    let rest = input.split_once("://").map_or(input, |(_, r)| r);
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();

    let known = KNOWN_DOMAINS
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")));
    if !known {
        return Err(ParseError::UnknownHost(host));
    }

    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let mut first = segments.next().ok_or(ParseError::MissingId)?;
    if first.eq_ignore_ascii_case("station") {
        first = segments.next().ok_or(ParseError::MissingId)?;
    }
    if !valid_id(first) {
        return Err(ParseError::InvalidId(first.to_string()));
    }

    let broadcast_no = if host.starts_with("play.") {
        segments.next().and_then(|s| s.parse().ok())
    } else {
        None
    };

    Ok(StationRef {
        id: first.to_ascii_lowercase(),
        broadcast_no,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(input: &str) -> String {
        parse_station(input).unwrap().id
    }

    #[test]
    fn accepts_common_forms() {
        assert_eq!(id("https://ch.sooplive.co.kr/abc123"), "abc123");
        assert_eq!(id("ch.sooplive.co.kr/abc123/"), "abc123");
        assert_eq!(id("https://www.sooplive.com/station/Abc_123"), "abc_123");
        assert_eq!(
            id("https://sooplive.com/station/abc123?tab=vod#x"),
            "abc123"
        );
        assert_eq!(id("https://bj.afreecatv.com/abc123"), "abc123");
        assert_eq!(id("  abc123  "), "abc123");
    }

    #[test]
    fn player_url_carries_broadcast_number() {
        let r = parse_station("https://play.sooplive.com/abc123/281234567").unwrap();
        assert_eq!(
            r,
            StationRef {
                id: "abc123".into(),
                broadcast_no: Some(281234567)
            }
        );
        let r = parse_station("https://play.sooplive.com/abc123").unwrap();
        assert_eq!(r.broadcast_no, None);
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(parse_station("   "), Err(ParseError::Empty));
        assert!(matches!(
            parse_station("https://example.com/abc"),
            Err(ParseError::UnknownHost(_))
        ));
        assert!(matches!(
            parse_station("https://notsooplive.com/abc"),
            Err(ParseError::UnknownHost(_))
        ));
        assert_eq!(
            parse_station("https://ch.sooplive.co.kr/"),
            Err(ParseError::MissingId)
        );
        assert_eq!(
            parse_station("https://www.sooplive.com/station"),
            Err(ParseError::MissingId)
        );
        assert!(matches!(
            parse_station("아이디"),
            Err(ParseError::InvalidId(_))
        ));
    }
}
