use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

pub struct Audio {
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
    /// Speaker positions (`dwChannelMask`), when the source declares them.
    pub speakers: Option<u32>,
}

impl Audio {
    pub fn len(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Silences samples that are not numbers, and refuses absurdly loud audio.
    pub fn checked(mut self) -> io::Result<Self> {
        self.channels.iter_mut().flatten().filter(|v| !v.is_finite()).for_each(|v| *v = 0.0);
        if self.channels.iter().flatten().any(|v| v.abs() > LOUDEST) {
            return Err(bad("samples are far beyond full scale; the file looks damaged"));
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Depth {
    Int16,
    Int24,
    Float32,
}

/// Leaves room for float files that hold integer sample values, up to 24 bits.
const LOUDEST: f32 = 1e7;

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

pub fn parse(b: &[u8]) -> io::Result<Audio> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    let u16at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let u32at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let mut fmt = None;
    let mut speakers = None;
    let mut pos = 12;
    while pos + 8 <= b.len() {
        let id = &b[pos..pos + 4];
        let start = pos + 8;
        let len = (u32at(pos + 4) as usize).min(b.len() - start);
        if id == b"fmt " {
            speakers = None;
            if len < 16 {
                return Err(bad("truncated fmt chunk"));
            }
            let mut tag = u16at(start);
            if tag == 0xFFFE && len >= 26 {
                tag = u16at(start + 24);
                speakers = Some(u32at(start + 20));
            }
            fmt = Some((tag, u16at(start + 2) as usize, u32at(start + 4), u16at(start + 14)));
        } else if id == b"data" {
            let (tag, nch, rate, bits) = fmt.ok_or_else(|| bad("data chunk before fmt chunk"))?;
            if nch == 0 || rate == 0 {
                return Err(bad("invalid WAV format"));
            }
            let conv: fn(&[u8]) -> f32 = match (tag, bits) {
                (1, 8) => |s| (s[0] as f32 - 128.0) / 128.0,
                (1, 16) => |s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                (1, 24) => |s| (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
                (1, 32) => |s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
                (3, 32) => |s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                (3, 64) => |s| f64::from_le_bytes(s.try_into().unwrap()) as f32,
                _ => return Err(bad(&format!("unsupported WAV encoding (format {tag}, {bits}-bit)"))),
            };
            let bytes = bits as usize / 8;
            let frame = bytes * nch;
            let data = &b[start..start + len];
            let channels = (0..nch)
                .map(|c| {
                    let samples = data.chunks_exact(frame).map(|f| conv(&f[c * bytes..(c + 1) * bytes]));
                    samples.collect()
                })
                .collect();
            return Audio { rate, channels, speakers }.checked();
        }
        pos = start + len + (len & 1);
    }
    Err(bad("no audio data found"))
}

fn is_device(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| !m.is_file())
}

fn partial(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| bad("not a file name"))?;
    let mut hidden = std::ffi::OsString::from(".");
    hidden.push(name);
    hidden.push(format!(".{}.part", std::process::id()));
    Ok(path.with_file_name(hidden))
}

/// Fails if `path` could not be written.
pub fn check(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Err(bad("is a folder"));
    }
    if is_device(path) {
        return Ok(());
    }
    let part = partial(path)?;
    std::fs::File::create(&part)?;
    std::fs::remove_file(part)
}

/// Replaces `path` only once the whole file is written.
pub fn write(path: &Path, audio: &Audio, depth: Depth) -> io::Result<()> {
    let save = |to: &Path| {
        let mut w = BufWriter::with_capacity(1 << 20, std::fs::File::create(to)?);
        encode(&mut w, audio, depth)?;
        w.flush()
    };
    if is_device(path) {
        return save(path);
    }
    let path = &path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let part = partial(path)?;
    let done = save(&part).and_then(|_| std::fs::rename(&part, path));
    if done.is_err() {
        let _ = std::fs::remove_file(part);
    }
    done
}

fn encode(w: &mut impl Write, audio: &Audio, depth: Depth) -> io::Result<()> {
    let nch = audio.channels.len();
    let bytes = match depth {
        Depth::Int16 => 2,
        Depth::Int24 => 3,
        Depth::Float32 => 4,
    };
    let data = audio.len() * nch * bytes;
    let extensible = nch > 2 || audio.speakers.is_some();
    let fmt_len = if extensible { 40u32 } else { 16 };
    let tag = if depth == Depth::Float32 { 3u16 } else { 1 };
    let riff = u32::try_from(data + 21 + fmt_len as usize).map_err(|_| bad("output is too long for a WAV file (4 GB limit)"))?;
    w.write_all(b"RIFF")?;
    w.write_all(&(riff - 1 + (data as u32 & 1)).to_le_bytes())?;
    w.write_all(b"WAVEfmt ")?;
    w.write_all(&fmt_len.to_le_bytes())?;
    w.write_all(&(if extensible { 0xFFFE } else { tag }).to_le_bytes())?;
    w.write_all(&(nch as u16).to_le_bytes())?;
    w.write_all(&audio.rate.to_le_bytes())?;
    w.write_all(&(audio.rate * (nch * bytes) as u32).to_le_bytes())?;
    w.write_all(&((nch * bytes) as u16).to_le_bytes())?;
    w.write_all(&(bytes as u16 * 8).to_le_bytes())?;
    if extensible {
        w.write_all(&22u16.to_le_bytes())?;
        w.write_all(&(bytes as u16 * 8).to_le_bytes())?;
        w.write_all(&audio.speakers.unwrap_or(0).to_le_bytes())?;
        w.write_all(&tag.to_le_bytes())?;
        w.write_all(b"\x00\x00\x00\x00\x10\x00\x80\x00\x00\xaa\x00\x38\x9b\x71")?;
    }
    w.write_all(b"data")?;
    w.write_all(&(data as u32).to_le_bytes())?;
    let mut buf = Vec::with_capacity(8192 * nch * bytes);
    let mut pos = 0;
    while pos < audio.len() {
        let end = (pos + 8192).min(audio.len());
        buf.clear();
        for i in pos..end {
            for ch in &audio.channels {
                let x = ch[i];
                match depth {
                    Depth::Int16 => buf.extend_from_slice(&((x * 32768.0).round_ties_even() as i16).to_le_bytes()),
                    Depth::Int24 => {
                        let v = ((x * 8_388_608.0).round_ties_even() as i32).clamp(-8_388_608, 8_388_607);
                        buf.extend_from_slice(&v.to_le_bytes()[..3]);
                    }
                    Depth::Float32 => buf.extend_from_slice(&x.to_le_bytes()),
                }
            }
        }
        w.write_all(&buf)?;
        pos = end;
    }
    if data & 1 == 1 {
        w.write_all(&[0])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_every_depth() {
        let channels = vec![vec![0.0, 0.5, -1.0], vec![0.25, -0.25, 0.75]];
        let stereo = Audio { rate: 48000, channels: channels.clone(), speakers: None };
        let surround = Audio { rate: 96000, channels: [&channels[..]; 3].concat(), speakers: Some(0x3F) };
        for (a, d) in [&stereo, &surround].into_iter().flat_map(|a| [Depth::Int16, Depth::Int24, Depth::Float32].map(|d| (a, d))) {
            let mut v = Vec::new();
            encode(&mut v, a, d).unwrap();
            assert_eq!(u32::from_le_bytes(v[4..8].try_into().unwrap()) as usize, v.len() - 8);
            let r = parse(&v).unwrap();
            assert_eq!((r.rate, &r.channels, r.speakers), (a.rate, &a.channels, a.speakers));
        }
    }
}
