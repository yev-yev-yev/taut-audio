//! Decodes whatever macOS itself can open (AAC, ALAC, CAF and so on) through AudioToolbox.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};

const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const FILE_FORMAT: u32 = code(b"ffmt");
const FILE_LAYOUT: u32 = code(b"fclo");
const CLIENT_FORMAT: u32 = code(b"cfmt");
const LAYOUT_FOR_TAG: u32 = code(b"cmpl");
const LAYOUT_FOR_BITMAP: u32 = code(b"cmpb");
const PCM: u32 = code(b"lpcm");
const FLOAT_PACKED: u32 = 1 | 8;

const CHUNK: usize = 16384;
const MAX_CHANNELS: usize = 256;
/// Silence in the tightest supported codecs stays below this; anything beyond is a decompression bomb.
const MAX_SAMPLES_PER_BYTE: u64 = 1024;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StreamFormat {
    rate: f64,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[repr(C)]
struct Buffer {
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}

#[repr(C)]
struct BufferList {
    count: u32,
    first: Buffer,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(alloc: *const c_void, path: *const u8, len: isize, is_dir: u8) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn ExtAudioFileOpenURL(url: *const c_void, file: *mut *mut c_void) -> i32;
    fn ExtAudioFileDispose(file: *mut c_void) -> i32;
    fn ExtAudioFileRead(file: *mut c_void, frames: *mut u32, data: *mut BufferList) -> i32;
    fn ExtAudioFileGetPropertyInfo(file: *mut c_void, id: u32, size: *mut u32, writable: *mut u8) -> i32;
    fn ExtAudioFileGetProperty(file: *mut c_void, id: u32, size: *mut u32, data: *mut c_void) -> i32;
    fn ExtAudioFileSetProperty(file: *mut c_void, id: u32, size: u32, data: *const c_void) -> i32;
    fn AudioFormatGetPropertyInfo(id: u32, spec_size: u32, spec: *const c_void, size: *mut u32) -> i32;
    fn AudioFormatGetProperty(id: u32, spec_size: u32, spec: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
}

struct AudioFile(*mut c_void);

impl Drop for AudioFile {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open and is released only here.
        unsafe { ExtAudioFileDispose(self.0) };
    }
}

impl AudioFile {
    fn open(path: &Path) -> Result<Self, String> {
        let bytes = path.as_os_str().as_encoded_bytes();
        // SAFETY: the pointer and length describe a live slice, which the call copies.
        let url = unsafe { CFURLCreateFromFileSystemRepresentation(null(), bytes.as_ptr(), bytes.len() as isize, 0) };
        if url.is_null() {
            return Err("macOS cannot use this file name".into());
        }
        let mut file = null_mut();
        // SAFETY: the URL is valid and the out pointer is a live local.
        let status = unsafe { ExtAudioFileOpenURL(url, &mut file) };
        // SAFETY: we own the one reference made above and do not use it again.
        unsafe { CFRelease(url) };
        if status != 0 || file.is_null() {
            return Err(format!("macOS cannot open this audio file ({})", describe(status)));
        }
        Ok(Self(file))
    }

    fn format(&self) -> Result<StreamFormat, String> {
        let mut format = StreamFormat::default();
        let mut size = size_of::<StreamFormat>() as u32;
        // SAFETY: the buffer is a plain C struct of exactly the size passed.
        let status = unsafe { ExtAudioFileGetProperty(self.0, FILE_FORMAT, &mut size, (&raw mut format).cast()) };
        check(status, "cannot read the audio format")?;
        Ok(format)
    }

    fn deliver_float(&self, rate: f64, channels: u32) -> Result<(), String> {
        let bytes = channels * 4;
        let format = StreamFormat {
            rate,
            id: PCM,
            flags: FLOAT_PACKED,
            bytes_per_packet: bytes,
            frames_per_packet: 1,
            bytes_per_frame: bytes,
            channels,
            bits: 32,
            reserved: 0,
        };
        // SAFETY: the pointer and size describe a live struct, which the call copies.
        let status = unsafe { ExtAudioFileSetProperty(self.0, CLIENT_FORMAT, size_of::<StreamFormat>() as u32, (&raw const format).cast()) };
        check(status, "macOS cannot decode this audio")
    }

    /// Fills `buffer` with interleaved frames and returns how many; 0 is the end.
    fn read(&self, buffer: &mut [f32], channels: usize) -> Result<usize, String> {
        let capacity = buffer.len() / channels;
        let mut frames = capacity as u32;
        let first = Buffer { channels: channels as u32, bytes: size_of_val(buffer) as u32, data: buffer.as_mut_ptr().cast() };
        let mut list = BufferList { count: 1, first };
        // SAFETY: the client format is interleaved f32 in `channels` channels, so `frames` frames fit the live buffer.
        let status = unsafe { ExtAudioFileRead(self.0, &mut frames, &mut list) };
        check(status, "cannot decode this audio")?;
        Ok((frames as usize).min(capacity))
    }

    /// The speaker label of each channel, if the file says.
    fn labels(&self, channels: usize) -> Option<Vec<u32>> {
        let mut size = 0;
        // SAFETY: the out pointer is a live local and a null `writable` is allowed.
        let status = unsafe { ExtAudioFileGetPropertyInfo(self.0, FILE_LAYOUT, &mut size, null_mut()) };
        let mut layout = layout_words(status, size)?;
        // SAFETY: the buffer holds at least `size` bytes.
        let status = unsafe { ExtAudioFileGetProperty(self.0, FILE_LAYOUT, &mut size, layout.as_mut_ptr().cast()) };
        if status != 0 {
            return None;
        }
        match layout[0] {
            0 => {}
            0x10000 => layout = expand(LAYOUT_FOR_BITMAP, layout[1])?,
            tag => layout = expand(LAYOUT_FOR_TAG, tag)?,
        }
        let labels: Vec<u32> = layout.get(3..)?.chunks_exact(5).take(layout[2] as usize).map(|d| d[0]).collect();
        (labels.len() == channels).then_some(labels)
    }
}

/// Room for an AudioChannelLayout: tag, bitmap, count, then five words per channel starting with its label.
fn layout_words(status: i32, size: u32) -> Option<Vec<u32>> {
    (status == 0 && (12..=65536).contains(&size)).then(|| vec![0; size.div_ceil(4) as usize])
}

fn expand(property: u32, spec: u32) -> Option<Vec<u32>> {
    let mut size = 0;
    // SAFETY: the specifier is one live u32 and the out pointer is a live local.
    let status = unsafe { AudioFormatGetPropertyInfo(property, 4, (&raw const spec).cast(), &mut size) };
    let mut layout = layout_words(status, size)?;
    // SAFETY: as above, and the buffer holds at least `size` bytes.
    let status = unsafe { AudioFormatGetProperty(property, 4, (&raw const spec).cast(), &mut size, layout.as_mut_ptr().cast()) };
    (status == 0).then_some(layout)
}

/// For each output channel in WAV order, the decoded channel it comes from.
fn wav_order(labels: &[u32]) -> Option<Vec<usize>> {
    // Labels 5 and 6 ("surround") mean the back pair in 5.1, but the side pair once other rear speakers exist.
    let has = |set: &[u32]| labels.iter().any(|l| set.contains(l));
    let side = if has(&[9, 33, 34]) && !has(&[10, 11]) { 9 } else { 4 };
    let ranks: Option<Vec<u32>> = labels
        .iter()
        .map(|&label| {
            Some(match label {
                1..=4 => label - 1,
                5 | 6 => side + label - 5,
                33 | 34 => label - 29,
                7..=18 => label - 1,
                _ => return None,
            })
        })
        .collect();
    let ranks = ranks?;
    let mut order: Vec<usize> = (0..labels.len()).collect();
    order.sort_by_key(|&i| ranks[i]);
    Some(order)
}

fn describe(status: i32) -> String {
    let bytes = status.to_be_bytes();
    if bytes.iter().all(|b| (b' '..=b'~').contains(b)) { String::from_utf8_lossy(&bytes).into_owned() } else { status.to_string() }
}

fn check(status: i32, what: &str) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("{what} ({})", describe(status))) }
}

pub fn decode(path: &Path) -> Result<(u32, Vec<Vec<f32>>), String> {
    let info = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !info.is_file() {
        return Err("not a regular file".into());
    }
    std::fs::File::open(path).map_err(|e| e.to_string())?;
    let file = AudioFile::open(path)?;
    let format = file.format()?;
    let channels = format.channels as usize;
    if !(1..=MAX_CHANNELS).contains(&channels) {
        return Err(format!("unsupported channel count {channels}"));
    }
    if !(1.0..=u32::MAX as f64).contains(&format.rate) {
        return Err("invalid sample rate".into());
    }
    file.deliver_float(format.rate, format.channels)?;

    let limit = info.len().saturating_mul(MAX_SAMPLES_PER_BYTE).saturating_add(1 << 20);
    let mut buffer = vec![0f32; CHUNK * channels];
    let mut out = vec![Vec::new(); channels];
    loop {
        let frames = match file.read(&mut buffer, channels) {
            Ok(0) => break,
            Ok(frames) => frames,
            Err(e) if out[0].is_empty() => return Err(e),
            Err(_) => break,
        };
        for (c, channel) in out.iter_mut().enumerate() {
            channel.extend(buffer[..frames * channels].iter().skip(c).step_by(channels));
        }
        if out[0].len() as u64 * channels as u64 > limit {
            return Err("far more audio than the file size allows".into());
        }
    }
    if out[0].is_empty() {
        return Err("no audio in this file".into());
    }
    if let Some(order) = file.labels(channels).and_then(|labels| wav_order(&labels)) {
        out = order.into_iter().map(|i| std::mem::take(&mut out[i])).collect();
    }
    Ok((format.rate.round() as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str, bytes: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!("taut {} {name}", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn caf(rate: f64, layout_tag: u32, channels: &[Vec<f32>]) -> Vec<u8> {
        let n = channels.len() as u32;
        let mut out = b"caff\0\x01\0\0desc".to_vec();
        out.extend(32u64.to_be_bytes());
        out.extend(rate.to_be_bytes());
        out.extend(b"lpcm");
        out.extend([1, 4 * n, 1, n, 32].iter().flat_map(|v| v.to_be_bytes()));
        out.extend(b"chan");
        out.extend(12u64.to_be_bytes());
        out.extend([layout_tag, 0, 0].iter().flat_map(|v| v.to_be_bytes()));
        out.extend(b"data");
        out.extend((4 + 4 * n as u64 * channels[0].len() as u64).to_be_bytes());
        out.extend([0; 4]);
        for i in 0..channels[0].len() {
            out.extend(channels.iter().flat_map(|c| c[i].to_be_bytes()));
        }
        out
    }

    fn tones(channels: usize, frames: usize) -> Vec<Vec<f32>> {
        (1..=channels).map(|c| (0..frames).map(|i| (i as f32 * 0.01 * c as f32).sin() * 0.5).collect()).collect()
    }

    #[test]
    fn reads_back_a_caf() {
        let audio = tones(2, 40000);
        let file = Temp::new("caf é 日本 #%20.caf", &caf(37800.0, 101 << 16 | 2, &audio));
        assert_eq!(decode(&file.0).unwrap(), (37800, audio));
    }

    #[test]
    fn puts_channels_in_wav_order() {
        let audio = tones(6, 1000);
        let c_l_r_ls_rs_lfe = Temp::new("order.caf", &caf(48000.0, 124 << 16 | 6, &audio));
        let expected: Vec<_> = [1, 2, 0, 5, 3, 4].iter().map(|&i| audio[i].clone()).collect();
        assert!(decode(&c_l_r_ls_rs_lfe.0).unwrap().1 == expected);
        assert_eq!(wav_order(&[3, 1, 2, 5, 6, 33, 34, 4]), Some(vec![1, 2, 0, 7, 5, 6, 3, 4]));
        assert_eq!(wav_order(&[1, 2, 400]), None);
    }

    #[test]
    fn survives_bad_files() {
        let bytes = caf(44100.0, 101 << 16 | 2, &tones(2, 5000));
        for len in (0..100).chain([bytes.len() / 2]) {
            let file = Temp::new("cut.caf", &bytes[..len]);
            if let Ok((_, audio)) = decode(&file.0) {
                assert!(audio[0].len() <= 5000);
            }
        }
        assert!(decode(&Temp::new("noise.m4a", &[0x5a; 4096]).0).is_err());
        assert!(decode(Path::new("/nonexistent/x.m4a")).is_err());
        assert!(decode(&std::env::temp_dir()).is_err());
    }
}
