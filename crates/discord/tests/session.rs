//! Whole connections against a stand-in for Discord.

#[path = "../examples/fake_discord/fake.rs"]
mod fake;

use crewcam_discord::{Config, Discord, Snapshot, Status};
use fake::{Fake, Shared, person};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const APP: &str = "123456789012345678";

struct Setup {
    fake: Shared,
    config: Config,
    file: PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

fn setup(name: &str, fake: Fake) -> Setup {
    let tag = format!("crewcam-test-{}-{name}-", std::process::id());
    let fake = Arc::new(Mutex::new(fake));
    let file = std::env::temp_dir().join(format!("{tag}token"));
    let mut config = Config::new(Some(file.clone()));
    config.pipe = format!(r"\\.\pipe\{tag}");
    config.token_url = fake::serve(&config.pipe, fake.clone());
    Setup { fake, config, file }
}

fn room() -> Fake {
    Fake {
        channel: json!({"id": "900", "name": "합방",
                        "voice_states": [person("1", "김민교"), person("2", "맛지")]}),
        ..Default::default()
    }
}

/// Waits for the connection to look like `want`.
fn until(d: &Discord, what: &str, want: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let s = d.snapshot();
        if want(&s) {
            return s;
        }
        assert!(Instant::now() < end, "{what}: {s:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn members(s: &Snapshot) -> Vec<&str> {
    let c = s.channel.as_ref();
    c.map(|c| c.members.iter().map(|m| m.name.as_str()).collect())
        .unwrap_or_default()
}

fn speaking(s: &Snapshot) -> Vec<&str> {
    let c = s.channel.as_ref();
    let mut v: Vec<_> = c
        .map(|c| c.speaking.iter().map(String::as_str).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn asked(s: &Setup) -> usize {
    let f = s.fake.lock().unwrap();
    f.seen.iter().filter(|v| v["cmd"] == "AUTHORIZE").count()
}

fn send(s: &Setup, event: &str, data: serde_json::Value) {
    s.fake.lock().unwrap().events.push((event.into(), data));
}

/// Everyone is in and all subscriptions of channel `id` have arrived.
fn joined(s: &Setup, id: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let n = {
            let f = s.fake.lock().unwrap();
            f.seen
                .iter()
                .filter(|v| v["cmd"] == "SUBSCRIBE" && v["args"]["channel_id"] == id)
                .count()
        };
        if n == 5 {
            return;
        }
        assert!(Instant::now() < end, "subscribed to {n} of {id}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn approves_once_and_follows_speech() {
    let s = setup("speech", room());
    let d = Discord::start(s.config.clone());
    // Nothing pops up unless asked for.
    d.resume(APP);
    std::thread::sleep(Duration::from_millis(300));
    until(&d, "off", |s| s.status == Status::Off);
    assert_eq!(asked(&s), 0);

    d.connect(APP);
    let now = until(&d, "members", |s| members(s).len() == 2);
    assert_eq!(now.status, Status::Ready);
    assert_eq!(members(&now), ["김민교", "맛지"]);
    joined(&s, "900");

    send(
        &s,
        "SPEAKING_START",
        json!({"channel_id": "900", "user_id": "2"}),
    );
    until(&d, "start", |s| speaking(s) == ["2"]);
    send(
        &s,
        "SPEAKING_START",
        json!({"channel_id": "900", "user_id": "1"}),
    );
    until(&d, "both", |s| speaking(s) == ["1", "2"]);
    send(
        &s,
        "SPEAKING_STOP",
        json!({"channel_id": "900", "user_id": "2"}),
    );
    until(&d, "stop", |s| speaking(s) == ["1"]);
    // Another channel's speech is none of ours.
    send(
        &s,
        "SPEAKING_START",
        json!({"channel_id": "1", "user_id": "2"}),
    );
    send(&s, "VOICE_STATE_CREATE", person("3", "새 사람"));
    let now = until(&d, "newcomer", |s| members(s).len() == 3);
    assert_eq!(speaking(&now), ["1"]);

    // To another channel, and out of it.
    s.fake.lock().unwrap().channel =
        json!({"id": "901", "name": "둘", "voice_states": [person("4", "누구")]});
    // (Selecting is not tied to a channel, so it gets through.)
    send(&s, "VOICE_CHANNEL_SELECT", json!({"channel_id": "901"}));
    let now = until(&d, "moved", |s| members(s) == ["누구"]);
    assert!(speaking(&now).is_empty());
    joined(&s, "901");
    s.fake.lock().unwrap().channel = json!(null);
    send(&s, "VOICE_CHANNEL_SELECT", json!({"channel_id": null}));
    let now = until(&d, "left", |s| s.channel.is_none());
    assert_eq!(now.status, Status::Ready);

    // The approval is remembered by the next start.
    drop(d);
    s.fake.lock().unwrap().channel = room().channel;
    let d = Discord::start(s.config.clone());
    d.resume(APP);
    until(&d, "resumed", |s| members(s).len() == 2);
    assert_eq!(asked(&s), 1);

    // Until the user disconnects.
    d.disconnect();
    until(&d, "off", |s| {
        s.status == Status::Off && s.channel.is_none()
    });
    assert!(!s.file.exists());
}

#[test]
fn comes_back_after_discord_restarts() {
    let s = setup("restart", room());
    let d = Discord::start(s.config.clone());
    d.connect(APP);
    until(&d, "ready", |s| members(s).len() == 2);
    joined(&s, "900");
    send(
        &s,
        "SPEAKING_START",
        json!({"channel_id": "900", "user_id": "1"}),
    );
    until(&d, "start", |s| speaking(s) == ["1"]);
    s.fake.lock().unwrap().hang_up = true;
    // No light is left on while it is gone.
    until(&d, "gone", |s| s.channel.is_none());
    let now = until(&d, "back", |s| members(s).len() == 2);
    assert!(speaking(&now).is_empty());
    assert_eq!(asked(&s), 1);
}

#[test]
fn renews_a_token_discord_no_longer_takes() {
    let s = setup(
        "renew",
        Fake {
            renews: true,
            wants_redirect: true,
            ..room()
        },
    );
    let d = Discord::start(s.config.clone());
    d.connect(APP);
    until(&d, "ready", |s| s.status == Status::Ready);
    // The first try went without the redirect.
    let redeemed = |f: &Fake| {
        let codes = f.forms.iter().filter(|f| f.contains("code=the-code"));
        codes.count()
    };
    assert_eq!(redeemed(&s.fake.lock().unwrap()), 2);
    drop(d);

    s.fake.lock().unwrap().good.clear();
    let d = Discord::start(s.config.clone());
    d.resume(APP);
    until(&d, "renewed", |s| s.status == Status::Ready);
    drop(d);

    // And when it cannot be renewed the user is told, not asked out of the blue.
    {
        let mut f = s.fake.lock().unwrap();
        f.good.clear();
        f.renews = false;
    }
    let d = Discord::start(s.config.clone());
    d.resume(APP);
    until(&d, "ended", |s| matches!(s.status, Status::Failed(_)));
    assert_eq!(asked(&s), 1);
    d.connect(APP);
    until(&d, "again", |s| s.status == Status::Ready);
    assert_eq!(asked(&s), 2);
}

#[test]
fn says_what_is_wrong() {
    let s = setup(
        "wrong",
        Fake {
            refuse: Some("OAuth2 Error: invalid_scope: nope".into()),
            ..room()
        },
    );
    let d = Discord::start(s.config.clone());
    d.connect("100000000000000000");
    until(
        &d,
        "id",
        |s| matches!(&s.status, Status::Failed(e) if e.contains("ID")),
    );
    d.connect(APP);
    until(
        &d,
        "scope",
        |s| matches!(&s.status, Status::Failed(e) if e.contains("계정")),
    );

    // Said before Discord asks for approval, not after.
    let before = asked(&s);
    s.fake.lock().unwrap().private = true;
    d.connect(APP);
    until(
        &d,
        "public client",
        |s| matches!(&s.status, Status::Failed(e) if e.contains("Public Client")),
    );
    assert_eq!(asked(&s), before);

    let mut nowhere = s.config.clone();
    nowhere.pipe += "none-";
    let d = Discord::start(nowhere);
    d.connect(APP);
    until(&d, "none", |s| s.status == Status::NoDiscord);
}
