//! Apple Lossless packets to samples.

use crate::aac::{Bits, places};

pub(crate) struct Decoder {
    pub(crate) rate: u32,
    frame: usize,
    depth: u32,
    history: u32,
    initial: u32,
    limit: u32,
    places: Vec<usize>,
}

struct Prediction {
    twice: bool,
    shift: u32,
    history: u32,
    taps: Vec<i16>,
}

const DAMAGED: &str = "damaged ALAC frame";

impl Decoder {
    /// From the settings that follow the version and flags of an "alac" box.
    pub(crate) fn new(cookie: &[u8]) -> Result<Self, String> {
        let mut bits = Bits::new(cookie);
        let frame = bits.read(32) as usize;
        let version = bits.read(8);
        let [depth, history, initial, limit, channels] = [(); 5].map(|_| bits.read(8));
        bits.pos += 80;
        let rate = bits.read(32);
        let ranks: &[u8] = match channels {
            1 => &[2],
            2 => &[0, 1],
            3 => &[2, 0, 1],
            4 => &[2, 0, 1, 8],
            5 => &[2, 0, 1, 4, 5],
            6 => &[2, 0, 1, 4, 5, 3],
            7 => &[2, 0, 1, 9, 10, 8, 3],
            8 => &[2, 6, 7, 0, 1, 4, 5, 3],
            _ => return Err(format!("unsupported channel count {channels}")),
        };
        if bits.over()
            || version > 0
            || rate == 0
            || !(1..=1 << 16).contains(&frame)
            || !matches!(depth, 16 | 20 | 24 | 32)
            || !(1..=31).contains(&limit)
        {
            return Err("unsupported ALAC settings".into());
        }
        Ok(Self { rate, frame, depth, history, initial, limit, places: places(ranks) })
    }

    pub(crate) fn channels(&self) -> usize {
        self.places.len()
    }

    /// Appends one frame to every channel; damage becomes silence.
    pub(crate) fn decode(&self, data: &[u8], out: &mut [Vec<f32>]) -> Result<(), &'static str> {
        let start = out[0].len();
        let result = self.parse(data, out);
        let len = if result.is_ok() { out.iter().map(Vec::len).max().unwrap_or(0) } else { start + self.frame };
        for channel in out {
            if result.is_err() {
                channel.truncate(start);
            }
            channel.resize(len, 0.0);
        }
        result
    }

    fn parse(&self, data: &[u8], out: &mut [Vec<f32>]) -> Result<(), &'static str> {
        let mut bits = Bits::new(data);
        let mut done = 0;
        let scale = 0.5f32.powi(self.depth as i32 - 1);
        loop {
            match bits.read(3) {
                kind @ (0 | 1 | 3) => {
                    let count = if kind == 1 { 2 } else { 1 };
                    let places = self.places.get(done..done + count).ok_or(DAMAGED)?;
                    let blocks = self.element(&mut bits, count)?;
                    for (block, &place) in blocks.iter().zip(places) {
                        out[place].extend(block.iter().map(|&v| v as f32 * scale));
                    }
                    done += count;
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
                6 => {
                    let mut count = bits.read(4);
                    if count == 15 {
                        count = 14 + bits.read(8);
                    }
                    bits.pos += 8 * count as usize;
                }
                7 if done > 0 => return Ok(()),
                _ => return Err(DAMAGED),
            }
            if bits.over() {
                return Err(DAMAGED);
            }
        }
    }

    fn element(&self, bits: &mut Bits, count: usize) -> Result<Vec<Vec<i32>>, &'static str> {
        bits.pos += 16;
        let partial = bits.flag();
        let low = 8 * bits.read(2);
        let raw = bits.flag();
        let len = if partial { bits.read(32) as usize } else { self.frame };
        if len > self.frame || low >= self.depth {
            return Err(DAMAGED);
        }
        let mut blocks = vec![vec![0i32; len]; count];
        if raw {
            for i in 0..len {
                blocks.iter_mut().for_each(|b| b[i] = extend(bits.read(self.depth) as i32, self.depth));
            }
            return if bits.over() { Err(DAMAGED) } else { Ok(blocks) };
        }
        let width = self.depth - low + count as u32 - 1;
        if width > 32 {
            return Err(DAMAGED);
        }
        let mix_shift = bits.read(8);
        let mix = bits.read(8) as i8 as i32;
        let mut predictions: Vec<Prediction> = (0..count)
            .map(|_| {
                let twice = bits.read(4) != 0;
                let shift = bits.read(4);
                let history = self.history * bits.read(3) / 4;
                let order = bits.read(5);
                Prediction { twice, shift, history, taps: (0..order).map(|_| bits.read(16) as i16).collect() }
            })
            .collect();
        let mut tail = bits.clone();
        bits.pos += low as usize * count * len;
        for (block, prediction) in blocks.iter_mut().zip(&mut predictions) {
            self.residual(bits, block, width, prediction.history)?;
            if prediction.twice {
                accumulate(block, width);
            }
            predict(block, prediction, width);
        }
        if count == 2 && mix != 0 {
            let [first, second] = &mut blocks[..] else { unreachable!() };
            for (u, v) in first.iter_mut().zip(second) {
                let left = u.wrapping_add(*v).wrapping_sub(mix.wrapping_mul(*v).wrapping_shr(mix_shift));
                (*u, *v) = (left, left.wrapping_sub(*v));
            }
        }
        if low > 0 {
            for i in 0..len {
                blocks.iter_mut().for_each(|b| b[i] = b[i] << low | tail.read(low) as i32);
            }
        }
        Ok(blocks)
    }

    /// Adaptive Golomb codes with runs of zeros.
    fn residual(&self, bits: &mut Bits, block: &mut [i32], width: u32, history: u32) -> Result<(), &'static str> {
        let mut mean = self.initial;
        let mut after_zeros = 0;
        let mut i = 0;
        while i < block.len() {
            if bits.over() {
                return Err(DAMAGED);
            }
            let k = ((mean >> 9) + 3).ilog2().min(self.limit);
            let n = golomb(bits, k, (1 << k) - 1, width);
            let coded = n.wrapping_add(after_zeros);
            block[i] = (coded >> 1) as i32 ^ -((coded & 1) as i32);
            i += 1;
            mean = if n > 0xffff { 0xffff } else { (history * coded).wrapping_add(mean).wrapping_sub(history.wrapping_mul(mean) >> 9) };
            after_zeros = 0;
            if mean < 128 && i < block.len() {
                let k = mean.leading_zeros() - 24 + ((mean + 16) >> 6);
                let run = golomb(bits, k, ((1 << k) - 1) & ((1 << self.limit) - 1), 16);
                i += run as usize;
                if i > block.len() {
                    return Err(DAMAGED);
                }
                after_zeros = (run < 0xffff) as u32;
                mean = 0;
            }
        }
        Ok(())
    }
}

fn golomb(bits: &mut Bits, k: u32, divisor: u32, width: u32) -> u32 {
    let ones = (bits.peek(9) << 23).leading_ones();
    if ones == 9 {
        bits.pos += 9;
        return bits.read(width);
    }
    bits.pos += ones as usize + 1;
    let rest = bits.peek(k);
    bits.pos += k as usize - (rest < 2) as usize;
    ones * divisor + rest.saturating_sub(1)
}

fn extend(v: i32, width: u32) -> i32 {
    v << (32 - width) >> (32 - width)
}

fn accumulate(block: &mut [i32], width: u32) {
    for i in 1..block.len() {
        block[i] = extend(block[i].wrapping_add(block[i - 1]), width);
    }
}

/// Undoes the adaptive linear prediction, in place.
fn predict(block: &mut [i32], prediction: &mut Prediction, width: u32) {
    let order = prediction.taps.len();
    if order == 0 {
        return;
    }
    if order == 31 {
        return accumulate(block, width);
    }
    let shift = prediction.shift;
    let round = if shift > 0 { 1 << (shift - 1) } else { 0 };
    let warm = block.len().min(order + 1);
    accumulate(&mut block[..warm], width);
    prediction.taps.reverse();
    for i in warm..block.len() {
        let (past, rest) = block[i - order - 1..].split_at_mut(order + 1);
        let (base, past) = (past[0], &past[1..]);
        let sum = past.iter().zip(&prediction.taps).fold(0i32, |s, (&x, &t)| s.wrapping_add(x.wrapping_sub(base).wrapping_mul(t as i32)));
        let error = rest[0];
        rest[0] = extend(error.wrapping_add(base).wrapping_add(sum.wrapping_add(round) >> shift), width);
        let sign = error.signum();
        let mut left = error;
        for (k, (&x, tap)) in past.iter().zip(&mut prediction.taps).enumerate() {
            if left.signum() != sign || sign == 0 {
                break;
            }
            let slope = base.wrapping_sub(x);
            let step = slope.signum() * sign;
            *tap = tap.wrapping_sub(step as i16);
            left = left.wrapping_sub((k as i32 + 1).wrapping_mul(slope.wrapping_mul(step) >> shift));
        }
    }
}
