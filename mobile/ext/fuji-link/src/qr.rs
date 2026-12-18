//! Reading the pairing code from a photo of the QR code Fuji shows.
//!
//! The camera only takes photos, so the app takes one and this finds the
//! QR code in it. A photo of a screen is large and often a little blurred,
//! tilted and low in contrast: the image is tried as it is, then scaled
//! down, which also smooths moiré, each with rxing (ZXing's reader) and then
//! rqrr. In tests on simulated photos of Fuji 1.3's dense code, rqrr alone
//! read 26 of 36 and the two together 33.

use std::path::Path;

use image::{GrayImage, imageops::FilterType};
use remote::Ticket;

const NOT_FOUND: &str = "No Fuji pairing code in that photo. Fill the frame with the QR code, or paste the code instead.";

/// The pairing code in the image file at `path`.
pub fn decode_file(path: &Path) -> Result<String, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("Couldn't open the photo: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Couldn't read the photo: {e}"))?
        .decode()
        .map_err(|e| format!("Couldn't read the photo: {e}"))?;
    decode(&img.to_luma8())
}

/// The pairing code in a greyscale image.
pub fn decode(img: &GrayImage) -> Result<String, String> {
    let mut other = false;
    for size in [0, 1200, 800] {
        let scaled;
        let img = if size == 0 || img.width().max(img.height()) <= size {
            if size != 0 {
                continue;
            }
            img
        } else {
            let (w, h) = (img.width(), img.height());
            let f = size as f32 / w.max(h) as f32;
            scaled = image::imageops::resize(
                img,
                ((w as f32 * f) as u32).max(1),
                ((h as f32 * f) as u32).max(1),
                FilterType::Triangle,
            );
            &scaled
        };
        for text in read(img) {
            if Ticket::decode(&text).is_ok() {
                return Ok(text.trim().to_string());
            }
            other = true;
        }
    }
    if other {
        Err("That QR code isn't a Fuji pairing code.".into())
    } else {
        Err(NOT_FOUND.into())
    }
}

/// The text of the QR codes found in `img`: rxing's, else rqrr's.
fn read(img: &GrayImage) -> Vec<String> {
    let mut hints = rxing::DecodeHints::default()
        .with(rxing::DecodeHintValue::TryHarder(true))
        .with(rxing::DecodeHintValue::PossibleFormats(
            [rxing::BarcodeFormat::QR_CODE].into(),
        ));
    if let Ok(found) = rxing::helpers::detect_in_luma_with_hints(
        img.as_raw().clone(),
        img.width(),
        img.height(),
        None,
        &mut hints,
    ) {
        return vec![found.getText().to_string()];
    }
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
        img.width() as usize,
        img.height() as usize,
        |x, y| img.get_pixel(x as u32, y as u32).0[0],
    );
    prepared
        .detect_grids()
        .into_iter()
        .filter_map(|grid| grid.decode().ok().map(|(_, text)| text))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A QR code of `text` as Fuji would show it, `scale` pixels a module,
    /// with a quiet zone, inside a larger grey "photo".
    fn qr_image(text: &str, scale: u32) -> GrayImage {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let w = code.width() as u32;
        let colors = code.to_colors();
        let quiet = 4;
        let side = (w + quiet * 2) * scale;
        let pad = 300;
        let mut img = GrayImage::from_pixel(side + pad * 2, side + pad * 2, image::Luma([90]));
        for y in 0..side {
            for x in 0..side {
                let (mx, my) = (x / scale, y / scale);
                let dark = mx >= quiet
                    && my >= quiet
                    && mx < w + quiet
                    && my < w + quiet
                    && colors[((my - quiet) * w + (mx - quiet)) as usize] == qrcode::Color::Dark;
                img.put_pixel(x + pad, y + pad, image::Luma([if dark { 10 } else { 245 }]));
            }
        }
        img
    }

    fn ticket() -> String {
        ticket_value().encode()
    }

    fn ticket_value() -> Ticket {
        Ticket {
            id: "ab".repeat(32),
            relay: Some("https://aps1-1.relay.n0.iroh.network./".into()),
            addrs: vec!["192.168.1.4:51000".into(), "[fe80::1]:51000".into()],
            secret: remote::ticket::new_secret(),
            name: "Mee's MacBook Pro".into(),
        }
    }

    #[test]
    fn reads_a_pairing_code() {
        let code = ticket();
        assert_eq!(decode(&qr_image(&code, 6)).unwrap(), code);
    }

    #[test]
    fn reads_it_from_a_large_photo_file() {
        let code = ticket();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("photo.jpg");
        // 2000+ pixels a side, saved as a JPEG as the camera gives it.
        let img = qr_image(&code, 30);
        assert!(img.width() > 2000);
        img.save(&path).unwrap();
        assert_eq!(decode_file(&path).unwrap(), code);
    }

    /// A phone's photo of `qr` (from `qr_image`) on a screen: the code
    /// about a third of the photo wide, out of focus, washed out and noisy,
    /// saved as a JPEG.
    fn photo_of_screen(qr: &GrayImage) -> GrayImage {
        let (pw, ph) = (2048u32, 1536u32);
        let side = (pw as f32 * 0.67) as u32;
        let small = image::imageops::resize(qr, side, side, FilterType::Triangle);
        let mut img = GrayImage::from_pixel(pw, ph, image::Luma([90]));
        image::imageops::overlay(
            &mut img,
            &small,
            ((pw - side) / 2) as i64,
            ((ph - side) / 2) as i64,
        );
        let mut img = image::imageops::blur(&img, 2.5);
        let mut seed = 7u32;
        for p in img.pixels_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let noise = ((seed >> 16) % 24) as f32 - 12.0;
            p.0[0] = (p.0[0] as f32 * 0.7 + 40.0 + noise).clamp(0.0, 255.0) as u8;
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode_image(&img)
            .unwrap();
        image::load_from_memory(&jpeg).unwrap().to_luma8()
    }

    #[test]
    fn reads_a_blurred_washed_out_photo_of_a_fuji_1_3_code() {
        // Fuji 1.3's long code, the densest a phone will meet.
        let code = ticket_value().encode_v1();
        let photo = photo_of_screen(&qr_image(&code, 6));
        assert_eq!(decode(&photo).unwrap(), code);
    }

    #[test]
    fn other_qr_codes_and_no_code_are_told_apart() {
        let e = decode(&qr_image("https://example.com", 6)).unwrap_err();
        assert!(e.contains("isn't a Fuji pairing code"), "{e}");
        let blank = GrayImage::from_pixel(400, 300, image::Luma([200]));
        assert_eq!(decode(&blank).unwrap_err(), NOT_FOUND);
        let tmp = tempfile::tempdir().unwrap();
        assert!(decode_file(&tmp.path().join("missing.jpg")).is_err());
    }
}
