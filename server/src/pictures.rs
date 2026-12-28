//! Pictures that visitors send, for `luajoon.files`. Each is read and written anew, so what goes
//! out is a picture and nothing else: not where it was taken, and nothing that only looks like one.

use std::io::Cursor;
use std::sync::Arc;

use fast_image_resize::{ResizeOptions, Resizer};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::error::LimitErrorKind;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageError, ImageFormat, ImageReader, Limits};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use mlua::{Lua, Table};
use tokio::sync::Semaphore;

use crate::engine::Done;
use crate::web::Sent;

/// More than cameras and phones make. A tiny file can claim to be a picture that fills the memory.
const MAX_PIXELS: u64 = 100_000_000;
/// The most memory for reading one, in bytes.
const MAX_MEMORY: u64 = 512 * 1024 * 1024;
/// How many to work on at once, for all visitors together, since each can take much memory.
static PLACES: Semaphore = Semaphore::const_new(2);
/// Below this, faces and skies begin to show it.
const QUALITY: u8 = 82;
/// Real descriptions of colours are smaller than this, and it would be sent with each picture.
const MAX_PROFILE: usize = 16 * 1024;

pub struct Picture {
    width: u32,
    height: u32,
    /// Whether it is a PNG, and not a JPEG.
    png: bool,
    content: Vec<u8>,
}

impl Picture {
    pub fn table(self, lua: &Lua) -> mlua::Result<Table> {
        let (kind, ending) = if self.png { ("image/png", "png") } else { ("image/jpeg", "jpg") };
        let table = lua.create_table()?;
        table.set("width", self.width)?;
        table.set("height", self.height)?;
        table.set("kind", kind)?;
        table.set("ending", ending)?;
        table.set("content", lua.create_string(self.content)?)?;
        Ok(table)
    }
}

fn problem(e: ImageError) -> String {
    match e {
        ImageError::Unsupported(_) => UNKNOWN.into(),
        ImageError::Limits(e) if !matches!(e.kind(), LimitErrorKind::Unsupported { .. }) => TOO_LARGE.into(),
        // What the library says is about the inside of files, which nobody can do anything about.
        _ => "the picture is broken".into(),
    }
}

const UNKNOWN: &str = "this isn't a JPEG, PNG, WebP or GIF picture";
const TOO_LARGE: &str = "the picture has too many pixels";

/// The description of the colours, if it is for this kind of picture. Without it, photos from
/// many phones would look pale. The library gives colours in ink (CMYK) as light (RGB), for which
/// their description is wrong.
fn profile(decoder: &mut impl ImageDecoder) -> Option<Vec<u8>> {
    let profile = decoder.icc_profile().ok()??;
    let space: &[u8] = if decoder.color_type().has_color() { b"RGB " } else { b"GRAY" };
    (profile.len() <= MAX_PROFILE && profile.get(16..20) == Some(space)).then_some(profile)
}

/// Eight bits for each colour, and no transparency that isn't used.
fn simple(picture: DynamicImage) -> DynamicImage {
    let color = picture.color();
    let clear = color.has_alpha() && picture.to_rgba8().pixels().any(|p| p.0[3] < 255);
    match (color.has_color(), clear) {
        (true, true) => picture.into_rgba8().into(),
        (true, false) => picture.into_rgb8().into(),
        (false, true) => picture.into_luma_alpha8().into(),
        (false, false) => picture.into_luma8().into(),
    }
}

fn write(picture: &DynamicImage, png: bool, profile: Option<Vec<u8>>) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let (bytes, width, height) = (picture.as_bytes(), picture.width(), picture.height());
    let wrong = |e: &dyn std::fmt::Display| format!("can't write the picture: {e}");
    if png {
        let mut encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Default, FilterType::Adaptive);
        let _ = profile.map(|p| encoder.set_icc_profile(p));
        encoder.write_image(bytes, width, height, picture.color().into()).map_err(|e| wrong(&e))?;
    } else {
        let mut encoder = Encoder::new(&mut out, QUALITY);
        // As most cameras do it: colours need less detail than light. Progressive ones show all of the
        // picture early, and are smaller.
        encoder.set_sampling_factor(SamplingFactor::F_2_2);
        encoder.set_progressive(true);
        encoder.set_optimized_huffman_tables(true);
        if let Some(profile) = profile {
            encoder.add_icc_profile(&profile).map_err(|e| wrong(&e))?;
        }
        let color = if picture.color().has_color() { ColorType::Rgb } else { ColorType::Luma };
        let side = |n: u32| u16::try_from(n).map_err(|e| wrong(&e));
        encoder.encode(bytes, side(width)?, side(height)?, color).map_err(|e| wrong(&e))?;
    }
    Ok(out)
}

/// Read a picture, and write it so that no side is longer than `longest`.
fn work(content: &[u8], longest: u32) -> Result<Picture, String> {
    let mut reader = ImageReader::new(Cursor::new(content)).with_guessed_format().map_err(|e| e.to_string())?;
    let photo = reader.format().ok_or(UNKNOWN)? == ImageFormat::Jpeg;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(problem)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err("the picture is empty".into());
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS || decoder.total_bytes() > MAX_MEMORY {
        return Err(TOO_LARGE.into());
    }
    // Cameras write how they were held, and leave the turning to others.
    let turn = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let profile = profile(&mut decoder);
    let mut picture = simple(DynamicImage::from_decoder(decoder).map_err(problem)?);

    let scale = f64::from(longest.max(1)) / f64::from(width.max(height));
    if scale < 1.0 {
        let side = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
        let mut small = DynamicImage::new(side(width), side(height), picture.color());
        let resized = Resizer::new().resize(&picture, &mut small, &ResizeOptions::new());
        resized.map_err(|e| format!("can't make the picture smaller: {e}"))?;
        picture = small;
    }
    picture.apply_orientation(turn);

    let clear = picture.color().has_alpha();
    let mut content = write(&picture, clear, profile.clone())?;
    let mut png = clear;
    if !clear && !photo {
        // Drawings and screenshots are smaller and sharper as PNG, and photos much larger.
        let other = write(&picture, true, profile)?;
        if other.len() <= content.len() {
            (content, png) = (other, true);
        }
    }
    Ok(Picture { width: picture.width(), height: picture.height(), png, content })
}

pub async fn shrink(content: Arc<Sent>, longest: u32) -> Done {
    // The place belongs to the work, which goes on if nobody waits for it any more.
    let Ok(place) = PLACES.acquire().await else { return Done::Problem("the server stops".into(), None) };
    let work = tokio::task::spawn_blocking(move || {
        let _place = place;
        work(&content, longest)
    });
    match work.await {
        Ok(Ok(picture)) => Done::Picture(picture),
        Ok(Err(why)) => Done::Problem(why, None),
        // A bug in the library, brought about by a strange file.
        Err(_) => Done::Problem("the picture is broken".into(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, Rgb, RgbImage, Rgba, RgbaImage};

    fn read(content: &[u8]) -> DynamicImage {
        image::load_from_memory(content).expect("a picture")
    }

    fn file(picture: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        picture.into().write_to(&mut out, format).expect("a file");
        out.into_inner()
    }

    /// A JPEG with a red left half, and Exif that says to turn it to the right and where it was.
    fn turned() -> Vec<u8> {
        let red = |x, _| if x < 200 { Rgb([250, 0, 0]) } else { Rgb([0, 0, 250]) };
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        exif.extend_from_slice(b"SECRET PLACE");
        let mut out = file(RgbImage::from_fn(400, 200, red), ImageFormat::Jpeg);
        let mut segment = vec![0xff, 0xe1];
        segment.extend_from_slice(&(exif.len() as u16 + 2).to_be_bytes());
        segment.extend_from_slice(&exif);
        out.splice(2..2, segment);
        out
    }

    #[test]
    fn turns_shrinks_and_forgets() {
        let before = turned();
        assert!(before.windows(6).any(|w| w == b"SECRET"));
        let after = work(&before, 100).expect("a picture");
        assert_eq!((after.width, after.height, after.png), (50, 100, false));
        assert!(!after.content.windows(4).any(|w| w == b"Exif" || w == b"SECR"));
        // What was left is now at the top.
        let picture = read(&after.content).into_rgb8();
        let (top, bottom) = (picture.get_pixel(25, 10).0, picture.get_pixel(25, 90).0);
        assert!(top[0] > 200 && top[2] < 50 && bottom[2] > 200 && bottom[0] < 50, "{top:?} {bottom:?}");
        // It never gets larger.
        let same = work(&before, 5000).expect("a picture");
        assert_eq!((same.width, same.height), (200, 400));
    }

    #[test]
    fn keeps_what_the_colours_mean() {
        let mut described = vec![0; 200];
        described[16..20].copy_from_slice(b"RGB ");
        let plain = DynamicImage::from(RgbImage::from_pixel(20, 20, Rgb([9, 99, 9])));
        let with = write(&plain, false, Some(described.clone())).expect("a file");
        let after = work(&with, 10).expect("a picture").content;
        assert!(after.windows(200).any(|w| w == described));
        described[16..20].copy_from_slice(b"CMYK");
        let wrong = write(&plain, false, Some(described)).expect("a file");
        assert!(!work(&wrong, 10).expect("a picture").content.windows(4).any(|w| w == b"CMYK"));
    }

    #[test]
    fn chooses_the_format() {
        let mut clear = RgbaImage::from_pixel(100, 100, Rgba([0, 0, 0, 0]));
        (40..60).for_each(|x| (0..100).for_each(|y| clear.put_pixel(x, y, Rgba([200, 0, 0, 255]))));
        let after = work(&file(clear, ImageFormat::Png), 50).expect("a picture");
        assert!(after.png);
        let picture = read(&after.content).into_rgba8();
        assert_eq!((picture.get_pixel(0, 0).0[3], picture.get_pixel(25, 25).0), (0, [200, 0, 0, 255]));

        // A drawing, and noise as in a photo. Neither uses its transparency.
        let drawing = RgbaImage::from_fn(300, 300, |x, _| if x < 150 { Rgba([255; 4]) } else { Rgba([0, 0, 0, 255]) });
        for format in [ImageFormat::Png, ImageFormat::WebP, ImageFormat::Gif] {
            let after = work(&file(drawing.clone(), format), 1000).expect("a picture");
            assert!(after.png && !read(&after.content).color().has_alpha(), "{format:?}");
        }
        let noise = |x: u32, y: u32| (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503) ^ (x * y * 7919)) as u8;
        let photo = RgbImage::from_fn(300, 300, |x, y| Rgb([noise(x, y), noise(y, x), noise(x + 9, y)]));
        assert!(!work(&file(photo, ImageFormat::Png), 1000).expect("a picture").png);

        let gray = work(&file(GrayImage::new(30, 30), ImageFormat::Jpeg), 10).expect("a picture");
        assert_eq!(read(&gray.content).color().channel_count(), 1);
    }

    #[test]
    fn refuses_what_is_no_picture() {
        let wrong = |content: &[u8]| work(content, 100).err().expect("a problem");
        assert_eq!(wrong(b""), UNKNOWN);
        assert_eq!(wrong(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"), UNKNOWN);
        assert_eq!(wrong(b"\xff\xd8\xff\xe0 and nothing more"), "the picture is broken");
        let whole = turned();
        // The library would make the rest gray, so this only has to give an answer.
        let _ = work(&whole[..whole.len() / 2], 100);
        // A PNG that claims to be 60,000 pixels wide and high.
        let mut large = file(GrayImage::new(1, 1), ImageFormat::Png);
        large[16..24].copy_from_slice(&[0, 0, 0xea, 0x60, 0, 0, 0xea, 0x60]);
        let why = wrong(&large);
        assert!(why == TOO_LARGE || why == "the picture is broken", "{why}");
    }
}
