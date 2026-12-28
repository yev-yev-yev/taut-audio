/// Samples, over all channels, from frames that pack beyond 8 a byte, before the rest of the file is checked without storing it.
const PATIENCE: usize = 1 << 25;
/// Samples allowed from gaps, and from such frames in blocks longer than the 16384 that ordinary encoders stay within.
const MAX_UNUSUAL: usize = 1 << 26;

struct Stream {
    rate: u32,
    channels: usize,
    bits: u32,
    block: u64,
    total: u64,
}

struct Header {
    size: usize,
    mode: u8,
    bits: u32,
    position: u64,
    len: usize,
}

/// Damaged frames become silence, so that what follows stays in time.
pub fn decode(bytes: &[u8]) -> Result<(u32, Vec<Vec<f32>>), String> {
    let (stream, start) = metadata(bytes)?;
    let mut out = vec![Vec::new(); stream.channels];
    if !walk(bytes, &stream, start, PATIENCE, Some(&mut out))? {
        out.fill(Vec::new());
        walk(bytes, &stream, start, usize::MAX, None)?;
        walk(bytes, &stream, start, usize::MAX, Some(&mut out))?;
    }
    if out[0].is_empty() { Err("no intact audio in the FLAC file".into()) } else { Ok((stream.rate, out)) }
}

/// Returns false once more than `patience` samples have come from very little data.
fn walk(bytes: &[u8], stream: &Stream, start: usize, patience: usize, mut out: Option<&mut Vec<Vec<f32>>>) -> Result<bool, String> {
    let limit = bytes.len().saturating_mul(8).saturating_add(1 << 29);
    let mut block = vec![Vec::new(); stream.channels];
    let mut origin = None;
    let (mut work, mut cheap, mut unusual, mut length) = (0, 0, 0, 0);
    let mut at = start;
    let mut intact = start;
    while let Some(skip) = bytes[at..].windows(2).position(|w| w[0] == 0xFF && w[1] & 0xFE == 0xF8) {
        at += skip;
        let Some(head) = header(&bytes[at..], stream) else {
            at += 1;
            continue;
        };
        let samples = head.size * stream.channels;
        work += samples;
        if work > limit {
            return Err("the FLAC file is too long".into());
        }
        let Some(len) = frame(&bytes[at..], &head, &mut block) else {
            at += 1;
            continue;
        };
        if samples > len * 8 {
            cheap += samples;
            unusual += if head.size > 16384 { samples } else { 0 };
            if unusual > MAX_UNUSUAL {
                return Err("the FLAC file holds implausibly little data for its length".into());
            }
        }
        let origin = *origin.get_or_insert(if at == start { head.position } else { 0 });
        let mut silence = 0;
        if at > intact {
            let end = head.position.saturating_sub(origin);
            let missing = end.saturating_sub(length as u64);
            let gap = missing.saturating_mul(stream.channels as u64);
            if gap <= (limit - work).min(MAX_UNUSUAL - unusual) as u64 && (stream.total == 0 || end <= stream.total) {
                silence = missing as usize;
                work += gap as usize;
                cheap += gap as usize;
                unusual += gap as usize;
            }
        }
        if cheap > patience {
            return Ok(false);
        }
        length += silence + head.size;
        if let Some(out) = &mut out {
            let scale = 1.0 / (1u64 << (head.bits - 1)) as f32;
            for (o, b) in out.iter_mut().zip(&block) {
                o.resize(o.len() + silence, 0.0);
                o.extend(b.iter().map(|&v| v as i32 as f32 * scale));
            }
        }
        at += len;
        intact = at;
    }
    Ok(true)
}

fn metadata(b: &[u8]) -> Result<(Stream, usize), String> {
    let mut at = 0;
    while let Some(&[b'I', b'D', b'3', _, _, flags, s0, s1, s2, s3]) = b.get(at..).and_then(|b| b.first_chunk()) {
        let size = [s0, s1, s2, s3].iter().fold(0, |n, &s| n << 7 | (s & 0x7F) as usize);
        at += 10 + size + if flags & 0x10 != 0 { 10 } else { 0 };
    }
    if b.get(at..).is_none_or(|b| !b.starts_with(b"fLaC")) {
        return Err("not a FLAC file".into());
    }
    at += 4;
    let mut stream = None;
    loop {
        let &[kind, l0, l1, l2] = b.get(at..).and_then(|b| b.first_chunk()).ok_or("truncated FLAC file")?;
        let len = u32::from_be_bytes([0, l0, l1, l2]) as usize;
        let body = b.get(at + 4..at + 4 + len).ok_or("truncated FLAC file")?;
        if kind & 0x7F == 0 && stream.is_none() {
            let info = body.get(10..18).ok_or("damaged FLAC header")?;
            let v = u64::from_be_bytes(info.try_into().unwrap());
            stream = Some(Stream {
                rate: (v >> 44) as u32,
                channels: (v >> 41 & 7) as usize + 1,
                bits: (v >> 36 & 31) as u32 + 1,
                block: u16::from_be_bytes([body[2], body[3]]) as u64,
                total: v & 0xF_FFFF_FFFF,
            });
        }
        at += 4 + len;
        if kind & 0x80 != 0 {
            break;
        }
    }
    let stream = stream.filter(|s| s.rate > 0 && s.bits >= 4).ok_or("damaged FLAC header")?;
    Ok((stream, at))
}

fn header(b: &[u8], stream: &Stream) -> Option<Header> {
    let &[_, sync, sizes, layout, lead, ..] = b else { return None };
    let ones = lead.leading_ones();
    if ones == 1 || ones == 8 {
        return None;
    }
    let mut number = (lead & 0x7F >> ones) as u64;
    let mut at = 5;
    for _ in 1..ones {
        let c = *b.get(at)?;
        if c >> 6 != 2 {
            return None;
        }
        number = number << 6 | (c & 0x3F) as u64;
        at += 1;
    }
    let size = match sizes >> 4 {
        0 => return None,
        1 => 192,
        n @ 2..=5 => 576 << (n - 2),
        6 => {
            at += 1;
            *b.get(at - 1)? as usize + 1
        }
        7 => {
            at += 2;
            u16::from_be_bytes([*b.get(at - 2)?, *b.get(at - 1)?]) as usize + 1
        }
        n => 256 << (n - 8),
    };
    at += match sizes & 15 {
        12 => 1,
        13 | 14 => 2,
        15 => return None,
        _ => 0,
    };
    let bits = match layout >> 1 & 7 {
        0 => stream.bits,
        3 => return None,
        n => [8, 12, 0, 16, 20, 24, 32][n as usize - 1],
    };
    let mode = layout >> 4;
    let channels = if mode < 8 { mode as usize + 1 } else { 2 };
    if mode > 10 || layout & 1 != 0 || channels != stream.channels || crc8(b.get(..at)?) != *b.get(at)? {
        return None;
    }
    let position = if sync & 1 != 0 { number } else { number * stream.block };
    Some(Header { size, mode, bits, position, len: at + 1 })
}

/// Decodes one frame into `block` and returns its length in bytes.
fn frame(b: &[u8], head: &Header, block: &mut [Vec<i64>]) -> Option<usize> {
    let mut r = Bits { data: b, pos: head.len * 8 };
    for (c, x) in block.iter_mut().enumerate() {
        let side = matches!((head.mode, c), (8, 1) | (9, 0) | (10, 1));
        x.resize(head.size, 0);
        subframe(&mut r, x, head.bits + side as u32)?;
    }
    let end = r.pos.div_ceil(8);
    let &[c0, c1] = b.get(end..)?.first_chunk()?;
    if crc16(&b[..end]) != u16::from_be_bytes([c0, c1]) {
        return None;
    }
    if let (8.., [a, b]) = (head.mode, block) {
        for (a, b) in a.iter_mut().zip(b) {
            (*a, *b) = match head.mode {
                8 => (*a, *a - *b),
                9 => (*a + *b, *b),
                _ => {
                    let mid = *a << 1 | *b & 1;
                    ((mid + *b) >> 1, (mid - *b) >> 1)
                }
            };
        }
    }
    Some(end + 2)
}

fn subframe(r: &mut Bits, x: &mut [i64], bits: u32) -> Option<()> {
    let head = r.take(8) as usize;
    let wasted = if head & 1 != 0 { r.unary()?.checked_add(1)? } else { 0 };
    if head & 0x80 != 0 || wasted >= bits {
        return None;
    }
    let bits = bits - wasted;
    let kind = head >> 1;
    let order = match kind {
        0 | 1 => 0,
        8..=12 => kind - 8,
        32..=63 => kind - 31,
        _ => return None,
    };
    if kind == 0 {
        x.fill(r.signed(bits));
    } else {
        let raw = if kind == 1 { x.len() } else { order };
        for v in x.get_mut(..raw)? {
            *v = r.signed(bits);
        }
    }
    if kind >= 8 {
        let mut coefs = [0; 32];
        let coefs = &mut coefs[..order];
        let mut shift = 0;
        if kind >= 32 {
            let precision = r.take(4) as u32 + 1;
            shift = r.take(5);
            if precision == 16 || shift >= 16 {
                return None;
            }
            coefs.iter_mut().rev().for_each(|c| *c = r.signed(precision));
        } else {
            coefs.copy_from_slice([&[][..], &[1], &[-1, 2], &[1, -3, 3], &[-1, 4, -6, 4]][order]);
        }
        residual(r, x, order)?;
        predict(x, coefs, shift as u32);
        if x.iter().fold(0, |m, &v| m | (v ^ v >> 63)) >> (bits - 1) != 0 {
            return None;
        }
    }
    if wasted > 0 {
        x.iter_mut().for_each(|v| *v <<= wasted);
    }
    (r.pos <= r.data.len() * 8).then_some(())
}

fn residual(r: &mut Bits, x: &mut [i64], order: usize) -> Option<()> {
    let width = match r.take(2) {
        0 => 4,
        1 => 5,
        _ => return None,
    };
    let parts = 1 << r.take(4);
    let len = x.len() / parts;
    if !x.len().is_multiple_of(parts) || len < order {
        return None;
    }
    for p in 0..parts {
        let part = &mut x[if p == 0 { order } else { p * len }..(p + 1) * len];
        let k = r.take(width) as u32;
        if k == (1 << width) - 1 {
            let raw = r.take(5) as u32;
            part.iter_mut().for_each(|v| *v = r.signed(raw));
        } else {
            for v in part {
                let u = r.rice(k)?;
                *v = (u >> 1) as i64 ^ -((u & 1) as i64);
            }
        }
    }
    Some(())
}

/// `coefs` run from the oldest sample to the newest. Wrapping, because damaged data can hold any values.
fn predict(x: &mut [i64], coefs: &[i64], shift: u32) {
    for i in coefs.len()..x.len() {
        let past = &x[i - coefs.len()..i];
        let sum = past.iter().zip(coefs).fold(0i64, |s, (&v, &c)| s.wrapping_add(v.wrapping_mul(c)));
        x[i] = x[i].wrapping_add(sum >> shift);
    }
}

/// Reads zeros past the end; callers check `pos`.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    /// The next bits, left-aligned. At least 57 are valid.
    #[inline(always)]
    fn peek(&self) -> u64 {
        let rest = self.data.get(self.pos / 8..).unwrap_or(&[]);
        let word = rest.first_chunk().copied().unwrap_or_else(|| {
            let mut word = [0; 8];
            word[..rest.len()].copy_from_slice(rest);
            word
        });
        u64::from_be_bytes(word) << (self.pos % 8)
    }

    fn take(&mut self, n: u32) -> u64 {
        let v = if n == 0 { 0 } else { self.peek() >> (64 - n) };
        self.pos += n as usize;
        v
    }

    fn signed(&mut self, n: u32) -> i64 {
        let v = if n == 0 { 0 } else { self.peek() as i64 >> (64 - n) };
        self.pos += n as usize;
        v
    }

    fn unary(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        loop {
            let n = self.peek().leading_zeros().min(57);
            zeros = zeros.checked_add(n)?;
            self.pos += n as usize;
            if n < 57 {
                self.pos += 1;
                return Some(zeros);
            }
            if self.pos >= self.data.len() * 8 {
                return None;
            }
        }
    }

    #[inline(always)]
    fn rice(&mut self, k: u32) -> Option<u64> {
        let word = self.peek();
        let zeros = word.leading_zeros();
        if zeros + 1 + k <= 57 {
            self.pos += (zeros + 1 + k) as usize;
            return Some((zeros as u64) << k | word << (zeros + 1) >> 1 >> (63 - k));
        }
        Some((self.unary()? as u64) << k | self.take(k))
    }
}

const CRC8: [[u16; 256]; 1] = crc_tables(0x0700);
const CRC16: [[u16; 256]; 8] = crc_tables(0x8005);

/// Table n advances a byte's remainder past n more bytes.
const fn crc_tables<const N: usize>(poly: u16) -> [[u16; 256]; N] {
    let mut tables = [[0; 256]; N];
    let mut i = 0;
    while i < 256 * N {
        let (n, byte) = (i / 256, i % 256);
        let mut c = if n == 0 { (byte as u16) << 8 } else { tables[n - 1][byte] };
        let mut bit = 0;
        while bit < 8 {
            c = c << 1 ^ if c & 0x8000 != 0 { poly } else { 0 };
            bit += 1;
        }
        tables[n][byte] = c;
        i += 1;
    }
    tables
}

fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0, |c, &v| (CRC8[0][(c ^ v) as usize] >> 8) as u8)
}

fn crc16(b: &[u8]) -> u16 {
    let (words, rest) = b.as_chunks::<8>();
    let crc = words.iter().fold(0u16, |c, w| {
        let mut w = *w;
        w[0] ^= (c >> 8) as u8;
        w[1] ^= c as u8;
        (0..8).fold(0, |c, i| c ^ CRC16[7 - i][w[i] as usize])
    });
    rest.iter().fold(crc, |c, &v| c << 8 ^ CRC16[0][(c >> 8) as usize ^ v as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Writer(Vec<u8>, u32);

    impl Writer {
        fn put(&mut self, v: i64, n: u32) {
            for i in (0..n).rev() {
                if self.1.is_multiple_of(8) {
                    self.0.push(0);
                }
                *self.0.last_mut().unwrap() |= ((v >> i & 1) as u8) << (7 - self.1 % 8);
                self.1 += 1;
            }
        }

        fn rice(&mut self, v: i64, k: u32) {
            let u = (v << 1) ^ (v >> 63);
            self.put(1, (u >> k) as u32 + 1);
            self.put(u, k);
        }

        fn subframe(&mut self, x: &[i64], kind: i64, bits: u32) {
            let wasted = x.iter().fold(0, |m, v| m | v).trailing_zeros().min(bits - 1);
            self.put(kind << 1 | (wasted > 0) as i64, 8);
            if wasted > 0 {
                self.put(1, wasted);
            }
            let bits = bits - wasted;
            let x: Vec<i64> = x.iter().map(|v| v >> wasted).collect();
            let coefs: &[i64] = [&[][..], &[], &[2, -1], &[7, -3, 1]][[0, 1, 10, 34].iter().position(|&k| k == kind).unwrap()];
            let raw = [1, x.len(), 2, 3][[0, 1, 10, 34].iter().position(|&k| k == kind).unwrap()];
            x[..raw].iter().for_each(|&v| self.put(v, bits));
            if kind == 34 {
                self.put(4 - 1, 4);
                self.put(2, 5);
                coefs.iter().for_each(|&c| self.put(c, 4));
            }
            if kind >= 8 {
                let shift = if kind == 34 { 2 } else { 0 };
                let error = |i: usize| x[i] - (coefs.iter().enumerate().map(|(j, c)| c * x[i - 1 - j]).sum::<i64>() >> shift);
                self.put(1, 2);
                self.put(1, 4);
                self.put(31, 5);
                self.put(31, 5);
                (raw..x.len() / 2).for_each(|i| self.put(error(i), 31));
                let k = bits.saturating_sub(4).min(30);
                self.put(k as i64, 5);
                (x.len() / 2..x.len()).for_each(|i| self.rice(error(i), k));
            }
        }
    }

    fn encode(channels: &[Vec<i64>], bits: u32, size: usize, mode: i64, kind: i64) -> Vec<u8> {
        let total = channels[0].len();
        let mut w = Writer::default();
        w.0.extend(b"ID3\x04\0\0\0\0\0\x05tag!!fLaC\x80\0\0\x22");
        w.put((size << 16 | size) as i64, 32);
        w.put(0, 48);
        w.put(44100, 20);
        w.put(channels.len() as i64 - 1, 3);
        w.put(bits as i64 - 1, 5);
        w.put(total as i64, 36);
        w.0.extend([0; 16]);
        let mut file = w.0;
        for (n, start) in (0..total).step_by(size).enumerate() {
            let end = total.min(start + size);
            let mut w = Writer::default();
            w.put(0xFFF8, 16);
            w.put(0x70, 8);
            w.put(mode << 4, 8);
            w.put(n as i64, 8);
            w.put((end - start - 1) as i64, 16);
            w.put(crc8(&w.0) as i64, 8);
            let mut x: Vec<Vec<i64>> = channels.iter().map(|c| c[start..end].to_vec()).collect();
            if mode >= 8 {
                let side: Vec<i64> = x[0].iter().zip(&x[1]).map(|(l, r)| l - r).collect();
                if mode == 10 {
                    x[0] = x[0].iter().zip(&x[1]).map(|(l, r)| (l + r) >> 1).collect();
                }
                x[if mode == 9 { 0 } else { 1 }] = side;
            }
            for (c, x) in x.iter().enumerate() {
                w.subframe(x, kind, bits + (mode >= 8 && (c == 1) != (mode == 9)) as u32);
            }
            let crc = crc16(&w.0);
            w.0.extend(crc.to_be_bytes());
            file.extend(w.0);
        }
        file
    }

    fn sines(channels: usize, len: usize, bits: u32) -> Vec<Vec<i64>> {
        let peak = (1i64 << (bits - 1)) as f64 - 1.0;
        let wave = |c: usize, i: usize| (peak * (i as f64 * (0.01 + 0.007 * c as f64) + c as f64).sin()) as i64;
        (0..channels).map(|c| (0..len).map(|i| wave(c, i)).collect()).collect()
    }

    fn floats(x: &[Vec<i64>], bits: u32) -> Vec<Vec<f32>> {
        x.iter().map(|c| c.iter().map(|&v| v as f32 / (1u64 << (bits - 1)) as f32).collect()).collect()
    }

    #[test]
    fn crcs() {
        assert_eq!((crc8(b"123456789"), crc16(b"123456789")), (0xF4, 0xFEE8));
        assert_eq!(crc16(&[&[0; 3], &b"123456789"[..]].concat()), 0xFEE8);
    }

    #[test]
    fn decodes_every_depth_layout_and_predictor() {
        for bits in 4..=32 {
            for mode in 0..=10 {
                let mut x = sines(if mode < 8 { mode as usize + 1 } else { 2 }, 300, bits);
                x[0].iter_mut().for_each(|v| *v &= !1);
                for kind in [1, 10, 34] {
                    let y = decode(&encode(&x, bits, 128, mode, kind)).unwrap();
                    assert!(y == (44100, floats(&x, bits)), "{bits} bits, mode {mode}, kind {kind}");
                }
            }
        }
        let flat = vec![vec![-1234; 300]];
        assert_eq!(decode(&encode(&flat, 16, 128, 0, 0)).unwrap().1, floats(&flat, 16));
    }

    #[test]
    fn damaged_frames_become_silence() {
        let x = sines(2, 1000, 16);
        let mut file = encode(&x, 16, 100, 10, 10);
        let middle = file.len() / 2;
        file[middle] ^= 0x10;
        let (_, y) = decode(&file).unwrap();
        let want = floats(&x, 16);
        let wrong: Vec<usize> = (0..1000).filter(|&i| y[0][i] != want[0][i]).collect();
        assert!(y[0].len() == 1000 && !wrong.is_empty() && wrong.iter().all(|&i| i / 100 == wrong[0] / 100 && y[0][i] == 0.0));
    }

    #[test]
    fn accepts_long_silence_but_not_absurd_blocks() {
        let repeat = |channels: usize, size: usize, frames: usize| {
            let file = encode(&vec![vec![0; size]; channels], 16, size, channels as i64 - 1, 0);
            let audio = file.len() - (10 + 3 * channels);
            [&file[..audio], &file[audio..].repeat(frames)].concat()
        };
        let (_, silence) = decode(&repeat(2, 4096, 4200)).unwrap();
        assert!(silence.iter().all(|c| c.len() == 4096 * 4200));
        assert!(decode(&repeat(8, 65535, 200)).is_err());
    }

    #[test]
    fn survives_damage() {
        let file = encode(&sines(2, 400, 16), 16, 100, 10, 34);
        let mut seed = 1u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % n
        };
        for i in 0..2000 {
            let mut bad = file.clone();
            for _ in 0..=random(4) {
                bad[random(file.len())] = random(256) as u8;
            }
            bad.truncate(if i % 2 == 0 { file.len() } else { random(file.len()) });
            let _ = decode(&bad);
        }
    }
}
