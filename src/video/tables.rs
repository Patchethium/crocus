//! Read just the movie metadata. Skipping mdat by seeking matters when moov
//! follows several gigabytes of compressed video.
use super::indexed::Sample;
use ffmpeg_next::{format::stream::Stream, Rational};
use mp4parse::{MediaContext, TimeOffsetVersion, TrackType};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

fn movie(path: &Path) -> Option<MediaContext> {
    let mut file = File::open(path).ok()?;
    let end = file.metadata().ok()?.len();
    let mut pos = 0u64;
    while pos < end {
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut header = [0; 8];
        file.read_exact(&mut header).ok()?;
        let size = match u32::from_be_bytes(header[..4].try_into().ok()?) {
            0 => end - pos,
            1 => {
                let mut extended = [0; 8];
                file.read_exact(&mut extended).ok()?;
                u64::from_be_bytes(extended)
            }
            n => u64::from(n),
        };
        if size < file.stream_position().ok()? - pos || size > end - pos {
            return None;
        }
        if &header[4..] == b"moov" {
            file.seek(SeekFrom::Start(pos)).ok()?;
            return mp4parse::read_mp4(&mut BufReader::new(file.take(size))).ok();
        }
        pos += size;
    }
    None
}

pub(super) fn timestamps(path: &Path, stream: &Stream<'_>) -> Option<Vec<Sample>> {
    let movie = movie(path)?;
    if movie.mvex.is_some() {
        return None;
    } // fragmented MP4
    let id = u32::try_from(stream.id()).ok()?;
    let track = movie
        .tracks
        .iter()
        .find(|t| t.track_id == Some(id) && t.track_type == TrackType::Video)?;
    let scale = i32::try_from(track.timescale?.0).ok()?;
    let count = usize::try_from(stream.frames()).ok()?;
    if count == 0 || stream.time_base() != Rational(1, scale) || track.looped == Some(true) {
        return None;
    }
    let sizes = track.stsz.as_ref()?;
    if sizes.sample_size == 0 && sizes.sample_sizes.len() != count {
        return None;
    }
    if let Some(sync) = &track.stss {
        if sync.samples.first() != Some(&1) {
            return None;
        }
    }
    // FFmpeg's MOV demuxer handles sample offsets and sync-sample seeking.
    // Reconstruct presentation timestamps in that same stream's time base.
    let mut pts = Vec::new();
    let mut dts = 0i64;
    for run in track.stts.as_ref()?.samples.iter() {
        if run.sample_count as usize > count - pts.len() {
            return None;
        }
        for _ in 0..run.sample_count {
            pts.push(Sample {
                pts: dts,
                key: track.stss.is_none(),
            });
            dts = dts.checked_add(run.sample_delta.into())?;
        }
    }
    if pts.len() != count {
        return None;
    }
    if let Some(ctts) = &track.ctts {
        let mut remaining = pts.as_mut_slice();
        for run in ctts.samples.iter() {
            let delta = match run.time_offset {
                TimeOffsetVersion::Version0(t) => i64::from(t),
                TimeOffsetVersion::Version1(t) => i64::from(t),
            };
            let (samples, rest) = remaining.split_at_mut_checked(run.sample_count as usize)?;
            for sample in samples {
                sample.pts = sample.pts.checked_add(delta)?;
            }
            remaining = rest;
        }
        if !remaining.is_empty() {
            return None;
        }
    }
    if let Some(sync) = &track.stss {
        for &n in sync.samples.iter() {
            pts.get_mut(n.checked_sub(1)? as usize)?.key = true;
        }
    }
    // Accept a simple start offset, but leave trimmed tracks to the demuxer.
    let first = pts.iter().map(|s| s.pts).min()?;
    if let Some(media_time) = track.media_time {
        if i64::try_from(media_time.0).ok()? != first {
            return None;
        }
    }
    let shift = stream.start_time().checked_sub(first)?;
    for time in &mut pts {
        time.pts = time.pts.checked_add(shift)?;
    }
    Some(pts)
}
