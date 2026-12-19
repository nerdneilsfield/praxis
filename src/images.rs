//! Images in messages. The client decodes and shrinks them; the daemon keeps
//! each one once, by content hash, and the history refers to it.

use crate::{Result, rpc::types::ImageInput};
use base64::{Engine, engine::general_purpose::STANDARD};
use fast_image_resize::{FilterType as FirFilterType, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, io::Cursor, path::Path};

/// The long edge an image is shrunk to before it is sent.
const MAX_EDGE: u32 = 2048;

/// What the context budget counts for one image, whatever its size.
#[cfg(feature = "local")]
pub(crate) const IMAGE_TOKENS: usize = 1_500;

/// An image a `user_message` event refers to. The bytes are in
/// `<state_dir>/blobs/<sha256>.<ext>`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ImageRef {
    pub sha256: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ImageRef {
    /// The line that stands for the image where it cannot be drawn.
    pub fn label(&self, number: usize) -> String {
        let mut label = format!("[image #{number} · {}×{}", self.width, self.height);
        if let Some(name) = &self.name {
            label.push_str(" · ");
            label.push_str(name);
        }
        label.push(']');
        label
    }

    pub fn path(&self, state: &Path) -> std::path::PathBuf {
        let ext = extension(&self.mime);
        state.join("blobs").join(format!("{}.{ext}", self.sha256))
    }
}

fn format_of(mime: &str) -> Option<ImageFormat> {
    match mime {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" => Some(ImageFormat::Jpeg),
        "image/gif" => Some(ImageFormat::Gif),
        "image/webp" => Some(ImageFormat::WebP),
        _ => None,
    }
}

fn extension(mime: &str) -> &'static str {
    format_of(mime).map_or("bin", |format| format.extensions_str()[0])
}

fn fit_within(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let scale = f64::from(max_edge) / w.max(h);
    (
        ((w * scale).round() as u32).max(1),
        ((h * scale).round() as u32).max(1),
    )
}

fn lanczos3_options() -> ResizeOptions {
    ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FirFilterType::Lanczos3))
}

/// Decode the bytes of a png, jpeg, gif or webp file and shrink it when its
/// long edge is above 2048 px. The result is the file to keep and its mime.
fn normalize(bytes: Vec<u8>) -> Result<(Vec<u8>, &'static str)> {
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let format = reader.format().ok_or("not an image file")?;
    let mime = format.to_mime_type();
    if format_of(mime).is_none() {
        return Err(format!("{mime} is not supported; use png, jpeg, gif or webp").into());
    }
    let (width, height) = reader.into_dimensions()?;
    if width.max(height) <= MAX_EDGE {
        return Ok((bytes, mime));
    }
    let mut reader = ImageReader::new(Cursor::new(&bytes));
    reader.set_format(format);
    let image = reader.decode()?;
    let (dst_w, dst_h) = fit_within(image.width(), image.height(), MAX_EDGE);
    let mut dst = DynamicImage::new(dst_w, dst_h, image.color());
    Resizer::new()
        .resize(&image, &mut dst, &lanczos3_options())
        .map_err(|e| format!("image resize failed: {e}"))?;
    let (image, format) = if format == ImageFormat::Jpeg {
        (DynamicImage::from(dst.to_rgb8()), ImageFormat::Jpeg)
    } else {
        (dst, ImageFormat::Png)
    };
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, format)?;
    Ok((out.into_inner(), format.to_mime_type()))
}

/// Wrap an image file for the wire, shrunk as `normalize` does.
pub fn encode(bytes: Vec<u8>, name: Option<String>) -> Result<ImageInput> {
    let (bytes, mime) = normalize(bytes)?;
    Ok(ImageInput {
        mime: mime.to_owned(),
        data: STANDARD.encode(bytes),
        name,
    })
}

/// An image from an RGBA8 pixel buffer, such as the clipboard's.
pub fn from_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<ImageInput> {
    let raw = image::RgbaImage::from_raw(width, height, pixels).ok_or("bad clipboard image")?;
    let image = if width.max(height) > MAX_EDGE {
        let (dst_w, dst_h) = fit_within(width, height, MAX_EDGE);
        let mut dst = image::RgbaImage::new(dst_w, dst_h);
        Resizer::new()
            .resize(&raw, &mut dst, &lanczos3_options())
            .map_err(|e| format!("image resize failed: {e}"))?;
        dst
    } else {
        raw
    };
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png)?;
    Ok(ImageInput {
        mime: "image/png".to_owned(),
        data: STANDARD.encode(png.into_inner()),
        name: None,
    })
}

/// Read an image file.
pub fn read(path: &Path) -> Result<ImageInput> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    encode(fs::read(path)?, name)
}

/// The image on the system clipboard, if there is one.
pub fn from_clipboard() -> Result<Option<ImageInput>> {
    let mut clipboard = arboard::Clipboard::new()?;
    match clipboard.get_image() {
        Ok(image) => {
            let (width, height) = (image.width as u32, image.height as u32);
            from_rgba(width, height, image.bytes.into_owned()).map(Some)
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The path a paste names when it is exactly one existing image file, as a
/// terminal pastes a dropped file: a path, a quoted or escaped path, or a
/// `file://` URL.
pub fn pasted_path(text: &str) -> Option<std::path::PathBuf> {
    let text = text.trim();
    if text.is_empty() || text.contains('\n') {
        return None;
    }
    let path = if text.starts_with("file://") {
        url::Url::parse(text).ok()?.to_file_path().ok()?
    } else {
        let unquoted = text
            .strip_prefix('\'')
            .and_then(|text| text.strip_suffix('\''))
            .or_else(|| {
                text.strip_prefix('"')
                    .and_then(|text| text.strip_suffix('"'))
            })
            .map_or_else(|| text.replace("\\ ", " "), str::to_owned);
        std::path::PathBuf::from(shellexpand::tilde(&unquoted).as_ref())
    };
    (path.is_absolute() && is_image_file(&path)).then_some(path)
}

/// Whether the path names an existing file that decodes as an image.
pub fn is_image_file(path: &Path) -> bool {
    path.is_file()
        && ImageReader::open(path)
            .and_then(|reader| reader.with_guessed_format())
            .is_ok_and(|reader| {
                reader
                    .format()
                    .is_some_and(|f| format_of(f.to_mime_type()).is_some())
            })
}

/// Decode the image, shrink it when it is large, keep it under
/// `<state>/blobs` unless a file of that hash is there, and return what the
/// history records. The hash is of the file as kept.
pub fn store(state: &Path, input: &ImageInput) -> Result<ImageRef> {
    let bytes = STANDARD
        .decode(&input.data)
        .map_err(|_| "image data is not base64")?;
    let (bytes, mime) = normalize(bytes)?;
    let (width, height) = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()?
        .into_dimensions()?;
    let image = ImageRef {
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        mime: mime.to_owned(),
        width,
        height,
        name: input.name.clone(),
    };
    let path = image.path(state);
    if !path.exists() {
        fs::create_dir_all(state.join("blobs"))?;
        fs::write(&path, &bytes)?;
    }
    Ok(image)
}

/// The stored file as base64.
pub fn load(state: &Path, image: &ImageRef) -> Result<String> {
    Ok(STANDARD.encode(fs::read(image.path(state))?))
}

/// Replace the `images` of a user message by `{mime, data}` the provider can
/// send. A blob that is gone becomes a note in the text.
pub fn inline(state: &Path, item: &mut Value) {
    let Some(Value::Array(images)) = item.get_mut("images").map(Value::take) else {
        return;
    };
    let mut inlined = Vec::new();
    for (index, image) in images.into_iter().enumerate() {
        let Ok(image) = serde_json::from_value::<ImageRef>(image) else {
            continue;
        };
        match load(state, &image) {
            Ok(data) => inlined.push(serde_json::json!({
                "mime": image.mime,
                "data": data,
                "name": image.name,
            })),
            Err(_) => {
                let text = item["content"].as_str().unwrap_or_default();
                item["content"] =
                    format!("{text}\n{} (file is gone)", image.label(index + 1)).into();
            }
        }
    }
    if !inlined.is_empty() {
        item["images"] = inlined.into();
    }
}

/// The text that stands for the images of a message where bytes must not go,
/// such as a compaction request.
pub fn describe(item: &Value) -> Option<String> {
    let images: Vec<ImageRef> = serde_json::from_value(item.get("images")?.clone()).ok()?;
    Some(
        images
            .iter()
            .enumerate()
            .map(|(index, image)| image.label(index + 1))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::new(width, height)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_large_image_is_shrunk_and_stored_once() {
        // A client that did not shrink the image: the daemon does.
        let input = ImageInput {
            mime: "image/png".into(),
            data: STANDARD.encode(png(4096, 1024)),
            name: Some("wide.png".into()),
        };
        let state = tempfile::tempdir().unwrap();
        let first = store(state.path(), &input).unwrap();
        assert_eq!((first.width, first.height), (2048, 512));
        assert_eq!(first.mime, "image/png");
        let again = store(state.path(), &input).unwrap();
        assert_eq!(first, again);
        assert_eq!(fs::read_dir(state.path().join("blobs")).unwrap().count(), 1);
        assert!(
            first
                .label(1)
                .starts_with("[image #1 · 2048×512 · wide.png")
        );
    }
}
