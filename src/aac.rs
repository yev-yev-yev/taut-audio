//! AAC-LC frames to samples, after ISO/IEC 14496-3.

use std::f64::consts::PI;
use std::sync::LazyLock;

pub(crate) const HE_AAC: &str = "HE-AAC is not supported";
const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
/// Length of every frame, in samples.
pub(crate) const FRAME: usize = 1024;

const ONE: u8 = 0;
const PAIR: u8 = 1;
const LFE: u8 = 3;

const ESCAPE: u8 = 11;
const NOISE: u8 = 13;
const INTENSITY_OUT: u8 = 14;
const INTENSITY: u8 = 15;

/// Reads past the end give zeros; `over` tells.
#[derive(Clone)]
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    pub(crate) pos: usize,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn peek(&self, n: u32) -> u32 {
        let at = self.pos / 8;
        let word = match self.data.get(at..at + 8) {
            Some(bytes) => u64::from_be_bytes(bytes.try_into().unwrap()),
            None => (0..8).fold(0, |w, i| w << 8 | self.data.get(at + i).copied().unwrap_or(0) as u64),
        };
        (word << (self.pos % 8) >> 1 >> (63 - n)) as u32
    }

    pub(crate) fn read(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.pos += n as usize;
        v
    }

    pub(crate) fn flag(&mut self) -> bool {
        self.read(1) == 1
    }

    pub(crate) fn align(&mut self) {
        self.pos = self.pos.next_multiple_of(8);
    }

    pub(crate) fn over(&self) -> bool {
        self.pos > self.data.len() * 8
    }
}

/// A complete canonical code: how many codes there are of each length, and the symbols in code order.
struct Book {
    fast: Vec<u16>,
    first: [u32; 20],
    start: [u32; 20],
    symbols: &'static [u16],
}

const FAST: u32 = 10;
const LONGEST: u32 = 19;

impl Book {
    fn new(&(counts, symbols): &(&[u8], &'static [u16])) -> Self {
        let mut book = Self { fast: vec![0; 1 << FAST], first: [0; 20], start: [0; 20], symbols };
        let (mut code, mut index) = (0, 0);
        for len in 1..=LONGEST {
            let count = counts.get(len as usize - 1).map_or(0, |&c| c as u32);
            code <<= 1;
            book.first[len as usize] = code;
            book.start[len as usize] = index;
            if len <= FAST {
                for i in 0..count {
                    let spare = FAST - len;
                    book.fast[((code + i) << spare) as usize..((code + i + 1) << spare) as usize]
                        .fill(symbols[(index + i) as usize] << 5 | len as u16);
                }
            }
            code += count;
            index += count;
        }
        book
    }

    fn read(&self, bits: &mut Bits) -> usize {
        let v = bits.peek(LONGEST);
        let entry = self.fast[(v >> (LONGEST - FAST)) as usize];
        if entry > 0 {
            bits.pos += entry as usize & 31;
            return entry as usize >> 5;
        }
        let mut len = FAST as usize + 1;
        while len < LONGEST as usize && (v >> (LONGEST as usize - len)) - self.first[len] >= self.start[len + 1] - self.start[len] {
            len += 1;
        }
        bits.pos += len;
        self.symbols[(self.start[len] + (v >> (LONGEST as usize - len)) - self.first[len]) as usize] as usize
    }
}

struct Imdct {
    n: usize,
    twist: Vec<(f32, f32)>,
    roots: Vec<(f32, f32)>,
}

fn mul(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

impl Imdct {
    fn new(n: usize) -> Self {
        let unit = |turns: f64, scale: f64| {
            let (s, c) = (-2.0 * PI * turns).sin_cos();
            ((c * scale) as f32, (s * scale) as f32)
        };
        let scale = (1.0 / (n as f64 * 32768.0)).sqrt();
        let twist = (0..n / 2).map(|k| unit((8 * k + 1) as f64 / (16 * n) as f64, scale)).collect();
        Self { n, twist, roots: (0..n / 4).map(|k| unit(k as f64 / (n / 2) as f64, 1.0)).collect() }
    }

    /// `n` coefficients to `2 n` samples, before the window.
    fn run(&self, x: &[f32], out: &mut [f32]) {
        let (n, h) = (self.n, self.n / 2);
        let shift = usize::BITS - h.trailing_zeros();
        let mut work = [(0f32, 0f32); FRAME / 2];
        let z = &mut work[..h];
        for k in 0..h {
            z[k.reverse_bits() >> shift] = mul((x[2 * k], x[n - 1 - 2 * k]), self.twist[k]);
        }
        let mut half = 1;
        while half < h {
            let stride = h / 2 / half;
            for block in z.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                for ((a, b), &w) in low.iter_mut().zip(high).zip(self.roots.iter().step_by(stride)) {
                    let t = mul(*b, w);
                    *b = (a.0 - t.0, a.1 - t.1);
                    *a = (a.0 + t.0, a.1 + t.1);
                }
            }
            half *= 2;
        }
        // The DCT-IV has y[2k] = even and y[n - 1 - 2k] = -odd; unfold it into the lapped output.
        let mut put = |m: usize, v: f32| {
            if m >= h {
                out[m - h] = v;
            } else {
                out[m + n + h] = -v;
            }
            out[n + h - 1 - m] = -v;
        };
        for k in 0..h {
            let (even, odd) = mul(z[k], self.twist[k]);
            put(2 * k, even);
            put(n - 1 - 2 * k, -odd);
        }
    }
}

/// Rising halves of the sine and Kaiser-Bessel windows.
fn windows(n: usize, alpha: f64) -> [Vec<f32>; 2] {
    let bessel =
        |x: f64| (1..50).fold((1.0, 1.0), |(sum, term), k| (sum + term * (x / 2.0 / k as f64).powi(2), term * (x / 2.0 / k as f64).powi(2))).0;
    let kernel = |i: usize| bessel(PI * alpha * (1.0 - (2.0 * i as f64 / n as f64 - 1.0).powi(2)).max(0.0).sqrt());
    let total: f64 = (0..=n).map(kernel).sum();
    let mut sum = 0.0;
    let kaiser = (0..n).map(|i| {
        sum += kernel(i);
        (sum / total).sqrt() as f32
    });
    [(0..n).map(|i| (PI * (i as f64 + 0.5) / (2 * n) as f64).sin() as f32).collect(), kaiser.collect()]
}

struct Tables {
    books: Vec<Book>,
    powers: Vec<f32>,
    long: Imdct,
    short: Imdct,
    long_windows: [Vec<f32>; 2],
    short_windows: [Vec<f32>; 2],
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| Tables {
    books: BOOKS.iter().map(Book::new).collect(),
    powers: (0..8192 + 64).map(|q| (q as f64).powf(4.0 / 3.0) as f32).collect(),
    long: Imdct::new(FRAME),
    short: Imdct::new(FRAME / 8),
    long_windows: windows(FRAME, 4.0),
    short_windows: windows(FRAME / 8, 6.0),
});

#[derive(Clone, Copy, PartialEq, Default)]
enum Shape {
    #[default]
    Long,
    Start,
    Short,
    Stop,
}

#[derive(Clone, Copy, Default)]
struct Frame {
    shape: Shape,
    kaiser: bool,
    bands: usize,
    groups: usize,
    /// Windows in each group.
    spans: [usize; 8],
}

struct Filter {
    start: usize,
    end: usize,
    backward: bool,
    taps: Vec<f32>,
}

struct Channel {
    place: usize,
    frame: Frame,
    /// Codebook and scale factor of each band, group after group.
    books: [u8; 128],
    scales: [i32; 128],
    spectrum: [f32; FRAME],
    filters: Vec<Filter>,
    was_kaiser: bool,
    overlap: [f32; FRAME],
}

impl Channel {
    fn silence(&mut self) {
        self.frame = Frame { kaiser: self.was_kaiser, ..Frame::default() };
        self.spectrum.fill(0.0);
        self.filters.clear();
    }
}

struct Element {
    kind: u8,
    tag: Option<u8>,
    first: usize,
}

pub(crate) struct Decoder {
    pub(crate) rate: u32,
    table: usize,
    elements: Vec<Element>,
    channels: Vec<Channel>,
    seed: u32,
    /// Set once a frame carries the extra data of HE-AAC.
    pub(crate) extended: bool,
}

/// Elements in stream order, each with its tag (if it matters) and the ranks of its channels in WAV order.
type Layout = Vec<(u8, Option<u8>, &'static [u8])>;

fn standard_layout(config: u32) -> Result<Layout, String> {
    let list: &[(u8, &[u8])] = match config {
        1 => &[(ONE, &[2])],
        2 => &[(PAIR, &[0, 1])],
        3 => &[(ONE, &[2]), (PAIR, &[0, 1])],
        4 => &[(ONE, &[2]), (PAIR, &[0, 1]), (ONE, &[8])],
        5 => &[(ONE, &[2]), (PAIR, &[0, 1]), (PAIR, &[4, 5])],
        6 => &[(ONE, &[2]), (PAIR, &[0, 1]), (PAIR, &[4, 5]), (LFE, &[3])],
        7 => &[(ONE, &[2]), (PAIR, &[6, 7]), (PAIR, &[0, 1]), (PAIR, &[4, 5]), (LFE, &[3])],
        11 => &[(ONE, &[2]), (PAIR, &[0, 1]), (PAIR, &[9, 10]), (ONE, &[8]), (LFE, &[3])],
        12 => &[(ONE, &[2]), (PAIR, &[0, 1]), (PAIR, &[9, 10]), (PAIR, &[4, 5]), (LFE, &[3])],
        14 => &[(ONE, &[2]), (PAIR, &[0, 1]), (PAIR, &[4, 5]), (LFE, &[3]), (PAIR, &[12, 14])],
        _ => return Err(format!("unsupported AAC channel configuration {config}")),
    };
    Ok(list.iter().map(|&(kind, ranks)| (kind, None, ranks)).collect())
}

fn read_layout(bits: &mut Bits) -> Layout {
    bits.pos += 10;
    let [front, side, back] = [bits.read(4), bits.read(4), bits.read(4)];
    let [lfe, data, coupling] = [bits.read(2), bits.read(3), bits.read(4)];
    for size in [4, 4, 3] {
        if bits.flag() {
            bits.pos += size;
        }
    }
    let mut layout = Layout::new();
    for (count, one, pair) in [(front, &[2], &[0, 1]), (side, &[9], &[9, 10]), (back, &[8], &[4, 5])] as [(u32, &[u8], &[u8]); 3] {
        let start = layout.len();
        for _ in 0..count {
            let (kind, ranks) = if bits.flag() { (PAIR, pair) } else { (ONE, one) };
            layout.push((kind, Some(bits.read(4) as u8), ranks));
        }
        let mut pairs: Vec<_> = layout[start..].iter_mut().filter(|e| e.0 == PAIR && e.2[0] == 0).collect();
        if let [inner, _] = pairs.as_mut_slice() {
            inner.2 = &[6, 7];
        }
    }
    layout.extend((0..lfe).map(|_| (LFE, Some(bits.read(4) as u8), &[3u8] as &[u8])));
    bits.pos += (4 * data + 5 * coupling) as usize;
    bits.align();
    bits.pos += 8 * bits.read(8) as usize;
    layout
}

fn read_rate(bits: &mut Bits) -> Result<u32, String> {
    match bits.read(4) {
        15 => Ok(bits.read(24)),
        i => RATES.get(i as usize).copied().ok_or("invalid AAC sample rate".into()),
    }
}

fn read_kind(bits: &mut Bits) -> u32 {
    match bits.read(5) {
        31 => 32 + bits.read(6),
        kind => kind,
    }
}

impl Decoder {
    /// From the AudioSpecificConfig that MP4 files carry.
    pub(crate) fn new(config: &[u8]) -> Result<Self, String> {
        let mut bits = Bits::new(config);
        let kind = read_kind(&mut bits);
        let rate = read_rate(&mut bits)?;
        let channels = bits.read(4);
        match kind {
            2 => {}
            5 | 29 => return Err(HE_AAC.into()),
            42 => return Err("xHE-AAC is not supported".into()),
            _ => return Err(format!("unsupported kind of AAC ({kind})")),
        }
        if bits.flag() {
            return Err("unsupported AAC frame length".into());
        }
        if bits.flag() {
            bits.pos += 14;
        }
        bits.pos += 1;
        let layout = if channels == 0 { read_layout(&mut bits) } else { standard_layout(channels)? };
        if bits.over() {
            return Err("damaged AAC settings".into());
        }
        if bits.read(11) == 0x2b7 && read_kind(&mut bits) == 5 && bits.flag() {
            return Err(HE_AAC.into());
        }
        Self::with(rate, layout)
    }

    fn with(rate: u32, layout: Layout) -> Result<Self, String> {
        if layout.is_empty() || !(1..=192_000).contains(&rate) {
            return Err("damaged AAC settings".into());
        }
        let limits = [92017, 75132, 55426, 46009, 37566, 27713, 23004, 18783, 13856, 11502, 9391];
        let ranks: Vec<u8> = layout.iter().flat_map(|e| e.2).copied().collect();
        let mut first = 0;
        let elements = layout.iter().map(|&(kind, tag, ranks)| {
            first += ranks.len();
            Element { kind, tag, first: first - ranks.len() }
        });
        let channel = |place| Channel {
            place,
            frame: Frame::default(),
            books: [0; 128],
            scales: [0; 128],
            spectrum: [0.0; FRAME],
            filters: Vec::new(),
            was_kaiser: false,
            overlap: [0.0; FRAME],
        };
        let elements = elements.collect();
        let channels = places(&ranks).into_iter().map(channel).collect();
        let table = limits.iter().position(|&l| rate >= l).unwrap_or(limits.len());
        Ok(Self { rate, table, elements, channels, seed: 1, extended: false })
    }

    pub(crate) fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Appends one frame to every channel, whatever happens: damage becomes silence. Returns the bytes used.
    pub(crate) fn decode(&mut self, data: &[u8], out: &mut [Vec<f32>]) -> Result<usize, &'static str> {
        let mut bits = Bits::new(data);
        let result = self.parse(&mut bits);
        if result.is_err() {
            self.channels.iter_mut().for_each(Channel::silence);
        }
        for channel in &mut self.channels {
            synthesise(channel, &mut out[channel.place]);
        }
        result.map(|_| bits.pos / 8)
    }

    fn parse(&mut self, bits: &mut Bits) -> Result<(), &'static str> {
        let mut used = vec![false; self.elements.len()];
        let mut extended = false;
        loop {
            if bits.over() {
                return Err("damaged AAC frame");
            }
            let kind = bits.read(3) as u8;
            match kind {
                ONE | PAIR | LFE => {
                    let tag = bits.read(4) as u8;
                    let fits = |(e, used): &(&Element, &mut bool)| {
                        !**used && (e.kind == PAIR) == (kind == PAIR) && (e.tag.is_none() || e.tag == Some(tag) && e.kind == kind)
                    };
                    let (element, used) = self.elements.iter().zip(&mut used).find(fits).ok_or("unexpected channel in AAC frame")?;
                    *used = true;
                    let first = element.first;
                    if kind == PAIR {
                        let [left, right] = &mut self.channels[first..first + 2] else { unreachable!() };
                        read_pair(bits, self.table, left, right, &mut self.seed)?;
                    } else {
                        let channel = &mut self.channels[first];
                        read_channel(bits, self.table, channel, None)?;
                        for (i, band) in bands(&channel.frame, self.table) {
                            if channel.books[i] == NOISE {
                                fill_noise(&mut channel.spectrum[band], channel.scales[i], &mut self.seed);
                            }
                        }
                        shape_noise(channel);
                    }
                }
                4 => {
                    bits.pos += 4;
                    let align = bits.flag();
                    let mut count = bits.read(8);
                    if count == 255 {
                        count += bits.read(8);
                    }
                    if align {
                        bits.align();
                    }
                    bits.pos += 8 * count as usize;
                }
                5 => {
                    read_layout(bits);
                }
                6 => {
                    let mut count = bits.read(4);
                    if count == 15 {
                        count = 14 + bits.read(8);
                    }
                    extended |= count > 0 && matches!(bits.peek(4), 13 | 14);
                    bits.pos += 8 * count as usize;
                }
                7 => break,
                _ => return Err("AAC coupling channels are not supported"),
            }
        }
        bits.align();
        for (element, _) in self.elements.iter().zip(used).filter(|e| !e.1) {
            let count = 1 + (element.kind == PAIR) as usize;
            self.channels[element.first..element.first + count].iter_mut().for_each(Channel::silence);
        }
        self.extended |= extended;
        Ok(())
    }
}

/// Where each channel goes once they are sorted by rank.
pub(crate) fn places(ranks: &[u8]) -> Vec<usize> {
    (0..ranks.len()).map(|i| (0..ranks.len()).filter(|&j| (ranks[j], j) < (ranks[i], i)).count()).collect()
}

fn read_frame(bits: &mut Bits, table: usize) -> Result<Frame, &'static str> {
    bits.pos += 1;
    let shape = [Shape::Long, Shape::Start, Shape::Short, Shape::Stop][bits.read(2) as usize];
    let mut frame = Frame { shape, kaiser: bits.flag(), groups: 1, spans: [1; 8], bands: 0 };
    if shape == Shape::Short {
        frame.bands = bits.read(4) as usize;
        for _ in 1..8 {
            if bits.flag() {
                frame.spans[frame.groups - 1] += 1;
            } else {
                frame.groups += 1;
            }
        }
    } else {
        frame.bands = bits.read(6) as usize;
        if bits.flag() {
            return Err("AAC prediction is not supported");
        }
    }
    if frame.bands >= offsets(shape, table).len() { Err("damaged AAC frame") } else { Ok(frame) }
}

fn offsets(shape: Shape, table: usize) -> &'static [u16] {
    if shape == Shape::Short {
        SHORT_BANDS[[0, 0, 0, 1, 1, 1, 2, 2, 3, 3, 3, 4][table]]
    } else {
        LONG_BANDS[[0, 0, 1, 2, 2, 3, 4, 4, 5, 5, 5, 6][table]]
    }
}

/// The index of each band and its coefficients, once for every window of its group.
fn bands(frame: &Frame, table: usize) -> impl Iterator<Item = (usize, std::ops::Range<usize>)> + use<> {
    let (frame, edges) = (*frame, offsets(frame.shape, table));
    let mut window = 0;
    (0..frame.groups).flat_map(move |g| {
        let start = window;
        window += frame.spans[g];
        let windows = start..window;
        (0..frame.bands)
            .flat_map(move |b| windows.clone().map(move |w| (g * frame.bands + b, w * 128 + edges[b] as usize..w * 128 + edges[b + 1] as usize)))
    })
}

fn gain(quarters: i32) -> f32 {
    (quarters.clamp(-400, 400) as f32 * 0.25).exp2()
}

fn read_channel(bits: &mut Bits, table: usize, channel: &mut Channel, shared: Option<Frame>) -> Result<(), &'static str> {
    const DAMAGED: &str = "damaged AAC frame";
    let global = bits.read(8) as i32;
    let frame = match shared {
        Some(frame) => frame,
        None => read_frame(bits, table)?,
    };
    channel.frame = frame;
    let short = frame.shape == Shape::Short;

    let size = if short { 3 } else { 5 };
    for group in channel.books[..frame.groups * frame.bands].chunks_exact_mut(frame.bands.max(1)) {
        let mut at = 0;
        while at < frame.bands {
            let book = bits.read(4) as u8;
            let mut end = at;
            loop {
                let step = bits.read(size);
                end += step as usize;
                if step + 1 < 1 << size {
                    break;
                }
            }
            if book == 12 || bits.over() {
                return Err(DAMAGED);
            }
            group.get_mut(at..end).ok_or(DAMAGED)?.fill(book);
            at = end;
        }
    }

    let tables = &*TABLES;
    let (mut scale, mut position, mut noise) = (global, 0, None);
    for i in 0..frame.groups * frame.bands {
        let mut step = || tables.books[0].read(bits) as i32 - 60;
        channel.scales[i] = match channel.books[i] {
            0 => 0,
            NOISE => {
                let level = match noise {
                    Some(level) => level + step(),
                    None => global - 90 - 256 + bits.read(9) as i32,
                };
                *noise.insert(level)
            }
            INTENSITY | INTENSITY_OUT => {
                position += step();
                position
            }
            _ => {
                scale += step();
                if !(0..256).contains(&scale) {
                    return Err(DAMAGED);
                }
                scale
            }
        };
    }

    let edges = offsets(frame.shape, table);
    let mut pulses = [(0, 0); 4];
    if bits.flag() {
        let count = bits.read(2) as usize + 1;
        let band = bits.read(6) as usize;
        if short || band + 1 >= edges.len() {
            return Err(DAMAGED);
        }
        let mut at = edges[band] as usize;
        for pulse in &mut pulses[..count] {
            at += bits.read(5) as usize;
            *pulse = (at, bits.read(4) as i32);
        }
        if at >= FRAME {
            return Err(DAMAGED);
        }
    }
    channel.filters.clear();
    if bits.flag() {
        read_filters(bits, table, &frame, &mut channel.filters)?;
    }
    if bits.flag() {
        return Err("AAC gain control is not supported");
    }

    channel.spectrum.fill(0.0);
    for (i, band) in bands(&frame, table) {
        let book = channel.books[i];
        if book == 0 || book > ESCAPE {
            continue;
        }
        let mut values = [0i32; 96];
        let values = &mut values[..band.len()];
        read_values(bits, book, values);
        for &(at, height) in pulses.iter().filter(|p| p.1 > 0 && band.contains(&p.0)) {
            let v = &mut values[at - band.start];
            *v += if *v > 0 { height } else { -height };
        }
        let gain = gain(channel.scales[i] - 100);
        for (x, &q) in channel.spectrum[band].iter_mut().zip(&*values) {
            let size = tables.powers[q.unsigned_abs() as usize] * gain;
            *x = if q < 0 { -size } else { size };
        }
        if bits.over() {
            return Err(DAMAGED);
        }
    }
    Ok(())
}

fn read_values(bits: &mut Bits, book: u8, values: &mut [i32]) {
    let code = &TABLES.books[book as usize];
    let (count, base, offset) = [(4, 3, 1), (4, 3, 0), (2, 9, 4), (2, 8, 0), (2, 13, 0), (2, 17, 0)][(book as usize - 1) / 2];
    for tuple in values.chunks_exact_mut(count) {
        let mut symbol = code.read(bits);
        for v in tuple.iter_mut().rev() {
            *v = (symbol % base) as i32 - offset;
            symbol /= base;
        }
        if offset > 0 {
            continue;
        }
        for v in tuple.iter_mut() {
            if *v != 0 && bits.flag() {
                *v = -*v;
            }
        }
        if book == ESCAPE {
            for v in tuple.iter_mut().filter(|v| v.abs() == 16) {
                let ones = (bits.peek(9) << 23).leading_ones().min(8);
                bits.pos += ones as usize + 1;
                *v = v.signum() * (1 << (ones + 4) | bits.read(ones + 4)) as i32;
            }
        }
    }
}

fn read_filters(bits: &mut Bits, table: usize, frame: &Frame, filters: &mut Vec<Filter>) -> Result<(), &'static str> {
    let edges = offsets(frame.shape, table);
    let short = frame.shape == Shape::Short;
    let (windows, count_bits, length_bits, order_bits, most) = if short { (8, 1, 4, 3, 7) } else { (1, 2, 6, 5, 12) };
    let limit = if short { [9, 9, 10, 14][table.min(3)] } else { [31, 31, 34, 40, 42, 51, 46, 46, 42, 42, 42, 39][table] };
    let edge = |band: usize| edges[band.min(limit).min(frame.bands)] as usize;
    for w in 0..windows {
        let count = bits.read(count_bits);
        let fine = count > 0 && bits.flag();
        let mut top = edges.len() - 1;
        for _ in 0..count {
            let bottom = top.saturating_sub(bits.read(length_bits) as usize);
            let order = bits.read(order_bits) as usize;
            if order > most {
                return Err("damaged AAC frame");
            }
            if order > 0 {
                let backward = bits.flag();
                let size = 3 + fine as u32 - bits.flag() as u32;
                let half = if fine { 8.0 } else { 4.0 };
                let mut taps: Vec<f32> = Vec::with_capacity(order);
                for _ in 0..order {
                    let raw = (bits.read(size) << (32 - size)) as i32 >> (32 - size);
                    let steps = if raw < 0 { half + 0.5 } else { half - 0.5 };
                    let reflection = (raw as f32 * std::f32::consts::FRAC_PI_2 / steps).sin();
                    let last = taps.clone();
                    taps.iter_mut().zip(last.iter().rev()).for_each(|(a, b)| *a += reflection * b);
                    taps.push(reflection);
                }
                filters.push(Filter { start: w * 128 + edge(bottom), end: w * 128 + edge(top), backward, taps });
            }
            top = bottom;
        }
    }
    Ok(())
}

/// Temporal noise shaping: an all-pole filter along the spectrum.
fn shape_noise(channel: &mut Channel) {
    for filter in &channel.filters {
        let x = &mut channel.spectrum[filter.start..filter.end];
        let mut past = [0f32; 12];
        for i in 0..x.len() {
            let at = if filter.backward { x.len() - 1 - i } else { i };
            let y = x[at] - filter.taps.iter().zip(&past).map(|(a, b)| a * b).sum::<f32>();
            past.copy_within(..11, 1);
            past[0] = y;
            x[at] = y;
        }
    }
}

fn fill_noise(band: &mut [f32], level: i32, seed: &mut u32) {
    let mut energy = 0.0;
    for x in band.iter_mut() {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *x = *seed as i32 as f32 / 2147483648.0;
        energy += *x * *x;
    }
    let scale = gain(level) / energy.max(1e-9).sqrt();
    band.iter_mut().for_each(|x| *x *= scale);
}

fn read_pair(bits: &mut Bits, table: usize, left: &mut Channel, right: &mut Channel, seed: &mut u32) -> Result<(), &'static str> {
    let shared = if bits.flag() { Some(read_frame(bits, table)?) } else { None };
    let mut joint = [false; 128];
    let mut mask = 0;
    if let Some(frame) = shared {
        mask = bits.read(2);
        match mask {
            0 => {}
            1 => joint[..frame.groups * frame.bands].iter_mut().for_each(|j| *j = bits.flag()),
            2 => joint.fill(true),
            _ => return Err("damaged AAC frame"),
        }
    }
    read_channel(bits, table, left, shared)?;
    read_channel(bits, table, right, shared)?;

    if shared.is_none() {
        for channel in [&mut *left, &mut *right] {
            for (i, band) in bands(&channel.frame, table) {
                if channel.books[i] == NOISE {
                    fill_noise(&mut channel.spectrum[band], channel.scales[i], seed);
                }
            }
        }
    } else {
        for (i, band) in bands(&left.frame, table) {
            let (l, r) = (&mut left.spectrum[band.clone()], &mut right.spectrum[band]);
            let before = *seed;
            if left.books[i] == NOISE {
                fill_noise(l, left.scales[i], seed);
            }
            match right.books[i] {
                NOISE => {
                    let mut same = before;
                    fill_noise(r, right.scales[i], if joint[i] && left.books[i] == NOISE { &mut same } else { seed });
                }
                book @ (INTENSITY | INTENSITY_OUT) => {
                    let flip = (book == INTENSITY_OUT) != (mask == 1 && joint[i]);
                    let gain = if flip { -gain(-right.scales[i]) } else { gain(-right.scales[i]) };
                    r.iter_mut().zip(l).for_each(|(r, l)| *r = *l * gain);
                }
                _ if joint[i] && left.books[i] < NOISE => {
                    for (l, r) in l.iter_mut().zip(r) {
                        (*l, *r) = (*l + *r, *l - *r);
                    }
                }
                _ => {}
            }
        }
    }
    shape_noise(left);
    shape_noise(right);
    Ok(())
}

fn synthesise(channel: &mut Channel, out: &mut Vec<f32>) {
    let tables = &*TABLES;
    let (before, now) = (channel.was_kaiser as usize, channel.frame.kaiser as usize);
    let mut buffer = [0f32; 2 * FRAME];
    let rise = |x: &mut [f32], window: &[f32]| x.iter_mut().zip(window).for_each(|(x, w)| *x *= w);
    let fall = |x: &mut [f32], window: &[f32]| x.iter_mut().zip(window.iter().rev()).for_each(|(x, w)| *x *= w);
    if channel.frame.shape == Shape::Short {
        for (w, x) in channel.spectrum.chunks_exact(128).enumerate() {
            let mut block = [0f32; 256];
            tables.short.run(x, &mut block);
            rise(&mut block[..128], &tables.short_windows[if w == 0 { before } else { now }]);
            fall(&mut block[128..], &tables.short_windows[now]);
            buffer[448 + 128 * w..].iter_mut().zip(block).for_each(|(a, b)| *a += b);
        }
    } else {
        tables.long.run(&channel.spectrum, &mut buffer);
        let (first, second) = buffer.split_at_mut(FRAME);
        if channel.frame.shape == Shape::Stop {
            first[..448].fill(0.0);
            rise(&mut first[448..576], &tables.short_windows[before]);
        } else {
            rise(first, &tables.long_windows[before]);
        }
        if channel.frame.shape == Shape::Start {
            fall(&mut second[448..576], &tables.short_windows[now]);
            second[576..].fill(0.0);
        } else {
            fall(second, &tables.long_windows[now]);
        }
    }
    if !buffer.iter().all(|x| x.is_finite()) {
        buffer.fill(0.0);
    }
    out.extend(channel.overlap.iter().zip(&buffer).map(|(a, b)| a + b));
    channel.overlap.copy_from_slice(&buffer[FRAME..]);
    channel.was_kaiser = channel.frame.kaiser;
}

struct Header {
    fixed: u32,
    start: usize,
    end: usize,
    checked: bool,
    blocks: usize,
}

/// The header of a raw (ADTS) AAC frame.
fn header(bytes: &[u8], at: usize) -> Option<Header> {
    let head = bytes.get(at..at + 7)?;
    if head[0] != 0xff || head[1] & 0xf6 != 0xf0 || head[2] >> 2 & 15 > 12 {
        return None;
    }
    let mut bits = Bits::new(head);
    let fixed = bits.read(28) & 0x8fdc;
    bits.pos = 30;
    let len = bits.read(13) as usize;
    let checked = head[1] & 1 == 0;
    let blocks = (head[6] & 3) as usize + 1;
    let start = 7 + if checked { 2 * blocks } else { 0 };
    (len >= start).then_some(Header { fixed, start: at + start, end: at + len, checked, blocks })
}

pub(crate) fn decode_adts(bytes: &[u8], limit: usize) -> Result<(u32, Vec<Vec<f32>>), String> {
    let mut at = match bytes {
        [b'I', b'D', b'3', _, _, _, a, b, c, d, ..] => 10 + [a, b, c, d].iter().fold(0, |n, &&b| n << 7 | (b & 127) as usize),
        _ => 0,
    };
    let search_end = bytes.len().min(at.saturating_add(1 << 20));
    let sure = |at: usize| header(bytes, at).filter(|h| h.end == bytes.len() || header(bytes, h.end).is_some_and(|n| n.fixed == h.fixed));
    let first = loop {
        match sure(at) {
            Some(first) => break first,
            None if at >= search_end => return Err("not an AAC or MP4 file".into()),
            None => at += 1,
        }
    };
    let mut bits = Bits::new(&bytes[at..]);
    bits.pos = 16;
    let kind = bits.read(2) + 1;
    let rate = read_rate(&mut bits)?;
    bits.pos += 1;
    let config = bits.read(3);
    if kind != 2 {
        return Err(format!("unsupported kind of AAC ({kind})"));
    }
    let layout = if config == 0 {
        let mut bits = Bits::new(&bytes[first.start..]);
        if bits.read(3) != 5 {
            return Err("AAC without a channel layout".into());
        }
        read_layout(&mut bits)
    } else {
        standard_layout(config)?
    };
    let mut decoder = Decoder::with(rate, layout)?;
    let mut out = vec![Vec::new(); decoder.channels()];
    let mut tally = Tally::default();
    while at < bytes.len() {
        let Some(head) = header(bytes, at).filter(|h| h.fixed == first.fixed) else {
            at += 1;
            continue;
        };
        at = head.end;
        let mut data = &bytes[head.start.min(bytes.len())..head.end.min(bytes.len())];
        for _ in 0..head.blocks {
            let result = decoder.decode(data, &mut out);
            let used = result.unwrap_or(data.len()) + if head.checked && head.blocks > 1 { 2 } else { 0 };
            data = &data[used.min(data.len())..];
            tally.add(result.map(|_| ()));
        }
        if decoder.extended {
            return Err(HE_AAC.into());
        }
        if out[0].len() * out.len() > limit {
            return Err("far more audio than the file size allows".into());
        }
    }
    tally.verdict()?;
    Ok((rate, out))
}

/// Isolated damage is tolerated; a file that is mostly damage is an error.
#[derive(Default)]
pub(crate) struct Tally {
    good: usize,
    bad: usize,
    fault: &'static str,
}

impl Tally {
    pub(crate) fn add(&mut self, result: Result<(), &'static str>) {
        match result {
            Ok(()) => self.good += 1,
            Err(fault) => {
                self.bad += 1;
                self.fault = fault;
            }
        }
    }

    pub(crate) fn verdict(&self) -> Result<(), String> {
        if self.good + self.bad == 0 {
            return Err("no audio in this file".into());
        }
        if self.bad > self.good { Err(self.fault.into()) } else { Ok(()) }
    }
}

const LONG_BANDS: [&[u16]; 7] = [
    &[
        0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 156, 172, 188, 212, 240, 276, 320, 384, 448,
        512, 576, 640, 704, 768, 832, 896, 960, 1024,
    ],
    &[
        0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 100, 112, 124, 140, 156, 172, 192, 216, 240, 268, 304, 344, 384,
        424, 464, 504, 544, 584, 624, 664, 704, 744, 784, 824, 864, 904, 944, 984, 1024,
    ],
    &[
        0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160, 176, 196, 216, 240, 264, 292, 320, 352, 384,
        416, 448, 480, 512, 544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 1024,
    ],
    &[
        0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160, 176, 196, 216, 240, 264, 292, 320, 352, 384,
        416, 448, 480, 512, 544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 960, 992, 1024,
    ],
    &[
        0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 52, 60, 68, 76, 84, 92, 100, 108, 116, 124, 136, 148, 160, 172, 188, 204, 220, 240, 260, 284,
        308, 336, 364, 396, 432, 468, 508, 552, 600, 652, 704, 768, 832, 896, 960, 1024,
    ],
    &[
        0, 8, 16, 24, 32, 40, 48, 56, 64, 72, 80, 88, 100, 112, 124, 136, 148, 160, 172, 184, 196, 212, 228, 244, 260, 280, 300, 320, 344, 368, 396,
        424, 456, 492, 532, 572, 616, 664, 716, 772, 832, 896, 960, 1024,
    ],
    &[
        0, 12, 24, 36, 48, 60, 72, 84, 96, 108, 120, 132, 144, 156, 172, 188, 204, 220, 236, 252, 268, 288, 308, 328, 348, 372, 396, 420, 448, 476,
        508, 544, 580, 620, 664, 712, 764, 820, 880, 944, 1024,
    ],
];

const SHORT_BANDS: [&[u16]; 5] = [
    &[0, 4, 8, 12, 16, 20, 24, 32, 40, 48, 64, 92, 128],
    &[0, 4, 8, 12, 16, 20, 28, 36, 44, 56, 68, 80, 96, 112, 128],
    &[0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 64, 76, 92, 108, 128],
    &[0, 4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 60, 72, 88, 108, 128],
    &[0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 60, 72, 88, 108, 128],
];

/// The scale factor code, then spectral codes 1 to 11: how many codes have each length from 1 up, and the symbols in code order.
const BOOKS: [(&[u8], &[u16]); 12] = [
    (
        &[1, 0, 1, 3, 2, 4, 3, 5, 4, 6, 6, 6, 5, 8, 4, 7, 3, 7, 46],
        &[
            60, 59, 61, 58, 62, 57, 63, 56, 64, 55, 65, 66, 54, 67, 53, 68, 52, 69, 51, 70, 50, 49, 71, 72, 48, 73, 47, 74, 46, 76, 75, 77, 78, 45,
            43, 44, 79, 42, 41, 80, 40, 81, 39, 82, 38, 83, 37, 35, 85, 33, 36, 34, 84, 32, 87, 89, 30, 31, 86, 29, 26, 27, 28, 24, 88, 25, 22, 23,
            90, 21, 19, 3, 1, 2, 0, 98, 99, 100, 101, 102, 117, 97, 91, 92, 93, 94, 95, 96, 104, 111, 112, 113, 114, 115, 116, 110, 105, 106, 107,
            108, 109, 118, 6, 8, 9, 10, 5, 103, 120, 119, 4, 7, 15, 16, 18, 20, 17, 11, 12, 14, 13,
        ],
    ),
    (
        &[1, 0, 0, 0, 8, 0, 24, 0, 24, 8, 16],
        &[
            40, 67, 13, 39, 49, 41, 37, 43, 31, 58, 22, 38, 46, 34, 42, 76, 36, 4, 28, 64, 48, 16, 44, 70, 32, 52, 50, 10, 68, 12, 66, 14, 30, 73,
            19, 61, 51, 47, 35, 33, 55, 65, 45, 25, 15, 7, 29, 59, 57, 21, 1, 27, 53, 69, 77, 23, 79, 5, 9, 75, 63, 11, 3, 17, 71, 60, 20, 24, 56,
            80, 8, 72, 6, 0, 74, 62, 26, 18, 2, 54, 78,
        ],
    ),
    (
        &[0, 0, 1, 1, 7, 24, 15, 19, 14],
        &[
            40, 67, 13, 41, 37, 39, 31, 43, 49, 34, 22, 46, 42, 48, 38, 12, 58, 64, 4, 36, 70, 68, 32, 16, 50, 28, 14, 30, 10, 76, 52, 44, 66, 47,
            65, 19, 33, 61, 75, 71, 25, 29, 79, 15, 1, 11, 55, 73, 59, 21, 7, 17, 5, 3, 27, 69, 63, 45, 53, 23, 9, 51, 57, 35, 77, 60, 20, 56, 0, 24,
            26, 80, 6, 62, 18, 8, 72, 54, 2, 74, 78,
        ],
    ),
    (
        &[1, 0, 0, 4, 2, 6, 3, 5, 15, 15, 8, 9, 3, 3, 5, 2],
        &[
            0, 27, 1, 9, 3, 36, 4, 12, 10, 30, 13, 28, 39, 40, 31, 37, 54, 2, 5, 63, 48, 7, 16, 45, 14, 66, 6, 21, 15, 18, 11, 57, 49, 22, 42, 43,
            46, 33, 34, 19, 67, 41, 64, 32, 8, 17, 75, 51, 29, 55, 25, 72, 52, 38, 58, 44, 76, 24, 23, 35, 73, 69, 78, 26, 79, 70, 50, 53, 20, 60,
            47, 61, 68, 65, 80, 77, 71, 59, 56, 74, 62,
        ],
    ),
    (
        &[0, 0, 0, 10, 6, 0, 9, 21, 8, 14, 11, 2],
        &[
            40, 13, 37, 39, 31, 27, 36, 0, 4, 30, 28, 12, 1, 10, 3, 9, 67, 43, 49, 41, 66, 64, 48, 58, 16, 14, 42, 22, 32, 46, 38, 34, 63, 57, 45,
            55, 11, 21, 5, 15, 19, 29, 7, 33, 54, 2, 18, 6, 52, 76, 70, 44, 50, 68, 51, 75, 69, 25, 17, 73, 23, 61, 35, 79, 47, 59, 65, 53, 71, 77,
            24, 72, 8, 60, 20, 56, 80, 26, 78, 74, 62,
        ],
    ),
    (
        &[1, 0, 0, 4, 4, 0, 4, 12, 12, 12, 18, 10, 4],
        &[
            40, 31, 49, 41, 39, 48, 32, 30, 50, 22, 42, 58, 38, 21, 59, 29, 51, 23, 57, 33, 47, 13, 67, 37, 43, 12, 52, 68, 28, 14, 66, 46, 34, 24,
            60, 20, 56, 11, 65, 25, 55, 69, 61, 15, 19, 36, 4, 77, 76, 3, 44, 75, 27, 53, 35, 5, 45, 64, 10, 16, 26, 2, 78, 54, 62, 70, 6, 18, 74,
            63, 1, 7, 71, 17, 79, 73, 9, 72, 8, 80, 0,
        ],
    ),
    (
        &[0, 0, 0, 9, 0, 16, 13, 8, 23, 8, 4],
        &[
            40, 49, 39, 41, 31, 50, 32, 48, 30, 57, 59, 23, 21, 22, 33, 58, 47, 51, 38, 29, 42, 56, 24, 20, 60, 14, 68, 66, 34, 12, 52, 46, 28, 67,
            13, 37, 43, 69, 11, 25, 61, 65, 55, 19, 15, 70, 64, 10, 16, 45, 27, 77, 5, 3, 53, 75, 35, 36, 6, 2, 62, 18, 4, 78, 74, 26, 76, 54, 44, 9,
            17, 63, 73, 71, 79, 7, 1, 80, 8, 0, 72,
        ],
    ),
    (
        &[1, 0, 2, 1, 0, 4, 5, 10, 14, 15, 8, 4],
        &[
            0, 8, 1, 9, 17, 10, 16, 2, 25, 11, 18, 24, 3, 19, 26, 12, 33, 13, 41, 27, 20, 4, 32, 34, 21, 42, 5, 49, 40, 14, 35, 29, 28, 43, 22, 50,
            15, 30, 6, 48, 36, 57, 37, 58, 44, 51, 23, 59, 52, 45, 38, 31, 56, 7, 53, 46, 60, 39, 47, 61, 62, 54, 55, 63,
        ],
    ),
    (
        &[0, 0, 1, 5, 7, 10, 14, 15, 8, 4],
        &[
            9, 17, 8, 10, 1, 18, 0, 16, 2, 25, 11, 26, 19, 27, 33, 12, 34, 20, 24, 3, 35, 28, 42, 41, 21, 13, 43, 29, 36, 44, 4, 37, 32, 22, 50, 49,
            14, 30, 51, 45, 40, 52, 5, 38, 57, 58, 23, 53, 59, 15, 46, 31, 54, 60, 48, 39, 6, 61, 62, 55, 47, 56, 7, 63,
        ],
    ),
    (
        &[1, 0, 2, 1, 0, 4, 3, 8, 11, 20, 31, 38, 32, 14, 4],
        &[
            0, 13, 1, 14, 27, 15, 26, 2, 40, 28, 16, 39, 3, 29, 41, 17, 53, 30, 18, 54, 42, 4, 52, 66, 31, 19, 43, 67, 79, 55, 5, 32, 65, 20, 44, 21,
            105, 56, 68, 80, 92, 6, 106, 34, 45, 33, 57, 118, 22, 93, 78, 69, 81, 107, 7, 119, 47, 58, 46, 8, 131, 82, 35, 70, 104, 91, 94, 132, 120,
            108, 23, 95, 83, 71, 60, 59, 48, 144, 73, 117, 109, 133, 36, 9, 145, 121, 84, 157, 61, 110, 24, 122, 134, 72, 96, 37, 25, 158, 146, 49,
            74, 85, 111, 147, 10, 97, 159, 130, 135, 62, 86, 38, 123, 124, 63, 143, 87, 50, 75, 112, 99, 161, 51, 148, 98, 160, 149, 136, 64, 100,
            76, 11, 162, 88, 156, 137, 77, 101, 125, 12, 150, 113, 126, 138, 102, 163, 89, 115, 151, 103, 90, 114, 139, 116, 127, 128, 129, 141, 165,
            140, 152, 164, 153, 166, 167, 142, 154, 155, 168,
        ],
    ),
    (
        &[0, 0, 0, 3, 8, 14, 17, 25, 31, 41, 22, 8],
        &[
            14, 15, 27, 28, 13, 1, 16, 41, 40, 29, 42, 26, 2, 30, 54, 17, 53, 0, 55, 43, 39, 3, 56, 31, 67, 18, 66, 68, 44, 69, 57, 80, 32, 81, 52,
            79, 4, 19, 45, 70, 82, 58, 83, 93, 46, 33, 71, 106, 94, 65, 92, 5, 105, 20, 107, 95, 59, 34, 84, 96, 21, 47, 108, 60, 72, 109, 73, 97,
            85, 119, 78, 86, 120, 48, 118, 35, 6, 110, 121, 61, 132, 22, 98, 111, 122, 99, 133, 74, 134, 36, 131, 49, 123, 87, 104, 62, 91, 145, 100,
            146, 136, 23, 144, 124, 7, 112, 135, 50, 75, 113, 148, 8, 147, 37, 101, 88, 137, 63, 24, 158, 125, 159, 149, 76, 160, 150, 161, 51, 89,
            117, 138, 130, 157, 9, 64, 126, 162, 38, 114, 127, 25, 151, 163, 102, 77, 90, 139, 115, 164, 10, 103, 143, 140, 152, 153, 11, 154, 128,
            141, 156, 116, 165, 142, 129, 155, 167, 12, 166, 168,
        ],
    ),
    (
        &[0, 0, 0, 2, 6, 7, 16, 59, 55, 95, 43, 6],
        &[
            0, 18, 288, 17, 1, 35, 19, 36, 20, 52, 53, 34, 37, 2, 54, 69, 21, 70, 38, 71, 55, 51, 3, 86, 87, 39, 72, 22, 88, 56, 89, 73, 104, 40,
            103, 105, 57, 23, 84, 67, 277, 275, 276, 106, 278, 68, 74, 4, 50, 90, 101, 279, 274, 280, 41, 121, 58, 107, 91, 118, 282, 122, 120, 281,
            135, 33, 24, 75, 283, 123, 284, 152, 273, 108, 169, 42, 92, 186, 285, 139, 138, 59, 85, 286, 203, 124, 76, 109, 125, 5, 140, 287, 220,
            25, 137, 254, 93, 237, 60, 141, 126, 43, 142, 155, 156, 271, 77, 110, 102, 157, 94, 143, 127, 26, 173, 6, 172, 154, 158, 78, 44, 159, 61,
            111, 174, 144, 175, 160, 190, 27, 119, 176, 128, 62, 95, 171, 79, 189, 223, 112, 224, 45, 272, 96, 192, 191, 161, 129, 145, 16, 81, 7,
            64, 193, 222, 225, 207, 47, 226, 146, 113, 178, 177, 240, 208, 28, 80, 188, 63, 30, 206, 130, 65, 97, 98, 242, 82, 194, 241, 209, 227,
            210, 136, 195, 46, 162, 243, 115, 180, 257, 147, 163, 244, 179, 99, 196, 239, 48, 114, 29, 229, 8, 228, 131, 211, 132, 258, 205, 116, 49,
            260, 259, 31, 164, 83, 245, 149, 230, 148, 100, 66, 181, 197, 212, 261, 262, 150, 256, 133, 153, 9, 166, 165, 213, 246, 183, 247, 214,
            117, 134, 167, 263, 198, 201, 32, 182, 184, 232, 231, 200, 199, 151, 249, 233, 217, 264, 248, 170, 215, 168, 10, 216, 187, 218, 185, 234,
            13, 250, 265, 266, 202, 251, 221, 11, 235, 267, 268, 219, 238, 252, 236, 204, 253, 14, 12, 269, 255, 15, 270,
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    struct Writer {
        bytes: Vec<u8>,
        len: usize,
    }

    impl Writer {
        fn new() -> Self {
            Self { bytes: Vec::new(), len: 0 }
        }

        fn put(&mut self, v: u32, n: u32) -> &mut Self {
            for i in (0..n).rev() {
                self.bytes.resize(self.len / 8 + 1, 0);
                self.bytes[self.len / 8] |= (v >> i & 1) as u8 * (128 >> (self.len % 8));
                self.len += 1;
            }
            self
        }
    }

    fn codes(book: usize) -> Vec<(u32, u32)> {
        let (counts, symbols) = BOOKS[book];
        let mut codes = vec![(0, 0); symbols.len()];
        let mut lengths = counts.iter().enumerate().flat_map(|(i, &n)| std::iter::repeat_n(i as u32 + 1, n as usize));
        let (mut code, mut last) = (0, 0);
        for &symbol in symbols {
            let len = lengths.next().unwrap();
            code <<= len - last;
            codes[symbol as usize] = (code, len);
            (code, last) = (code + 1, len);
        }
        assert_eq!((code, lengths.next()), (1 << last, None), "book {book} is not complete");
        codes
    }

    /// Mono, one band of four coefficients with book 5: 3, 0, 0 and -4.
    fn frame(extension: Option<u32>) -> Vec<u8> {
        let mut w = Writer::new();
        w.put(0, 7).put(160, 8).put(0, 4).put(1, 6).put(0, 1).put(5, 4).put(1, 5).put(0, 1).put(0, 3);
        for (a, b) in [(3, 0), (0, -4)] {
            let (code, len) = codes(5)[((a + 4) * 9 + b + 4) as usize];
            w.put(code, len);
        }
        if let Some(kind) = extension {
            w.put(6, 3).put(2, 4).put(kind, 4).put(0, 12);
        }
        w.put(7, 3);
        let mut head = Writer::new();
        head.put(0xfff1, 16).put(1, 2).put(4, 4).put(0, 1).put(1, 3).put(0, 4).put(w.bytes.len() as u32 + 7, 13).put(0x7ff, 11).put(0, 2);
        head.bytes.extend(w.bytes);
        head.bytes
    }

    #[test]
    fn every_code_reads_back() {
        for book in 0..12 {
            let mut w = Writer::new();
            for (code, len) in codes(book) {
                w.put(code, len);
            }
            let mut bits = Bits::new(&w.bytes);
            for symbol in 0..BOOKS[book].1.len() {
                assert_eq!(TABLES.books[book].read(&mut bits), symbol, "book {book}");
            }
        }
    }

    #[test]
    fn inverse_transform_matches_its_definition() {
        for (n, imdct) in [(1024, &TABLES.long), (128, &TABLES.short)] {
            let x: Vec<f32> = (0..n).map(|k| ((k * k * 7919) % 2003) as f32 * 32.0 - 32000.0).collect();
            let mut out = vec![0.0; 2 * n];
            imdct.run(&x, &mut out);
            for i in (0..2 * n).step_by(37) {
                let phase = |k: usize| PI / n as f64 * (i as f64 + 0.5 + n as f64 / 2.0) * (k as f64 + 0.5);
                let want: f64 = (0..n).map(|k| x[k] as f64 * phase(k).cos()).sum::<f64>() / (n as f64 * 32768.0);
                assert!((out[i] as f64 - want).abs() < 1e-6, "{n} {i}: {} {want}", out[i]);
            }
        }
    }

    #[test]
    fn decodes_a_frame() {
        let (rate, audio) = decode_adts(&frame(None), 1 << 20).unwrap();
        assert_eq!((rate, audio.len(), audio[0].len()), (44100, 1, FRAME));
        for (i, &x) in audio[0].iter().enumerate() {
            let t = i as f64 + 0.5;
            let wave = |k: f64, q: f64| q.powf(4.0 / 3.0) * 2f64.powi(15) * (PI / 1024.0 * (t + 512.0) * (k + 0.5)).cos();
            let want = (PI * t / 2048.0).sin() * (wave(0.0, 3.0) - wave(3.0, 4.0)) / (1024.0 * 32768.0);
            assert!((x as f64 - want).abs() < 1e-7, "{i}: {x} {want}");
        }
    }

    #[test]
    fn refuses_he_aac_and_nonsense() {
        assert_eq!(decode_adts(&frame(Some(13)), 1 << 20).unwrap_err(), HE_AAC);
        assert!(decode_adts(&frame(Some(0)), 1 << 20).is_ok());
        assert_eq!(Decoder::new(&[0x2b, 0x92, 0x08, 0x00]).err().unwrap(), HE_AAC);
        assert!(decode_adts(&[0x5a; 5000], 1 << 20).is_err());
        let bytes = [frame(None), frame(None)].concat();
        for len in 0..bytes.len() {
            let _ = decode_adts(&bytes[..len], 1 << 20);
        }
    }
}
