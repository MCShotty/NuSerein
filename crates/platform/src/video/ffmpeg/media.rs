//! Worker-owned bounded attachment demux/decode lifecycle.
use super::{
	Adapter, Frame, MediaInfo, MemoryLease, NonNull, PhantomData, Picture, Rc, Reader, Sample,
	VideoAdapter, c_void, decode_result, decoder_bytes, media_read, media_seek, serein_media_audio,
	serein_media_close, serein_media_hardware, serein_media_open, serein_media_open_audio,
	serein_media_poll, serein_media_seek, serein_media_video,
};

/// MOV/Matroska H264/HEVC/AV1 decoding from the application's anonymous reader.
/// No native URL, filename, protocol or HTTP client is exposed to FFmpeg.
pub struct File {
	native: NonNull<c_void>,
	_reader: Box<Reader>,
	_memory: MemoryLease,
	info: crate::video::Info,
	restarted: bool,
	_thread: PhantomData<Rc<()>>,
}

impl Drop for File {
	fn drop(&mut self) {
		// SAFETY: Close all AVIO/codec references before dropping the reader Box.
		unsafe { serein_media_close(self.native.as_ptr()) };
	}
}

impl File {
	pub fn open(
		mut source: Box<dyn crate::video::ReadSeek>,
		adapter: Option<VideoAdapter>,
	) -> Result<Self, (Box<dyn crate::video::ReadSeek>, &'static str)> {
		use std::io::SeekFrom;
		let length = match source.seek(SeekFrom::End(0)).and_then(|length| {
			source.seek(SeekFrom::Start(0))?;
			Ok(length)
		}) {
			Ok(length) if (1..=100 * 1024 * 1024).contains(&length) => length,
			_ => return Err((source, crate::video::INVALID)),
		};
		let mut reader = Box::new(Reader { source, length });
		let mut info = MediaInfo::default();
		let adapter = adapter.map(Adapter::from);
		// SAFETY: Reader Box has a stable address and remains owned until native close.
		let native = unsafe {
			serein_media_open(
				(&mut *reader as *mut Reader).cast(),
				media_read,
				media_seek,
				adapter
					.as_ref()
					.map_or(std::ptr::null(), std::ptr::from_ref),
				&mut info,
			)
		};
		let Some(native) = NonNull::new(native) else {
			return Err((reader.source, crate::video::UNSUPPORTED));
		};
		let mut memory = MemoryLease::default();
		let result = Picture::sdr(info.width, info.height)
			.validate()
			.and_then(|()| {
				if !info.duration.is_finite()
					|| !(0.0..=crate::video::MAX_SECONDS).contains(&info.duration)
					|| info.depth > 10
					|| info.references > 16
				{
					return Err(crate::video::INVALID);
				}
				let pictures = decoder_bytes(
					info.width as usize,
					info.height as usize,
					info.depth,
					1,
					info.references,
				)?;
				// Both compressed track queues share 8 MiB; include their fixed bookkeeping.
				memory.resize(pictures + 8 * 1024 * 1024 + 2 * 512 * 2 * size_of::<usize>())
			});
		if let Err(error) = result {
			// SAFETY: open returned an owned live context; no sample has been read.
			unsafe { serein_media_close(native.as_ptr()) };
			return Err((reader.source, error));
		}
		let (width, height) = if matches!(info.rotation, 90 | 270) {
			(info.height, info.width)
		} else {
			(info.width, info.height)
		};
		Ok(Self {
			native,
			_reader: reader,
			_memory: memory,
			restarted: false,
			info: crate::video::Info {
				width,
				height,
				duration: info.duration,
				sample_rate: info.sample_rate,
				channels: if info.sample_rate > 0 { 2 } else { 0 },
			},
			_thread: PhantomData,
		})
	}
	/// Audio-only container companion (e.g. separate DASH audio track) from an anonymous reader.
	pub fn open_audio(
		mut source: Box<dyn crate::video::ReadSeek>,
	) -> Result<Self, (Box<dyn crate::video::ReadSeek>, &'static str)> {
		use std::io::SeekFrom;
		let length = match source.seek(SeekFrom::End(0)).and_then(|length| {
			source.seek(SeekFrom::Start(0))?;
			Ok(length)
		}) {
			Ok(length) if (1..=100 * 1024 * 1024).contains(&length) => length,
			_ => return Err((source, crate::video::INVALID)),
		};
		let mut reader = Box::new(Reader { source, length });
		let mut info = MediaInfo::default();
		// SAFETY: Reader Box has a stable address and remains owned until native close.
		let native = unsafe {
			serein_media_open_audio(
				(&mut *reader as *mut Reader).cast(),
				media_read,
				media_seek,
				&mut info,
			)
		};
		let Some(native) = NonNull::new(native) else {
			return Err((reader.source, crate::video::UNSUPPORTED));
		};
		let mut memory = MemoryLease::default();
		let result = if info.sample_rate == 0
			|| !info.duration.is_finite()
			|| !(0.0..=crate::video::MAX_SECONDS).contains(&info.duration)
		{
			Err(crate::video::INVALID)
		} else {
			memory.resize(8 * 1024 * 1024 + 2 * 512 * 2 * size_of::<usize>())
		};
		if let Err(error) = result {
			// SAFETY: open returned an owned live context; no sample has been read.
			unsafe { serein_media_close(native.as_ptr()) };
			return Err((reader.source, error));
		}
		Ok(Self {
			native,
			_reader: reader,
			_memory: memory,
			restarted: false,
			info: crate::video::Info {
				width: 0,
				height: 0,
				duration: info.duration,
				sample_rate: info.sample_rate,
				channels: 2,
			},
			_thread: PhantomData,
		})
	}
	pub fn info(&self) -> crate::video::Info {
		self.info
	}
	/// True while this media file's active video track is decoded on the GPU.
	pub fn hardware(&self) -> bool {
		// SAFETY: Native media handle stays owned and valid until Drop.
		unsafe { serein_media_hardware(self.native.as_ptr()) != 0 }
	}
	/// Retire presentation/audio buffers after a first-frame hardware fallback.
	pub fn take_restart(&mut self) -> bool {
		std::mem::take(&mut self.restarted)
	}
	pub fn seek(&mut self, seconds: f64) -> Result<(), &'static str> {
		if !seconds.is_finite() || seconds < 0.0 || seconds > self.info.duration {
			return Err(crate::video::INVALID);
		}
		// SAFETY: Seek flushes this exclusively owned decoder and both bounded tracks.
		decode_result(unsafe { serein_media_seek(self.native.as_ptr(), seconds) }).map(|_| ())
	}
	fn poll(&mut self, audio: bool) -> Result<std::task::Poll<bool>, &'static str> {
		// SAFETY: Track polling is confined to this File's worker.
		match unsafe { serein_media_poll(self.native.as_ptr(), i32::from(audio)) } {
			0 => Ok(std::task::Poll::Pending),
			1 => Ok(std::task::Poll::Ready(true)),
			2 => Ok(std::task::Poll::Ready(false)),
			3 => {
				self.restarted = true;
				Ok(std::task::Poll::Pending)
			}
			code => {
				decode_result(code)?;
				Err(crate::video::INVALID)
			}
		}
	}
	pub fn poll_video(&mut self) -> Result<std::task::Poll<Option<Sample>>, &'static str> {
		use std::task::Poll;
		match self.poll(false)? {
			Poll::Pending => return Ok(Poll::Pending),
			Poll::Ready(false) => return Ok(Poll::Ready(None)),
			Poll::Ready(true) => {}
		}
		let mut picture = Picture::default();
		let mut pts = 0.0;
		// SAFETY: Inspect one retained bounded native picture before allocating output.
		decode_result(unsafe {
			serein_media_video(
				self.native.as_ptr(),
				&mut picture,
				std::ptr::null_mut(),
				0,
				&mut pts,
			)
		})?;
		picture.validate()?;
		let mut memory = MemoryLease::default();
		memory.resize(picture.bytes)?;
		let mut bytes = Vec::new();
		bytes
			.try_reserve_exact(picture.bytes)
			.map_err(|_| crate::video::INVALID)?;
		bytes.resize(picture.bytes, 0);
		let capacity = bytes.len();
		// SAFETY: The output allocation matches the inspected picture exactly.
		decode_result(unsafe {
			serein_media_video(
				self.native.as_ptr(),
				&mut picture,
				bytes.as_mut_ptr(),
				capacity,
				&mut pts,
			)
		})?;
		Ok(Poll::Ready(Some(Sample::Picture {
			pts,
			frame: Frame {
				picture,
				data: bytes,
				_memory: memory,
			},
		})))
	}
	pub fn poll_audio(&mut self) -> Result<std::task::Poll<Option<Sample>>, &'static str> {
		use std::task::Poll;
		match self.poll(true)? {
			Poll::Pending => return Ok(Poll::Pending),
			Poll::Ready(false) => return Ok(Poll::Ready(None)),
			Poll::Ready(true) => {}
		}
		let mut frames = vec![[0.0f32; 2]; 65536];
		let mut written = 0;
		let mut pts = 0.0;
		// SAFETY: C writes at most this fixed stereo PCM allocation and reports its length.
		decode_result(unsafe {
			serein_media_audio(
				self.native.as_ptr(),
				frames.as_mut_ptr().cast(),
				frames.len(),
				&mut written,
				&mut pts,
			)
		})?;
		if written > frames.len() || !pts.is_finite() {
			return Err(crate::video::INVALID);
		}
		frames.truncate(written);
		Ok(Poll::Ready(Some(Sample::Audio { pts, frames })))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::task::Poll;

	#[test]
	fn open_audio_decodes_companion_track_seeks_and_returns_video_eof() {
		let bytes = include_bytes!("../../../../test-support/fixtures/queued-video.mov");
		let mut audio = File::open_audio(Box::new(std::io::Cursor::new(bytes.to_vec())))
			.map_err(|(_, e)| e)
			.unwrap();
		assert_eq!(audio.info().sample_rate, 48_000);
		assert_eq!(audio.info().channels, 2);
		assert_eq!(audio.info().width, 0);
		assert!(!audio.hardware());
		assert!(matches!(audio.poll_video(), Ok(Poll::Ready(None))));
		let mut got_audio = false;
		for _ in 0..32 {
			match audio.poll_audio().unwrap() {
				Poll::Ready(Some(Sample::Audio { frames, .. })) if !frames.is_empty() => {
					got_audio = true;
					break;
				}
				Poll::Ready(None) => break,
				_ => {}
			}
		}
		assert!(got_audio, "companion audio decoder should emit stereo PCM");
		audio.seek(0.0).unwrap();
		assert!(matches!(audio.poll_video(), Ok(Poll::Ready(None))));
	}

	#[test]
	fn upsampled_65536_sample_8khz_frames_drain_completely_with_monotonic_pts() {
		fn ebml_vint(len: usize) -> Vec<u8> {
			if len < 0x7f {
				vec![0x80 | len as u8]
			} else if len < 0x3fff {
				(0x4000_u16 | len as u16).to_be_bytes().to_vec()
			} else if len < 0x1f_ffff {
				vec![0x20 | ((len >> 16) as u8), (len >> 8) as u8, len as u8]
			} else {
				(0x1000_0000_u32 | len as u32).to_be_bytes().to_vec()
			}
		}
		fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
			let mut out = Vec::with_capacity(id.len() + 4 + body.len());
			out.extend_from_slice(id);
			out.extend_from_slice(&ebml_vint(body.len()));
			out.extend_from_slice(body);
			out
		}
		fn mkv_8khz_pcm(frame_count: usize) -> Vec<u8> {
			let samples_per_frame = 65_536_usize;
			let frame_ms = 8_192_u64;
			let mut ebml = Vec::new();
			ebml.extend_from_slice(&element(&[0x42, 0x82], b"matroska"));
			ebml.extend_from_slice(&element(&[0x42, 0x87], &[2]));
			ebml.extend_from_slice(&element(&[0x42, 0x85], &[2]));

			let mut info = Vec::new();
			info.extend_from_slice(&element(&[0x2a, 0xd7, 0xb1], &[0x0f, 0x42, 0x40]));
			let duration_ms = (frame_count as u64 * frame_ms) as f64;
			info.extend_from_slice(&element(&[0x44, 0x89], &duration_ms.to_be_bytes()));

			let mut audio_meta = Vec::new();
			audio_meta.extend_from_slice(&element(&[0xb5], &8000.0_f64.to_be_bytes()));
			audio_meta.extend_from_slice(&element(&[0x9f], &[1]));
			audio_meta.extend_from_slice(&element(&[0x62, 0x64], &[16]));

			let mut track = Vec::new();
			track.extend_from_slice(&element(&[0xd7], &[1]));
			track.extend_from_slice(&element(&[0x73, 0xc5], &[1]));
			track.extend_from_slice(&element(&[0x83], &[2]));
			track.extend_from_slice(&element(&[0x86], b"A_PCM/INT/LIT"));
			track.extend_from_slice(&element(&[0xe1], &audio_meta));

			let mut segment = Vec::new();
			segment.extend_from_slice(&element(&[0x15, 0x49, 0xa9, 0x66], &info));
			segment.extend_from_slice(&element(
				&[0x16, 0x54, 0xae, 0x6b],
				&element(&[0xae], &track),
			));
			for frame_index in 0..frame_count {
				let ts = (frame_index as u64 * frame_ms) as u32;
				let mut block = Vec::with_capacity(4 + samples_per_frame * 2);
				block.extend_from_slice(&[0x81, 0x00, 0x00, 0x80]);
				for sample in 0..samples_per_frame {
					let value = ((sample.wrapping_mul(17) & 0x3fff) as i16).wrapping_sub(8192);
					block.extend_from_slice(&value.to_le_bytes());
				}
				let mut cluster = Vec::new();
				cluster.extend_from_slice(&element(&[0xe7], &ts.to_be_bytes()));
				cluster.extend_from_slice(&element(&[0xa3], &block));
				segment.extend_from_slice(&element(&[0x1f, 0x43, 0xb6, 0x75], &cluster));
			}

			let mut file = element(&[0x1a, 0x45, 0xdf, 0xa3], &ebml);
			file.extend_from_slice(&element(&[0x18, 0x53, 0x80, 0x67], &segment));
			file
		}

		for frame_count in [1_usize, 2] {
			let bytes = mkv_8khz_pcm(frame_count);
			let mut audio = File::open_audio(Box::new(std::io::Cursor::new(bytes)))
				.map_err(|(_, e)| e)
				.unwrap();
			assert_eq!(audio.info().sample_rate, 48_000);
			assert_eq!(audio.info().channels, 2);
			let mut total_samples = 0_usize;
			let mut chunks = 0_usize;
			let mut pts_values = Vec::new();
			let mut ended = false;
			for _ in 0..128 {
				match audio.poll_audio().unwrap() {
					Poll::Ready(Some(Sample::Audio { pts, frames })) => {
						assert!(pts.is_finite());
						assert!(frames.len() <= 65_536);
						assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
						if !frames.is_empty() {
							pts_values.push(pts);
							total_samples += frames.len();
							chunks += 1;
						}
					}
					Poll::Ready(None) => {
						ended = true;
						break;
					}
					Poll::Pending => {}
					Poll::Ready(Some(_)) => panic!("unexpected non-audio sample"),
				}
			}
			assert!(ended, "8 kHz companion audio should reach EOF cleanly");
			let expected = frame_count * 65_536 * 6;
			assert!(
				(expected - 1024..=expected + 1024).contains(&total_samples),
				"expected ~{expected} upsampled 48 kHz frames, got {total_samples} across {chunks} chunks"
			);
			assert!(chunks >= frame_count * 6);
			assert!(
				pts_values.windows(2).all(|pair| pair[1] > pair[0]),
				"PTS must advance strictly across drained chunks: {pts_values:?}"
			);
		}
	}

	#[test]
	fn native_yuv_picture_validation_handles_odd_dimensions_and_attachments_stay_rgba() {
		// Native NV12 (format 2) and I420 (format 3) accept even and odd dimensions at 8-bit depth.
		for format in [2u32, 3u32] {
			for (width, height) in [(1920u32, 1080u32), (1366, 768), (1919, 1079)] {
				let bytes = width as usize * height as usize
					+ 2 * (width as usize).div_ceil(2) * (height as usize).div_ceil(2);
				let mut pic = Picture {
					width,
					height,
					bytes,
					format,
					depth: 8,
					rotation: 0,
					full_range: 0,
					primaries: 1,
					transfer: 1,
					matrix: 1,
					chroma_location: 0,
					peak_nits: 0.0,
					pts: 0,
				};
				assert!(
					pic.validate().is_ok(),
					"format {format} {width}x{height} ({bytes} B) should validate"
				);
				pic.full_range = 1;
				assert!(
					pic.validate().is_ok(),
					"full-range YUVJ420P should validate"
				);
				pic.depth = 10;
				assert!(
					pic.validate().is_err(),
					"8-bit native YUV formats must reject 10-bit depth"
				);
				pic.depth = 8;
				pic.bytes = bytes.saturating_sub(1);
				assert!(
					pic.validate().is_err(),
					"short byte length must be rejected"
				);
			}
		}

		// Attachment video (`serein_media_open`) must keep RGBA (`format == 0`) so MediaGpu and thumbnails never regress.
		let bytes = include_bytes!("../../../../test-support/fixtures/queued-video.mov");
		let mut media = File::open(Box::new(std::io::Cursor::new(bytes.to_vec())), None)
			.map_err(|(_, e)| e)
			.unwrap();
		let mut saw_rgba = false;
		for _ in 0..32 {
			match media.poll_video().unwrap() {
				Poll::Ready(Some(Sample::Picture { frame, .. })) => {
					assert_eq!(
						frame.picture.format, 0,
						"attachment video must remain RGBA (format 0)"
					);
					assert_eq!(
						frame.data.len(),
						frame.picture.width as usize * frame.picture.height as usize * 4
					);
					saw_rgba = true;
					break;
				}
				Poll::Ready(None) => break,
				_ => {}
			}
		}
		assert!(
			saw_rgba,
			"queued-video.mov should decode an RGBA attachment frame"
		);
	}
}
