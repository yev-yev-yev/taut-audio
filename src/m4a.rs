//! MP4 and M4A files, and raw AAC, to samples.

use crate::{aac, alac};
use std::ops::Range;

/// Silence in ordinary files stays below this; anything beyond is a decompression bomb.
const MAX_SAMPLES_PER_BYTE: usize = 1024;
/// The delay that Apple's software assumes of AAC when the file gives none.
const USUAL_DELAY: usize = 2112;
const NO_AUDIO: &str = "no audio in this file";

enum Codec {
    Aac(aac::Decoder),
    Alac(alac::Decoder),
}

impl Codec {
    fn channels(&self) -> usize {
        match self {
            Codec::Aac(d) => d.channels(),
            Codec::Alac(d) => d.channels(),
        }
    }
}

struct Edit {
    len: u64,
    start: i64,
}

struct Track {
    id: u32,
    codec: Codec,
    timescale: u32,
    edits: Vec<Edit>,
    packets: Vec<Range<usize>>,
}

pub fn decode(bytes: &[u8]) -> Result<(u32, Vec<Vec<f32>>), String> {
    let limit = bytes.len().saturating_mul(MAX_SAMPLES_PER_BYTE).saturating_add(1 << 20);
    if !matches!(bytes.get(4..8), Some(b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"pnot")) {
        return aac::decode_adts(bytes, limit);
    }
    let moov = find(bytes, 0..bytes.len(), b"moov").ok_or("this MP4 file has no index; it may be incomplete")?;
    let mut fault = None;
    let mut track = None;
    for trak in boxes(bytes, moov.clone()).filter(|b| b.0 == *b"trak") {
        match read_track(bytes, trak.1) {
            Ok(Some(found)) => {
                track = Some(found);
                break;
            }
            Ok(None) => {}
            Err(e) => fault = fault.or(Some(e)),
        }
    }
    let mut track = track.ok_or(fault.unwrap_or(NO_AUDIO.into()))?;
    add_fragments(bytes, &moov, &mut track);
    let movie_scale = find(bytes, moov.clone(), b"mvhd").map_or(0, |r| timescale(bytes, r));

    let (rate, mut out) = decode_packets(bytes, &mut track, limit)?;
    trim(&mut out, rate, &track, movie_scale, gapless(bytes, moov), limit)?;
    if out[0].is_empty() { Err(NO_AUDIO.into()) } else { Ok((rate, out)) }
}

fn decode_packets(bytes: &[u8], track: &mut Track, limit: usize) -> Result<(u32, Vec<Vec<f32>>), String> {
    let mut out = vec![Vec::new(); track.codec.channels()];
    let mut tally = aac::Tally::default();
    for packet in &track.packets {
        let data = &bytes[packet.clone()];
        tally.add(match &mut track.codec {
            Codec::Aac(decoder) => decoder.decode(data, &mut out).map(|_| ()),
            Codec::Alac(decoder) => decoder.decode(data, &mut out),
        });
        if matches!(&track.codec, Codec::Aac(decoder) if decoder.extended) {
            return Err(aac::HE_AAC.into());
        }
        if out[0].len() * out.len() > limit {
            return Err("far more audio than the file size allows".into());
        }
    }
    tally.verdict()?;
    match &track.codec {
        Codec::Aac(decoder) => Ok((decoder.rate, out)),
        Codec::Alac(decoder) => Ok((decoder.rate, out)),
    }
}

/// Keeps what iTunes' note of encoder delay and length, or else the edit list, says is the real audio.
fn trim(out: &mut [Vec<f32>], rate: u32, track: &Track, movie_scale: u32, note: Option<(usize, usize)>, limit: usize) -> Result<(), String> {
    let frames = out[0].len();
    let scale = |v: u64, from: u32| ((v as u128 * rate as u128 + from as u128 / 2) / from.max(1) as u128).min(usize::MAX as u128) as usize;
    let mut pieces = Vec::new();
    let mut total = 0usize;
    for edit in &track.edits {
        let len = if edit.len == 0 { frames } else { scale(edit.len, movie_scale) };
        if edit.start < 0 {
            continue;
        }
        let start = scale(edit.start as u64, track.timescale).min(frames);
        let end = start.saturating_add(len).min(frames);
        total += end - start;
        pieces.push(start..end);
        if total * out.len() > limit {
            return Err("far more audio than the file size allows".into());
        }
    }
    if let Some((delay, len)) = note {
        pieces.clear();
        pieces.push(delay.min(frames)..delay.saturating_add(len).min(frames));
    }
    if pieces.is_empty() && matches!(track.codec, Codec::Aac(_)) && frames > USUAL_DELAY {
        pieces.push(USUAL_DELAY..frames);
    }
    match &pieces[..] {
        [] => {}
        [piece] => out.iter_mut().for_each(|c| {
            c.truncate(piece.end);
            c.drain(..piece.start);
        }),
        _ => out.iter_mut().for_each(|c| *c = pieces.iter().flat_map(|p| &c[p.clone()]).copied().collect()),
    }
    Ok(())
}

fn number(bytes: &[u8], at: usize, size: usize) -> Option<u64> {
    Some(bytes.get(at..at.checked_add(size)?)?.iter().fold(0, |v, &b| v << 8 | b as u64))
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    number(bytes, at, 4).map(|v| v as u32)
}

/// The boxes within a range: their type and contents.
fn boxes(bytes: &[u8], range: Range<usize>) -> impl Iterator<Item = ([u8; 4], Range<usize>)> {
    let bytes = &bytes[..range.end.min(bytes.len())];
    let mut at = range.start;
    std::iter::from_fn(move || {
        let kind = bytes.get(at + 4..at + 8)?.try_into().unwrap();
        let (head, size) = match word(bytes, at)? {
            0 => (8, bytes.len() - at),
            1 => (16, usize::try_from(number(bytes, at + 8, 8)?).ok()?),
            size => (8, size as usize),
        };
        if size < head {
            return None;
        }
        let start = at + head;
        at = at.saturating_add(size).min(bytes.len());
        Some((kind, start..at))
    })
}

fn find(bytes: &[u8], range: Range<usize>, kind: &[u8; 4]) -> Option<Range<usize>> {
    boxes(bytes, range).find(|b| b.0 == *kind).map(|b| b.1)
}

fn path(bytes: &[u8], range: Range<usize>, kinds: &[&[u8; 4]]) -> Option<Range<usize>> {
    kinds.iter().try_fold(range, |range, kind| find(bytes, range, kind))
}

fn timescale(bytes: &[u8], header: Range<usize>) -> u32 {
    let body = &bytes[header];
    word(body, if body.first() == Some(&1) { 20 } else { 12 }).unwrap_or(0)
}

/// None if the track is not audio.
fn read_track(bytes: &[u8], trak: Range<usize>) -> Result<Option<Track>, String> {
    let mdia = find(bytes, trak.clone(), b"mdia").ok_or(NO_AUDIO)?;
    let handler = find(bytes, mdia.clone(), b"hdlr").ok_or(NO_AUDIO)?;
    if bytes[handler].get(8..12) != Some(b"soun") {
        return Ok(None);
    }
    let stbl = path(bytes, mdia.clone(), &[b"minf", b"stbl"]).ok_or(NO_AUDIO)?;
    let codec = read_codec(bytes, find(bytes, stbl.clone(), b"stsd").ok_or(NO_AUDIO)?)?;
    let id = find(bytes, trak.clone(), b"tkhd").and_then(|r| {
        let body = &bytes[r];
        word(body, if body.first() == Some(&1) { 20 } else { 12 })
    });
    let edits = path(bytes, trak, &[b"edts", b"elst"]).map(|r| read_edits(&bytes[r])).unwrap_or_default();
    let timescale = find(bytes, mdia, b"mdhd").map_or(0, |r| timescale(bytes, r));
    let packets = read_packets(bytes, stbl).unwrap_or_default();
    Ok(Some(Track { id: id.unwrap_or(0), codec, timescale, edits, packets }))
}

fn read_edits(body: &[u8]) -> Vec<Edit> {
    let wide = body.first() == Some(&1);
    let entries = body.get(8..).unwrap_or(&[]).chunks_exact(if wide { 20 } else { 12 });
    let edit = |e: &[u8]| {
        if wide {
            Edit { len: number(e, 0, 8).unwrap_or(0), start: number(e, 8, 8).unwrap_or(0) as i64 }
        } else {
            Edit { len: number(e, 0, 4).unwrap_or(0), start: word(e, 4).unwrap_or(0) as i32 as i64 }
        }
    };
    entries.take(word(body, 4).unwrap_or(0) as usize).map(edit).collect()
}

fn read_codec(bytes: &[u8], stsd: Range<usize>) -> Result<Codec, String> {
    let (kind, entry) = boxes(bytes, stsd.start + 8..stsd.end.max(stsd.start + 8)).next().ok_or(NO_AUDIO)?;
    let version = number(bytes, entry.start + 8, 2).unwrap_or(0);
    let start = entry.start + [28, 44, 64][version.min(2) as usize];
    if start > entry.end {
        return Err("damaged MP4 file".into());
    }
    let config = |kind: &[u8; 4]| {
        find(bytes, start..entry.end, kind).or_else(|| path(bytes, start..entry.end, &[b"wave", kind])).map(|r| bytes[r].get(4..).unwrap_or(&[]))
    };
    match &kind {
        b"mp4a" => {
            let esds = config(b"esds").ok_or("AAC settings are missing")?;
            let (kind, settings) = read_esds(esds).ok_or("damaged AAC settings")?;
            match kind {
                0x40 | 0x66..=0x68 => Ok(Codec::Aac(aac::Decoder::new(settings)?)),
                0x69 | 0x6b => Err("MP3 inside MP4 is not supported".into()),
                _ => Err(format!("unsupported MPEG-4 audio type {kind:#x}")),
            }
        }
        b"alac" => Ok(Codec::Alac(alac::Decoder::new(config(b"alac").ok_or("ALAC settings are missing")?)?)),
        b"enca" | b"drms" => Err("this file is copy protected".into()),
        _ => Err(format!("unsupported audio codec \"{}\"", kind.escape_ascii())),
    }
}

/// The object type and the decoder settings from an MPEG-4 elementary stream descriptor.
fn read_esds(body: &[u8]) -> Option<(u8, &[u8])> {
    let mut at = 0;
    let mut object = None;
    loop {
        let tag = *body.get(at)?;
        let mut size = 0usize;
        for _ in 0..4 {
            at += 1;
            let b = *body.get(at)?;
            size = size << 7 | (b & 127) as usize;
            if b < 128 {
                break;
            }
        }
        at += 1;
        match tag {
            3 => {
                let flags = *body.get(at + 2)?;
                at += 3 + if flags & 0x80 > 0 { 2 } else { 0 } + if flags & 0x20 > 0 { 2 } else { 0 };
                if flags & 0x40 > 0 {
                    at += 1 + *body.get(at)? as usize;
                }
            }
            4 => {
                object = Some(*body.get(at)?);
                at += 13;
            }
            5 => return Some((object?, &body[at.min(body.len())..(at + size).min(body.len())])),
            _ => at += size,
        }
    }
}

/// Packets up to where the file ends; one that lies outside it otherwise is empty.
struct Packets {
    list: Vec<Range<usize>>,
    file: usize,
    total: usize,
}

impl Packets {
    fn new(file: usize) -> Self {
        Self { list: Vec::new(), file, total: 0 }
    }

    /// False once the packets add up to more than the file holds.
    fn add(&mut self, start: u64, size: u32) -> bool {
        self.total += size as usize + 1;
        let start = start.min(self.file as u64) as usize;
        let end = start + size as usize;
        self.list.push(if end > self.file { 0..0 } else { start..end });
        self.total <= self.file
    }

    fn finish(mut self) -> Vec<Range<usize>> {
        let len = self.list.iter().rposition(|p| p.end > 0).map_or(0, |i| i + 1);
        self.list.truncate(len);
        self.list
    }
}

fn read_packets(bytes: &[u8], stbl: Range<usize>) -> Option<Vec<Range<usize>>> {
    let table = |kind| find(bytes, stbl.clone(), kind).map(|r| &bytes[r]);
    let mut sizes: Box<dyn Iterator<Item = u32>> = if let Some(stsz) = table(b"stsz") {
        let (fixed, count) = (word(stsz, 4)?, word(stsz, 8)? as usize);
        if fixed > 0 { Box::new(std::iter::repeat_n(fixed, count)) } else { Box::new((0..count).map_while(|i| word(stsz, 12 + 4 * i))) }
    } else {
        let stz2 = table(b"stz2")?;
        let (width, count) = (*stz2.get(7)?, word(stz2, 8)? as usize);
        Box::new((0..count).map_while(move |i| match width {
            4 => stz2.get(12 + i / 2).map(|&b| if i % 2 == 0 { b >> 4 } else { b & 15 } as u32),
            8 => stz2.get(12 + i).map(|&b| b as u32),
            16 => number(stz2, 12 + 2 * i, 2).map(|v| v as u32),
            _ => None,
        }))
    };
    let (chunks, wide) = match table(b"stco") {
        Some(t) => (t, 4),
        None => (table(b"co64")?, 8),
    };
    let stsc = table(b"stsc")?;
    let mut runs = stsc.get(8..)?.chunks_exact(12).map(|e| (word(e, 0).unwrap_or(0), word(e, 4).unwrap_or(0))).peekable();
    let mut per_chunk = 0;
    let mut packets = Packets::new(bytes.len());
    for i in 0..word(chunks, 4)? {
        while let Some(run) = runs.next_if(|r| r.0 <= i + 1) {
            per_chunk = run.1;
        }
        let Some(mut at) = number(chunks, 8 + i as usize * wide, wide) else { break };
        for _ in 0..per_chunk {
            let Some(size) = sizes.next() else { return Some(packets.finish()) };
            if !packets.add(at, size) {
                return Some(packets.finish());
            }
            at = at.saturating_add(size as u64);
        }
    }
    Some(packets.finish())
}

/// The packets of a fragmented file.
fn add_fragments(bytes: &[u8], moov: &Range<usize>, track: &mut Track) {
    let extends = find(bytes, moov.clone(), b"mvex")
        .and_then(|mvex| boxes(bytes, mvex).filter(|b| b.0 == *b"trex").map(|b| &bytes[b.1]).find(|t| word(t, 4) == Some(track.id)));
    let mut packets = Packets::new(bytes.len());
    let mut top = 0;
    for (kind, body) in boxes(bytes, 0..bytes.len()) {
        let start = std::mem::replace(&mut top, body.end);
        if kind != *b"moof" {
            continue;
        }
        for traf in boxes(bytes, body).filter(|b| b.0 == *b"traf").map(|b| b.1) {
            let Some(header) = find(bytes, traf.clone(), b"tfhd").map(|r| &bytes[r]) else { continue };
            if word(header, 4) != Some(track.id) {
                continue;
            }
            let flags = word(header, 0).unwrap_or(0);
            let offset =
                |flag: u32| 8 + [(1, 8), (2, 4), (8, 4), (16, 4)].iter().filter(|f| f.0 < flag && flags & f.0 > 0).map(|f| f.1).sum::<usize>();
            let base = if flags & 1 > 0 { number(header, offset(1), 8).unwrap_or(0) } else { start as u64 };
            let usual = if flags & 16 > 0 { word(header, offset(16)) } else { extends.and_then(|t| word(t, 16)) }.unwrap_or(0);
            let mut at = base;
            for run in boxes(bytes, traf).filter(|b| b.0 == *b"trun").map(|b| &bytes[b.1]) {
                let flags = word(run, 0).unwrap_or(0);
                let mut field = 8;
                if flags & 1 > 0 {
                    at = base.saturating_add_signed(word(run, 8).unwrap_or(0) as i32 as i64);
                    field += 4;
                }
                field += if flags & 4 > 0 { 4 } else { 0 };
                let stride = 4 * (flags >> 8 & 15).count_ones() as usize;
                let place = if flags & 0x100 > 0 { 4 } else { 0 };
                for i in 0..word(run, 4).unwrap_or(0) as usize {
                    let size = if flags & 0x200 > 0 { word(run, field + i * stride + place) } else { Some(usual) };
                    let Some(size) = size else { break };
                    if !packets.add(at, size) {
                        break;
                    }
                    at = at.saturating_add(size as u64);
                }
            }
        }
    }
    track.packets.extend(packets.finish());
}

/// Encoder delay and true length from iTunes' "iTunSMPB" note.
fn gapless(bytes: &[u8], moov: Range<usize>) -> Option<(usize, usize)> {
    let meta = path(bytes, moov, &[b"udta", b"meta"])?;
    let list = find(bytes, meta.start + 4..meta.end.max(meta.start + 4), b"ilst")?;
    boxes(bytes, list).filter(|b| b.0 == *b"----").find_map(|(_, item)| {
        let name = find(bytes, item.clone(), b"name")?;
        if !bytes[name].ends_with(b"iTunSMPB") {
            return None;
        }
        let data = std::str::from_utf8(bytes[find(bytes, item, b"data")?].get(8..)?).ok()?;
        let mut fields = data.split_ascii_whitespace().skip(1).map(|f| usize::from_str_radix(f, 16).ok());
        let (delay, _padding, len) = (fields.next()??, fields.next()??, fields.next()??);
        (len > 0).then_some((delay, len))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 150 stereo samples of the triangles below, as one Apple Lossless packet.
    const PACKET: &str = "2000100000012c040813080981f8c1ff80000013080981f8c1ff800001ff1f402504a0941282c05692a64ec9190f1ee37c638af13620c3585307e09c\
        077e9ee791d8731c06d9aa679926197c5c1645624f90e378ae1f856097e3c1c8da673096cac5025111dd196a9f311b4d65f2a9247a624a361e060400\
        0000000000000000000000000000000000000000000ff8107ff33f6d0211080800000000000000000000000000000000000007fc44c09d2749d274ba\
        2dcbb2a0b14bf2cc9722c9b12c6f19c5b10c3310be20d81e00f4dd0524950b9132162cc39862e5bb6ddb2eb5a96a19be75996538fe2f8adecfe77371\
        91d5da9ac34d0bc6a311485466150f090502101b04020000038e82040030883230800c44bfe019839f99125cd868830418403a11427fc083bfa7e1d0\
        82d03040000071d0408006110646100188932308000eb8420192151b80";

    fn triangles() -> [Vec<f32>; 2] {
        let left = (0..150).map(|i: i32| ((i * 37 % 4000 - 2000).abs() * 8 - 8000) as f32 / 32768.0).collect();
        let right = (0..150).map(|i: i32| (((i * 23 + 900) % 3000 - 1500).abs() * 6 - i % 7) as f32 / 32768.0).collect();
        [left, right]
    }

    fn pack(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        [&(body.len() as u32 + 8).to_be_bytes()[..], kind, &body].concat()
    }

    fn words(list: &[u32]) -> Vec<u8> {
        list.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    fn file(edit: Option<[u32; 2]>) -> Vec<u8> {
        let packet: Vec<u8> = (0..PACKET.len() / 2).map(|i| u8::from_str_radix(&PACKET[2 * i..2 * i + 2], 16).unwrap()).collect();
        let cookie = words(&[0, 4096, 0x0010_280a, 0x0e02_00ff, 0, 0, 44100]);
        let entry = pack(b"alac", &[&words(&[0, 1, 0, 0, 0x0002_0010, 0, 44100 << 16]), &pack(b"alac", &[&cookie])]);
        let tables = [
            pack(b"stsd", &[&words(&[0, 1]), &entry]),
            pack(b"stsz", &[&words(&[0, 0, 1, packet.len() as u32])]),
            pack(b"stsc", &[&words(&[0, 1, 1, 1, 1])]),
            pack(b"stco", &[&words(&[0, 1, 24])]),
        ];
        let media = [
            pack(b"mdhd", &[&words(&[0, 0, 0, 44100, 150, 0])]),
            pack(b"hdlr", &[&words(&[0, 0]), b"soun", &[0; 12]]),
            pack(b"minf", &[&pack(b"stbl", &[&tables.concat()])]),
        ];
        let edits = edit.map(|[len, start]| pack(b"edts", &[&pack(b"elst", &[&words(&[0, 1, len, start, 1 << 16])])])).unwrap_or_default();
        let movie = pack(b"mvhd", &[&words(&[0, 0, 0, 1000, 0])]);
        let track = pack(b"trak", &[&edits, &pack(b"mdia", &[&media.concat()])]);
        [pack(b"ftyp", &[b"M4A \0\0\0\0"]), pack(b"mdat", &[&packet]), pack(b"moov", &[&movie, &track])].concat()
    }

    #[test]
    fn reads_apple_lossless_exactly() {
        let (rate, audio) = decode(&file(None)).unwrap();
        assert!(rate == 44100 && audio == triangles());
    }

    #[test]
    fn honours_the_edit_list() {
        let (_, audio) = decode(&file(Some([2, 10]))).unwrap();
        assert!(audio == triangles().map(|c| c[10..98].to_vec()));
    }

    #[test]
    fn survives_damage() {
        let good = file(Some([2, 10]));
        for i in 0..good.len() {
            let _ = decode(&good[..i]);
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut bad = good.clone();
                bad[i] = value;
                if let Ok((_, audio)) = decode(&bad) {
                    assert!(audio.iter().all(|c| c.len() == audio[0].len() && c.iter().all(|x| x.is_finite())));
                }
            }
        }
    }
}
