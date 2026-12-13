use super::indexed::Sample;
use ffmpeg_next::{codec, ffi, format, packet::Ref, Error, Packet};
use std::ptr::{self, NonNull};

struct Parser(NonNull<ffi::AVCodecParserContext>);

impl Drop for Parser {
    fn drop(&mut self) {
        // Owns the context returned by av_parser_init.
        unsafe { ffi::av_parser_close(self.0.as_ptr()) }
    }
}

impl Parser {
    fn new(id: codec::Id) -> Option<Self> {
        // The demuxer supplies complete packets, including length-prefixed
        // H.264/HEVC. We inspect their headers without reconstructing pixels.
        unsafe {
            let mut parser = NonNull::new(ffi::av_parser_init(id.into()))?;
            parser.as_mut().flags |= ffi::PARSER_FLAG_COMPLETE_FRAMES;
            Some(Self(parser))
        }
    }

    fn inspect(&mut self, context: &mut codec::Context, packet: &Packet) -> Option<i64> {
        let pts = packet.pts()?;
        let mut output = ptr::null_mut();
        let mut size = 0;
        // A demuxed AVPacket has FFmpeg's required trailing padding. The
        // parser output is borrowed, and is never retained past this call.
        unsafe {
            let p = &*packet.as_ptr();
            if p.flags & (ffi::AV_PKT_FLAG_DISCARD | ffi::AV_PKT_FLAG_CORRUPT) != 0 || p.size <= 0 {
                return None;
            }
            let used = ffi::av_parser_parse2(
                self.0.as_ptr(),
                context.as_mut_ptr(),
                &mut output,
                &mut size,
                p.data,
                p.size,
                p.pts,
                p.dts,
                p.pos,
            );
            let info = self.0.as_ref();
            use ffi::AVPictureStructure::*;
            if used != p.size
                || size == 0
                || info.pict_type == 0
                || matches!(
                    info.picture_structure,
                    AV_PICTURE_STRUCTURE_TOP_FIELD | AV_PICTURE_STRUCTURE_BOTTOM_FIELD
                )
                || (packet.is_key() && info.key_frame == 0)
            {
                return None;
            }
        }
        Some(pts)
    }
}

pub(super) fn timestamps(input: &mut format::context::Input, index: usize) -> Option<Vec<Sample>> {
    let params = input.stream(index)?.parameters();
    let mut parser = Parser::new(params.id())?;
    let mut context = codec::Context::from_parameters(params).ok()?;
    let mut times = Vec::new();
    loop {
        let mut packet = Packet::empty();
        match packet.read(input) {
            Ok(()) if packet.stream() != index => continue,
            Ok(()) => {
                if times.is_empty() && !packet.is_key() {
                    return None;
                }
                times.push(Sample {
                    pts: parser.inspect(&mut context, &packet)?,
                    key: packet.is_key(),
                });
            }
            Err(Error::Eof) => return Some(times),
            Err(_) => return None,
        }
    }
}
