//! Turning image bytes into blocks a model can take.

use std::io::Cursor;

use azazel_ai::{Block, Message};
use base64::Engine;
use image::{ImageFormat, imageops::FilterType};

/// Long side, in pixels, above which images sent to a model are scaled down.
pub const MAX_IMAGE_SIDE: u32 = 1568;

/// The MIME type when `bytes` are a PNG, JPEG, WebP or GIF image.
pub fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Gif => Some("image/gif"),
        _ => None,
    }
}

/// The width and height of the image in `bytes`, read from its header.
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// An `Image` block for `bytes`. Images whose long side exceeds `max_side` are scaled down and
/// re-encoded as PNG; smaller ones are passed through untouched. Decoding is CPU-bound: call from
/// `spawn_blocking` for large inputs.
pub fn image_block(bytes: &[u8], max_side: u32) -> Result<Block, String> {
    let mime = image_mime(bytes).ok_or("not a PNG, JPEG, WebP or GIF image")?;
    let encode = |data: &[u8]| base64::engine::general_purpose::STANDARD.encode(data);
    let (width, height) = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    if width.max(height) <= max_side {
        return Ok(Block::Image {
            mime: mime.to_string(),
            data: encode(bytes),
        });
    }
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let scaled = image.resize(max_side, max_side, FilterType::Triangle);
    let mut png = Vec::new();
    scaled
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(Block::Image {
        mime: "image/png".to_string(),
        data: encode(&png),
    })
}

/// Long side of an image scaled down to get a refused request through.
const SHRUNK_SIDE: u32 = 768;
/// Base64 length up to which an image is too small to be worth scaling.
const SMALL_IMAGE: usize = 100 * 1024;

/// Where an image is: the message, the tool result it is inside (if it is), its place there and
/// the length of its data.
fn image_places(messages: &[Message]) -> Vec<(usize, Option<usize>, usize, usize)> {
    let mut places = Vec::new();
    for (m, message) in messages.iter().enumerate() {
        for (b, block) in message.content.iter().enumerate() {
            match block {
                Block::Image { data, .. } => places.push((m, None, b, data.len())),
                Block::ToolResult { content, .. } => {
                    for (i, inner) in content.iter().enumerate() {
                        if let Block::Image { data, .. } = inner {
                            places.push((m, Some(b), i, data.len()));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    places
}

/// The list `result` names: a tool result of the message, or the message itself.
fn content_of(message: &mut Message, result: Option<usize>) -> Option<&mut Vec<Block>> {
    match result {
        None => Some(&mut message.content),
        Some(b) => match message.content.get_mut(b) {
            Some(Block::ToolResult { content, .. }) => Some(content),
            _ => None,
        },
    }
}

/// `data` scaled to [`SHRUNK_SIDE`] and encoded again, with a note of both sizes. `None` when it
/// cannot be decoded or would not get smaller.
fn shrunk(data: &str) -> Option<(Block, String)> {
    let engine = base64::engine::general_purpose::STANDARD;
    let mut image = image::load_from_memory(&engine.decode(data).ok()?).ok()?;
    let (width, height) = (image.width(), image.height());
    if width.max(height) > SHRUNK_SIDE {
        image = image.resize(SHRUNK_SIDE, SHRUNK_SIDE, FilterType::Triangle);
    }
    let mut bytes = Vec::new();
    // JPEG is far smaller for a screenshot, but has no transparency.
    let transparent = image.color().has_alpha() && image.to_rgba8().pixels().any(|p| p.0[3] < 255);
    let mime = if transparent {
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .ok()?;
        "image/png"
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80)
            .encode_image(&image.to_rgb8())
            .ok()?;
        "image/jpeg"
    };
    let encoded = engine.encode(bytes);
    if encoded.len() >= data.len() {
        return None;
    }
    let note = format!(
        "[the image before this was scaled down from {width}x{height} to {}x{} to fit the request]",
        image.width(),
        image.height()
    );
    let block = Block::Image {
        mime: mime.to_string(),
        data: encoded,
    };
    Some((block, note))
}

/// Scales images of `messages` down, the largest first, until the image data is half what it was
/// or none is left to try. A note after a scaled image gives both sizes, since positions are
/// often read off a screenshot. Returns how many were changed. Decoding is CPU-bound: call from
/// `spawn_blocking`.
pub fn shrink_images(messages: &mut [Message]) -> usize {
    let mut places = image_places(messages);
    let mut total: usize = places.iter().map(|place| place.3).sum();
    let target = total / 2;
    places.sort_by_key(|place| std::cmp::Reverse(place.3));
    let mut notes = Vec::new();
    for (m, result, i, size) in places {
        if total <= target || size <= SMALL_IMAGE {
            break;
        }
        let Some(content) = content_of(&mut messages[m], result) else {
            continue;
        };
        let Block::Image { data, .. } = &content[i] else {
            continue;
        };
        let Some((block, note)) = shrunk(data) else {
            continue;
        };
        if let Block::Image { data, .. } = &block {
            total -= size - data.len();
        }
        content[i] = block;
        notes.push((m, result, i, note));
    }
    // Inserted from the back so that earlier places stay right, and inside tool results first:
    // a note in the message itself moves the results behind it.
    notes.sort_by_key(|(m, result, i, _)| (result.is_none(), std::cmp::Reverse((*m, *result, *i))));
    let count = notes.len();
    for (m, result, i, note) in notes {
        if let Some(content) = content_of(&mut messages[m], result) {
            content.insert(i + 1, Block::text(note));
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([200, 30, 30, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn decode(block: &Block) -> (String, image::DynamicImage) {
        let Block::Image { mime, data } = block else {
            panic!("{block:?}")
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
        (mime.clone(), image::load_from_memory(&bytes).unwrap())
    }

    #[test]
    fn small_images_pass_through_and_large_ones_are_scaled_keeping_aspect() {
        let small = png(40, 20);
        let Block::Image { data, .. } = image_block(&small, 100).unwrap() else {
            panic!()
        };
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(data).unwrap(),
            small
        );

        let (mime, scaled) = decode(&image_block(&png(400, 100), 100).unwrap());
        assert_eq!(mime, "image/png");
        assert_eq!((scaled.width(), scaled.height()), (100, 25));
    }

    /// A PNG that does not compress.
    fn noise(width: u32, height: u32) -> Block {
        let mut state = 1u32;
        let image = image::RgbImage::from_fn(width, height, |_, _| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            image::Rgb([state as u8, (state >> 8) as u8, (state >> 16) as u8])
        });
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        Block::Image {
            mime: "image/png".into(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    #[test]
    fn small_images_are_left_alone_when_large_ones_shrink() {
        let small = noise(40, 40);
        // The largest of all, so that it is tried first.
        let broken = Block::Image {
            mime: "image/png".into(),
            data: "A".repeat(8_000_000),
        };
        let mut messages = vec![Message {
            content: vec![
                small.clone(),
                Block::ToolResult {
                    call_id: "c1".into(),
                    content: vec![noise(1600, 800), small.clone()],
                    is_error: false,
                },
                broken.clone(),
                noise(800, 1600),
            ],
            ..Message::user("")
        }];
        assert_eq!(shrink_images(&mut messages), 2);
        let content = &messages[0].content;
        assert_eq!(content[0], small);
        let Block::ToolResult { content: inner, .. } = &content[1] else {
            panic!("{content:?}")
        };
        let (mime, scaled) = decode(&inner[0]);
        assert_eq!(mime, "image/jpeg");
        assert_eq!((scaled.width(), scaled.height()), (768, 384));
        assert_eq!(
            inner[1],
            Block::text(
                "[the image before this was scaled down from 1600x800 to 768x384 to fit the request]"
            )
        );
        assert_eq!(inner[2], small);
        // What cannot be decoded stays as it is.
        assert_eq!(content[2], broken);
        assert_eq!(decode(&content[3]).1.height(), 768);
        assert_eq!(content.len(), 5);

        let mut nothing = vec![Message {
            content: vec![small],
            ..Message::user("")
        }];
        assert_eq!(shrink_images(&mut nothing), 0);
    }
}
