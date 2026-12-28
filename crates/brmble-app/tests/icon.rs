//! The icon of the program: is it the logo, and is it in the program? To make it again after a change of
//! the logo or of the colours:
//!
//! ```text
//! cargo test -p brmble-app --test icon -- --ignored
//! ```
#![cfg(windows)]

use std::path::{Path, PathBuf};

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::{ExtendedColorType, ImageFormat, Rgba, RgbaImage, imageops};
use object::LittleEndian as LE;
use object::pe::{RT_GROUP_ICON, RT_ICON};
use object::read::pe::{PeFile64, ResourceDirectory, ResourceNameOrId};
use resvg::{tiny_skia, usvg};

/// In pixels: for 100 % to 400 % of the usual size, and for the large views of Windows.
const SIZES: [u32; 7] = [16, 20, 24, 32, 48, 64, 256];
/// The colours of the logo in the title bar and of what is behind it: `INK` and `SIDE` in `view/look.rs`.
/// Without something behind it, a dark logo is gone on a dark taskbar.
const LOGO: &str = "#161f30";
const BEHIND: &str = "#e8edf5";
/// The part of the height that the logo takes. The rest is a margin on both sides.
const HEIGHT: f32 = 0.92;

fn here(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(file)
}

/// The logo in this size, unchanged in form.
fn draw(size: u32) -> RgbaImage {
    let logo = std::fs::read_to_string(here("assets/logo.svg")).unwrap();
    let options = usvg::Options::default();
    let form = usvg::Tree::from_str(&logo, &options).unwrap();
    let form = form.root().abs_bounding_box();
    let scale = HEIGHT * 1024. / form.height();
    let (x, y) = (form.x() + form.width() / 2., form.y() + form.height() / 2.);
    let paths = &logo[logo.find("<path").unwrap()..logo.rfind("</svg>").unwrap()];
    let paths = paths.replace("fill=\"#000\"", &format!("fill=\"{LOGO}\""));
    let icon = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
        <rect width="1024" height="1024" rx="180" fill="{BEHIND}"/>
        <g transform="translate(512 512) scale({scale}) translate(-{x} -{y})">{paths}</g></svg>"#
    );
    let icon = usvg::Tree::from_str(&icon, &options).unwrap();
    let mut drawn = tiny_skia::Pixmap::new(size, size).unwrap();
    let scale = size as f32 / 1024.;
    let scale = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&icon, scale, &mut drawn.as_mut());
    let pixels = drawn.pixels().iter().flat_map(|pixel| {
        let pixel = pixel.demultiply();
        [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
    });
    RgbaImage::from_raw(size, size, pixels.collect()).unwrap()
}

fn number(bytes: &[u8]) -> usize {
    let digits = bytes.iter().rev();
    digits.fold(0, |number, byte| number << 8 | usize::from(*byte))
}

/// The pictures in the file, each with its size.
fn pictures(icon: &[u8]) -> Vec<(u32, &[u8])> {
    let (entries, _) = icon[6..].as_chunks::<16>();
    let entries = entries.iter().take(number(&icon[4..6]));
    let picture = |entry: &[u8; 16]| {
        // One byte is too small for 256.
        let size = if entry[0] == 0 { 256 } else { entry[0].into() };
        let (length, begin) = (number(&entry[8..12]), number(&entry[12..16]));
        (size, begin..begin + length)
    };
    let found = entries.map(picture);
    found.map(|(size, place)| (size, &icon[place])).collect()
}

#[test]
fn every_size_of_the_icon_is_the_logo() {
    let icon = std::fs::read(here("assets/brmble.ico")).unwrap();
    let pictures = pictures(&icon);
    assert_eq!(pictures.iter().map(|it| it.0).collect::<Vec<_>>(), SIZES);
    for (size, picture) in pictures {
        let picture = image::load_from_memory_with_format(picture, ImageFormat::Png).unwrap();
        let (picture, logo) = (picture.into_rgba8(), draw(size));
        assert_eq!(picture.dimensions(), logo.dimensions());
        // Another processor can round differently.
        let pairs = picture.as_raw().iter().zip(logo.as_raw());
        let most = pairs.map(|(one, other)| one.abs_diff(*other)).max();
        assert!(most <= Some(2), "{size} px: {most:?}");
    }
}

/// GPUI takes the icon with number 1 for its window, and Windows takes the first one for the file.
#[test]
fn the_program_has_the_icon() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_brmble-app")).unwrap();
    let file = PeFile64::parse(&*program).unwrap();
    let sections = file.section_table();
    let resources = file.data_directories();
    let resources = resources.resource_directory(&*program, &sections);
    let resources = resources.unwrap().expect("the program has no resources");
    let all = |kind| all(&resources, kind, &sections, &program);

    let groups = all(RT_GROUP_ICON);
    let [(1, group)] = &groups[..] else {
        panic!("{} icons, the first is {:?}", groups.len(), groups.first());
    };
    let parts = all(RT_ICON);
    let icon = std::fs::read(here("assets/brmble.ico")).unwrap();
    let pictures = pictures(&icon);
    let (entries, _) = group[6..].as_chunks::<14>();
    assert_eq!(entries.len(), pictures.len());
    for (entry, (size, picture)) in entries.iter().zip(pictures) {
        let id = number(&entry[12..14]);
        let part = parts.iter().find(|part| usize::from(part.0) == id);
        assert!(part.is_some_and(|part| part.1 == picture), "{size} px");
    }
}

/// What the program has of one kind, with the number of each.
fn all<'a>(
    resources: &ResourceDirectory<'a>,
    kind: u16,
    sections: &object::read::pe::SectionTable<'a>,
    program: &'a [u8],
) -> Vec<(u16, &'a [u8])> {
    let root = resources.root().unwrap();
    let is_kind = |name| matches!(name, ResourceNameOrId::Id(id) if id == kind);
    let kind = root.entries.iter().find(|it| is_kind(it.name_or_id()));
    let kind = kind.expect("nothing of this kind");
    let kind = kind.data(*resources).unwrap().table().unwrap();
    let one = |entry: &object::pe::ImageResourceDirectoryEntry| {
        let ResourceNameOrId::Id(id) = entry.name_or_id() else {
            panic!("it has a name");
        };
        // The next level is the language. There is only one.
        let languages = entry.data(*resources).unwrap().table().unwrap();
        let data = languages.entries[0].data(*resources).unwrap();
        let data = data.data().unwrap();
        let place = sections.pe_data_at(program, data.offset_to_data.get(LE));
        (id, &place.unwrap()[..data.size.get(LE) as usize])
    };
    kind.entries.iter().map(one).collect()
}

/// Not a test. It writes the icon, and a picture of all sizes on the taskbar of Windows 11, dark and light.
#[test]
#[ignore = "writes the icon"]
fn make_the_icon() {
    let drawn: Vec<_> = SIZES.map(draw).into_iter().collect();
    let frames = drawn.iter().map(|it| {
        let (width, height) = it.dimensions();
        IcoFrame::as_png(it.as_raw(), width, height, ExtendedColorType::Rgba8).unwrap()
    });
    let file = std::fs::File::create(here("assets/brmble.ico")).unwrap();
    let frames: Vec<_> = frames.collect();
    IcoEncoder::new(file).encode_images(&frames).unwrap();

    // The small ones once as they are, and once with each pixel four times as wide.
    let large = 4;
    let mut sheet = RgbaImage::new(1040, 600);
    for (half, ground) in [[32, 32, 32, 255], [243, 243, 243, 255]]
        .into_iter()
        .enumerate()
    {
        let top = half as u32 * 300;
        for y in top..top + 300 {
            for x in 0..sheet.width() {
                sheet.put_pixel(x, y, Rgba(ground));
            }
        }
        let mut left = 16;
        for it in &drawn {
            imageops::overlay(&mut sheet, it, left, i64::from(top) + 16);
            if it.width() <= 32 {
                let size = it.width() * large;
                let wide = imageops::resize(it, size, size, imageops::FilterType::Nearest);
                imageops::overlay(&mut sheet, &wide, left, i64::from(top) + 64);
                left += i64::from(size) + 16;
            } else {
                left += i64::from(it.width()) + 16;
            }
        }
    }
    sheet
        .save(here("../../docs/research/04-app/icon.png"))
        .unwrap();
}
