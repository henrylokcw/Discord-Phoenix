//! Pure-Rust ISO-BMFF (`.mp4`) muxer for H.264 Annex-B video streams.
//!
//! Produces standard faststart (`ftyp` + `moov` + `mdat`) MP4 files playable
//! in Windows Media Player, VLC, browsers, QuickTime, and Discord itself.

/// One encoded H.264 video sample in Annex-B format (`00 00 01` / `00 00 00 01`).
pub struct Mp4Sample<'a> {
    pub annex_b: &'a [u8],
    /// Duration of this frame in 90 kHz clock ticks (e.g. 1500 for 60 fps, 3000 for 30 fps).
    pub duration_90k: u32,
    pub keyframe: bool,
}

/// Split an H.264 Annex-B byte stream into raw NAL units (without start codes).
pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let len = data.len();
    let mut i = 0;
    let mut nal_start: Option<usize> = None;

    while i < len {
        let sc_len = if i + 3 < len && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
            4
        } else if i + 2 < len && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            3
        } else {
            0
        };

        if sc_len > 0 {
            if let Some(start) = nal_start {
                if start < i {
                    nals.push(&data[start..i]);
                }
            }
            i += sc_len;
            nal_start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(start) = nal_start {
        if start < len {
            nals.push(&data[start..len]);
        }
    }
    nals
}

/// Mux a sequence of H.264 Annex-B samples into a self-contained faststart MP4.
pub fn mux_h264(width: u32, height: u32, samples: &[Mp4Sample<'_>]) -> Result<Vec<u8>, &'static str> {
    if width < 2 || height < 2 || samples.is_empty() {
        return Err("No video frames available to save");
    }

    // Start on the first keyframe so playback begins cleanly without corruption.
    let first_key = samples.iter().position(|s| s.keyframe).unwrap_or(0);
    let slice = &samples[first_key..];
    if slice.is_empty() {
        return Err("No keyframe available in clip buffer");
    }

    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut mdat_payload = Vec::new();
    let mut sample_sizes: Vec<u32> = Vec::with_capacity(slice.len());
    let mut sample_durations: Vec<u32> = Vec::with_capacity(slice.len());
    let mut sync_samples: Vec<u32> = Vec::new();

    for (idx, sample) in slice.iter().enumerate() {
        let nals = split_annex_b(sample.annex_b);
        let start_offset = mdat_payload.len();
        let mut is_idr = sample.keyframe;

        for nal in nals {
            if nal.is_empty() {
                continue;
            }
            let nal_type = nal[0] & 0x1f;
            match nal_type {
                7 => {
                    if sps.is_none() {
                        sps = Some(nal.to_vec());
                    }
                    continue;
                }
                8 => {
                    if pps.is_none() {
                        pps = Some(nal.to_vec());
                    }
                    continue;
                }
                9 => continue, // Access unit delimiter
                5 => is_idr = true,
                _ => {}
            }
            let nal_len = u32::try_from(nal.len()).map_err(|_| "NAL unit too large")?;
            mdat_payload.extend_from_slice(&nal_len.to_be_bytes());
            mdat_payload.extend_from_slice(nal);
        }

        let written = mdat_payload.len() - start_offset;
        if written == 0 {
            continue;
        }
        let sample_size = u32::try_from(written).map_err(|_| "Frame too large")?;
        sample_sizes.push(sample_size);
        sample_durations.push(sample.duration_90k.max(1));
        if is_idr || idx == 0 {
            sync_samples.push(sample_sizes.len() as u32);
        }
    }

    let sps = sps.ok_or("Missing H.264 SPS header in clip buffer")?;
    let pps = pps.ok_or("Missing H.264 PPS header in clip buffer")?;
    if sps.len() < 4 || sample_sizes.is_empty() {
        return Err("Incomplete H.264 stream for MP4");
    }

    let total_duration: u64 = sample_durations.iter().map(|&d| u64::from(d)).sum();
    let total_duration_u32 = u32::try_from(total_duration).unwrap_or(u32::MAX);

    let ftyp = build_ftyp();
    // Two-pass moov build: compute exact mdat payload offset, then patch stco.
    let placeholder_moov = build_moov(
        width,
        height,
        total_duration_u32,
        &sps,
        &pps,
        &sample_durations,
        &sync_samples,
        &sample_sizes,
        0,
    );
    let mdat_data_offset = u32::try_from(ftyp.len() + placeholder_moov.len() + 8)
        .map_err(|_| "Clip exceeds 4 GiB MP4 limit")?;
    let moov = build_moov(
        width,
        height,
        total_duration_u32,
        &sps,
        &pps,
        &sample_durations,
        &sync_samples,
        &sample_sizes,
        mdat_data_offset,
    );
    let mdat_total = u32::try_from(8 + mdat_payload.len())
        .map_err(|_| "Clip exceeds 4 GiB MP4 limit")?;

    let mut out = Vec::with_capacity(ftyp.len() + moov.len() + 8 + mdat_payload.len());
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    out.extend_from_slice(&mdat_total.to_be_bytes());
    out.extend_from_slice(b"mdat");
    out.extend_from_slice(&mdat_payload);
    Ok(out)
}

fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(8 + payload.len());
    let size = (8 + payload.len()) as u32;
    b.extend_from_slice(&size.to_be_bytes());
    b.extend_from_slice(kind);
    b.extend_from_slice(payload);
    b
}

fn full_box(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + payload.len());
    p.push(version);
    p.push(((flags >> 16) & 0xff) as u8);
    p.push(((flags >> 8) & 0xff) as u8);
    p.push((flags & 0xff) as u8);
    p.extend_from_slice(payload);
    box_bytes(kind, &p)
}

fn build_ftyp() -> Vec<u8> {
    let mut p = Vec::with_capacity(24);
    p.extend_from_slice(b"isom");
    p.extend_from_slice(&512u32.to_be_bytes());
    p.extend_from_slice(b"isom");
    p.extend_from_slice(b"iso2");
    p.extend_from_slice(b"avc1");
    p.extend_from_slice(b"mp41");
    box_bytes(b"ftyp", &p)
}

#[allow(clippy::too_many_arguments)]
fn build_moov(
    width: u32,
    height: u32,
    duration: u32,
    sps: &[u8],
    pps: &[u8],
    durations: &[u32],
    sync_samples: &[u32],
    sizes: &[u32],
    mdat_offset: u32,
) -> Vec<u8> {
    let mut moov = Vec::new();
    moov.extend_from_slice(&build_mvhd(duration));
    moov.extend_from_slice(&build_trak(
        width,
        height,
        duration,
        sps,
        pps,
        durations,
        sync_samples,
        sizes,
        mdat_offset,
    ));
    box_bytes(b"moov", &moov)
}

fn build_mvhd(duration: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(96);
    p.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    p.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    p.extend_from_slice(&90_000u32.to_be_bytes()); // timescale
    p.extend_from_slice(&duration.to_be_bytes()); // duration
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    p.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    p.extend_from_slice(&[0u8; 10]); // reserved
    // Identity matrix (9 x u32)
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    p.extend_from_slice(&[0u8; 24]); // pre_defined
    p.extend_from_slice(&2u32.to_be_bytes()); // next_track_ID
    full_box(b"mvhd", 0, 0, &p)
}

#[allow(clippy::too_many_arguments)]
fn build_trak(
    width: u32,
    height: u32,
    duration: u32,
    sps: &[u8],
    pps: &[u8],
    durations: &[u32],
    sync_samples: &[u32],
    sizes: &[u32],
    mdat_offset: u32,
) -> Vec<u8> {
    let mut trak = Vec::new();
    trak.extend_from_slice(&build_tkhd(width, height, duration));
    trak.extend_from_slice(&build_mdia(
        width,
        height,
        duration,
        sps,
        pps,
        durations,
        sync_samples,
        sizes,
        mdat_offset,
    ));
    box_bytes(b"trak", &trak)
}

fn build_tkhd(width: u32, height: u32, duration: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(80);
    p.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    p.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    p.extend_from_slice(&1u32.to_be_bytes()); // track_ID
    p.extend_from_slice(&0u32.to_be_bytes()); // reserved
    p.extend_from_slice(&duration.to_be_bytes()); // duration
    p.extend_from_slice(&[0u8; 8]); // reserved
    p.extend_from_slice(&0u16.to_be_bytes()); // layer
    p.extend_from_slice(&0u16.to_be_bytes()); // alternate_group
    p.extend_from_slice(&0u16.to_be_bytes()); // volume (0 for video)
    p.extend_from_slice(&0u16.to_be_bytes()); // reserved
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    p.extend_from_slice(&(width << 16).to_be_bytes());
    p.extend_from_slice(&(height << 16).to_be_bytes());
    // flags: 1 (track_enabled) | 2 (track_in_movie)
    full_box(b"tkhd", 0, 0x03, &p)
}

#[allow(clippy::too_many_arguments)]
fn build_mdia(
    width: u32,
    height: u32,
    duration: u32,
    sps: &[u8],
    pps: &[u8],
    durations: &[u32],
    sync_samples: &[u32],
    sizes: &[u32],
    mdat_offset: u32,
) -> Vec<u8> {
    let mut mdia = Vec::new();
    // mdhd
    let mut mdhd = Vec::with_capacity(20);
    mdhd.extend_from_slice(&0u32.to_be_bytes());
    mdhd.extend_from_slice(&0u32.to_be_bytes());
    mdhd.extend_from_slice(&90_000u32.to_be_bytes());
    mdhd.extend_from_slice(&duration.to_be_bytes());
    mdhd.extend_from_slice(&0x55c4u16.to_be_bytes()); // undetermined language
    mdhd.extend_from_slice(&0u16.to_be_bytes());
    mdia.extend_from_slice(&full_box(b"mdhd", 0, 0, &mdhd));

    // hdlr
    let mut hdlr = Vec::with_capacity(33);
    hdlr.extend_from_slice(&0u32.to_be_bytes());
    hdlr.extend_from_slice(b"vide");
    hdlr.extend_from_slice(&[0u8; 12]);
    hdlr.extend_from_slice(b"VideoHandler\0");
    mdia.extend_from_slice(&full_box(b"hdlr", 0, 0, &hdlr));

    // minf
    let mut minf = Vec::new();
    minf.extend_from_slice(&full_box(b"vmhd", 0, 1, &[0u8; 8]));

    let url = full_box(b"url ", 0, 1, &[]);
    let mut dref = Vec::with_capacity(4 + url.len());
    dref.extend_from_slice(&1u32.to_be_bytes());
    dref.extend_from_slice(&url);
    minf.extend_from_slice(&box_bytes(b"dinf", &full_box(b"dref", 0, 0, &dref)));

    minf.extend_from_slice(&build_stbl(
        width,
        height,
        sps,
        pps,
        durations,
        sync_samples,
        sizes,
        mdat_offset,
    ));
    mdia.extend_from_slice(&box_bytes(b"minf", &minf));
    box_bytes(b"mdia", &mdia)
}

#[allow(clippy::too_many_arguments)]
fn build_stbl(
    width: u32,
    height: u32,
    sps: &[u8],
    pps: &[u8],
    durations: &[u32],
    sync_samples: &[u32],
    sizes: &[u32],
    mdat_offset: u32,
) -> Vec<u8> {
    let mut stbl = Vec::new();

    // stsd -> avc1 -> avcC
    let mut avcc = Vec::with_capacity(11 + sps.len() + pps.len());
    avcc.push(1); // configurationVersion
    avcc.push(sps[1]); // AVCProfileIndication
    avcc.push(sps[2]); // profile_compatibility
    avcc.push(sps[3]); // AVCLevelIndication
    avcc.push(0xff); // 4-byte NAL length prefix (lengthSizeMinusOne = 3)
    avcc.push(0xe1); // 1 SPS
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(sps);
    avcc.push(1); // 1 PPS
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(pps);
    let avcc_box = box_bytes(b"avcC", &avcc);

    let mut avc1 = Vec::with_capacity(78 + avcc_box.len());
    avc1.extend_from_slice(&[0u8; 6]); // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    avc1.extend_from_slice(&[0u8; 16]); // pre_defined + reserved
    avc1.extend_from_slice(&(width as u16).to_be_bytes());
    avc1.extend_from_slice(&(height as u16).to_be_bytes());
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horizresolution 72 dpi
    avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vertresolution 72 dpi
    avc1.extend_from_slice(&0u32.to_be_bytes()); // reserved
    avc1.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    avc1.extend_from_slice(&[0u8; 32]); // compressorname
    avc1.extend_from_slice(&0x0018u16.to_be_bytes()); // depth 24
    avc1.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined
    avc1.extend_from_slice(&avcc_box);
    let avc1_box = box_bytes(b"avc1", &avc1);

    let mut stsd = Vec::with_capacity(4 + avc1_box.len());
    stsd.extend_from_slice(&1u32.to_be_bytes());
    stsd.extend_from_slice(&avc1_box);
    stbl.extend_from_slice(&full_box(b"stsd", 0, 0, &stsd));

    // stts (run-length encoded sample durations)
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &d in durations {
        if let Some(last) = runs.last_mut() {
            if last.1 == d {
                last.0 += 1;
                continue;
            }
        }
        runs.push((1, d));
    }
    let mut stts = Vec::with_capacity(4 + runs.len() * 8);
    stts.extend_from_slice(&(runs.len() as u32).to_be_bytes());
    for (count, delta) in runs {
        stts.extend_from_slice(&count.to_be_bytes());
        stts.extend_from_slice(&delta.to_be_bytes());
    }
    stbl.extend_from_slice(&full_box(b"stts", 0, 0, &stts));

    // stss (keyframe sample numbers, 1-based)
    if !sync_samples.is_empty() {
        let mut stss = Vec::with_capacity(4 + sync_samples.len() * 4);
        stss.extend_from_slice(&(sync_samples.len() as u32).to_be_bytes());
        for &idx in sync_samples {
            stss.extend_from_slice(&idx.to_be_bytes());
        }
        stbl.extend_from_slice(&full_box(b"stss", 0, 0, &stss));
    }

    // stsc: 1 chunk holding all samples
    let mut stsc = Vec::with_capacity(16);
    stsc.extend_from_slice(&1u32.to_be_bytes());
    stsc.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
    stsc.extend_from_slice(&(sizes.len() as u32).to_be_bytes()); // samples_per_chunk
    stsc.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    stbl.extend_from_slice(&full_box(b"stsc", 0, 0, &stsc));

    // stsz
    let mut stsz = Vec::with_capacity(8 + sizes.len() * 4);
    stsz.extend_from_slice(&0u32.to_be_bytes()); // variable sample_size
    stsz.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
    for &sz in sizes {
        stsz.extend_from_slice(&sz.to_be_bytes());
    }
    stbl.extend_from_slice(&full_box(b"stsz", 0, 0, &stsz));

    // stco: single chunk offset pointing straight to mdat payload
    let mut stco = Vec::with_capacity(8);
    stco.extend_from_slice(&1u32.to_be_bytes());
    stco.extend_from_slice(&mdat_offset.to_be_bytes());
    stbl.extend_from_slice(&full_box(b"stco", 0, 0, &stco));

    box_bytes(b"stbl", &stbl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muxes_annex_b_to_valid_faststart_mp4() {
        let mut key = Vec::new();
        key.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0xaa]); // SPS
        key.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80]); // PPS
        key.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21]); // IDR
        let pframe = [0, 0, 1, 0x41, 0x9a, 0x22, 0x33];

        let samples = [
            Mp4Sample { annex_b: &key, duration_90k: 1500, keyframe: true },
            Mp4Sample { annex_b: &pframe, duration_90k: 1500, keyframe: false },
        ];
        let mp4 = mux_h264(1920, 1080, &samples).unwrap();
        assert_eq!(&mp4[4..8], b"ftyp");
        let mdat_pos = mp4.windows(4).position(|w| w == b"mdat").unwrap();
        let stco_pos = mp4.windows(4).position(|w| w == b"stco").unwrap();
        // stco layout: "stco"(4) + ver/flags(4) + count(4) + offset(4)
        let offset = u32::from_be_bytes(mp4[stco_pos + 12..stco_pos + 16].try_into().unwrap()) as usize;
        assert_eq!(offset, mdat_pos + 4);
        // First AVCC NAL length in mdat should be 4 bytes (the IDR slice)
        let first_nal_len = u32::from_be_bytes(mp4[offset..offset + 4].try_into().unwrap());
        assert_eq!(first_nal_len, 4);
        assert_eq!(mp4[offset + 4], 0x65);
    }
}
