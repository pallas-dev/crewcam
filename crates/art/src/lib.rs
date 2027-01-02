//! The frames, pictures and effects crewcam comes with. Most are drawn rather
//! than shipped as files, so borders are as thick and corners as round
//! whatever the slots' proportions; [`files`] has the others.
//!
//! Everything is measured in shares of the shorter side, from the middle:
//! `x` to the right and `y` down.

/// What a slot leaves of a picture drawn for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fit {
    /// Cut to a circle.
    pub round: bool,
    /// The edge the name is at over the picture, as a step across and down: (0, 1)
    /// for the bottom, (0, 0) for none.
    pub name: (i8, i8),
}

mod away;
mod draw;
pub mod files;
mod frames;
mod scenes;

pub use files::EffectPreset;
pub use frames::FramePreset;
pub use scenes::Scene;
