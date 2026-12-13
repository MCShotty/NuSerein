//! Bounded inspection of outgoing encoder access units, before DAVE sees their bytes.
use model::voice_settings::VideoCodec;
use std::borrow::Cow;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_UNITS: usize = 2048;
const MAX_RECEIVE_BYTES: usize = 8 * 1024 * 1024 + 65536;

pub(super) fn nalus(frame: &[u8], codec: VideoCodec) -> Result<Vec<&[u8]>, &'static str> {
	let mut starts = Vec::new();
	let mut at = 0;
	while at + 3 <= frame.len() {
		let size = if frame[at..].starts_with(&[0, 0, 0, 1]) {
			4
		} else if frame[at..].starts_with(&[0, 0, 1]) {
			3
		} else {
			at += 1;
			continue;
		};
		if starts.len() == MAX_UNITS {
			return Err("Video frame exceeds its unit limit");
		}
		starts.push((at, size));
		at += size;
	}
	if starts.first().is_none_or(|start| start.0 != 0) {
		return Err("Video frame is not Annex B");
	}
	let mut units = Vec::with_capacity(starts.len());
	for (index, &(start, size)) in starts.iter().enumerate() {
		let end = starts.get(index + 1).map_or(frame.len(), |next| next.0);
		if start + size >= end {
			return Err("Video frame contains an empty NAL unit");
		}
		let unit = &frame[start + size..end];
		let valid = match codec {
			VideoCodec::H264 => {
				let kind = unit[0] & 0x1f;
				unit[0] & 0x80 == 0
					&& (1..=23).contains(&kind)
					&& (unit.len() >= 2 || matches!(kind, 10 | 11))
			}
			VideoCodec::H265 => {
				unit.len() >= 2 && unit[0] & 0x80 == 0 && unit[1] & 7 != 0 && {
					let kind = (unit[0] >> 1) & 0x3f;
					kind < 48 && (unit.len() >= 3 || matches!(kind, 36 | 37))
				}
			}
			VideoCodec::Av1 => false,
		};
		if !valid {
			return Err("Invalid video NAL header");
		}
		units.push(unit);
	}
	Ok(units)
}

pub(super) struct Obu<'a> {
	pub header: u8,
	pub extension: Option<u8>,
	pub payload: &'a [u8],
}
impl Obu<'_> {
	pub fn kind(&self) -> u8 {
		(self.header >> 3) & 15
	}
	pub fn discarded(&self) -> bool {
		matches!(self.kind(), 2 | 8 | 15)
	}
}

/// Encoder input has explicit sizes. DAVE's final OBU has no size because its
/// authentication trailer follows the ciphertext in that same OBU.
pub(super) fn obus(frame: &[u8], explicit_sizes: bool) -> Result<Vec<Obu<'_>>, &'static str> {
	let mut units = Vec::new();
	let mut at = 0;
	while at < frame.len() {
		if units.len() == MAX_UNITS {
			return Err("AV1 frame exceeds its OBU limit");
		}
		let header = frame[at];
		at += 1;
		let kind = (header >> 3) & 15;
		if header & 0x81 != 0 || !(1..=8).contains(&kind) && kind != 15 {
			return Err("Invalid AV1 OBU header");
		}
		let extension = if header & 4 != 0 {
			let value = *frame.get(at).ok_or("Truncated AV1 OBU extension")?;
			if value & 7 != 0 {
				return Err("Invalid AV1 OBU extension");
			}
			at += 1;
			Some(value)
		} else {
			None
		};
		let size = if header & 2 != 0 {
			let (size, consumed) = read_size(&frame[at..])?;
			at += consumed;
			size
		} else if explicit_sizes {
			return Err("AV1 encoder output requires explicit OBU sizes");
		} else {
			frame.len() - at
		};
		if size > frame.len() - at {
			return Err("AV1 OBU exceeds its frame");
		}
		if size == 0 && !matches!(kind, 2 | 15) {
			return Err("Empty AV1 OBU payload");
		}
		units.push(Obu {
			header,
			extension,
			payload: &frame[at..at + size],
		});
		at += size;
	}
	if units.is_empty() {
		return Err("AV1 frame has no OBUs");
	}
	Ok(units)
}

pub(crate) fn read_size(bytes: &[u8]) -> Result<(usize, usize), &'static str> {
	let mut size = 0u64;
	for (index, &byte) in bytes.iter().take(8).enumerate() {
		size |= u64::from(byte & 127) << (index * 7);
		if byte & 128 == 0 {
			return usize::try_from(size)
				.map(|size| (size, index + 1))
				.map_err(|_| "AV1 OBU size overflow");
		}
	}
	Err("Invalid AV1 OBU size")
}

fn write_size(mut size: usize, bytes: &mut Vec<u8>) {
	while size >= 128 {
		bytes.push((size as u8 & 127) | 128);
		size >>= 7;
	}
	bytes.push(size as u8);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourceInspection {
	pub keyframe: bool,
	pub has_parameters: bool,
}

/// Single-pass zero-allocation validation, keyframe detection, and parameter-set
/// inspection for outgoing encoder access units.
pub(super) fn inspect_source(
	frame: &[u8],
	codec: VideoCodec,
) -> Result<SourceInspection, &'static str> {
	if frame.len() > MAX_BYTES {
		return Err("Encoded video frame exceeds the sharing limit");
	}
	match codec {
		VideoCodec::H264 | VideoCodec::H265 => inspect_annex_b(frame, codec),
		VideoCodec::Av1 => inspect_av1(frame),
	}
}

fn inspect_annex_b(frame: &[u8], codec: VideoCodec) -> Result<SourceInspection, &'static str> {
	let len = frame.len();
	let first_size = if frame.starts_with(&[0, 0, 0, 1]) {
		4
	} else if frame.starts_with(&[0, 0, 1]) {
		3
	} else {
		return Err("Video frame is not Annex B");
	};
	let mut units = 0usize;
	let mut keyframe = false;
	let mut found_params = 0u8;
	let mut unit_start = first_size;
	let mut at = first_size;
	loop {
		let next = find_start_code(frame, at);
		let unit_end = next.map_or(len, |(pos, _)| pos);
		units += 1;
		if units > MAX_UNITS {
			return Err("Video frame exceeds its unit limit");
		}
		if unit_start >= unit_end {
			return Err("Video frame contains an empty NAL unit");
		}
		let unit = &frame[unit_start..unit_end];
		match codec {
			VideoCodec::H264 => {
				let nal_type = unit[0] & 31;
				if unit[0] & 0x80 != 0
					|| !(1..=23).contains(&nal_type)
					|| (unit.len() < 2 && !matches!(nal_type, 10 | 11))
				{
					return Err("Invalid video NAL header");
				}
				match nal_type {
					5 => keyframe = true,
					7 => found_params |= 1,
					8 => found_params |= 2,
					_ => {}
				}
			}
			VideoCodec::H265 => {
				let nal_type = (unit[0] >> 1) & 63;
				if unit.len() < 2
					|| unit[0] & 0x80 != 0
					|| nal_type >= 48
					|| unit[1] & 7 == 0
					|| (unit.len() < 3 && !matches!(nal_type, 36 | 37))
				{
					return Err("Invalid video NAL header");
				}
				match nal_type {
					16..=21 => keyframe = true,
					32 => found_params |= 4,
					33 => found_params |= 1,
					34 => found_params |= 2,
					_ => {}
				}
			}
			VideoCodec::Av1 => return Err("Invalid video NAL header"),
		}
		match next {
			Some((pos, size)) => {
				unit_start = pos + size;
				at = unit_start;
			}
			None => break,
		}
	}
	let required = if codec == VideoCodec::H264 { 3 } else { 7 };
	Ok(SourceInspection {
		keyframe,
		has_parameters: found_params == required,
	})
}

fn find_start_code(frame: &[u8], mut at: usize) -> Option<(usize, usize)> {
	let len = frame.len();
	while at + 3 <= len {
		if frame[at] == 0 && frame[at + 1] == 0 {
			if frame[at + 2] == 1 {
				return Some((at, 3));
			}
			if at + 4 <= len && frame[at + 2] == 0 && frame[at + 3] == 1 {
				return Some((at, 4));
			}
		}
		at += 1;
	}
	None
}

fn inspect_av1(frame: &[u8]) -> Result<SourceInspection, &'static str> {
	let mut units = 0usize;
	let mut at = 0usize;
	let mut has_frame = false;
	let mut has_sequence = false;
	let mut reduced = None;
	let mut keyframe = None;
	while at < frame.len() {
		if units == MAX_UNITS {
			return Err("AV1 frame exceeds its OBU limit");
		}
		let header = frame[at];
		at += 1;
		let kind = (header >> 3) & 15;
		if header & 0x81 != 0 || (!(1..=8).contains(&kind) && kind != 15) {
			return Err("Invalid AV1 OBU header");
		}
		if header & 4 != 0 {
			let value = *frame.get(at).ok_or("Truncated AV1 OBU extension")?;
			if value & 7 != 0 {
				return Err("Invalid AV1 OBU extension");
			}
			at += 1;
		}
		let size = if header & 2 != 0 {
			let (size, consumed) = read_size(&frame[at..])?;
			at += consumed;
			size
		} else {
			return Err("AV1 encoder output requires explicit OBU sizes");
		};
		if size > frame.len() - at {
			return Err("AV1 OBU exceeds its frame");
		}
		if size == 0 && !matches!(kind, 2 | 15) {
			return Err("Empty AV1 OBU payload");
		}
		let payload = &frame[at..at + size];
		units += 1;
		if kind == 1 {
			has_sequence = true;
			let first = payload[0];
			if first >> 5 > 2 || (first & 8 != 0 && first & 16 == 0) {
				keyframe = Some(false);
			} else {
				reduced = Some(first & 8 != 0);
			}
		} else if matches!(kind, 3 | 6) {
			has_frame = true;
			if keyframe.is_none() {
				keyframe = Some(reduced.is_some_and(|r| r || payload[0] & 0xe0 == 0));
			}
		}
		at += size;
	}
	if units == 0 {
		return Err("AV1 frame has no OBUs");
	}
	if !has_frame {
		return Err("AV1 access unit has no frame header");
	}
	Ok(SourceInspection {
		keyframe: keyframe.unwrap_or(false),
		has_parameters: has_sequence,
	})
}

fn all_four_byte_start_codes(frame: &[u8]) -> bool {
	if !frame.starts_with(&[0, 0, 0, 1]) {
		return false;
	}
	let mut at = 4;
	while let Some((pos, size)) = find_start_code(frame, at) {
		if size != 4 {
			return false;
		}
		at = pos + 4;
	}
	true
}

pub(super) fn validate(frame: &[u8], codec: VideoCodec) -> Result<(), &'static str> {
	inspect_source(frame, codec).map(|_| ())
}

pub(super) fn validate_received(frame: &[u8], codec: VideoCodec) -> Result<(), &'static str> {
	if frame.is_empty() || frame.len() > MAX_RECEIVE_BYTES {
		return Err("Received video frame exceeds its limit");
	}
	validate_units(frame, codec)
}
fn validate_units(frame: &[u8], codec: VideoCodec) -> Result<(), &'static str> {
	match codec {
		VideoCodec::H264 | VideoCodec::H265 => inspect_annex_b(frame, codec).map(|_| ()),
		VideoCodec::Av1 => inspect_av1(frame).map(|_| ()),
	}
}

pub(super) fn has_parameters(frame: &[u8], codec: VideoCodec) -> bool {
	if frame.is_empty() || frame.len() > MAX_RECEIVE_BYTES {
		return false;
	}
	match codec {
		VideoCodec::H264 | VideoCodec::H265 => {
			inspect_annex_b(frame, codec).is_ok_and(|i| i.has_parameters)
		}
		VideoCodec::Av1 => inspect_av1(frame).is_ok_and(|i| i.has_parameters),
	}
}

pub(super) fn is_keyframe(frame: &[u8], codec: VideoCodec) -> bool {
	if frame.is_empty() || frame.len() > MAX_RECEIVE_BYTES {
		return false;
	}
	match codec {
		VideoCodec::H264 | VideoCodec::H265 => {
			inspect_annex_b(frame, codec).is_ok_and(|i| i.keyframe)
		}
		VideoCodec::Av1 => inspect_av1(frame).is_ok_and(|i| i.keyframe),
	}
}

pub(super) fn prepare(frame: &[u8], codec: VideoCodec) -> Result<Cow<'_, [u8]>, &'static str> {
	validate(frame, codec)?;
	match codec {
		VideoCodec::H264 => crate::video_sps::normalize(frame),
		VideoCodec::H265 => {
			if all_four_byte_start_codes(frame) {
				return Ok(Cow::Borrowed(frame));
			}
			let mut output = Vec::with_capacity(frame.len());
			for unit in nalus(frame, codec)? {
				output.extend([0, 0, 0, 1]);
				output.extend_from_slice(unit);
			}
			Ok(Cow::Owned(output))
		}
		VideoCodec::Av1 => {
			let mut output = Vec::with_capacity(frame.len());
			for unit in obus(frame, true)? {
				if unit.discarded() {
					continue;
				}
				output.push(unit.header | 2);
				if let Some(extension) = unit.extension {
					output.push(extension);
				}
				write_size(unit.payload.len(), &mut output);
				output.extend_from_slice(unit.payload);
			}
			Ok(Cow::Owned(output))
		}
	}
}

/// Decode-side OBU framing. The final encrypted OBU had no size; after DAVE
/// authentication, the decoder receives ordinary sized low-overhead OBUs.
pub(super) fn decoder_frame(
	frame: &[u8],
	codec: VideoCodec,
) -> Result<Cow<'_, [u8]>, &'static str> {
	if frame.is_empty() || frame.len() > MAX_RECEIVE_BYTES {
		return Err("Received video frame exceeds its limit");
	}
	if codec != VideoCodec::Av1 {
		return Ok(Cow::Borrowed(frame));
	}
	let units = obus(frame, false)?;
	if units.iter().all(|unit| unit.header & 2 != 0) {
		return Ok(Cow::Borrowed(frame));
	}
	let mut output = Vec::with_capacity(frame.len().saturating_add(units.len() * 9));
	for unit in units {
		output.push(unit.header | 2);
		if let Some(extension) = unit.extension {
			output.push(extension);
		}
		write_size(unit.payload.len(), &mut output);
		output.extend_from_slice(unit.payload);
	}
	Ok(Cow::Owned(output))
}
