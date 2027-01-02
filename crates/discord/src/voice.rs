//! Who is in the voice channel, who speaks, and which broadcaster is who.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Someone in the voice channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Discord user id.
    pub id: String,
    /// As Discord shows them in this channel.
    pub name: String,
    /// Their other names (display name, username).
    pub others: Vec<String>,
}

/// The voice channel the user is in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub name: String,
    /// In the order Discord gives them, newcomers last.
    pub members: Vec<Member>,
    /// Ids of those speaking right now.
    pub speaking: HashSet<String>,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/// A `voice_states` entry or the data of a `VOICE_STATE_*` event.
pub fn member(v: &Value) -> Option<Member> {
    let user = &v["user"];
    let id = text(&user["id"])?;
    let mut names = [&v["nick"], &user["global_name"], &user["username"]]
        .into_iter()
        .filter_map(text);
    let name = names.next().unwrap_or_else(|| id.clone());
    let others = names.filter(|n| *n != name).collect();
    Some(Member { id, name, others })
}

impl Channel {
    /// From a `GET_SELECTED_VOICE_CHANNEL` answer.
    pub fn read(v: &Value) -> Option<Self> {
        Some(Self {
            id: text(&v["id"])?,
            name: text(&v["name"]).unwrap_or_default(),
            members: v["voice_states"]
                .as_array()
                .map(|a| a.iter().filter_map(member).collect())
                .unwrap_or_default(),
            speaking: HashSet::new(),
        })
    }

    /// Applies an event of this channel.
    pub fn apply(&mut self, event: &str, data: &Value) {
        match event {
            "SPEAKING_START" => {
                if let Some(id) = text(&data["user_id"]) {
                    self.speaking.insert(id);
                }
            }
            "SPEAKING_STOP" => {
                if let Some(id) = data["user_id"].as_str() {
                    self.speaking.remove(id);
                }
            }
            "VOICE_STATE_CREATE" | "VOICE_STATE_UPDATE" => {
                let Some(m) = member(data) else { return };
                // Muted in the middle of a word: no stop may follow.
                let state = &data["voice_state"];
                if ["mute", "self_mute", "suppress"]
                    .iter()
                    .any(|k| state[k] == true)
                {
                    self.speaking.remove(&m.id);
                }
                match self.members.iter_mut().find(|o| o.id == m.id) {
                    Some(old) => *old = m,
                    None => self.members.push(m),
                }
            }
            "VOICE_STATE_DELETE" => {
                if let Some(id) = data["user"]["id"].as_str() {
                    self.members.retain(|m| m.id != id);
                    self.speaking.remove(id);
                }
            }
            _ => {}
        }
    }
}

/// Only letters and digits, lower case: 「★ 김민교 」 and 「김민교」 are one name.
fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Long enough to mean something inside a longer name. A Korean given name
/// is two letters.
fn telling(name: &str) -> bool {
    let n = name.chars().count();
    n >= if name.is_ascii() { 4 } else { 2 }
}

/// Guesses who is who by name: `sources` are broadcasters as (id, names),
/// the result maps their ids to member ids. First the same names, then names
/// inside one another; anything that could be two people is left out.
pub fn match_names(sources: &[(&str, Vec<&str>)], members: &[&Member]) -> HashMap<String, String> {
    let sources: Vec<(&str, Vec<String>)> = sources
        .iter()
        .map(|(id, names)| (*id, names.iter().map(|n| plain(n)).collect()))
        .collect();
    let members: Vec<(&str, Vec<String>)> = members
        .iter()
        .map(|m| {
            let names = std::iter::once(&m.name).chain(&m.others);
            (m.id.as_str(), names.map(|n| plain(n)).collect())
        })
        .collect();
    let same = |a: &str, b: &str| !a.is_empty() && a == b;
    let within = |a: &str, b: &str| (telling(a) && b.contains(a)) || (telling(b) && a.contains(b));
    let mut found: HashMap<String, String> = HashMap::new();
    for alike in [&same as &dyn Fn(&str, &str) -> bool, &within] {
        let fits = |a: &[String], b: &[String]| a.iter().any(|a| b.iter().any(|b| alike(a, b)));
        let free_source = |id: &str| !found.contains_key(id);
        let free_member = |id: &str| !found.values().any(|v| v == id);
        let mut pairs = Vec::new();
        for (s, s_names) in sources.iter().filter(|(s, _)| free_source(s)) {
            for (m, m_names) in members.iter().filter(|(m, _)| free_member(m)) {
                if fits(s_names, m_names) {
                    pairs.push((*s, *m));
                }
            }
        }
        for (s, m) in &pairs {
            let rivals = pairs.iter().filter(|(a, b)| a == s || b == m).count();
            if rivals == 1 {
                found.insert(s.to_string(), m.to_string());
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state(id: &str, nick: &str) -> Value {
        json!({"nick": nick, "mute": false,
               "voice_state": {"mute": false, "self_mute": false},
               "user": {"id": id, "username": format!("user{id}"), "global_name": null}})
    }

    fn sample() -> Channel {
        Channel::read(&json!({"id": "9", "name": "합방",
            "voice_states": [state("1", "김민교"), state("2", "")]}))
        .unwrap()
    }

    #[test]
    fn people_come_speak_and_go() {
        let mut c = sample();
        assert_eq!(c.members[0].name, "김민교");
        assert_eq!(c.members[0].others, ["user1"]);
        // Without a nickname the username is shown.
        assert_eq!(c.members[1].name, "user2");

        c.apply("SPEAKING_START", &json!({"user_id": "1"}));
        assert!(c.speaking.contains("1"));
        c.apply("SPEAKING_STOP", &json!({"user_id": "1"}));
        assert!(c.speaking.is_empty());

        c.apply("VOICE_STATE_CREATE", &state("3", "새 사람"));
        c.apply("VOICE_STATE_UPDATE", &state("2", "새 이름"));
        let names: Vec<_> = c.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["김민교", "새 이름", "새 사람"]);

        c.apply("SPEAKING_START", &json!({"user_id": "3"}));
        c.apply("VOICE_STATE_DELETE", &state("3", "새 사람"));
        assert!(c.speaking.is_empty() && c.members.len() == 2);
    }

    #[test]
    fn muting_ends_speech() {
        let mut c = sample();
        c.apply("SPEAKING_START", &json!({"user_id": "1"}));
        let mut muted = state("1", "김민교");
        muted["voice_state"]["self_mute"] = true.into();
        c.apply("VOICE_STATE_UPDATE", &muted);
        assert!(c.speaking.is_empty());
    }

    fn matched(sources: &[(&str, &str)], members: &[(&str, &str)]) -> Vec<(String, String)> {
        let members: Vec<Member> = members
            .iter()
            .map(|(id, name)| Member {
                id: id.to_string(),
                name: name.to_string(),
                others: vec![],
            })
            .collect();
        let sources: Vec<_> = sources.iter().map(|(id, n)| (*id, vec![*n])).collect();
        let mut v: Vec<_> = match_names(&sources, &members.iter().collect::<Vec<_>>())
            .into_iter()
            .collect();
        v.sort();
        v
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn names_are_matched_loosely() {
        let got = matched(
            &[("a", "김민교."), ("b", "맛지!"), ("c", "Kiwi")],
            &[("1", "★민교"), ("2", "맛지"), ("3", "kiwi"), ("4", "누구")],
        );
        assert_eq!(got, pairs(&[("a", "1"), ("b", "2"), ("c", "3")]));
    }

    #[test]
    fn doubtful_names_are_left_to_the_user() {
        // Two people could be 민교; "ab" says nothing.
        assert!(matched(&[("a", "민교")], &[("1", "김민교"), ("2", "박민교")]).is_empty());
        assert!(matched(&[("a", "ab")], &[("1", "abcdef")]).is_empty());
        assert!(matched(&[("a", "!!")], &[("1", "??")]).is_empty());
        // The same name wins over a longer one that contains it.
        assert_eq!(
            matched(&[("a", "민교")], &[("1", "민교"), ("2", "김민교")]),
            pairs(&[("a", "1")])
        );
    }
}
