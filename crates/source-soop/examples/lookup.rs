//! Looks up stations against the real SOOP API.
//!
//! ```text
//! cargo run -p crewcam-source-soop --example lookup -- <url-or-id>...
//! ```

use crewcam_source_soop::{Broadcast, SoopClient, parse_station};

fn main() {
    let client = SoopClient::new();
    for arg in std::env::args().skip(1) {
        let station = match parse_station(&arg) {
            Ok(s) => s,
            Err(e) => {
                println!("{arg}: {e}");
                continue;
            }
        };
        match client.lookup(&station.id) {
            Ok(s) => {
                let nick = s.nickname.as_deref().unwrap_or("?");
                match s.broadcast {
                    Broadcast::Live(info) => println!(
                        "{} ({nick}): LIVE bno={} res={:?} presets=[{}] title={:?}",
                        s.id,
                        info.broadcast_no,
                        info.resolution,
                        info.presets
                            .iter()
                            .map(|p| p.label.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                        info.title,
                    ),
                    Broadcast::LoginRequired => println!("{} ({nick}): LIVE, 로그인 필요", s.id),
                    Broadcast::Offline => println!("{} ({nick}): OFFLINE", s.id),
                }
            }
            Err(e) => println!("{}: {e}", station.id),
        }
    }
}
