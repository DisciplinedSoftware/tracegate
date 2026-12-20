//! The Tracegate mark, drawn here at any size: for the tray and menu bar, and for the icon files
//! the packages carry (`packaging/icons`), which a test keeps the same as this drawing.

/// The Tracegate mark: `size` x `size` pixels, ARGB32 in network byte order (as a Linux panel wants
/// it). The same drawing as `frontend/public/favicon.svg`: a blue square with round corners, and in
/// white a gate (a diamond) with the line that runs into it and out of it.
pub fn argb(size: usize) -> Vec<u8> {
    const BLUE: [f64; 3] = [29.0, 78.0, 216.0];
    const STROKE: f64 = 1.3;
    const LINES: [((f64, f64), (f64, f64)); 6] = [
        ((5.0, 16.0), (12.0, 16.0)),
        ((20.0, 16.0), (27.0, 16.0)),
        ((16.0, 9.0), (23.0, 16.0)),
        ((23.0, 16.0), (16.0, 23.0)),
        ((16.0, 23.0), (9.0, 16.0)),
        ((9.0, 16.0), (16.0, 9.0)),
    ];
    let to_line = |p: (f64, f64), (a, b): ((f64, f64), (f64, f64))| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let along = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        ((p.0 - a.0 - along * dx).powi(2) + (p.1 - a.1 - along * dy).powi(2)).sqrt()
    };
    // Inside the square of 32 with corners of radius 7.
    let inside = |p: (f64, f64)| {
        let (qx, qy) = ((p.0 - 16.0).abs() - 9.0, (p.1 - 16.0).abs() - 9.0);
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) <= 7.0
    };
    const SAMPLES: usize = 4;
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let (mut covered, mut colour) = (0.0, [0.0; 3]);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let at = |pixel: usize, sample: usize| {
                        (pixel as f64 + (sample as f64 + 0.5) / SAMPLES as f64) * 32.0 / size as f64
                    };
                    let p = (at(x, sx), at(y, sy));
                    if !inside(p) {
                        continue;
                    }
                    covered += 1.0;
                    let white = LINES.iter().any(|line| to_line(p, *line) <= STROKE);
                    for (sum, blue) in colour.iter_mut().zip(BLUE) {
                        *sum += if white { 255.0 } else { blue };
                    }
                }
            }
            let alpha = covered / (SAMPLES * SAMPLES) as f64;
            out.push((alpha * 255.0).round() as u8);
            out.extend(colour.map(|sum| if covered > 0.0 { (sum / covered).round() as u8 } else { 0 }));
        }
    }
    out
}

/// The same, as RGBA (as macOS's menu bar and image files want it).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // the menu bar, and the tests
pub fn rgba(size: usize) -> Vec<u8> {
    let mut out = argb(size);
    for pixel in out.chunks_exact_mut(4) {
        pixel.rotate_left(1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{argb, rgba};
    use std::path::PathBuf;

    #[test]
    fn the_icon_is_the_mark_on_a_square_with_round_corners() {
        for size in [22, 32, 64] {
            let data = argb(size);
            assert_eq!(data.len(), size * size * 4);
            let pixel = |x: usize, y: usize| <[u8; 4]>::try_from(&data[(y * size + x) * 4..][..4]).unwrap();
            let at = |x: f64, y: f64| pixel((x * size as f64 / 32.0) as usize, (y * size as f64 / 32.0) as usize);
            assert_eq!(at(0.0, 0.0)[0], 0, "the corner is clear");
            assert_eq!(at(16.0, 16.0), [255, 29, 78, 216], "blue inside the gate");
            assert_eq!(at(8.0, 16.0), [255, 255, 255, 255], "the line into the gate is white");
            assert_eq!(at(19.5, 12.5), [255, 255, 255, 255], "so is the gate");
            assert_eq!(at(16.0, 3.0), [255, 29, 78, 216], "blue above it");
        }
        assert_eq!(&rgba(32)[(16 * 32 + 16) * 4..][..4], [29, 78, 216, 255]);
    }

    /// The sizes of the Windows icon (each a PNG in the .ico).
    const ICO: [usize; 7] = [16, 24, 32, 48, 64, 128, 256];
    /// The macOS icon's entries: the type of each, and its size in pixels.
    const ICNS: [(&[u8; 4], usize); 11] = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic13", 256),
        (b"ic14", 512),
    ];

    fn icons() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packaging/icons")
    }

    fn png(size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, size as u32, size as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::High);
        encoder.write_header().unwrap().write_image_data(&rgba(size)).unwrap();
        out
    }

    fn unpng(bytes: &[u8]) -> (usize, Vec<u8>) {
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        let mut data = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut data).unwrap();
        assert_eq!((frame.color_type, frame.bit_depth), (png::ColorType::Rgba, png::BitDepth::Eight));
        assert_eq!(frame.width, frame.height);
        data.truncate(frame.buffer_size());
        (frame.width as usize, data)
    }

    /// An .ico of PNG images (Windows Vista and later read them at every size).
    fn ico() -> Vec<u8> {
        let images: Vec<Vec<u8>> = ICO.iter().map(|&size| png(size)).collect();
        let mut out = vec![0, 0, 1, 0];
        out.extend((ICO.len() as u16).to_le_bytes());
        let mut offset = 6 + 16 * ICO.len();
        for (size, image) in ICO.iter().zip(&images) {
            let side = if *size >= 256 { 0 } else { *size as u8 };
            out.extend([side, side, 0, 0]);
            out.extend(1u16.to_le_bytes()); // planes
            out.extend(32u16.to_le_bytes()); // bits per pixel
            out.extend((image.len() as u32).to_le_bytes());
            out.extend((offset as u32).to_le_bytes());
            offset += image.len();
        }
        images.iter().for_each(|image| out.extend(image));
        out
    }

    fn icns() -> Vec<u8> {
        let mut body = Vec::new();
        for (kind, size) in ICNS {
            let image = png(size);
            body.extend(kind);
            body.extend(((image.len() + 8) as u32).to_be_bytes());
            body.extend(image);
        }
        let mut out = b"icns".to_vec();
        out.extend(((body.len() + 8) as u32).to_be_bytes());
        out.extend(body);
        out
    }

    /// The icons the packages carry are this drawing, at every size they hold. Run with
    /// TRACEGATE_WRITE_ICONS=1 to make them again after the drawing changes.
    #[test]
    fn the_packaged_icons_are_the_mark() {
        let dir = icons();
        if std::env::var_os("TRACEGATE_WRITE_ICONS").is_some() {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("tracegate.ico"), ico()).unwrap();
            std::fs::write(dir.join("tracegate.icns"), icns()).unwrap();
        }
        let same = |what: &str, size: usize, bytes: &[u8]| {
            let (side, data) = unpng(bytes);
            assert_eq!(side, size, "{what}");
            assert!(data == rgba(size), "{what} at {size} is not the mark: TRACEGATE_WRITE_ICONS=1 makes it again");
        };
        // Windows
        let file = std::fs::read(dir.join("tracegate.ico")).expect("packaging/icons/tracegate.ico");
        assert_eq!(&file[..4], [0, 0, 1, 0]);
        assert_eq!(u16::from_le_bytes([file[4], file[5]]) as usize, ICO.len());
        for (i, size) in ICO.iter().enumerate() {
            let entry = &file[6 + 16 * i..][..16];
            assert_eq!(entry[0], if *size >= 256 { 0 } else { *size as u8 });
            let length = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            same("tracegate.ico", *size, &file[offset..offset + length]);
        }
        // macOS
        let file = std::fs::read(dir.join("tracegate.icns")).expect("packaging/icons/tracegate.icns");
        assert_eq!(&file[..4], b"icns");
        assert_eq!(u32::from_be_bytes(file[4..8].try_into().unwrap()) as usize, file.len());
        let (mut at, mut seen) = (8, Vec::new());
        while at < file.len() {
            let kind = &file[at..at + 4];
            let length = u32::from_be_bytes(file[at + 4..at + 8].try_into().unwrap()) as usize;
            let size = ICNS.iter().find(|(k, _)| k.as_slice() == kind).expect("a known entry").1;
            same("tracegate.icns", size, &file[at + 8..at + length]);
            seen.push(kind.to_vec());
            at += length;
        }
        assert_eq!(seen.len(), ICNS.len());
    }
}
