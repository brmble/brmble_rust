//! Colours, font and pictures of the Letterbox design (`design/mockups/03-letterbox.html`).

use std::borrow::Cow;

use gpui::{App, AssetSource, SharedString, Svg, prelude::*, px, rgb, svg};

pub const FONT: &str = "Atkinson Hyperlegible Next";

// The mockup has these as oklch(). GPUI has no such colours, so they are converted to sRGB.
pub const BACKGROUND: u32 = 0xf8fafd;
pub const SIDE: u32 = 0xe8edf5;
pub const HOVER: u32 = 0xd6dfea;
pub const LINE: u32 = 0xc9d2dd;
pub const INK: u32 = 0x161f30;
pub const INK_SOFT: u32 = 0x4f5869;
pub const COBALT: u32 = 0x0647c1;
pub const COBALT_LIGHT: u32 = 0x245fd4;
pub const COBALT_SOFT: u32 = 0xd3e2fd;
pub const BAR: u32 = 0x222b3d;
pub const BAR_LIGHT: u32 = 0x344055;
/// Text on cobalt, on the bar and on red.
pub const PALE: u32 = 0xf7faff;
pub const RED: u32 = 0xa92227;
/// Under the mouse, behind pale text. Not in the mockup.
pub const RED_DARK: u32 = 0x8c1a1f;
pub const RED_SOFT: u32 = 0xfedbd7;
pub const RED_LIGHT: u32 = 0xfcc0ba;
/// The ring around what has the keyboard. Just outside sRGB in the mockup.
pub const FOCUS: u32 = 0xd95800;

macro_rules! pictures {
    ($($name:literal),* $(,)?) => {
        const PICTURES: &[(&str, &[u8])] = &[
            $((concat!($name, ".svg"), include_bytes!(concat!("../../assets/", $name, ".svg"))),)*
        ];
    };
}

pictures![
    "chevron-down",
    "chevron-right",
    "headphones",
    "headphones-off",
    "logo",
    "mic",
    "mic-off",
    "phone-off",
    "server",
    "settings",
    "speak",
    "window-close",
    "window-maximize",
    "window-minimize",
];

/// The files that are part of the program.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let found = PICTURES.iter().find(|(name, _)| *name == path);
        Ok(found.map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let names = PICTURES.iter().map(|(name, _)| *name);
        Ok(names
            .filter(|name| name.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

/// Windows has the letters that this font lacks, such as Cyrillic and emoji.
pub fn add_font(cx: &App) -> gpui::Result<()> {
    let font: &[u8] = include_bytes!("../../assets/atkinson-hyperlegible-next.ttf");
    cx.text_system().add_fonts(vec![Cow::Borrowed(font)])
}

/// A picture for the eye only: the name of the part around it says the same in words.
pub fn picture(name: &str, side: f32, colour: u32) -> Svg {
    svg()
        .path(format!("{name}.svg"))
        .size(px(side))
        .flex_none()
        .text_color(rgb(colour))
}
