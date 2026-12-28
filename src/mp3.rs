//! MPEG audio Layer III decoder (MPEG-1, 2 and 2.5), written from the format specification.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

const LINES: usize = 576;
const TIMES: usize = LINES / 32;
/// Farthest back a frame may reach for its main data.
const RESERVOIR: usize = 511;
/// Samples the decoder itself adds at the start, on top of the encoder's delay.
const DECODER_DELAY: usize = 529;
const LONGEST_FREE_FRAME: usize = 6000;

type Lane = [f32; TIMES];

/// Sample rate, then one plane of samples per channel at full scale 1.0.
pub fn decode(bytes: &[u8]) -> Result<(u32, Vec<Vec<f32>>), String> {
    // A tag with a wrong size can hide the audio, so a second pass looks inside tags too.
    decode_stream(bytes, true).or_else(|| decode_stream(bytes, false)).ok_or_else(|| "no MP3 audio found".into())
}

fn decode_stream(bytes: &[u8], skip_tags: bool) -> Option<(u32, Vec<Vec<f32>>)> {
    let mut decoder: Option<Decoder> = None;
    let mut first: Option<Header> = None;
    let mut out: Vec<Vec<f32>> = Vec::new();
    let mut info = None;
    let (mut pos, mut synced, mut free) = (0, false, 0);
    while pos + 4 <= bytes.len() {
        let rest = &bytes[pos..];
        let found = Header::parse(rest, &mut free)
            .filter(|h| first.is_none_or(|f| f.same_stream(h)))
            .filter(|h| if synced { h.data_start() < rest.len() } else { confirmed(rest, h, free, if first.is_none() { 2 } else { 1 }) });
        let Some(header) = found else {
            if synced && let Some(d) = &mut decoder {
                d.reservoir.clear();
            }
            (synced, free) = (false, 0);
            pos += if skip_tags { tag_len(rest).unwrap_or(1) } else { 1 };
            continue;
        };
        // The last frame may be cut short.
        let frame = &rest[..header.len.min(rest.len())];
        pos += header.len;
        synced = true;
        if first.is_none() {
            first = Some(header);
            out = vec![Vec::new(); header.channels];
            info = Info::parse(frame, &header);
            if info.is_some() {
                continue;
            }
        }
        decoder.get_or_insert_with(Decoder::new).frame(frame, &header, &mut out);
    }
    let first = first.filter(|_| !out[0].is_empty())?;
    if let Some(info) = info {
        let len = out[0].len();
        let start = info.start.min(len);
        let end = info.frames.saturating_mul(first.samples());
        let cut = if info.frames > 0 { end.saturating_sub(info.end).clamp(start, len)..end.clamp(start, len) } else { len..len };
        for channel in &mut out {
            channel.drain(cut.clone());
            channel.drain(..start);
        }
    }
    Some((first.rate, out))
}

/// Whether other frames, a tag or the end of the file follow this one.
fn confirmed(rest: &[u8], header: &Header, mut free: usize, depth: usize) -> bool {
    let Some(next) = rest.get(header.len..) else { return false };
    if next.is_empty() || next.starts_with(b"TAG") || tag_len(next).is_some() {
        return true;
    }
    Header::parse(next, &mut free)
        .is_some_and(|h| h.same_stream(header) && (depth <= 1 || h.len >= next.len() || confirmed(next, &h, free, depth - 1)))
}

/// Size of the ID3v2 or APE tag that starts here.
fn tag_len(b: &[u8]) -> Option<usize> {
    let size = if b.starts_with(b"ID3") && b.len() >= 10 {
        let footer = if b[5] & 0x10 != 0 { 10 } else { 0 };
        10 + footer + b[6..10].iter().fold(0, |n, &x| n << 7 | (x & 127) as usize)
    } else if b.starts_with(b"APETAGEX") && b.len() >= 32 {
        let is_header = b[23] & 0x20 != 0;
        32 + if is_header { u32::from_le_bytes([b[12], b[13], b[14], b[15]]) as usize } else { 0 }
    } else {
        return None;
    };
    (size <= b.len()).then_some(size)
}

#[derive(Clone, Copy)]
struct Header {
    /// MPEG-2 or 2.5: half the samples per frame, and simpler side information.
    low: bool,
    /// 44.1, 48, 32, 22.05, 24, 16, 11.025, 12, 8 kHz.
    rate_index: usize,
    rate: u32,
    channels: usize,
    mid_side: bool,
    intensity: bool,
    crc: bool,
    len: usize,
}

impl Header {
    fn parse(b: &[u8], free: &mut usize) -> Option<Header> {
        const RATES: [u32; 9] = [44100, 48000, 32000, 22050, 24000, 16000, 11025, 12000, 8000];
        const KBPS: [[usize; 15]; 2] =
            [[0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320], [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]];
        if b.len() < 4 || b[0] != 0xff || b[1] & 0xe6 != 0xe2 {
            return None;
        }
        let family = [2, 3, 1, 0][(b[1] >> 3 & 3) as usize];
        let (bitrate, rate) = ((b[2] >> 4) as usize, (b[2] >> 2 & 3) as usize);
        if family == 3 || bitrate == 15 || rate == 3 {
            return None;
        }
        let low = family > 0;
        let rate_index = family * 3 + rate;
        let (mode, extension) = (b[3] >> 6, b[3] >> 4 & 3);
        let mut header = Header {
            low,
            rate_index,
            rate: RATES[rate_index],
            channels: if mode == 3 { 1 } else { 2 },
            mid_side: mode == 1 && extension & 2 != 0,
            intensity: mode == 1 && extension & 1 != 0,
            crc: b[1] & 1 == 0,
            len: 0,
        };
        let padding = (b[2] >> 1 & 1) as usize;
        let len_at = |bitrate: usize| KBPS[low as usize][bitrate] * header.samples() * 125 / header.rate as usize;
        header.len = if bitrate > 0 {
            len_at(bitrate) + padding
        } else {
            if *free == 0 {
                *free = free_len(b, len_at(1) + padding)? - padding;
            }
            *free + padding
        };
        (header.len > header.data_start()).then_some(header)
    }

    fn same_stream(&self, other: &Header) -> bool {
        self.rate_index == other.rate_index
    }

    fn samples(&self) -> usize {
        if self.low { LINES } else { 2 * LINES }
    }

    fn side_start(&self) -> usize {
        if self.crc { 6 } else { 4 }
    }

    fn data_start(&self) -> usize {
        self.side_start()
            + match (self.low, self.channels) {
                (false, 2) => 32,
                (true, 1) => 9,
                _ => 17,
            }
    }
}

/// Distance to the next free-format header like the one here.
fn free_len(b: &[u8], shortest: usize) -> Option<usize> {
    let alike = |at: usize| b[at] == b[0] && b[at + 1] == b[1] && (b[at + 2] ^ b[2]) & 0xfc == 0 && (b[at + 3] ^ b[3]) & 0xc0 == 0;
    (shortest..LONGEST_FREE_FRAME.min(b.len().saturating_sub(3))).find(|&at| alike(at))
}

/// What a Xing or LAME header says about the length of the audio.
struct Info {
    /// 0 when not given.
    frames: usize,
    start: usize,
    end: usize,
}

impl Info {
    fn parse(frame: &[u8], header: &Header) -> Option<Info> {
        let word = |b: &[u8], at: usize| b.get(at..at + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
        if frame.get(36..40) == Some(b"VBRI") {
            return Some(Info { frames: 0, start: 0, end: 0 });
        }
        let at = [header.data_start(), header.data_start() - header.side_start() + 4];
        let tag = at.iter().filter_map(|&at| frame.get(at..)).find(|t| t.starts_with(b"Xing") || t.starts_with(b"Info"))?;
        let flags = word(tag, 4);
        let frames = if flags & 1 != 0 { word(tag, 8) } else { 0 };
        let lame = 8 + [(1, 4), (2, 4), (4, 100), (8, 4)].iter().map(|&(bit, size)| if flags & bit != 0 { size } else { 0 }).sum::<usize>();
        let (mut start, mut end) = (0, 0);
        if tag.get(lame..lame + 4).is_some_and(|name| [b"LAME", b"Lavf", b"Lavc"].iter().any(|n| name == *n)) {
            let delays = word(tag, lame + 21) >> 8;
            start = (delays >> 12) + DECODER_DELAY;
            end = (delays & 0xfff).saturating_sub(DECODER_DELAY);
        }
        Some(Info { frames, start, end })
    }
}

struct Bits<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    /// The next 57 bits or more, from the top; zeros past the end.
    fn peek(&self) -> u64 {
        let at = self.pos >> 3;
        let word = match self.bytes.get(at..at + 8) {
            Some(b) => u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => (0..8).fold(0, |w, i| w << 8 | self.bytes.get(at + i).map_or(0, |&b| b as u64)),
        };
        word << (self.pos & 7)
    }

    fn take(&mut self, n: u32) -> usize {
        let value = if n == 0 { 0 } else { self.peek() >> (64 - n) };
        self.pos += n as usize;
        value as usize
    }

    fn flag(&mut self) -> bool {
        self.take(1) != 0
    }
}

#[derive(Clone, Copy, Default)]
struct Granule {
    bits: usize,
    big_values: usize,
    gain: i32,
    scale_bits: usize,
    block: usize,
    /// The two lowest subbands are long.
    mixed: bool,
    tables: [usize; 3],
    window_gain: [i32; 3],
    /// Scale factor bands in the first two regions.
    regions: [usize; 2],
    preemphasis: bool,
    coarse: bool,
    short_quads: bool,
}

impl Granule {
    fn read(r: &mut Bits, low: bool) -> Granule {
        let mut g = Granule {
            bits: r.take(12),
            big_values: r.take(9).min(LINES / 2),
            gain: r.take(8) as i32 - 210,
            scale_bits: r.take(if low { 9 } else { 4 }),
            ..Default::default()
        };
        if r.flag() {
            g.block = r.take(2);
            g.mixed = r.flag();
            g.tables = [r.take(5), r.take(5), 0];
            g.window_gain = [0; 3].map(|_| r.take(3) as i32);
        } else {
            g.tables = [0; 3].map(|_| r.take(5));
            g.regions = [r.take(4) + 1, r.take(3) + 1];
        }
        g.preemphasis = !low && r.flag();
        g.coarse = r.flag();
        g.short_quads = r.flag();
        g
    }

    /// Long, short or mixed: index of the band layout.
    fn layout(&self) -> usize {
        if self.block == 2 { 1 + self.mixed as usize } else { 0 }
    }
}

/// A scale factor band; short blocks have one for each window.
#[derive(Clone, Copy)]
struct Band {
    start: usize,
    width: usize,
    /// 0 to 2, or 3 in a long block.
    window: usize,
}

fn band_layouts(rate_index: usize) -> [Vec<Band>; 3] {
    let row = if rate_index == 8 { 6 } else { rate_index.min(5) };
    let (long, short) = (LONG_BANDS[row], SHORT_BANDS[row]);
    let build = |long: &[u8], short: &[u8]| {
        let widths = long.iter().map(|&w| (w, 3)).chain(short.iter().flat_map(|&w| [(w, 0), (w, 1), (w, 2)]));
        let mut start = 0;
        widths
            .map(|(width, window)| {
                let band = Band { start, width: width as usize, window };
                start += band.width;
                band
            })
            .collect()
    };
    [build(&long, &[]), build(&[], &short), build(&long[..if rate_index < 3 { 8 } else { 6 }], &short[3..])]
}

/// Scale factors by band, and the value that means "no intensity stereo" in each.
#[derive(Clone, Copy)]
struct Scales {
    factors: [u8; 39],
    illegal: [u8; 39],
}

impl Scales {
    fn read(&mut self, r: &mut Bits, g: &Granule, keep: [bool; 4]) {
        const BITS: [[u32; 16]; 2] = [[0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4], [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3]];
        let [a, b] = BITS.map(|t| t[g.scale_bits & 15]);
        let parts = match g.layout() {
            0 => [(6, a), (5, a), (5, b), (5, b)],
            1 => [(18, a), (18, b), (0, 0), (0, 0)],
            _ => [(17, a), (18, b), (0, 0), (0, 0)],
        };
        self.illegal = [7; 39];
        let mut at = 0;
        for ((count, bits), keep) in parts.into_iter().zip(keep) {
            if !keep {
                self.factors[at..at + count].fill_with(|| r.take(bits) as u8);
            }
            at += count;
        }
        self.factors[at..].fill(0);
    }

    fn read_low(&mut self, r: &mut Bits, g: &mut Granule, intensity: bool) {
        const COUNTS: [[[usize; 4]; 3]; 6] = [
            [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
            [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
            [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
            [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
            [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
            [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
        ];
        let n = if intensity { g.scale_bits >> 1 } else { g.scale_bits };
        let (kind, bits) = match (intensity, n) {
            (false, 0..400) => (0, [(n >> 4) / 5, (n >> 4) % 5, n >> 2 & 3, n & 3]),
            (false, 400..500) => (1, [((n - 400) >> 2) / 5, ((n - 400) >> 2) % 5, n & 3, 0]),
            (false, _) => (2, [(n - 500) / 3, (n - 500) % 3, 0, 0]),
            (true, 0..180) => (3, [n / 36, n % 36 / 6, n % 6, 0]),
            (true, 180..244) => (4, [(n - 180) >> 4, (n - 180) >> 2 & 3, (n - 180) & 3, 0]),
            (true, _) => (5, [(n - 244) / 3, (n - 244) % 3, 0, 0]),
        };
        g.preemphasis = kind == 2;
        *self = Scales { factors: [0; 39], illegal: [255; 39] };
        let mut at = 0;
        for (count, bits) in COUNTS[kind][g.layout()].into_iter().zip(bits) {
            self.factors[at..at + count].fill_with(|| r.take(bits as u32) as u8);
            if bits > 0 {
                self.illegal[at..at + count].fill((1 << bits) - 1);
            }
            at += count;
        }
    }
}

const FIRST_BITS: u32 = 8;

/// Two-level lookup: an entry is length << 8 | value, or LINK | extra bits << 24 | offset of the second level.
struct Huffman(Vec<u32>);

const LINK: u32 = 1 << 31;

impl Huffman {
    fn new(codes: &[u16], lengths: &[u8]) -> Huffman {
        let side = lengths.len().isqrt();
        let mut table = vec![0; 1 << FIRST_BITS];
        let long = |len: u8| (len as u32).saturating_sub(FIRST_BITS);
        for (&code, &len) in codes.iter().zip(lengths).filter(|&(_, &len)| long(len) > 0) {
            let link = &mut table[(code >> long(len)) as usize];
            *link = (*link).max(long(len));
        }
        for i in 0..1 << FIRST_BITS {
            if table[i] > 0 {
                let extra = table[i];
                table[i] = LINK | extra << 24 | table.len() as u32;
                table.resize(table.len() + (1 << extra), 0);
            }
        }
        for (i, (&code, &len)) in codes.iter().zip(lengths).enumerate() {
            let entry = (len as u32) << 8 | (i / side * 16 + i % side) as u32;
            let (code, extra) = (code as usize, long(len));
            let (start, spare) = if extra > 0 {
                let link = table[code >> extra];
                let spare = (link >> 24 & 31) - extra;
                ((link & 0xffffff) as usize + ((code & ((1 << extra) - 1)) << spare), spare)
            } else {
                let spare = FIRST_BITS - len as u32;
                (code << spare, spare)
            };
            table[start..start + (1 << spare)].fill(entry);
        }
        Huffman(table)
    }

    /// Value and code length at the top of the given bits.
    fn look(&self, bits: u64) -> (usize, u32) {
        let mut entry = self.0[(bits >> (64 - FIRST_BITS)) as usize];
        if entry & LINK != 0 {
            let second = bits << FIRST_BITS >> (64 - (entry >> 24 & 31));
            entry = self.0[(entry & 0xffffff) as usize + second as usize];
        }
        ((entry & 255) as usize, entry >> 8)
    }
}

struct Tables {
    huffman: Vec<Huffman>,
    /// n^(4/3).
    power: Vec<f32>,
    /// 2^(n/4), from n = -GAIN_ZERO.
    gain: Vec<f32>,
    bands: Vec<[Vec<Band>; 3]>,
    alias: [(f32, f32); 8],
    dct9: [[f32; 9]; 5],
    dct18_odd: [f32; 9],
    dct18_out: [f32; 18],
    /// By odd subband (whose odd samples are negated), then block type.
    windows: [[[f32; 36]; 4]; 2],
    short: [[f32; 6]; 12],
    dct32: [f32; 32],
    synthesis: Vec<[f32; 32]>,
}

const GAIN_ZERO: i32 = 400;

impl Tables {
    fn new() -> Tables {
        const ALIAS: [f64; 8] = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037];
        let sine = |n: usize, i: usize| (PI / n as f64 * (i as f64 + 0.5)).sin();
        let window = |odd: usize, block: usize, i: usize| {
            let from_edge = if block == 3 { 35 - i } else { i };
            let shape = match (block, from_edge) {
                (1 | 3, 18..24) => 1.0,
                (1 | 3, 24..30) => sine(12, from_edge - 18),
                (1 | 3, 30..) => 0.0,
                _ => sine(36, i),
            };
            if odd * i % 2 == 1 { -shape } else { shape }
        };
        let half_secant = |angle: f64| (0.5 / angle.cos()) as f32;
        let mut dct32 = [0.0; 32];
        for half in [1, 2, 4, 8, 16] {
            for k in 0..half {
                dct32[half + k] = half_secant(PI * (2 * k + 1) as f64 / (4 * half) as f64);
            }
        }
        let synthesis = |i: usize| {
            let size = SYNTHESIS[if i <= 256 { i } else { 512 - i }] as f32 / 65536.0;
            if i > 256 && !i.is_multiple_of(64) { -size } else { size }
        };
        Tables {
            huffman: HUFFMAN.iter().map(|(codes, lengths)| Huffman::new(codes, lengths)).collect(),
            power: (0..15 + (1 << 13)).map(|n| (n as f64).powf(4.0 / 3.0) as f32).collect(),
            gain: (-GAIN_ZERO..=60).map(|n| (n as f64 / 4.0).exp2() as f32).collect(),
            bands: (0..9).map(band_layouts).collect(),
            alias: ALIAS.map(|c| (1.0 / (1.0 + c * c).sqrt(), c / (1.0 + c * c).sqrt())).map(|(a, b)| (a as f32, b as f32)),
            dct9: std::array::from_fn(|k| std::array::from_fn(|n| (PI * (n * (2 * k + 1)) as f64 / 18.0).cos() as f32)),
            dct18_odd: std::array::from_fn(|k| half_secant(PI * (2 * k + 1) as f64 / 36.0)),
            dct18_out: std::array::from_fn(|k| half_secant(PI * (2 * k + 1) as f64 / 72.0)),
            windows: std::array::from_fn(|odd| std::array::from_fn(|block| std::array::from_fn(|i| window(odd, block, i) as f32))),
            short: std::array::from_fn(|i| std::array::from_fn(|k| (sine(12, i) * (PI / 24.0 * ((2 * i + 7) * (2 * k + 1)) as f64).cos()) as f32)),
            dct32,
            synthesis: (0..16).map(|part| std::array::from_fn(|i| synthesis(32 * part + i))).collect(),
        }
    }

    fn gain(&self, quarters: i32) -> f32 {
        self.gain[(quarters + GAIN_ZERO).clamp(0, self.gain.len() as i32 - 1) as usize]
    }
}

struct Channel {
    overlap: [Lane; 32],
    /// The last 16 blocks of matrixed subband samples, a ring.
    history: [[f32; 64]; 16],
    newest: usize,
}

struct Decoder {
    tables: Box<Tables>,
    reservoir: Vec<u8>,
    channels: Vec<Channel>,
}

impl Decoder {
    fn new() -> Decoder {
        let channel = || Channel { overlap: [[0.0; TIMES]; 32], history: [[0.0; 64]; 16], newest: 0 };
        Decoder { tables: Box::new(Tables::new()), reservoir: Vec::new(), channels: vec![channel(), channel()] }
    }

    fn frame(&mut self, frame: &[u8], header: &Header, out: &mut [Vec<f32>]) {
        let t = &*self.tables;
        let (low, channels) = (header.low, header.channels);
        let mut side = Bits { bytes: &frame[header.side_start()..header.data_start()], pos: 0 };
        let back = side.take(if low { 8 } else { 9 });
        side.take(match (low, channels) {
            (false, 1) => 5,
            (false, _) => 3,
            (true, n) => n as u32,
        });
        let mut keep = [[false; 4]; 2];
        if !low {
            for channel in &mut keep[..channels] {
                *channel = [0; 4].map(|_| side.flag());
            }
        }
        let mut granules = [[Granule::default(); 2]; 2];
        let granules = &mut granules[..if low { 1 } else { 2 }];
        for pair in granules.iter_mut() {
            for g in &mut pair[..channels] {
                *g = Granule::read(&mut side, low);
            }
        }

        self.reservoir.drain(..self.reservoir.len().saturating_sub(RESERVOIR));
        let mut start = (self.reservoir.len() as isize - back as isize) * 8;
        self.reservoir.extend_from_slice(&frame[header.data_start()..]);
        let mut scales = [Scales { factors: [0; 39], illegal: [255; 39] }; 2];
        for (index, pair) in granules.iter_mut().enumerate() {
            let mut lines = [[0f32; LINES]; 2];
            for (c, g) in pair[..channels].iter_mut().enumerate() {
                let end = start + g.bits as isize;
                if let Ok(pos) = usize::try_from(start) {
                    let mut r = Bits { bytes: &self.reservoir, pos };
                    if low {
                        scales[c].read_low(&mut r, g, c == 1 && header.intensity);
                    } else {
                        scales[c].read(&mut r, g, keep[c].map(|keep| keep && index == 1 && g.layout() == 0));
                    }
                    let bands = &t.bands[header.rate_index][g.layout()];
                    read_lines(t, &mut r, g, bands, (end as usize).min(self.reservoir.len() * 8), &mut lines[c]);
                    scale_lines(t, g, bands, &scales[c], &mut lines[c]);
                }
                start = end;
            }
            if channels == 2 && (header.mid_side || header.intensity) {
                stereo(t, header, &pair[1], &scales[1], &mut lines);
            }
            let from = out[0].len();
            for (c, plane) in out.iter_mut().enumerate() {
                let source = c.min(channels - 1);
                let g = &pair[source];
                let bands = &t.bands[header.rate_index][g.layout()];
                plane.resize(from + LINES, 0.0);
                self.channels[c].granule(t, g, bands, lines[source], &mut plane[from..]);
            }
            if out.len() < channels {
                let mut right = [0.0; LINES];
                self.channels[1].granule(t, &pair[1], &t.bands[header.rate_index][pair[1].layout()], lines[1], &mut right);
                out[0][from..].iter_mut().zip(right).for_each(|(l, r)| *l = 0.5 * (*l + r));
            }
        }
    }
}

fn read_lines(t: &Tables, r: &mut Bits, g: &Granule, bands: &[Band], end: usize, lines: &mut [f32; LINES]) {
    // Table for each selector, and how many extra bits its largest value takes.
    const TABLE: [u8; 32] = [0, 1, 2, 3, 0, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 13, 14, 14, 14, 14, 14, 14, 14, 14, 15, 15, 15, 15, 15, 15, 15, 15];
    const EXTRA: [u32; 32] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 6, 8, 10, 13, 4, 5, 6, 7, 8, 9, 11, 13];
    let big = 2 * g.big_values;
    let edge = |band: usize| bands.get(band).map_or(LINES, |b| b.start).min(big);
    let edges = match (g.regions, g.layout()) {
        ([0, _], 0) => [edge(8), big, big],
        ([0, _], 1) => [edge(9), big, big],
        ([0, _], _) => [edge(bands.len() - 30), big, big],
        ([a, b], _) => [edge(a), edge(a + b), big],
    };
    let mut at = 0;
    for (select, edge) in g.tables.into_iter().zip(edges) {
        if TABLE[select] == 0 {
            at = at.max(edge);
            continue;
        }
        let (table, extra) = (&t.huffman[TABLE[select] as usize - 1], EXTRA[select]);
        while at < edge && r.pos < end {
            let mut bits = r.peek();
            let (pair, len) = table.look(bits);
            bits <<= len;
            let mut used = len;
            let mut value = |n: usize| {
                if n == 0 {
                    return 0.0;
                }
                let mut n = n;
                if n == 15 && extra > 0 {
                    n += (bits >> (64 - extra)) as usize;
                    bits <<= extra;
                    used += extra;
                }
                let size = t.power[n];
                let signed = if bits >> 63 != 0 { -size } else { size };
                bits <<= 1;
                used += 1;
                signed
            };
            lines[at] = value(pair >> 4);
            lines[at + 1] = value(pair & 15);
            r.pos += used as usize;
            at += 2;
        }
    }
    let quads = &t.huffman[15];
    while at + 4 <= LINES && r.pos < end {
        let mut bits = r.peek();
        let (quad, len) = if g.short_quads {
            ((!bits >> 60) as usize, 4)
        } else {
            let (pairs, len) = quads.look(bits);
            (pairs >> 4 << 2 | pairs & 3, len)
        };
        bits <<= len;
        let mut used = len;
        let mut four = [0.0; 4];
        for (i, value) in four.iter_mut().enumerate() {
            if quad >> (3 - i) & 1 != 0 {
                *value = if bits >> 63 != 0 { -1.0 } else { 1.0 };
                bits <<= 1;
                used += 1;
            }
        }
        r.pos += used as usize;
        if r.pos > end {
            break;
        }
        lines[at..at + 4].copy_from_slice(&four);
        at += 4;
    }
}

fn scale_lines(t: &Tables, g: &Granule, bands: &[Band], scales: &Scales, lines: &mut [f32; LINES]) {
    const PREEMPHASIS: [u8; 22] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0];
    let step = if g.coarse { 4 } else { 2 };
    for (i, band) in bands.iter().enumerate() {
        let extra = if g.preemphasis && band.window == 3 { PREEMPHASIS[i] } else { 0 };
        let window_gain = if band.window == 3 { 0 } else { 8 * g.window_gain[band.window] };
        let gain = t.gain(g.gain - window_gain - step * (scales.factors[i] + extra) as i32);
        lines[band.start..band.start + band.width].iter_mut().for_each(|x| *x *= gain);
    }
}

fn stereo(t: &Tables, header: &Header, g: &Granule, scales: &Scales, lines: &mut [[f32; LINES]; 2]) {
    let [left, right] = lines;
    let mid_side = |l: &mut [f32], r: &mut [f32]| {
        for (l, r) in l.iter_mut().zip(r) {
            (*l, *r) = ((*l + *r) * FRAC_1_SQRT_2 as f32, (*l - *r) * FRAC_1_SQRT_2 as f32);
        }
    };
    if !header.intensity {
        return mid_side(left, right);
    }
    let bands = &t.bands[header.rate_index][g.layout()];
    let mut heard = [false; 4];
    for (i, band) in bands.iter().enumerate().rev() {
        let range = band.start..band.start + band.width;
        let (l, r) = (&mut left[range.clone()], &mut right[range]);
        heard[band.window] |= r.iter().any(|&x| x != 0.0);
        let below = if band.window == 3 { heard.contains(&true) } else { heard[band.window] };
        // The top band has no scale factor of its own.
        let step = if band.window == 3 { 1 } else { 3 };
        let from = if i + step >= bands.len() { i - step } else { i };
        let position = scales.factors[from];
        if below || position >= scales.illegal[from] {
            if header.mid_side {
                mid_side(l, r);
            }
            continue;
        }
        let (a, b) = if header.low {
            let fall = t.gain(-(position.div_ceil(2) as i32) * if g.scale_bits & 1 != 0 { 2 } else { 1 });
            if position % 2 == 1 { (fall, 1.0) } else { (1.0, fall) }
        } else {
            let (sin, cos) = (position as f32 * std::f32::consts::PI / 12.0).sin_cos();
            (sin / (sin + cos), cos / (sin + cos))
        };
        for (l, r) in l.iter_mut().zip(r) {
            (*l, *r) = (*l * a, *l * b);
        }
    }
}

impl Channel {
    fn granule(&mut self, t: &Tables, g: &Granule, bands: &[Band], mut lines: [f32; LINES], out: &mut [f32]) {
        if g.block == 2 {
            let decoded = lines;
            for band in bands.iter().filter(|b| b.window < 3) {
                let first = band.start - band.window * band.width;
                for i in 0..band.width {
                    lines[first + 3 * i + band.window] = decoded[band.start + i];
                }
            }
        }
        let long = if g.block != 2 { 32 } else { 2 * g.mixed as usize };
        for edge in 1..long {
            for (i, &(keep, cross)) in t.alias.iter().enumerate() {
                let (below, above) = (18 * edge - 1 - i, 18 * edge + i);
                let (a, b) = (lines[below], lines[above]);
                lines[below] = a * keep - b * cross;
                lines[above] = b * keep + a * cross;
            }
        }
        let mut bands = [[0.0; TIMES]; 32];
        for (i, (x, band)) in lines.chunks_exact(18).zip(&mut bands).enumerate() {
            let overlap = &mut self.overlap[i];
            if x.iter().all(|&x| x == 0.0) {
                *band = std::mem::replace(overlap, [0.0; TIMES]);
                continue;
            }
            let block = if g.mixed && i < 2 { 0 } else { g.block };
            let wave = if block == 2 { short_blocks(t, x, i % 2 == 1) } else { long_block(t, x, &t.windows[i % 2][block]) };
            for n in 0..TIMES {
                band[n] = overlap[n] + wave[n];
                overlap[n] = wave[TIMES + n];
            }
        }
        dct32(&mut bands, &mut [[0.0; TIMES]; 32], &t.dct32);
        for (n, out) in out.chunks_exact_mut(32).enumerate() {
            self.newest = (self.newest + 15) % 16;
            let block = &mut self.history[self.newest];
            for i in 0..16 {
                block[i] = bands[16 + i][n];
                block[32 - i] = -bands[16 + i][n];
            }
            block[16] = 0.0;
            for i in 0..16 {
                block[48 - i] = -bands[i][n];
                block[48 + i] = -bands[i][n];
            }
            for (part, window) in t.synthesis.iter().enumerate() {
                let block = &self.history[(self.newest + part) % 16];
                let block = if part % 2 == 0 { &block[..32] } else { &block[32..] };
                for ((out, x), w) in out.iter_mut().zip(block).zip(window) {
                    *out += x * w;
                }
            }
        }
    }
}

/// Inverse MDCT of 18 lines, windowed: 36 samples. Goes through a DCT-IV made of two 9-point DCT-IIIs.
fn long_block(t: &Tables, x: &[f32], window: &[f32; 36]) -> [f32; 36] {
    let (mut even, mut odd) = ([0.0; 9], [0.0; 9]);
    let mut before = (0.0, 0.0);
    for i in 0..9 {
        let (a, b) = (x[2 * i], x[2 * i + 1]);
        even[i] = a + before.0;
        odd[i] = b + a + before.1;
        before = (b, b + a);
    }
    let (even, odd) = (dct9(t, &even), dct9(t, &odd));
    let mut c = [0.0; 18];
    for k in 0..9 {
        let odd = odd[k] * t.dct18_odd[k];
        c[k] = (even[k] + odd) * t.dct18_out[k];
        c[17 - k] = (even[k] - odd) * t.dct18_out[17 - k];
    }
    let mut out = [0.0; 36];
    for i in 0..9 {
        out[i] = c[9 + i] * window[i];
        out[17 - i] = -c[9 + i] * window[17 - i];
        out[18 + i] = -c[8 - i] * window[18 + i];
        out[35 - i] = -c[8 - i] * window[35 - i];
    }
    out
}

fn dct9(t: &Tables, x: &[f32; 9]) -> [f32; 9] {
    let mut out = [0.0; 9];
    for (k, w) in t.dct9.iter().enumerate() {
        let even = x[0] + x[2] * w[2] + x[4] * w[4] + x[6] * w[6] + x[8] * w[8];
        let odd = x[1] * w[1] + x[3] * w[3] + x[5] * w[5] + x[7] * w[7];
        out[8 - k] = even - odd;
        out[k] = even + odd;
    }
    out
}

fn short_blocks(t: &Tables, x: &[f32], negate_odd: bool) -> [f32; 36] {
    let mut out = [0.0; 36];
    for window in 0..3 {
        for (i, w) in t.short.iter().enumerate() {
            out[6 + 6 * window + i] += (0..6).map(|k| w[k] * x[3 * k + window]).sum::<f32>();
        }
    }
    if negate_odd {
        out.iter_mut().skip(1).step_by(2).for_each(|x| *x = -*x);
    }
    out
}

/// DCT-II of each lane, in place, by halving.
fn dct32(x: &mut [Lane], spare: &mut [Lane], half_secants: &[f32; 32]) {
    let n = x.len();
    if n == 1 {
        return;
    }
    let half = n / 2;
    let (even, odd) = spare.split_at_mut(half);
    for k in 0..half {
        let (a, b, w) = (&x[k], &x[n - 1 - k], half_secants[half + k]);
        for i in 0..TIMES {
            even[k][i] = a[i] + b[i];
            odd[k][i] = (a[i] - b[i]) * w;
        }
    }
    dct32(even, &mut x[..half], half_secants);
    dct32(odd, &mut x[..half], half_secants);
    for k in 0..half {
        x[2 * k] = even[k];
        x[2 * k + 1] = odd[k];
        if k + 1 < half {
            x[2 * k + 1].iter_mut().zip(&odd[k + 1]).for_each(|(x, next)| *x += next);
        }
    }
}

/// Scale factor band widths at 44.1, 48, 32, 22.05, 24, 16 (also 11.025 and 12) and 8 kHz.
const LONG_BANDS: [[u8; 22]; 7] = [
    [4, 4, 4, 4, 4, 4, 6, 6, 8, 8, 10, 12, 16, 20, 24, 28, 34, 42, 50, 54, 76, 158],
    [4, 4, 4, 4, 4, 4, 6, 6, 6, 8, 10, 12, 16, 18, 22, 28, 34, 40, 46, 54, 54, 192],
    [4, 4, 4, 4, 4, 4, 6, 6, 8, 10, 12, 16, 20, 24, 30, 38, 46, 56, 68, 84, 102, 26],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 18, 22, 26, 32, 38, 46, 54, 62, 70, 76, 36],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54],
    [12, 12, 12, 12, 12, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 76, 90, 2, 2, 2, 2, 2],
];
const SHORT_BANDS: [[u8; 13]; 7] = [
    [4, 4, 4, 4, 6, 8, 10, 12, 14, 18, 22, 30, 56],
    [4, 4, 4, 4, 6, 6, 10, 12, 14, 16, 20, 26, 66],
    [4, 4, 4, 4, 6, 8, 12, 16, 20, 26, 34, 42, 12],
    [4, 4, 4, 6, 6, 8, 10, 14, 18, 26, 32, 42, 18],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 32, 44, 12],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 30, 40, 18],
    [8, 8, 8, 12, 16, 20, 24, 28, 36, 2, 2, 2, 26],
];

/// First half of the synthesis window, times 65536.
const SYNTHESIS: [i32; 257] = [
    0, -1, -1, -1, -1, -1, -1, -2, -2, -2, -2, -3, -3, -4, -4, -5, -5, -6, -7, -7, -8, -9, -10, -11, -13, -14, -16, -17, -19, -21, -24, -26, -29,
    -31, -35, -38, -41, -45, -49, -53, -58, -63, -68, -73, -79, -85, -91, -97, -104, -111, -117, -125, -132, -139, -147, -154, -161, -169, -176,
    -183, -190, -196, -202, -208, 213, 218, 222, 225, 227, 228, 228, 227, 224, 221, 215, 208, 200, 189, 177, 163, 146, 127, 106, 83, 57, 29, -2, -36,
    -72, -111, -153, -197, -244, -294, -347, -401, -459, -519, -581, -645, -711, -779, -848, -919, -991, -1064, -1137, -1210, -1283, -1356, -1428,
    -1498, -1567, -1634, -1698, -1759, -1817, -1870, -1919, -1962, -2001, -2032, -2057, -2075, -2085, -2087, -2080, -2063, 2037, 2000, 1952, 1893,
    1822, 1739, 1644, 1535, 1414, 1280, 1131, 970, 794, 605, 402, 185, -45, -288, -545, -814, -1095, -1388, -1692, -2006, -2330, -2663, -3004, -3351,
    -3705, -4063, -4425, -4788, -5153, -5517, -5879, -6237, -6589, -6935, -7271, -7597, -7910, -8209, -8491, -8755, -8998, -9219, -9416, -9585,
    -9727, -9838, -9916, -9959, -9966, -9935, -9863, -9750, -9592, -9389, -9139, -8840, -8492, -8092, -7640, -7134, 6574, 5959, 5288, 4561, 3776,
    2935, 2037, 1082, 70, -998, -2122, -3300, -4533, -5818, -7154, -8540, -9975, -11455, -12980, -14548, -16155, -17799, -19478, -21189, -22929,
    -24694, -26482, -28289, -30112, -31947, -33791, -35640, -37489, -39336, -41176, -43006, -44821, -46617, -48390, -50137, -51853, -53534, -55178,
    -56778, -58333, -59838, -61289, -62684, -64019, -65290, -66494, -67629, -68692, -69679, -70590, -71420, -72169, -72835, -73415, -73908, -74313,
    -74630, -74856, -74992, 75038,
];

/// Codes and their lengths, row by row: tables 1, 2, 3, 5 to 13, 15, 16, 24 and the first table of quads.
const HUFFMAN: [(&[u16], &[u8]); 16] = [
    (&[1, 1, 1, 0], &[1, 3, 2, 3]),
    (&[1, 2, 1, 3, 1, 1, 3, 2, 0], &[1, 3, 6, 3, 3, 5, 5, 5, 6]),
    (&[3, 2, 1, 1, 1, 1, 3, 2, 0], &[2, 2, 6, 3, 2, 5, 5, 5, 6]),
    (&[1, 2, 6, 5, 3, 1, 4, 4, 7, 5, 7, 1, 6, 1, 1, 0], &[1, 3, 6, 7, 3, 3, 6, 7, 6, 6, 7, 8, 7, 6, 7, 8]),
    (&[7, 3, 5, 1, 6, 2, 3, 2, 5, 4, 4, 1, 3, 3, 2, 0], &[3, 3, 5, 7, 3, 2, 4, 5, 4, 4, 5, 6, 6, 5, 6, 7]),
    (
        &[1, 2, 10, 19, 16, 10, 3, 3, 7, 10, 5, 3, 11, 4, 13, 17, 8, 4, 12, 11, 18, 15, 11, 2, 7, 6, 9, 14, 3, 1, 6, 4, 5, 3, 2, 0],
        &[1, 3, 6, 8, 8, 9, 3, 4, 6, 7, 7, 8, 6, 5, 7, 8, 8, 9, 7, 7, 8, 9, 9, 9, 7, 7, 8, 9, 9, 10, 8, 8, 9, 10, 10, 10],
    ),
    (
        &[3, 4, 6, 18, 12, 5, 5, 1, 2, 16, 9, 3, 7, 3, 5, 14, 7, 3, 19, 17, 15, 13, 10, 4, 13, 5, 8, 11, 5, 1, 12, 4, 4, 1, 1, 0],
        &[2, 3, 6, 8, 8, 9, 3, 2, 4, 8, 8, 8, 6, 4, 6, 8, 8, 9, 8, 8, 8, 9, 9, 10, 8, 7, 8, 9, 10, 10, 9, 8, 9, 9, 11, 11],
    ),
    (
        &[7, 5, 9, 14, 15, 7, 6, 4, 5, 5, 6, 7, 7, 6, 8, 8, 8, 5, 15, 6, 9, 10, 5, 1, 11, 7, 9, 6, 4, 1, 14, 4, 6, 2, 6, 0],
        &[3, 3, 5, 6, 8, 9, 3, 3, 4, 5, 6, 8, 4, 4, 5, 6, 7, 8, 6, 5, 6, 7, 7, 8, 7, 6, 7, 7, 8, 9, 8, 7, 8, 8, 9, 9],
    ),
    (
        &[
            1, 2, 10, 23, 35, 30, 12, 17, 3, 3, 8, 12, 18, 21, 12, 7, 11, 9, 15, 21, 32, 40, 19, 6, 14, 13, 22, 34, 46, 23, 18, 7, 20, 19, 33, 47,
            27, 22, 9, 3, 31, 22, 41, 26, 21, 20, 5, 3, 14, 13, 10, 11, 16, 6, 5, 1, 9, 8, 7, 8, 4, 4, 2, 0,
        ],
        &[
            1, 3, 6, 8, 9, 9, 9, 10, 3, 4, 6, 7, 8, 9, 8, 8, 6, 6, 7, 8, 9, 10, 9, 9, 7, 7, 8, 9, 10, 10, 9, 10, 8, 8, 9, 10, 10, 10, 10, 10, 9, 9,
            10, 10, 11, 11, 10, 11, 8, 8, 9, 10, 10, 10, 11, 11, 9, 8, 9, 10, 10, 11, 11, 11,
        ],
    ),
    (
        &[
            3, 4, 10, 24, 34, 33, 21, 15, 5, 3, 4, 10, 32, 17, 11, 10, 11, 7, 13, 18, 30, 31, 20, 5, 25, 11, 19, 59, 27, 18, 12, 5, 35, 33, 31, 58,
            30, 16, 7, 5, 28, 26, 32, 19, 17, 15, 8, 14, 14, 12, 9, 13, 14, 9, 4, 1, 11, 4, 6, 6, 6, 3, 2, 0,
        ],
        &[
            2, 3, 5, 7, 8, 9, 8, 9, 3, 3, 4, 6, 8, 8, 7, 8, 5, 5, 6, 7, 8, 9, 8, 8, 7, 6, 7, 9, 8, 10, 8, 9, 8, 8, 8, 9, 9, 10, 9, 10, 8, 8, 9, 10,
            10, 11, 10, 11, 8, 7, 7, 8, 9, 10, 10, 10, 8, 7, 8, 9, 10, 10, 10, 10,
        ],
    ),
    (
        &[
            9, 6, 16, 33, 41, 39, 38, 26, 7, 5, 6, 9, 23, 16, 26, 11, 17, 7, 11, 14, 21, 30, 10, 7, 17, 10, 15, 12, 18, 28, 14, 5, 32, 13, 22, 19,
            18, 16, 9, 5, 40, 17, 31, 29, 17, 13, 4, 2, 27, 12, 11, 15, 10, 7, 4, 1, 27, 12, 8, 12, 6, 3, 1, 0,
        ],
        &[
            4, 3, 5, 7, 8, 9, 9, 9, 3, 3, 4, 5, 7, 7, 8, 8, 5, 4, 5, 6, 7, 8, 7, 8, 6, 5, 6, 6, 7, 8, 8, 8, 7, 6, 7, 7, 8, 8, 8, 9, 8, 7, 8, 8, 8, 9,
            8, 9, 8, 7, 7, 8, 8, 9, 9, 10, 9, 8, 8, 9, 9, 9, 9, 10,
        ],
    ),
    (
        &[
            1, 5, 14, 21, 34, 51, 46, 71, 42, 52, 68, 52, 67, 44, 43, 19, 3, 4, 12, 19, 31, 26, 44, 33, 31, 24, 32, 24, 31, 35, 22, 14, 15, 13, 23,
            36, 59, 49, 77, 65, 29, 40, 30, 40, 27, 33, 42, 16, 22, 20, 37, 61, 56, 79, 73, 64, 43, 76, 56, 37, 26, 31, 25, 14, 35, 16, 60, 57, 97,
            75, 114, 91, 54, 73, 55, 41, 48, 53, 23, 24, 58, 27, 50, 96, 76, 70, 93, 84, 77, 58, 79, 29, 74, 49, 41, 17, 47, 45, 78, 74, 115, 94, 90,
            79, 69, 83, 71, 50, 59, 38, 36, 15, 72, 34, 56, 95, 92, 85, 91, 90, 86, 73, 77, 65, 51, 44, 43, 42, 43, 20, 30, 44, 55, 78, 72, 87, 78,
            61, 46, 54, 37, 30, 20, 16, 53, 25, 41, 37, 44, 59, 54, 81, 66, 76, 57, 54, 37, 18, 39, 11, 35, 33, 31, 57, 42, 82, 72, 80, 47, 58, 55,
            21, 22, 26, 38, 22, 53, 25, 23, 38, 70, 60, 51, 36, 55, 26, 34, 23, 27, 14, 9, 7, 34, 32, 28, 39, 49, 75, 30, 52, 48, 40, 52, 28, 18, 17,
            9, 5, 45, 21, 34, 64, 56, 50, 49, 45, 31, 19, 12, 15, 10, 7, 6, 3, 48, 23, 20, 39, 36, 35, 53, 21, 16, 23, 13, 10, 6, 1, 4, 2, 16, 15,
            17, 27, 25, 20, 29, 11, 17, 12, 16, 8, 1, 1, 0, 1,
        ],
        &[
            1, 4, 6, 7, 8, 9, 9, 10, 9, 10, 11, 11, 12, 12, 13, 13, 3, 4, 6, 7, 8, 8, 9, 9, 9, 9, 10, 10, 11, 12, 12, 12, 6, 6, 7, 8, 9, 9, 10, 10,
            9, 10, 10, 11, 11, 12, 13, 13, 7, 7, 8, 9, 9, 10, 10, 10, 10, 11, 11, 11, 11, 12, 13, 13, 8, 7, 9, 9, 10, 10, 11, 11, 10, 11, 11, 12, 12,
            13, 13, 14, 9, 8, 9, 10, 10, 10, 11, 11, 11, 11, 12, 11, 13, 13, 14, 14, 9, 9, 10, 10, 11, 11, 11, 11, 11, 12, 12, 12, 13, 13, 14, 14,
            10, 9, 10, 11, 11, 11, 12, 12, 12, 12, 13, 13, 13, 14, 16, 16, 9, 8, 9, 10, 10, 11, 11, 12, 12, 12, 12, 13, 13, 14, 15, 15, 10, 9, 10,
            10, 11, 11, 11, 13, 12, 13, 13, 14, 14, 14, 16, 15, 10, 10, 10, 11, 11, 12, 12, 13, 12, 13, 14, 13, 14, 15, 16, 17, 11, 10, 10, 11, 12,
            12, 12, 12, 13, 13, 13, 14, 15, 15, 15, 16, 11, 11, 11, 12, 12, 13, 12, 13, 14, 14, 15, 15, 15, 16, 16, 16, 12, 11, 12, 13, 13, 13, 14,
            14, 14, 14, 14, 15, 16, 15, 16, 16, 13, 12, 12, 13, 13, 13, 15, 14, 14, 17, 15, 15, 15, 17, 16, 16, 12, 12, 13, 14, 14, 14, 15, 14, 15,
            15, 16, 16, 19, 18, 19, 16,
        ],
    ),
    (
        &[
            7, 12, 18, 53, 47, 76, 124, 108, 89, 123, 108, 119, 107, 81, 122, 63, 13, 5, 16, 27, 46, 36, 61, 51, 42, 70, 52, 83, 65, 41, 59, 36, 19,
            17, 15, 24, 41, 34, 59, 48, 40, 64, 50, 78, 62, 80, 56, 33, 29, 28, 25, 43, 39, 63, 55, 93, 76, 59, 93, 72, 54, 75, 50, 29, 52, 22, 42,
            40, 67, 57, 95, 79, 72, 57, 89, 69, 49, 66, 46, 27, 77, 37, 35, 66, 58, 52, 91, 74, 62, 48, 79, 63, 90, 62, 40, 38, 125, 32, 60, 56, 50,
            92, 78, 65, 55, 87, 71, 51, 73, 51, 70, 30, 109, 53, 49, 94, 88, 75, 66, 122, 91, 73, 56, 42, 64, 44, 21, 25, 90, 43, 41, 77, 73, 63, 56,
            92, 77, 66, 47, 67, 48, 53, 36, 20, 71, 34, 67, 60, 58, 49, 88, 76, 67, 106, 71, 54, 38, 39, 23, 15, 109, 53, 51, 47, 90, 82, 58, 57, 48,
            72, 57, 41, 23, 27, 62, 9, 86, 42, 40, 37, 70, 64, 52, 43, 70, 55, 42, 25, 29, 18, 11, 11, 118, 68, 30, 55, 50, 46, 74, 65, 49, 39, 24,
            16, 22, 13, 14, 7, 91, 44, 39, 38, 34, 63, 52, 45, 31, 52, 28, 19, 14, 8, 9, 3, 123, 60, 58, 53, 47, 43, 32, 22, 37, 24, 17, 12, 15, 10,
            2, 1, 71, 37, 34, 30, 28, 20, 17, 26, 21, 16, 10, 6, 8, 6, 2, 0,
        ],
        &[
            3, 4, 5, 7, 7, 8, 9, 9, 9, 10, 10, 11, 11, 11, 12, 13, 4, 3, 5, 6, 7, 7, 8, 8, 8, 9, 9, 10, 10, 10, 11, 11, 5, 5, 5, 6, 7, 7, 8, 8, 8, 9,
            9, 10, 10, 11, 11, 11, 6, 6, 6, 7, 7, 8, 8, 9, 9, 9, 10, 10, 10, 11, 11, 11, 7, 6, 7, 7, 8, 8, 9, 9, 9, 9, 10, 10, 10, 11, 11, 11, 8, 7,
            7, 8, 8, 8, 9, 9, 9, 9, 10, 10, 11, 11, 11, 12, 9, 7, 8, 8, 8, 9, 9, 9, 9, 10, 10, 10, 11, 11, 12, 12, 9, 8, 8, 9, 9, 9, 9, 10, 10, 10,
            10, 10, 11, 11, 11, 12, 9, 8, 8, 9, 9, 9, 9, 10, 10, 10, 10, 11, 11, 12, 12, 12, 9, 8, 9, 9, 9, 9, 10, 10, 10, 11, 11, 11, 11, 12, 12,
            12, 10, 9, 9, 9, 10, 10, 10, 10, 10, 11, 11, 11, 11, 12, 13, 12, 10, 9, 9, 9, 10, 10, 10, 10, 11, 11, 11, 11, 12, 12, 12, 13, 11, 10, 9,
            10, 10, 10, 11, 11, 11, 11, 11, 11, 12, 12, 13, 13, 11, 10, 10, 10, 10, 11, 11, 11, 11, 12, 12, 12, 12, 12, 13, 13, 12, 11, 11, 11, 11,
            11, 11, 11, 12, 12, 12, 12, 13, 13, 12, 13, 12, 11, 11, 11, 11, 11, 11, 12, 12, 12, 12, 12, 13, 13, 13, 13,
        ],
    ),
    (
        &[
            1, 5, 14, 44, 74, 63, 110, 93, 172, 149, 138, 242, 225, 195, 376, 17, 3, 4, 12, 20, 35, 62, 53, 47, 83, 75, 68, 119, 201, 107, 207, 9,
            15, 13, 23, 38, 67, 58, 103, 90, 161, 72, 127, 117, 110, 209, 206, 16, 45, 21, 39, 69, 64, 114, 99, 87, 158, 140, 252, 212, 199, 387,
            365, 26, 75, 36, 68, 65, 115, 101, 179, 164, 155, 264, 246, 226, 395, 382, 362, 9, 66, 30, 59, 56, 102, 185, 173, 265, 142, 253, 232,
            400, 388, 378, 445, 16, 111, 54, 52, 100, 184, 178, 160, 133, 257, 244, 228, 217, 385, 366, 715, 10, 98, 48, 91, 88, 165, 157, 148, 261,
            248, 407, 397, 372, 380, 889, 884, 8, 85, 84, 81, 159, 156, 143, 260, 249, 427, 401, 392, 383, 727, 713, 708, 7, 154, 76, 73, 141, 131,
            256, 245, 426, 406, 394, 384, 735, 359, 710, 352, 11, 139, 129, 67, 125, 247, 233, 229, 219, 393, 743, 737, 720, 885, 882, 439, 4, 243,
            120, 118, 115, 227, 223, 396, 746, 742, 736, 721, 712, 706, 223, 436, 6, 202, 224, 222, 218, 216, 389, 386, 381, 364, 888, 443, 707, 440,
            437, 1728, 4, 747, 211, 210, 208, 370, 379, 734, 723, 714, 1735, 883, 877, 876, 3459, 865, 2, 377, 369, 102, 187, 726, 722, 358, 711,
            709, 866, 1734, 871, 3458, 870, 434, 0, 12, 10, 7, 11, 10, 17, 11, 9, 13, 12, 10, 7, 5, 3, 1, 3,
        ],
        &[
            1, 4, 6, 8, 9, 9, 10, 10, 11, 11, 11, 12, 12, 12, 13, 9, 3, 4, 6, 7, 8, 9, 9, 9, 10, 10, 10, 11, 12, 11, 12, 8, 6, 6, 7, 8, 9, 9, 10, 10,
            11, 10, 11, 11, 11, 12, 12, 9, 8, 7, 8, 9, 9, 10, 10, 10, 11, 11, 12, 12, 12, 13, 13, 10, 9, 8, 9, 9, 10, 10, 11, 11, 11, 12, 12, 12, 13,
            13, 13, 9, 9, 8, 9, 9, 10, 11, 11, 12, 11, 12, 12, 13, 13, 13, 14, 10, 10, 9, 9, 10, 11, 11, 11, 11, 12, 12, 12, 12, 13, 13, 14, 10, 10,
            9, 10, 10, 11, 11, 11, 12, 12, 13, 13, 13, 13, 15, 15, 10, 10, 10, 10, 11, 11, 11, 12, 12, 13, 13, 13, 13, 14, 14, 14, 10, 11, 10, 10,
            11, 11, 12, 12, 13, 13, 13, 13, 14, 13, 14, 13, 11, 11, 11, 10, 11, 12, 12, 12, 12, 13, 14, 14, 14, 15, 15, 14, 10, 12, 11, 11, 11, 12,
            12, 13, 14, 14, 14, 14, 14, 14, 13, 14, 11, 12, 12, 12, 12, 12, 13, 13, 13, 13, 15, 14, 14, 14, 14, 16, 11, 14, 12, 12, 12, 13, 13, 14,
            14, 14, 16, 15, 15, 15, 17, 15, 11, 13, 13, 11, 12, 14, 14, 13, 14, 14, 15, 16, 15, 17, 15, 14, 11, 9, 8, 8, 9, 9, 10, 10, 10, 11, 11,
            11, 11, 11, 11, 11, 8,
        ],
    ),
    (
        &[
            15, 13, 46, 80, 146, 262, 248, 434, 426, 669, 653, 649, 621, 517, 1032, 88, 14, 12, 21, 38, 71, 130, 122, 216, 209, 198, 327, 345, 319,
            297, 279, 42, 47, 22, 41, 74, 68, 128, 120, 221, 207, 194, 182, 340, 315, 295, 541, 18, 81, 39, 75, 70, 134, 125, 116, 220, 204, 190,
            178, 325, 311, 293, 271, 16, 147, 72, 69, 135, 127, 118, 112, 210, 200, 188, 352, 323, 306, 285, 540, 14, 263, 66, 129, 126, 119, 114,
            214, 202, 192, 180, 341, 317, 301, 281, 262, 12, 249, 123, 121, 117, 113, 215, 206, 195, 185, 347, 330, 308, 291, 272, 520, 10, 435, 115,
            111, 109, 211, 203, 196, 187, 353, 332, 313, 298, 283, 531, 381, 17, 427, 212, 208, 205, 201, 193, 186, 177, 169, 320, 303, 286, 268,
            514, 377, 16, 335, 199, 197, 191, 189, 181, 174, 333, 321, 305, 289, 275, 521, 379, 371, 11, 668, 184, 183, 179, 175, 344, 331, 314, 304,
            290, 277, 530, 383, 373, 366, 10, 652, 346, 171, 168, 164, 318, 309, 299, 287, 276, 263, 513, 375, 368, 362, 6, 648, 322, 316, 312, 307,
            302, 292, 284, 269, 261, 512, 376, 370, 364, 359, 4, 620, 300, 296, 294, 288, 282, 273, 266, 515, 380, 374, 369, 365, 361, 357, 2, 1033,
            280, 278, 274, 267, 264, 259, 382, 378, 372, 367, 363, 360, 358, 356, 0, 43, 20, 19, 17, 15, 13, 11, 9, 7, 6, 4, 7, 5, 3, 1, 3,
        ],
        &[
            4, 4, 6, 7, 8, 9, 9, 10, 10, 11, 11, 11, 11, 11, 12, 9, 4, 4, 5, 6, 7, 8, 8, 9, 9, 9, 10, 10, 10, 10, 10, 8, 6, 5, 6, 7, 7, 8, 8, 9, 9,
            9, 9, 10, 10, 10, 11, 7, 7, 6, 7, 7, 8, 8, 8, 9, 9, 9, 9, 10, 10, 10, 10, 7, 8, 7, 7, 8, 8, 8, 8, 9, 9, 9, 10, 10, 10, 10, 11, 7, 9, 7,
            8, 8, 8, 8, 9, 9, 9, 9, 10, 10, 10, 10, 10, 7, 9, 8, 8, 8, 8, 9, 9, 9, 9, 10, 10, 10, 10, 10, 11, 7, 10, 8, 8, 8, 9, 9, 9, 9, 10, 10, 10,
            10, 10, 11, 11, 8, 10, 9, 9, 9, 9, 9, 9, 9, 9, 10, 10, 10, 10, 11, 11, 8, 10, 9, 9, 9, 9, 9, 9, 10, 10, 10, 10, 10, 11, 11, 11, 8, 11, 9,
            9, 9, 9, 10, 10, 10, 10, 10, 10, 11, 11, 11, 11, 8, 11, 10, 9, 9, 9, 10, 10, 10, 10, 10, 10, 11, 11, 11, 11, 8, 11, 10, 10, 10, 10, 10,
            10, 10, 10, 10, 11, 11, 11, 11, 11, 8, 11, 10, 10, 10, 10, 10, 10, 10, 11, 11, 11, 11, 11, 11, 11, 8, 12, 10, 10, 10, 10, 10, 10, 11, 11,
            11, 11, 11, 11, 11, 11, 8, 8, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 8, 8, 8, 8, 4,
        ],
    ),
    (&[1, 5, 4, 5, 6, 5, 4, 4, 7, 3, 6, 0, 7, 2, 3, 1], &[1, 4, 4, 5, 4, 6, 5, 6, 4, 5, 5, 6, 5, 6, 6, 6]),
];

#[cfg(test)]
mod tests {
    use super::*;

    struct Noise(u64);

    impl Noise {
        fn next(&mut self, below: usize) -> usize {
            self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (self.0 >> 33) as usize % below
        }
    }

    const FRAME: usize = 417;
    const HEADER: [u8; 4] = [0xff, 0xfb, 0x90, 0xc0];

    fn put(frame: &mut [u8], pos: &mut usize, value: usize, bits: usize) {
        for i in (0..bits).rev() {
            frame[*pos / 8] |= ((value >> i & 1) as u8) << (7 - *pos % 8);
            *pos += 1;
        }
    }

    /// Mono frames at 44.1 kHz and 128 kbit/s in which only line 40 sounds, with the signs of a steady tone.
    fn tone(frames: usize) -> Vec<u8> {
        let frame = |signs: [usize; 2]| {
            let mut frame = vec![0; FRAME];
            frame[..4].copy_from_slice(&HEADER);
            let mut pos = 32 + 9 + 5 + 4;
            for _ in 0..2 {
                for (value, bits) in [(23, 12), (21, 9), (200, 8), (0, 4), (0, 1), (1, 5), (1, 5), (1, 5), (7, 4), (7, 3), (0, 3)] {
                    put(&mut frame, &mut pos, value, bits);
                }
            }
            for sign in signs {
                put(&mut frame, &mut pos, (1 << 23) - 8 + 2 + sign, 23);
            }
            frame
        };
        [frame([0, 1]), frame([1, 0])].concat().repeat(frames / 2)
    }

    fn info_frame(frames: u32, delay: u32, padding: u32) -> Vec<u8> {
        let mut frame = vec![0; FRAME];
        frame[..4].copy_from_slice(&HEADER);
        frame[21..25].copy_from_slice(b"Info");
        frame[28] = 1;
        frame[29..33].copy_from_slice(&frames.to_be_bytes());
        frame[33..37].copy_from_slice(b"LAME");
        frame[54..57].copy_from_slice(&(delay << 12 | padding).to_be_bytes()[1..]);
        frame
    }

    #[test]
    fn huffman_codes_are_complete_and_decode_to_themselves() {
        for (codes, lengths) in HUFFMAN {
            assert_eq!(lengths.iter().map(|&len| 1u32 << (20 - len)).sum::<u32>(), 1 << 20);
            let (table, side) = (Huffman::new(codes, lengths), lengths.len().isqrt());
            for (i, (&code, &len)) in codes.iter().zip(lengths).enumerate() {
                assert_eq!(table.look((code as u64) << (64 - len)), (i / side * 16 + i % side, len as u32));
            }
        }
    }

    #[test]
    fn fast_transforms_match_their_definitions() {
        let t = Tables::new();
        let mut noise = Noise(1);
        let x: Vec<f32> = (0..32).map(|_| noise.next(2001) as f32 / 1000.0 - 1.0).collect();
        for (i, y) in long_block(&t, &x[..18], &[1.0; 36]).iter().enumerate() {
            let exact: f64 = (0..18).map(|k| x[k] as f64 * (PI / 72.0 * ((2 * i + 19) * (2 * k + 1)) as f64).cos()).sum();
            assert!((*y as f64 - exact).abs() < 1e-5, "{i}: {y} {exact}");
        }
        let mut lanes: [Lane; 32] = std::array::from_fn(|k| [x[k]; TIMES]);
        dct32(&mut lanes, &mut [[0.0; TIMES]; 32], &t.dct32);
        for (i, y) in lanes.iter().enumerate() {
            let exact: f64 = (0..32).map(|k| x[k] as f64 * (PI / 64.0 * (i * (2 * k + 1)) as f64).cos()).sum();
            assert!((y[5] as f64 - exact).abs() < 1e-5, "{i}: {} {exact}", y[5]);
        }
    }

    #[test]
    fn one_line_sounds_at_its_frequency() {
        let (rate, channels) = decode(&tone(20)).unwrap();
        assert_eq!((rate, channels.len(), channels[0].len()), (44100, 1, 20 * 1152));
        let x = &channels[0][4096..4096 + 11520];
        let level = |line: usize| {
            let turn = |i: usize| PI * (line as f64 + 0.5) / 576.0 * i as f64;
            let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(a, b), (i, &x)| (a + x as f64 * turn(i).cos(), b + x as f64 * turn(i).sin()));
            re.hypot(im)
        };
        let loudest = (0..576).max_by(|&a, &b| level(a).total_cmp(&level(b))).unwrap();
        assert!((39..=41).contains(&loudest), "{loudest}");
        assert!(x.iter().any(|x| x.abs() > 0.01));
    }

    #[test]
    fn lame_header_trims_delay_and_padding() {
        let audio = tone(10);
        let plain = decode(&audio).unwrap().1.remove(0);
        let trimmed = decode(&[info_frame(10, 576, 1000), audio].concat()).unwrap().1.remove(0);
        assert_eq!(trimmed, plain[576 + 529..11520 - (1000 - 529)]);
    }

    #[test]
    fn tags_and_damage_are_skipped() {
        let audio = tone(12);
        let clean = decode(&audio).unwrap();
        let id3 = [b"ID3\x04\0\0\0\0\x02\x05".to_vec(), vec![0xff; 261]].concat();
        assert_eq!(decode(&[id3.clone(), audio.clone(), [b"TAG".to_vec(), vec![0; 125]].concat()].concat()).unwrap(), clean);
        let split = [&audio[..5 * FRAME], b"some junk \xff\xfb", &audio[5 * FRAME..]].concat();
        assert_eq!(decode(&split).unwrap().1[0].len(), clean.1[0].len());
        assert!(decode(b"").is_err() && decode(&id3).is_err() && decode(&vec![0xff; 5000]).is_err());
    }

    #[test]
    fn hostile_bytes_never_panic() {
        let mut noise = Noise(7);
        for round in 0..150 {
            let mut bytes = [info_frame(8, 576, 1000), tone(8)].concat();
            let (version, mode) = ([0xfa, 0xf2, 0xe2, 0xfb][round % 4], noise.next(256) as u8);
            for frame in bytes.chunks_exact_mut(FRAME).skip(round % 2) {
                (frame[1], frame[3]) = (version, mode);
                frame[4..].fill_with(|| noise.next(256) as u8);
            }
            for _ in 0..noise.next(20) {
                let at = noise.next(bytes.len());
                bytes[at] = noise.next(256) as u8;
            }
            bytes.truncate(noise.next(2 * bytes.len()).max(1));
            if let Ok((_, channels)) = decode(&bytes) {
                assert!(channels.iter().flatten().all(|x| x.is_finite()));
            }
        }
    }
}
