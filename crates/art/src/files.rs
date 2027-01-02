//! What an image AI drew with crewcam's own prompts, shipped as files
//! (`assets`).

use serde::{Deserialize, Serialize};

/// An encoded picture in the binary.
#[derive(Clone, Copy)]
pub struct File {
    pub name: &'static str,
    pub bytes: &'static [u8],
}

impl PartialEq for File {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for File {}

impl std::fmt::Debug for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

macro_rules! file {
    ($name:literal) => {
        $crate::files::File {
            name: $name,
            bytes: include_bytes!(concat!("../assets/", $name)),
        }
    };
}
pub(crate) use file;

/// The slots a frame was drawn for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slots {
    /// A circle; otherwise square, or 16:9 if `wide`.
    pub round: bool,
    pub wide: bool,
    /// The name's plate is over the video, not past it.
    pub inside: bool,
    /// The edge or corner it is at, as a step across and down.
    pub name: (i8, i8),
    /// For names written downwards.
    pub down: bool,
    /// Text colour that reads on the plate.
    pub text: u32,
}

/// One drawing of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drawing {
    pub file: File,
    pub slots: Slots,
}

const DARK: u32 = 0x191F28;

const INSIDE: Slots = Slots {
    round: false,
    wide: false,
    inside: true,
    name: (0, 1),
    down: false,
    text: DARK,
};

const PAST: Slots = Slots {
    inside: false,
    ..INSIDE
};

const fn drawing(file: File, slots: Slots) -> Drawing {
    Drawing { file, slots }
}

/// The first of each is the one it is shown by.
pub(crate) static SAKURA: [Drawing; 6] = [
    drawing(file!("sakura-bottom.webp"), PAST),
    drawing(
        file!("sakura-top.webp"),
        Slots {
            name: (0, -1),
            ..PAST
        },
    ),
    drawing(
        file!("sakura-left.webp"),
        Slots {
            name: (-1, 0),
            down: true,
            ..PAST
        },
    ),
    drawing(file!("sakura-in-bottom.webp"), INSIDE),
    drawing(
        file!("sakura-in-top.webp"),
        Slots {
            name: (0, -1),
            ..INSIDE
        },
    ),
    drawing(
        file!("sakura-in-right.webp"),
        Slots {
            name: (1, 0),
            down: true,
            ..INSIDE
        },
    ),
];

pub(crate) static RIBBON: [Drawing; 4] = [
    drawing(file!("ribbon-bottom.webp"), PAST),
    drawing(
        file!("ribbon-left.webp"),
        Slots {
            name: (-1, 0),
            down: true,
            ..PAST
        },
    ),
    drawing(
        file!("ribbon-in-top.webp"),
        Slots {
            name: (0, -1),
            ..INSIDE
        },
    ),
    drawing(
        file!("ribbon-ring.webp"),
        Slots {
            round: true,
            ..INSIDE
        },
    ),
];

pub(crate) static DUCK: [Drawing; 1] = [drawing(
    file!("duck.webp"),
    Slots {
        name: (-1, 1),
        ..INSIDE
    },
)];

pub(crate) static CIRCUIT: [Drawing; 1] = [drawing(
    file!("circuit.webp"),
    Slots {
        name: (1, 0),
        down: true,
        text: 0xFFFFFF,
        ..INSIDE
    },
)];

pub(crate) static MOON: [Drawing; 1] = [drawing(
    file!("moon.webp"),
    Slots {
        round: true,
        text: 0xFFFFFF,
        ..PAST
    },
)];

pub(crate) static LEAVES: [Drawing; 1] =
    [drawing(file!("leaves.webp"), Slots { wide: true, ..PAST })];

/// Effects for the slots of those speaking, as pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectPreset {
    Lightning,
    Hearts,
}

impl EffectPreset {
    pub const ALL: [EffectPreset; 2] = [EffectPreset::Lightning, EffectPreset::Hearts];

    pub fn label(self) -> &'static str {
        match self {
            EffectPreset::Lightning => "번개 (사각형용)",
            EffectPreset::Hearts => "하트 (원형용)",
        }
    }

    pub fn file(self) -> File {
        match self {
            EffectPreset::Lightning => file!("lightning.webp"),
            EffectPreset::Hearts => file!("hearts.webp"),
        }
    }
}
