/// Leaves room for float files that hold integer sample values, up to 24 bits.
const LOUDEST: f32 = 1e7;

struct Format {
    channels: usize,
    frames: usize,
    rate: u32,
    bytes: usize,
    convert: fn(&[u8]) -> f32,
}

pub fn decode(bytes: &[u8]) -> Result<(u32, Vec<Vec<f32>>), String> {
    if bytes.len() < 12 || &bytes[..4] != b"FORM" || !matches!(&bytes[8..12], b"AIFF" | b"AIFC") {
        return Err("not an AIFF file".into());
    }
    let (mut format, mut sound, mut layout) = (None, None, None);
    let mut rest = &bytes[12..];
    while let Some((head, body)) = rest.split_first_chunk::<8>() {
        let len = u32_at(head, 4) as usize;
        let chunk = &body[..len.min(body.len())];
        match &head[..4] {
            b"COMM" => format = Some(common(chunk, &bytes[8..12] == b"AIFC")?),
            b"SSND" if chunk.len() >= 8 => sound = Some(chunk[8..].get(u32_at(chunk, 0) as usize..).unwrap_or(&[])),
            b"CHAN" if chunk.len() >= 12 => layout = Some(chunk),
            _ => {}
        }
        rest = body.get(len.saturating_add(len & 1)..).unwrap_or(&[]);
    }
    let Format { channels, frames, rate, bytes, convert } = format.ok_or("the AIFF file has no format chunk")?;
    let data = sound.unwrap_or(&[]);
    let stride = channels * bytes;
    let frames = frames.min(data.len() / stride);
    if frames == 0 {
        return Err("no audio in the AIFF file".into());
    }
    let order = layout.and_then(|l| wav_order(l, channels)).unwrap_or_else(|| (0..channels).collect());
    let read = |c: usize| {
        let samples = data.chunks_exact(stride).take(frames).map(|f| convert(&f[c * bytes..(c + 1) * bytes]));
        samples.map(|v| if v.is_finite() { v } else { 0.0 }).collect()
    };
    let out: Vec<Vec<f32>> = order.into_iter().map(read).collect();
    if out.iter().flatten().any(|v| v.abs() > LOUDEST) {
        return Err("samples are far beyond full scale; the file looks damaged".into());
    }
    Ok((rate, out))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn common(b: &[u8], compressed: bool) -> Result<Format, String> {
    if b.len() < if compressed { 22 } else { 18 } {
        return Err("truncated AIFF format chunk".into());
    }
    let channels = u16::from_be_bytes([b[0], b[1]]) as usize;
    let bits = u16::from_be_bytes([b[6], b[7]]);
    let exponent = u16::from_be_bytes([b[8], b[9]]) as i32 - 16383 - 63;
    let mantissa = u64::from_be_bytes(b[10..18].try_into().unwrap());
    let rate = (mantissa as f64 * 2f64.powi(exponent)).round();
    if channels == 0 || !(1.0..=u32::MAX as f64).contains(&rate) {
        return Err("invalid AIFF format".into());
    }
    let kind: &[u8] = if compressed { &b[18..22] } else { b"NONE" };
    let (bytes, convert): (usize, fn(&[u8]) -> f32) = match (kind, bits.div_ceil(8)) {
        (b"fl32" | b"FL32", _) => (4, |s| f32::from_be_bytes([s[0], s[1], s[2], s[3]])),
        (b"fl64" | b"FL64", _) => (8, |s| f64::from_be_bytes(s.try_into().unwrap()) as f32),
        (b"raw ", 1) => (1, |s| (s[0] as f32 - 128.0) / 128.0),
        (b"NONE" | b"twos" | b"sowt", 1) => (1, |s| s[0] as i8 as f32 / 128.0),
        (b"NONE" | b"twos", 2) => (2, |s| integer([s[0], s[1], 0, 0])),
        (b"NONE" | b"twos", 3) | (b"in24", _) => (3, |s| integer([s[0], s[1], s[2], 0])),
        (b"NONE" | b"twos", 4) | (b"in32", _) => (4, |s| integer([s[0], s[1], s[2], s[3]])),
        (b"sowt", 2) => (2, |s| integer([s[1], s[0], 0, 0])),
        (b"sowt", 3) | (b"42ni", _) => (3, |s| integer([s[2], s[1], s[0], 0])),
        (b"sowt", 4) | (b"23ni", _) => (4, |s| integer([s[3], s[2], s[1], s[0]])),
        _ => return Err(format!("unsupported AIFF encoding ({}, {bits}-bit)", kind.escape_ascii())),
    };
    Ok(Format { channels, frames: u32_at(b, 2) as usize, rate: rate as u32, bytes, convert })
}

fn integer(b: [u8; 4]) -> f32 {
    i32::from_be_bytes(b) as f32 / 2_147_483_648.0
}

/// Source channels in WAV order, from a Core Audio layout. None if the layout is unknown or already in that order.
fn wav_order(layout: &[u8], channels: usize) -> Option<Vec<usize>> {
    const L: u32 = 1;
    const R: u32 = 2;
    const C: u32 = 3;
    const LFE: u32 = 4;
    const LS: u32 = 5;
    const RS: u32 = 6;
    const LC: u32 = 7;
    const RC: u32 = 8;
    const CS: u32 = 9;
    const REAR_L: u32 = 33;
    const REAR_R: u32 = 34;
    let labels = match u32_at(layout, 0) >> 16 {
        0 => layout[12..].chunks_exact(20).map(|d| u32_at(d, 0)).collect(),
        109 | 118 => vec![L, R, LS, RS, C],
        110 | 139 => vec![L, R, LS, RS, C, CS],
        114 => vec![C, L, R],
        116 => vec![C, L, R, CS],
        119 => vec![L, C, R, LS, RS],
        120 => vec![C, L, R, LS, RS],
        122 => vec![L, R, LS, RS, C, LFE],
        123 => vec![L, C, R, LS, RS, LFE],
        124 => vec![C, L, R, LS, RS, LFE],
        125 => vec![L, R, C, LFE, LS, RS, CS],
        127 => vec![C, LC, RC, L, R, LS, RS, LFE],
        128 => vec![L, R, C, LFE, LS, RS, REAR_L, REAR_R],
        129 => vec![L, R, LS, RS, C, LFE, LC, RC],
        138 => vec![L, R, LS, RS, LFE],
        140 => vec![L, R, LS, RS, C, REAR_L, REAR_R],
        141 => vec![C, L, R, LS, RS, CS],
        142 => vec![C, L, R, LS, RS, CS, LFE],
        143 => vec![C, L, R, LS, RS, REAR_L, REAR_R],
        144 => vec![C, L, R, LS, RS, REAR_L, REAR_R, CS],
        _ => return None,
    };
    if labels.len() != channels || labels.iter().any(|l| !matches!(l, 1..=18 | 33 | 34)) {
        return None;
    }
    let has_rear = labels.contains(&REAR_L) || labels.contains(&REAR_R);
    let mut order: Vec<usize> = (0..channels).collect();
    order.sort_by_key(|&i| match labels[i] {
        REAR_L => LS,
        REAR_R => RS,
        side @ (LS | RS) if has_rear => side + 5,
        label => label,
    });
    Some(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut c = [id, &(body.len() as u32).to_be_bytes(), body].concat();
        c.resize(c.len().next_multiple_of(2), 0);
        c
    }

    fn file(kind: &[u8], channels: u16, bits: u16, layout: &[u8], data: &[u8]) -> Vec<u8> {
        let frames = data.len() as u32 / (channels as u32 * bits as u32 / 8);
        let rate = [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0];
        let comm = [&channels.to_be_bytes()[..], &frames.to_be_bytes(), &bits.to_be_bytes(), &rate, kind, &[0, 0]].concat();
        let sound = chunk(b"SSND", &[&[0; 8], data].concat());
        let body = [b"AIFC".to_vec(), chunk(b"odd ", b"x"), chunk(b"COMM", &comm), chunk(b"CHAN", layout), sound].concat();
        chunk(b"FORM", &body)
    }

    #[test]
    fn decodes_every_encoding() {
        let cases: [(&[u8], u16, &[u8]); 11] = [
            (b"NONE", 8, &[0x40, 0x80]),
            (b"raw ", 8, &[0xC0, 0x00]),
            (b"NONE", 16, &[0x40, 0, 0x80, 0]),
            (b"twos", 24, &[0x40, 0, 0, 0x80, 0, 0]),
            (b"in32", 32, &[0x40, 0, 0, 0, 0x80, 0, 0, 0]),
            (b"sowt", 16, &[0, 0x40, 0, 0x80]),
            (b"42ni", 24, &[0, 0, 0x40, 0, 0, 0x80]),
            (b"23ni", 32, &[0, 0, 0, 0x40, 0, 0, 0, 0x80]),
            (b"fl32", 32, &[0x3F, 0, 0, 0, 0xBF, 0x80, 0, 0]),
            (b"fl64", 64, &[0x3F, 0xE0, 0, 0, 0, 0, 0, 0, 0xBF, 0xF0, 0, 0, 0, 0, 0, 0]),
            (b"sowt", 24, &[0, 0, 0x40, 0, 0, 0x80]),
        ];
        for (kind, bits, data) in cases {
            assert_eq!(decode(&file(kind, 2, bits, &[], data)), Ok((44100, vec![vec![0.5], vec![-1.0]])), "{}", kind.escape_ascii());
        }
        assert!(decode(&file(b"ima4", 2, 16, &[], &[0; 4])).is_err());
    }

    #[test]
    fn reorders_channels_to_wav_order() {
        let tag = |t: u32| [(t << 16 | 6).to_be_bytes(), [0; 4], [0; 4]].concat();
        let order = |layout: &[u8]| -> Vec<f32> {
            let (_, out) = decode(&file(b"NONE", 6, 8, layout, &[0, 1, 2, 3, 4, 5])).unwrap();
            out.iter().map(|c| c[0] * 128.0).collect()
        };
        assert_eq!(order(&tag(121)), [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(order(&tag(124)), [1.0, 2.0, 0.0, 5.0, 3.0, 4.0]);
        let mut listed = vec![0; 12];
        for label in [6u8, 5, 4, 3, 2, 1] {
            listed.extend([0, 0, 0, label]);
            listed.extend([0; 16]);
        }
        assert_eq!(order(&listed), [5.0, 4.0, 3.0, 2.0, 1.0, 0.0]);
    }

    #[test]
    fn survives_damage() {
        let good = file(b"sowt", 2, 16, &[0; 12], &[1; 64]);
        for len in 0..good.len() {
            let _ = decode(&good[..len]);
        }
        for i in 0..good.len() {
            for v in [0, 1, 0x7F, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[i] = v;
                let _ = decode(&bad);
            }
        }
    }
}
