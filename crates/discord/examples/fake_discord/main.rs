//! Plays the Discord app for a debug build of crewcam, so the speaking light
//! can be tried without Discord:
//!
//! ```text
//! cargo run -p crewcam-discord --example fake_discord -- 이름1 이름2 …
//! ```
//!
//! It prints the variables to start crewcam with. The people take turns
//! speaking, a second and a half each, then all speak together.

mod fake;

use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() {
    let names: Vec<String> = std::env::args().skip(1).collect();
    let people: Vec<(String, String)> = (1..).map(|i| i.to_string()).zip(names).collect();
    let states: Vec<_> = people.iter().map(|(id, n)| fake::person(id, n)).collect();
    let shared = Arc::new(Mutex::new(fake::Fake {
        channel: json!({"id": "900", "name": "합방", "type": 2, "voice_states": states}),
        renews: true,
        ..Default::default()
    }));
    let prefix = r"\\.\pipe\crewcam-fake-";
    let url = fake::serve(prefix, shared.clone());
    println!("CREWCAM_DISCORD_PIPE={prefix}");
    println!("CREWCAM_DISCORD_TOKEN_URL={url}");
    let say = |event: &str, id: &str| {
        let data = json!({"user_id": id, "channel_id": "900"});
        shared.lock().unwrap().events.push((event.into(), data));
    };
    let wait = || std::thread::sleep(Duration::from_millis(1500));
    loop {
        for (id, _) in &people {
            say("SPEAKING_START", id);
            wait();
            say("SPEAKING_STOP", id);
        }
        people.iter().for_each(|(id, _)| say("SPEAKING_START", id));
        wait();
        people.iter().for_each(|(id, _)| say("SPEAKING_STOP", id));
        wait();
    }
}
