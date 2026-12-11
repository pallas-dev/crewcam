//! Source ordering: manual drag order, sort modes and which sources are on air.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// A broadcaster added to crewcam.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// SOOP station id.
    pub id: String,
    /// Display name shown on the name tag.
    pub name: String,
    /// Whether the broadcast is currently live.
    pub live: bool,
    /// Monotonic counter assigned when the source was added.
    pub added_seq: u64,
    /// Whether the user wants this source in the output.
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortMode {
    /// The user's drag order.
    #[default]
    Manual,
    /// Name A→Z (Latin before Hangul, case-insensitive).
    NameAsc,
    /// Name Z→A.
    NameDesc,
    /// Order in which sources were added.
    Added,
    /// Live sources first, otherwise manual order.
    LiveFirst,
}

/// What happens to a visible source whose broadcast is offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflinePolicy {
    /// Drop it from the layout so the others close the gap.
    #[default]
    Hide,
    /// Keep its slot (shown as offline).
    Keep,
}

fn name_key(s: &Source) -> String {
    s.name.to_lowercase()
}

/// Returns the sources in display order. `sources` is the manual order; every
/// sort is stable, so ties keep the manual order.
pub fn sorted(sources: &[Source], mode: SortMode) -> Vec<&Source> {
    let mut out: Vec<&Source> = sources.iter().collect();
    let cmp: fn(&&Source, &&Source) -> Ordering = match mode {
        SortMode::Manual => return out,
        SortMode::NameAsc => |a, b| name_key(a).cmp(&name_key(b)),
        SortMode::NameDesc => |a, b| name_key(b).cmp(&name_key(a)),
        SortMode::Added => |a, b| a.added_seq.cmp(&b.added_seq),
        SortMode::LiveFirst => |a, b| b.live.cmp(&a.live),
    };
    out.sort_by(cmp);
    out
}

/// The sources that get a slot, in slot order.
pub fn on_air<'a>(display: &[&'a Source], policy: OfflinePolicy) -> Vec<&'a Source> {
    display
        .iter()
        .copied()
        .filter(|s| s.visible && (s.live || policy == OfflinePolicy::Keep))
        .collect()
}

/// How a drag-and-drop rearranges the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropAction {
    /// Source list: remove the dragged item and insert it at the target.
    Move,
    /// Preview canvas: exchange the two slots.
    Swap,
}

/// Applies a drag from `from_id` onto `to_id` to the list as currently
/// displayed under `mode`, and returns the new manual order. The caller then
/// switches the sort mode to [`SortMode::Manual`], so what the user sees is
/// exactly what they dropped. Returns `None` if either id is unknown or the
/// drop is a no-op.
pub fn apply_drop(
    sources: &[Source],
    mode: SortMode,
    from_id: &str,
    to_id: &str,
    action: DropAction,
) -> Option<Vec<Source>> {
    let mut display: Vec<Source> = sorted(sources, mode).into_iter().cloned().collect();
    let from = display.iter().position(|s| s.id == from_id)?;
    let to = display.iter().position(|s| s.id == to_id)?;
    if from == to {
        return None;
    }
    match action {
        DropAction::Swap => display.swap(from, to),
        DropAction::Move => {
            let item = display.remove(from);
            display.insert(to, item);
        }
    }
    Some(display)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(id: &str, name: &str, live: bool, seq: u64) -> Source {
        Source {
            id: id.into(),
            name: name.into(),
            live,
            added_seq: seq,
            visible: true,
        }
    }

    fn sample() -> Vec<Source> {
        vec![
            src("zed", "Zed", true, 1),
            src("doyun", "도윤", true, 2),
            src("aria", "aria", false, 3),
            src("kiwi", "Kiwi", true, 0),
        ]
    }

    fn ids(v: &[&Source]) -> Vec<String> {
        v.iter().map(|s| s.id.clone()).collect()
    }

    #[test]
    fn manual_keeps_order() {
        let s = sample();
        assert_eq!(
            ids(&sorted(&s, SortMode::Manual)),
            ["zed", "doyun", "aria", "kiwi"]
        );
    }

    #[test]
    fn name_sorts_case_insensitive_latin_then_hangul() {
        let s = sample();
        assert_eq!(
            ids(&sorted(&s, SortMode::NameAsc)),
            ["aria", "kiwi", "zed", "doyun"]
        );
        assert_eq!(
            ids(&sorted(&s, SortMode::NameDesc)),
            ["doyun", "zed", "kiwi", "aria"]
        );
    }

    #[test]
    fn added_and_live_first() {
        let s = sample();
        assert_eq!(
            ids(&sorted(&s, SortMode::Added)),
            ["kiwi", "zed", "doyun", "aria"]
        );
        // Stable: live ones keep manual order, offline goes last.
        assert_eq!(
            ids(&sorted(&s, SortMode::LiveFirst)),
            ["zed", "doyun", "kiwi", "aria"]
        );
    }

    #[test]
    fn offline_policy() {
        let mut s = sample();
        s[0].visible = false;
        let d = sorted(&s, SortMode::Manual);
        assert_eq!(ids(&on_air(&d, OfflinePolicy::Hide)), ["doyun", "kiwi"]);
        assert_eq!(
            ids(&on_air(&d, OfflinePolicy::Keep)),
            ["doyun", "aria", "kiwi"]
        );
    }

    #[test]
    fn move_while_sorted_freezes_displayed_order() {
        let s = sample();
        // Displayed A→Z: aria, kiwi, zed, doyun. Drag doyun onto aria.
        let out = apply_drop(&s, SortMode::NameAsc, "doyun", "aria", DropAction::Move).unwrap();
        let got: Vec<_> = out.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(got, ["doyun", "aria", "kiwi", "zed"]);
    }

    #[test]
    fn swap_exchanges_two_slots() {
        let s = sample();
        let out = apply_drop(&s, SortMode::Manual, "zed", "aria", DropAction::Swap).unwrap();
        let got: Vec<_> = out.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(got, ["aria", "doyun", "zed", "kiwi"]);
    }

    #[test]
    fn drop_on_self_or_unknown_is_none() {
        let s = sample();
        assert!(apply_drop(&s, SortMode::Manual, "zed", "zed", DropAction::Move).is_none());
        assert!(apply_drop(&s, SortMode::Manual, "zed", "nope", DropAction::Move).is_none());
    }
}
