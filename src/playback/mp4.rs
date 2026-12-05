use anyhow::{Result, bail};

#[derive(Clone, Debug)]
pub struct SidxEntry {
    pub start_secs: f64,
    pub byte_start: u64,
}

#[derive(Clone, Debug)]
pub struct MoovInfo {
    pub moov_end: usize,
    pub timescale: u32,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_secs: Option<f64>,
    pub priming_samples: u32,
    pub audio_specific_config: Vec<u8>,
    pub default_sample_duration: u32,
    pub default_sample_size: u32,
    pub is_fragmented: bool,
}

#[derive(Clone, Debug)]
pub struct FragmentSample {
    pub file_offset: u64,
    pub size: u32,
    pub pts_ticks: u64,
}

#[derive(Clone, Debug)]
pub struct MoofInfo {
    pub samples: Vec<FragmentSample>,
}

#[inline]
fn be_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

#[inline]
fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn be_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

#[inline]
fn be_i32(b: &[u8]) -> i32 {
    i32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn be_i64(b: &[u8]) -> i64 {
    i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// Returns `(header_len, total_box_len)` if enough bytes are buffered to determine the box boundary.
pub fn parse_box_header(buf: &[u8]) -> Option<(usize, usize)> {
    if buf.len() < 8 {
        return None;
    }
    let raw_sz = be_u32(&buf[0..4]) as usize;
    if raw_sz == 1 {
        if buf.len() < 16 {
            return None;
        }
        let ext = usize::try_from(be_u64(&buf[8..16])).ok()?;
        (ext >= 16).then_some((16, ext))
    } else if raw_sz == 0 {
        None
    } else if raw_sz >= 8 {
        Some((8, raw_sz))
    } else {
        None
    }
}

fn iter_boxes(buf: &[u8], start: usize, end: usize, mut cb: impl FnMut(&[u8; 4], usize, usize)) {
    let mut off = start;
    while off + 8 <= end {
        let Some((hdr, sz)) = parse_box_header(&buf[off..end]) else {
            break;
        };
        let Some(box_end) = off.checked_add(sz) else {
            break;
        };
        if box_end > end {
            break;
        }
        let typ: [u8; 4] = buf[off + 4..off + 8].try_into().unwrap();
        cb(&typ, off + hdr, box_end);
        off = box_end;
    }
}

fn parse_desc_len(buf: &[u8], pos: &mut usize) -> Option<usize> {
    let mut len = 0usize;
    for _ in 0..4 {
        let b = *buf.get(*pos)?;
        *pos += 1;
        len = (len << 7) | ((b & 0x7f) as usize);
        if b & 0x80 == 0 {
            return Some(len);
        }
    }
    Some(len)
}

fn parse_esds(payload: &[u8]) -> Option<Vec<u8>> {
    // FullBox: 4 bytes version+flags
    if payload.len() < 6 {
        return None;
    }
    let mut pos = 4usize;
    while pos < payload.len() {
        let tag = payload[pos];
        pos += 1;
        let len = parse_desc_len(payload, &mut pos)?;
        let end = pos.checked_add(len)?.min(payload.len());
        match tag {
            0x03 => {
                // ES_Descriptor: es_id(2) + flags(1)
                if pos + 3 > end {
                    return None;
                }
                let flags = payload[pos + 2];
                pos += 3;
                if flags & 0x80 != 0 {
                    pos += 2;
                }
                if flags & 0x40 != 0 {
                    let slen = *payload.get(pos)? as usize;
                    pos += 1 + slen;
                }
                if flags & 0x20 != 0 {
                    pos += 2;
                }
            }
            0x04 => {
                // DecoderConfigDescriptor: objectTypeIndication(1) + streamType(1) + bufSize(3) + maxBitrate(4) + avgBitrate(4) = 13 bytes
                if pos + 13 > end {
                    return None;
                }
                pos += 13;
            }
            0x05 => {
                // DecoderSpecificInfo (AudioSpecificConfig)
                return Some(payload[pos..end].to_vec());
            }
            _ => {
                pos = end;
            }
        }
    }
    None
}

pub fn try_parse_moov(buf: &[u8]) -> Result<Option<MoovInfo>> {
    profile_scope!("try_parse_moov");
    let mut off = 0usize;
    while off + 8 <= buf.len() {
        let Some((hdr, sz)) = parse_box_header(&buf[off..]) else {
            return Ok(None);
        };
        let Some(end) = off.checked_add(sz) else {
            return Ok(None);
        };
        if end > buf.len() {
            return Ok(None);
        }
        if &buf[off + 4..off + 8] == b"moov" {
            return Ok(Some(parse_moov_box(&buf[off + hdr..end], end)?));
        }
        off = end;
    }
    Ok(None)
}

fn parse_moov_box(moov: &[u8], moov_end: usize) -> Result<MoovInfo> {
    let mut mvhd_timescale = 0u32;
    let mut mvhd_duration = 0u64;
    let mut has_mvex = false;
    let mut default_sample_duration = 1024u32;
    let mut default_sample_size = 0u32;

    let mut chosen_timescale = 0u32;
    let mut chosen_duration = 0u64;
    let mut chosen_channels = 2u16;
    let mut chosen_sample_rate = 44100u32;
    let mut chosen_asc = Vec::new();
    let mut chosen_priming = 0u32;
    let mut stsz_count = 0u32;

    iter_boxes(moov, 0, moov.len(), |typ, s, e| {
        let b = &moov[s..e];
        match typ {
            b"mvhd" if b.len() >= 20 => {
                let ver = b[0];
                if ver == 0 && b.len() >= 20 {
                    mvhd_timescale = be_u32(&b[12..16]);
                    mvhd_duration = be_u32(&b[16..20]) as u64;
                } else if ver == 1 && b.len() >= 32 {
                    mvhd_timescale = be_u32(&b[20..24]);
                    mvhd_duration = be_u64(&b[24..32]);
                }
            }
            b"mvex" => {
                has_mvex = true;
                iter_boxes(b, 0, b.len(), |t2, s2, e2| {
                    let sub = &b[s2..e2];
                    if t2 == b"trex" && sub.len() >= 24 {
                        default_sample_duration = be_u32(&sub[12..16]);
                        default_sample_size = be_u32(&sub[16..20]);
                    }
                });
            }
            b"trak" => {
                let mut is_sound = false;
                let mut mdhd_ts = 0u32;
                let mut mdhd_dur = 0u64;
                let mut ch = 2u16;
                let mut sr = 44100u32;
                let mut asc = Vec::new();
                let mut priming = 0u32;
                let mut trk_stsz_count = 0u32;

                iter_boxes(b, 0, b.len(), |t2, s2, e2| {
                    let tb = &b[s2..e2];
                    if t2 == b"edts" {
                        iter_boxes(tb, 0, tb.len(), |t3, s3, e3| {
                            let el = &tb[s3..e3];
                            if t3 == b"elst" && el.len() >= 20 {
                                let ver = el[0];
                                let cnt = be_u32(&el[4..8]);
                                if cnt >= 1 {
                                    let media_time = if ver == 0 && el.len() >= 20 {
                                        be_i32(&el[12..16]) as i64
                                    } else if ver == 1 && el.len() >= 28 {
                                        be_i64(&el[16..24])
                                    } else {
                                        0
                                    };
                                    if media_time > 0 && media_time <= 8192 {
                                        priming = media_time as u32;
                                    }
                                }
                            }
                        });
                    } else if t2 == b"mdia" {
                        iter_boxes(tb, 0, tb.len(), |t3, s3, e3| {
                            let mb = &tb[s3..e3];
                            match t3 {
                                b"mdhd" if mb.len() >= 20 => {
                                    let ver = mb[0];
                                    if ver == 0 && mb.len() >= 20 {
                                        mdhd_ts = be_u32(&mb[12..16]);
                                        mdhd_dur = be_u32(&mb[16..20]) as u64;
                                    } else if ver == 1 && mb.len() >= 32 {
                                        mdhd_ts = be_u32(&mb[20..24]);
                                        mdhd_dur = be_u64(&mb[24..32]);
                                    }
                                }
                                b"hdlr" if mb.len() >= 12 => {
                                    if &mb[8..12] == b"soun" {
                                        is_sound = true;
                                    }
                                }
                                b"minf" => {
                                    iter_boxes(mb, 0, mb.len(), |t4, s4, e4| {
                                        if t4 == b"stbl" {
                                            let sb = &mb[s4..e4];
                                            iter_boxes(sb, 0, sb.len(), |t5, s5, e5| {
                                                let stb = &sb[s5..e5];
                                                if t5 == b"stsz" && stb.len() >= 12 {
                                                    trk_stsz_count = be_u32(&stb[8..12]);
                                                } else if t5 == b"stsd" && stb.len() >= 8 {
                                                    iter_boxes(stb, 8, stb.len(), |t6, s6, e6| {
                                                        if t6 == b"mp4a" {
                                                            let ab = &stb[s6..e6];
                                                            if ab.len() >= 28 {
                                                                ch = be_u16(&ab[16..18]);
                                                                sr = be_u16(&ab[24..26]) as u32;
                                                                iter_boxes(
                                                                    ab,
                                                                    28,
                                                                    ab.len(),
                                                                    |t7, s7, e7| {
                                                                        if t7 == b"esds"
                                                                            && let Some(parsed) =
                                                                                parse_esds(
                                                                                    &ab[s7..e7],
                                                                                )
                                                                        {
                                                                            asc = parsed;
                                                                        }
                                                                    },
                                                                );
                                                            }
                                                        }
                                                    });
                                                }
                                            });
                                        }
                                    });
                                }
                                _ => {}
                            }
                        });
                    }
                });

                if is_sound && !asc.is_empty() && chosen_asc.is_empty() {
                    chosen_timescale = mdhd_ts;
                    chosen_duration = mdhd_dur;
                    chosen_channels = ch.max(1);
                    chosen_sample_rate = sr.max(8000);
                    chosen_asc = asc;
                    chosen_priming = priming;
                    stsz_count = trk_stsz_count;
                }
            }
            _ => {}
        }
    });

    if chosen_asc.is_empty() {
        bail!("MP4 moov missing AAC audio track");
    }
    let timescale = if chosen_timescale > 0 {
        chosen_timescale
    } else if mvhd_timescale > 0 {
        mvhd_timescale
    } else {
        chosen_sample_rate
    };
    let duration_secs = if chosen_duration > 0 && chosen_timescale > 0 {
        Some(chosen_duration as f64 / chosen_timescale as f64)
    } else if mvhd_duration > 0 && mvhd_timescale > 0 {
        Some(mvhd_duration as f64 / mvhd_timescale as f64)
    } else {
        None
    };

    Ok(MoovInfo {
        moov_end,
        timescale,
        sample_rate: chosen_sample_rate,
        channels: chosen_channels,
        duration_secs,
        priming_samples: chosen_priming,
        audio_specific_config: chosen_asc,
        default_sample_duration,
        default_sample_size,
        is_fragmented: has_mvex || stsz_count == 0,
    })
}

pub fn parse_sidx(box_payload: &[u8], sidx_end_offset: u64) -> Option<(Vec<SidxEntry>, f64)> {
    profile_scope!("parse_sidx");
    if box_payload.len() < 24 {
        return None;
    }
    let ver = box_payload[0];
    let timescale = be_u32(&box_payload[8..12]);
    if timescale == 0 {
        return None;
    }
    let (earliest, first_offset, mut pos) = if ver == 0 {
        if box_payload.len() < 24 {
            return None;
        }
        (
            be_u32(&box_payload[12..16]) as u64,
            be_u32(&box_payload[16..20]) as u64,
            20usize,
        )
    } else {
        if box_payload.len() < 32 {
            return None;
        }
        (
            be_u64(&box_payload[12..20]),
            be_u64(&box_payload[20..28]),
            28usize,
        )
    };
    if pos + 4 > box_payload.len() {
        return None;
    }
    let ref_count = be_u16(&box_payload[pos + 2..pos + 4]) as usize;
    pos += 4;

    let mut entries = Vec::with_capacity(ref_count);
    let mut byte_cursor = sidx_end_offset + first_offset;
    let mut time_ticks = earliest;
    for _ in 0..ref_count {
        if pos + 12 > box_payload.len() {
            break;
        }
        let ref_sz = be_u32(&box_payload[pos..pos + 4]);
        let sz = (ref_sz & 0x7fff_ffff) as u64;
        let dur = be_u32(&box_payload[pos + 4..pos + 8]) as u64;
        pos += 12;
        if sz == 0 {
            continue;
        }
        let start_secs = time_ticks as f64 / timescale as f64;
        entries.push(SidxEntry {
            start_secs,
            byte_start: byte_cursor,
        });
        byte_cursor += sz;
        time_ticks += dur;
    }
    let total_secs = time_ticks as f64 / timescale as f64;
    Some((entries, total_secs))
}

pub fn parse_moof_and_mdat(
    moof_payload: &[u8],
    moof_file_offset: u64,
    moof_end_offset: u64,
    default_dur: u32,
    default_size: u32,
) -> Result<MoofInfo> {
    profile_scope!("parse_moof_and_mdat");
    let mut samples = Vec::new();
    let mut found_traf = false;

    iter_boxes(moof_payload, 0, moof_payload.len(), |typ, s, e| {
        if typ == b"traf" && !found_traf {
            found_traf = true;
            let traf = &moof_payload[s..e];
            let mut base_data_offset = moof_file_offset;
            let mut tf_def_dur = default_dur;
            let mut tf_def_size = default_size;
            let mut base_decode_time = 0u64;

            iter_boxes(traf, 0, traf.len(), |t2, s2, e2| {
                let tb = &traf[s2..e2];
                match t2 {
                    b"tfhd" if tb.len() >= 8 => {
                        let flags = be_u32(&[0, tb[1], tb[2], tb[3]]);
                        let mut p = 8usize;
                        if flags & 0x000001 != 0 && p + 8 <= tb.len() {
                            base_data_offset = be_u64(&tb[p..p + 8]);
                            p += 8;
                        } else if flags & 0x020000 != 0 {
                            base_data_offset = moof_file_offset;
                        }
                        if flags & 0x000002 != 0 {
                            p += 4;
                        }
                        if flags & 0x000008 != 0 && p + 4 <= tb.len() {
                            tf_def_dur = be_u32(&tb[p..p + 4]);
                            p += 4;
                        }
                        if flags & 0x000010 != 0 && p + 4 <= tb.len() {
                            tf_def_size = be_u32(&tb[p..p + 4]);
                        }
                    }
                    b"tfdt" if tb.len() >= 8 => {
                        let ver = tb[0];
                        if ver == 0 && tb.len() >= 8 {
                            base_decode_time = be_u32(&tb[4..8]) as u64;
                        } else if ver == 1 && tb.len() >= 12 {
                            base_decode_time = be_u64(&tb[4..12]);
                        }
                    }
                    b"trun" if tb.len() >= 8 => {
                        let flags = be_u32(&[0, tb[1], tb[2], tb[3]]);
                        let count = be_u32(&tb[4..8]) as usize;
                        let mut p = 8usize;
                        let data_offset = if flags & 0x000001 != 0 && p + 4 <= tb.len() {
                            let d = be_i32(&tb[p..p + 4]) as i64;
                            p += 4;
                            d
                        } else {
                            (moof_end_offset - base_data_offset) as i64 + 8
                        };
                        if flags & 0x000004 != 0 {
                            p += 4;
                        }
                        let mut file_off = (base_data_offset as i64 + data_offset).max(0) as u64;
                        let mut pts = base_decode_time;
                        samples.reserve(count);
                        for _ in 0..count {
                            let dur = if flags & 0x000100 != 0 {
                                if p + 4 > tb.len() {
                                    break;
                                }
                                let v = be_u32(&tb[p..p + 4]);
                                p += 4;
                                v
                            } else {
                                tf_def_dur
                            };
                            let sz = if flags & 0x000200 != 0 {
                                if p + 4 > tb.len() {
                                    break;
                                }
                                let v = be_u32(&tb[p..p + 4]);
                                p += 4;
                                v
                            } else {
                                tf_def_size
                            };
                            if flags & 0x000400 != 0 {
                                p += 4;
                            }
                            if flags & 0x000800 != 0 {
                                p += 4;
                            }
                            if sz > 0 {
                                samples.push(FragmentSample {
                                    file_offset: file_off,
                                    size: sz,
                                    pts_ticks: pts,
                                });
                                file_off += sz as u64;
                            }
                            pts += dur as u64;
                        }
                    }
                    _ => {}
                }
            });
        }
    });

    Ok(MoofInfo { samples })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mkbox(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let len = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(len as usize);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn parses_synthetic_fragmented_mp4_moov_sidx_moof() {
        let ftyp = mkbox(b"ftyp", b"dash\0\0\0\0iso6mp41");

        // Build esds with AudioSpecificConfig [0x12, 0x10]
        let esds_payload = [
            0, 0, 0, 0, // version/flags
            0x03, 0x1b, 0x00, 0x01, 0x00, 0x04, 0x13, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0x05, 0x02, 0x12, 0x10, 0x06, 0x01, 0x02,
        ];
        let esds = mkbox(b"esds", &esds_payload);
        let mut mp4a_payload = vec![0u8; 28];
        mp4a_payload[16..18].copy_from_slice(&2u16.to_be_bytes());
        mp4a_payload[24..26].copy_from_slice(&44100u16.to_be_bytes());
        mp4a_payload.extend_from_slice(&esds);
        let mp4a = mkbox(b"mp4a", &mp4a_payload);

        let mut stsd_payload = vec![0u8; 8];
        stsd_payload[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsd_payload.extend_from_slice(&mp4a);
        let stsd = mkbox(b"stsd", &stsd_payload);
        let stsz = mkbox(b"stsz", &[0u8; 12]);
        let stbl = mkbox(b"stbl", &[stsd, stsz].concat());
        let minf = mkbox(b"minf", &stbl);
        let mut mdhd_payload = vec![0u8; 24];
        mdhd_payload[12..16].copy_from_slice(&44100u32.to_be_bytes());
        mdhd_payload[16..20].copy_from_slice(&(44100u32 * 10).to_be_bytes());
        let mdhd = mkbox(b"mdhd", &mdhd_payload);
        let mut hdlr_payload = vec![0u8; 16];
        hdlr_payload[8..12].copy_from_slice(b"soun");
        let hdlr = mkbox(b"hdlr", &hdlr_payload);
        let mdia = mkbox(b"mdia", &[mdhd, hdlr, minf].concat());
        let trak = mkbox(b"trak", &mdia);
        let mut trex_payload = vec![0u8; 24];
        trex_payload[12..16].copy_from_slice(&1024u32.to_be_bytes());
        let mvex = mkbox(b"mvex", &mkbox(b"trex", &trex_payload));
        let moov = mkbox(b"moov", &[mvex, trak].concat());

        let mut stream = Vec::new();
        stream.extend_from_slice(&ftyp);
        stream.extend_from_slice(&moov);

        let moov_info = try_parse_moov(&stream).unwrap().expect("moov parsed");
        assert_eq!(moov_info.sample_rate, 44100);
        assert_eq!(moov_info.channels, 2);
        assert_eq!(moov_info.audio_specific_config, vec![0x12, 0x10]);
        assert!(moov_info.is_fragmented);
        assert!((moov_info.duration_secs.unwrap() - 10.0).abs() < 0.01);

        // sidx (1 segment)
        let mut sidx_payload = vec![0u8; 24 + 12];
        sidx_payload[8..12].copy_from_slice(&44100u32.to_be_bytes());
        sidx_payload[22..24].copy_from_slice(&1u16.to_be_bytes());
        sidx_payload[24..28].copy_from_slice(&500u32.to_be_bytes());
        sidx_payload[28..32].copy_from_slice(&220500u32.to_be_bytes());
        let sidx_box = mkbox(b"sidx", &sidx_payload);
        let sidx_end = (stream.len() + sidx_box.len()) as u64;
        let (entries, total) = parse_sidx(&sidx_box[8..], sidx_end).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].byte_start, sidx_end);
        assert!((total - 5.0).abs() < 0.01);

        // moof with 2 samples in trun
        let mut tfhd_p = vec![0u8; 12];
        tfhd_p[1..4].copy_from_slice(&[0x02, 0x00, 0x08]); // default_base_is_moof + default_sample_duration
        tfhd_p[8..12].copy_from_slice(&1024u32.to_be_bytes());
        let tfhd = mkbox(b"tfhd", &tfhd_p);
        let tfdt = mkbox(b"tfdt", &[0u8; 8]);
        let mut trun_p = vec![0u8; 12 + 8];
        trun_p[1..4].copy_from_slice(&[0x00, 0x02, 0x01]); // data_offset + sample_size
        trun_p[4..8].copy_from_slice(&2u32.to_be_bytes());
        trun_p[8..12].copy_from_slice(&64i32.to_be_bytes()); // data_offset relative to moof
        trun_p[12..16].copy_from_slice(&120u32.to_be_bytes());
        trun_p[16..20].copy_from_slice(&150u32.to_be_bytes());
        let trun = mkbox(b"trun", &trun_p);
        let traf = mkbox(b"traf", &[tfhd, tfdt, trun].concat());
        let moof = mkbox(b"moof", &traf);
        let moof_info =
            parse_moof_and_mdat(&moof[8..], 1000, 1000 + moof.len() as u64, 1024, 0).unwrap();
        assert_eq!(moof_info.samples.len(), 2);
        assert_eq!(moof_info.samples[0].file_offset, 1064);
        assert_eq!(moof_info.samples[0].size, 120);
        assert_eq!(moof_info.samples[1].file_offset, 1184);
        assert_eq!(moof_info.samples[1].size, 150);
    }
}
