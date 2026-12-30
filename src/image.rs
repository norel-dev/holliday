//! Images on disk: which files are one, and how one is
//! loaded to be sent to a model. Knows no provider and no
//! tool.

use std::{fmt, fs::File, io::Read, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};

/// The most bytes an image file can have. Claude takes 10
/// MB per image once it is encoded in base64, which makes 4
/// bytes of every 3.
pub const MAX_BYTES: u64 = 7_500_000;
/// How many of a file's first bytes [`media_type`] needs.
pub const SIGNATURE_BYTES: u64 = 12;

/// An image, ready to be sent to a model.
#[derive(Clone, PartialEq)]
pub struct Image {
    pub media_type: &'static str,
    /// The file, in base64.
    pub data:       String,
}

/// Leaves the data out, so that no log ends up with it.
impl fmt::Debug for Image {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        f.debug_struct("Image")
            .field("media_type", &self.media_type)
            .finish_non_exhaustive()
    }
}

/// The media type of the image that starts with `bytes`, or
/// `None` if they do not start an image that models take.
pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [
            0x89,
            b'P',
            b'N',
            b'G',
            b'\r',
            b'\n',
            0x1a,
            b'\n',
            ..,
        ] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => {
            Some("image/gif")
        }
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

/// Refuses an image file of `bytes` bytes if that is too
/// large.
pub fn check_size(bytes: u64) -> Result<(), String> {
    if bytes > MAX_BYTES {
        return Err(format!(
            "the image is too large: it can have at most {MAX_BYTES} bytes"
        ));
    }
    Ok(())
}

/// Loads the image at `path`, which is absolute and without
/// symlinks. The file may have changed since it was found
/// to be an image, so everything about it is checked again:
/// also that no symlink has come to lead elsewhere.
pub fn load(path: &Path) -> Result<Image, String> {
    let unreadable = |error: std::io::Error| {
        format!(
            "the file {} could not be read: {error}",
            path.display()
        )
    };
    let actual =
        std::fs::canonicalize(path).map_err(unreadable)?;
    if actual != path {
        return Err(format!(
            "the path {} now leads to another file",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(unreadable)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    check_size(bytes.len() as u64)?;
    let media_type =
        media_type(&bytes).ok_or_else(|| {
            format!(
                "the file {} is no longer an image",
                path.display()
            )
        })?;
    Ok(Image {
        media_type,
        data: STANDARD.encode(&bytes),
    })
}
