//! Bounded raw capture/scale pipeline; also exercised with an offline video source.
use super::{MAX_RAW_BYTES, Output, RawFrame, RequestSettings, valid_dimensions};
use ::gstreamer as gst;
use gst::glib::translate::IntoGlib;
use gst::prelude::*;
use gstreamer_app as app;
use gstreamer_video::{self as video, VideoFrameExt};
use model::voice_settings::VideoResolution;
use std::sync::{
	Arc, Mutex,
	atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, Ordering},
};

const INVALID: &str = "Screen capture returned an unsupported frame";
const UNAVAILABLE: &str = "Screen capture is unavailable";
const MAX_SOURCE_BYTES: usize = MAX_RAW_BYTES;

pub(super) struct Capture {
	pub resolved: Arc<Mutex<Option<Output>>>,
	pipeline: gst::Pipeline,
	pub frames: app::AppSink,
	pub preview: app::AppSink,
	failed: Arc<AtomicBool>,
	changed: Arc<tokio::sync::Notify>,
	preview_gate: gst::Element,
	preview_visible: Arc<AtomicBool>,
}
impl Drop for Capture {
	fn drop(&mut self) {
		let _ = self.pipeline.set_state(gst::State::Null);
	}
}
impl Capture {
	/// `source` is either the approved PipeWire node or the offline example's test source.
	pub(super) fn new(
		settings: impl Into<RequestSettings>,
		source: gst::Element,
		stop: Arc<AtomicBool>,
		ready: Arc<AtomicBool>,
		keyframe: Arc<AtomicBool>,
		has_capacity: impl Fn() -> bool + Send + Sync + 'static,
	) -> Result<Self, &'static str> {
		let settings = settings.into();
		if !settings.valid() {
			return Err(INVALID);
		}
		let resolved = Arc::new(Mutex::new(None));
		let has_capacity: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(has_capacity);
		// preview-gate defaults to drop=false until the UI explicitly hides preview.
		let preview_visible = Arc::new(AtomicBool::new(true));
		// FFmpeg owns encoding after capture. Queues discard stale raw pictures, and the
		// frame sink blocks upstream when the worker waits for transport capacity.
		let (max_width, max_height) = (VideoResolution::MAX_WIDTH, VideoResolution::MAX_HEIGHT);
		let description = format!(
			"capsfilter caps=\"video/x-raw(ANY),width=[1,{max_width}],height=[1,{max_height}];video/x-raw(ANY),width=[1,{max_height}],height=[1,{max_width}]\" ! \
			queue max-size-buffers=1 max-size-bytes={MAX_SOURCE_BYTES} max-size-time=0 leaky=downstream ! \
			videorate drop-only=true ! video/x-raw(ANY),framerate={}/1 ! \
			videoconvert name=crop-input ! capsfilter name=capture-color caps=video/x-raw,format=BGRA ! videocrop name=crop ! \
			videoconvertscale add-borders=true ! capsfilter name=frame-color caps=video/x-raw,format=BGRA,pixel-aspect-ratio=1/1 ! tee name=split \
			split. ! queue max-size-buffers=1 max-size-bytes={MAX_RAW_BYTES} max-size-time=0 leaky=downstream ! \
			identity name=gate ! appsink name=frames sync=false async=false max-buffers=1 enable-last-sample=false wait-on-eos=false \
			split. ! queue max-size-buffers=1 max-size-bytes={MAX_RAW_BYTES} max-size-time=0 leaky=downstream ! \
			valve name=preview-gate drop-mode=forward-sticky-events ! videorate drop-only=true ! video/x-raw,framerate=10/1 ! \
			videoconvertscale add-borders=true ! capsfilter name=preview-color caps=video/x-raw,format=BGRA,width=640,height=360 ! \
			appsink name=preview sync=false async=false max-buffers=1 drop=true enable-last-sample=false wait-on-eos=false",
			settings.fps
		);
		let bin = gst::parse::bin_from_description(&description, true).map_err(|_| UNAVAILABLE)?;
		// Preserve HDR only when the compositor supplies both high-bit-depth
		// pixels and usable transfer/primary metadata. Ordinary capture stays BGRA.
		let filters = [
			// videocrop supports planar 10-bit input, but cannot crop P010.
			(
				bin.by_name("capture-color").ok_or(UNAVAILABLE)?.downgrade(),
				"I420_10LE",
			),
			(
				bin.by_name("frame-color").ok_or(UNAVAILABLE)?.downgrade(),
				"P010_10LE",
			),
			(
				bin.by_name("preview-color").ok_or(UNAVAILABLE)?.downgrade(),
				"P010_10LE",
			),
		];
		let previous_hdr = AtomicU8::new(0);
		let input_size = Arc::new(AtomicU64::new(0));
		let probe_size = input_size.clone();
		bin.by_name("crop-input")
			.and_then(|element| element.static_pad("sink"))
			.ok_or(UNAVAILABLE)?
			.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
				if let Some(gst::PadProbeData::Event(event)) = &info.data
					&& let gst::EventView::Caps(caps) = event.view()
				{
					let packed = caps
						.caps()
						.structure(0)
						.and_then(|s| {
							let w = u32::try_from(s.get::<i32>("width").ok()?).ok()?;
							let h = u32::try_from(s.get::<i32>("height").ok()?).ok()?;
							Some((u64::from(w) << 32) | u64::from(h))
						})
						.unwrap_or(0);
					probe_size.store(packed, Ordering::Release);
					let hdr = video::VideoInfo::from_caps(caps.caps())
						.ok()
						.filter(|info| {
							info.format_info().depth()[0] >= 10
								&& info.colorimetry().primaries()
									== video::VideoColorPrimaries::Bt2020
						})
						.and_then(|info| match info.colorimetry().transfer().into_glib() {
							video::ffi::GST_VIDEO_TRANSFER_SMPTE2084 => Some((1_u8, "bt2100-pq")),
							video::ffi::GST_VIDEO_TRANSFER_ARIB_STD_B67 => {
								Some((2_u8, "bt2100-hlg"))
							}
							_ => None,
						});
					let mode = hdr.map_or(0, |(mode, _)| mode);
					if previous_hdr.swap(mode, Ordering::AcqRel) != mode {
						for (weak, hdr_format) in &filters {
							let Some(filter) = weak.upgrade() else {
								continue;
							};
							let mut caps = filter.property::<gst::Caps>("caps");
							if let Some(structure) = caps.make_mut().structure_mut(0) {
								if let Some((_, colorimetry)) = hdr {
									structure.set("format", *hdr_format);
									structure.set("colorimetry", colorimetry);
								} else {
									structure.set("format", "BGRA");
									structure.remove_field("colorimetry");
								}
							}
							filter.set_property("caps", caps);
						}
					}
				}
				gst::PadProbeReturn::Ok
			});
		let pipeline = gst::Pipeline::new();
		let failed = Arc::new(AtomicBool::new(false));
		let changed = Arc::new(tokio::sync::Notify::new());
		let bus = pipeline.bus().ok_or(UNAVAILABLE)?;
		bus.set_sync_handler({
			let failed = failed.clone();
			let changed = changed.clone();
			move |_, message| {
				if matches!(
					message.view(),
					gst::MessageView::Error(_) | gst::MessageView::Eos(_)
				) {
					failed.store(true, Ordering::Release);
					changed.notify_one();
				}
				// Do not retain bus messages or expose native error text/source names.
				gst::BusSyncReply::Drop
			}
		});
		pipeline
			.add_many([&source, bin.upcast_ref()])
			.map_err(|_| UNAVAILABLE)?;
		source.link(&bin).map_err(|_| UNAVAILABLE)?;
		let cropper = bin.by_name("crop").ok_or(UNAVAILABLE)?;
		apply_crop(
			&bin.by_name("crop-input").ok_or(UNAVAILABLE)?,
			&cropper,
			failed.clone(),
			settings,
			resolved.clone(),
			&bin.by_name("frame-color").ok_or(UNAVAILABLE)?,
			input_size,
			stop.clone(),
			ready.clone(),
			keyframe.clone(),
			preview_visible.clone(),
			has_capacity.clone(),
		)?;
		bound(
			&cropper.static_pad("sink").ok_or(UNAVAILABLE)?,
			MAX_SOURCE_BYTES,
			failed.clone(),
		);
		let frames = sink(&bin, "frames")?;
		let preview = sink(&bin, "preview")?;
		let preview_gate = bin.by_name("preview-gate").ok_or(UNAVAILABLE)?;
		bound(
			&source.static_pad("src").ok_or(UNAVAILABLE)?,
			MAX_SOURCE_BYTES,
			failed.clone(),
		);
		bound(
			&frames.static_pad("sink").ok_or(UNAVAILABLE)?,
			MAX_RAW_BYTES,
			failed.clone(),
		);
		bound(
			&preview.static_pad("sink").ok_or(UNAVAILABLE)?,
			640 * 360 * 4 + 4096,
			failed.clone(),
		);
		for sink in [&frames, &preview] {
			let changed = changed.clone();
			sink.set_callbacks(
				app::AppSinkCallbacks::builder()
					.new_sample(move |_| {
						changed.notify_one();
						Ok(gst::FlowSuccess::Ok)
					})
					.build(),
			);
		}
		bin.by_name("gate")
			.and_then(|gate| gate.static_pad("src"))
			.ok_or(UNAVAILABLE)?
			.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
				if stop.load(Ordering::Acquire) || !ready.load(Ordering::Acquire) {
					keyframe.store(true, Ordering::Release);
					return gst::PadProbeReturn::Drop;
				}
				if !has_capacity() {
					return gst::PadProbeReturn::Drop;
				}
				gst::PadProbeReturn::Ok
			});
		let capture = Self {
			resolved,
			pipeline,
			frames,
			preview,
			failed,
			changed,
			preview_gate,
			preview_visible,
		};
		capture
			.pipeline
			.set_state(gst::State::Playing)
			.map_err(|_| UNAVAILABLE)?;
		Ok(capture)
	}
	pub(super) fn set_preview_visible(&self, visible: bool) {
		self.preview_visible.store(visible, Ordering::Release);
		self.preview_gate.set_property("drop", !visible);
	}
	pub(super) fn request_frame(&self) -> Result<(), &'static str> {
		// READY flushes queued raw samples and restarts the same approved source.
		self.pipeline
			.set_state(gst::State::Ready)
			.map_err(|_| UNAVAILABLE)?;
		self.pipeline
			.set_state(gst::State::Playing)
			.map_err(|_| UNAVAILABLE)?;
		Ok(())
	}
	pub(super) async fn changed(&self) {
		let _ = tokio::time::timeout(
			std::time::Duration::from_millis(100),
			self.changed.notified(),
		)
		.await;
	}
	pub(super) fn failed(&self) -> bool {
		self.failed.load(Ordering::Acquire)
	}
}
fn sink(bin: &gst::Bin, name: &str) -> Result<app::AppSink, &'static str> {
	bin.by_name(name)
		.and_then(|element| element.downcast().ok())
		.ok_or(UNAVAILABLE)
}
/// Portal windows can arrive as a larger stream with a crop rectangle. Apply it before
/// scaling on every supported GStreamer version, rather than exposing pixels outside the
/// selected window when an older CPU scaler ignores VideoCropMeta.
#[allow(clippy::too_many_arguments)]
fn apply_crop(
	input: &gst::Element,
	cropper: &gst::Element,
	failed: Arc<AtomicBool>,
	settings: RequestSettings,
	resolved: Arc<Mutex<Option<Output>>>,
	output_filter: &gst::Element,
	input_size: Arc<AtomicU64>,
	stop: Arc<AtomicBool>,
	ready: Arc<AtomicBool>,
	keyframe: Arc<AtomicBool>,
	preview_visible: Arc<AtomicBool>,
	has_capacity: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<(), &'static str> {
	let weak = cropper.downgrade();
	let output_filter = output_filter.downgrade();
	let last_crop = [
		AtomicI32::new(0),
		AtomicI32::new(0),
		AtomicI32::new(0),
		AtomicI32::new(0),
	];
	// Strip crop metadata before conversion too: newer converters may consume it,
	// while older ones retain it. Both must reach the same explicit pixel crop.
	input.static_pad("sink").ok_or(UNAVAILABLE)?.add_probe(
		gst::PadProbeType::BUFFER,
		move |pad, info| {
			let result = (|| {
				let packed = input_size.load(Ordering::Acquire);
				let size = if packed != 0 {
					((packed >> 32) as u32, packed as u32)
				} else {
					let caps = pad.current_caps().ok_or(INVALID)?;
					let structure = caps.structure(0).ok_or(INVALID)?;
					(
						u32::try_from(structure.get::<i32>("width").map_err(|_| INVALID)?)
							.map_err(|_| INVALID)?,
						u32::try_from(structure.get::<i32>("height").map_err(|_| INVALID)?)
							.map_err(|_| INVALID)?,
					)
				};
				let Some(gst::PadProbeData::Buffer(buffer)) = &mut info.data else {
					return Err(INVALID);
				};
				if buffer.size() > MAX_SOURCE_BYTES {
					return Err(INVALID);
				}
				let rect = buffer
					.meta::<video::VideoCropMeta>()
					.map(|crop| crop.rect());
				let [left, right, top, bottom] = crop_edges(rect, size)?;
				let geometry = (
					size.0 - (left + right) as u32,
					size.1 - (top + bottom) as u32,
				);
				let settings = settings.resolve(geometry).ok_or(INVALID)?;
				let output = Output {
					settings,
					// The worker applies the selected profile before publication.
					rates: settings.bit_rates(),
					source_dimensions: geometry,
					generation: 0,
				};
				let mut current = resolved.lock().map_err(|_| UNAVAILABLE)?;
				let already_resolved = *current == Some(output);
				if !already_resolved {
					let filter = output_filter.upgrade().ok_or(UNAVAILABLE)?;
					let mut caps = filter.property::<gst::Caps>("caps");
					let caps_mut = caps.make_mut();
					let structure = caps_mut.structure_mut(0).ok_or(INVALID)?;
					structure.set("width", output.settings.width as i32);
					structure.set("height", output.settings.height as i32);
					filter.set_property("caps", caps);
					*current = Some(output);
				}
				drop(current);
				// Drop frames before CPU videoconvert/crop/scale when geometry is already
				// resolved, local preview is hidden, and either sending is paused or the
				// transport queue is full.
				if already_resolved && !preview_visible.load(Ordering::Acquire) {
					if stop.load(Ordering::Acquire) || !ready.load(Ordering::Acquire) {
						keyframe.store(true, Ordering::Release);
						return Ok(false);
					}
					if !has_capacity() {
						return Ok(false);
					}
				}
				if rect.is_some() {
					buffer
						.make_mut()
						.meta_mut::<video::VideoCropMeta>()
						.ok_or(INVALID)?
						.remove()
						.map_err(|_| INVALID)?;
				}
				let cropper = weak.upgrade().ok_or(UNAVAILABLE)?;
				// Conversion and cropping share this stream thread. Update only on geometry
				// changes so unchanged rectangles do not trigger caps renegotiation or
				// GObject reflection lookups per frame.
				for (index, (name, value)) in [
					("left", left),
					("right", right),
					("top", top),
					("bottom", bottom),
				]
				.into_iter()
				.enumerate()
				{
					if last_crop[index].swap(value, Ordering::AcqRel) != value {
						cropper.set_property(name, value);
					}
				}
				Ok(true)
			})();
			match result {
				Ok(true) => gst::PadProbeReturn::Ok,
				Ok(false) => gst::PadProbeReturn::Drop,
				Err(_) => {
					failed.store(true, Ordering::Release);
					gst::PadProbeReturn::Drop
				}
			}
		},
	);
	Ok(())
}

fn crop_edges(
	rect: Option<(u32, u32, u32, u32)>,
	(width, height): (u32, u32),
) -> Result<[i32; 4], &'static str> {
	if !valid_dimensions(width, height) {
		return Err(INVALID);
	}
	let Some((x, y, crop_width, crop_height)) = rect else {
		return Ok([0; 4]);
	};
	let right = x.checked_add(crop_width).filter(|right| *right <= width);
	let bottom = y
		.checked_add(crop_height)
		.filter(|bottom| *bottom <= height);
	if crop_width == 0 || crop_height == 0 {
		return Err(INVALID);
	}
	Ok([
		x as i32,
		(width - right.ok_or(INVALID)?) as i32,
		y as i32,
		(height - bottom.ok_or(INVALID)?) as i32,
	])
}
fn bound(pad: &gst::Pad, bytes: usize, failed: Arc<AtomicBool>) {
	pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
		if info.buffer().is_none_or(|buffer| buffer.size() > bytes) {
			failed.store(true, Ordering::Release);
			gst::PadProbeReturn::Drop
		} else {
			gst::PadProbeReturn::Ok
		}
	});
}

pub(super) fn raw(sample: &gst::Sample) -> Result<RawFrame, &'static str> {
	let info = video::VideoInfo::from_caps(sample.caps().ok_or(INVALID)?).map_err(|_| INVALID)?;
	if !matches!(
		info.format(),
		video::VideoFormat::Bgra | video::VideoFormat::P01010le
	) || !valid_dimensions(info.width(), info.height())
	{
		return Err(INVALID);
	}
	let buffer = sample.buffer().ok_or(INVALID)?;
	if buffer.size() > MAX_RAW_BYTES {
		return Err(INVALID);
	}
	let frame =
		video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).map_err(|_| INVALID)?;
	if info.format() == video::VideoFormat::P01010le {
		if info.width() % 2 != 0 || info.height() % 2 != 0 {
			return Err(INVALID);
		}
		let color = info.colorimetry();
		let transfer = match color.transfer().into_glib() {
			video::ffi::GST_VIDEO_TRANSFER_SMPTE2084 => 16,
			video::ffi::GST_VIDEO_TRANSFER_ARIB_STD_B67 => 18,
			_ => return Err(INVALID),
		};
		if color.primaries() != video::VideoColorPrimaries::Bt2020
			|| color.matrix() != video::VideoColorMatrix::Bt2020
		{
			return Err(INVALID);
		}
		let row = info.width() as usize * 2;
		let mut data = Vec::with_capacity(row * info.height() as usize * 3 / 2);
		for plane in 0..2 {
			let height = info.height() as usize >> plane;
			let stride = usize::try_from(frame.plane_stride()[plane]).map_err(|_| INVALID)?;
			let bytes = frame.plane_data(plane as u32).map_err(|_| INVALID)?;
			if stride < row || bytes.len() < stride * (height - 1) + row {
				return Err(INVALID);
			}
			if stride == row {
				data.extend_from_slice(&bytes[..row * height]);
			} else {
				for line in bytes.chunks(stride).take(height) {
					data.extend_from_slice(&line[..row]);
				}
			}
		}
		return Ok(RawFrame {
			width: info.width(),
			height: info.height(),
			stride: row,
			data,
			format: crate::screen::RawFormat::P010 {
				transfer,
				primaries: 9,
				matrix: 9,
				full_range: color.range() == video::VideoColorRange::Range0_255,
				peak_nits: 1000,
			},
		});
	}
	let stride = usize::try_from(frame.plane_stride()[0]).map_err(|_| INVALID)?;
	let row = info.width() as usize * 4;
	let data = frame.plane_data(0).map_err(|_| INVALID)?;
	let required = stride
		.checked_mul(info.height() as usize - 1)
		.and_then(|bytes| bytes.checked_add(row))
		.ok_or(INVALID)?;
	if stride < row || data.len() < required {
		return Err(INVALID);
	}
	let bytes = row.checked_mul(info.height() as usize).ok_or(INVALID)?;
	if required > MAX_RAW_BYTES || bytes > MAX_RAW_BYTES {
		return Err(INVALID);
	}
	let pixels = if stride == row {
		data[..bytes].to_vec()
	} else {
		let mut pixels = Vec::with_capacity(bytes);
		for source in data.chunks(stride).take(info.height() as usize) {
			pixels.extend_from_slice(&source[..row]);
		}
		pixels
	};
	Ok(RawFrame {
		format: crate::screen::RawFormat::Bgra8,
		width: info.width(),
		height: info.height(),
		stride: row,
		data: pixels,
	})
}

#[cfg(test)]
mod tests {
	use super::super::Settings;
	use super::*;

	#[test]
	fn hdr_capture_preserves_p010_pq_and_returns_to_sdr() {
		gst::init().unwrap();
		let source = app::AppSrc::builder()
			.is_live(true)
			.format(gst::Format::Time)
			.block(false)
			.build();
		source.set_max_bytes(MAX_RAW_BYTES as u64);
		let request = RequestSettings {
			source: super::super::SourceId::Portal,
			resolution: client_core::screen::Resolution::Source,
			fps: 30,
			cursor: false,
			audio: false,
		};
		let capture = Capture::new(
			request,
			source.clone().upcast(),
			Arc::new(AtomicBool::new(false)),
			Arc::new(AtomicBool::new(true)),
			Arc::new(AtomicBool::new(true)),
			|| true,
		)
		.unwrap();
		let mut timestamp = 0;
		for (hdr, crop) in [
			(true, None),
			(true, Some((160, 90, 320, 180))),
			(false, None),
			(true, None),
		] {
			let format = if hdr {
				video::VideoFormat::P01010le
			} else {
				video::VideoFormat::Bgra
			};
			let info = video::VideoInfo::builder(format, 640, 360)
				.fps(gst::Fraction::new(30, 1))
				.build()
				.unwrap();
			let mut caps = info.to_caps().unwrap();
			if hdr {
				caps.make_mut()
					.structure_mut(0)
					.unwrap()
					.set("colorimetry", "bt2100-pq");
			}
			source.set_caps(Some(&caps));
			for _ in 0..3 {
				let mut pixels = vec![128; info.size()];
				if hdr {
					for pixel in pixels.as_chunks_mut::<2>().0 {
						pixel.copy_from_slice(&(512_u16 << 6).to_le_bytes());
					}
					for (y, row) in pixels
						.chunks_mut(info.stride()[0] as usize)
						.take(360)
						.enumerate()
					{
						for (x, pixel) in
							row[..640 * 2].as_chunks_mut::<2>().0.iter_mut().enumerate()
						{
							let inside = crop.is_none()
								|| ((160..480).contains(&x) && (90..270).contains(&y));
							let luma = if inside { 515_u16 } else { 64_u16 };
							pixel.copy_from_slice(&(luma << 6).to_le_bytes());
						}
					}
				}
				let mut buffer = gst::Buffer::from_mut_slice(pixels);
				let buffer_mut = buffer.get_mut().unwrap();
				buffer_mut.set_pts(gst::ClockTime::from_mseconds(timestamp));
				buffer_mut.set_duration(gst::ClockTime::from_mseconds(33));
				if let Some(crop) = crop {
					video::VideoCropMeta::add(buffer_mut, crop);
				}
				timestamp += 34;
				source.push_buffer(buffer).unwrap();
			}
			let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
			loop {
				assert!(
					!capture.failed(),
					"capture failed during HDR/SDR negotiation"
				);
				assert!(
					std::time::Instant::now() < deadline,
					"capture format did not change"
				);
				let Some(sample) = capture
					.frames
					.try_pull_sample(gst::ClockTime::from_mseconds(100))
				else {
					continue;
				};
				let output = video::VideoInfo::from_caps(sample.caps().unwrap()).unwrap();
				let dimensions = crop.map_or((640, 360), |(_, _, width, height)| (width, height));
				if output.format() != format || (output.width(), output.height()) != dimensions {
					continue;
				}
				let frame = raw(&sample).unwrap();
				assert_eq!((frame.width, frame.height), dimensions);
				if hdr {
					assert_eq!(
						output.colorimetry().primaries(),
						video::VideoColorPrimaries::Bt2020
					);
					assert_eq!(
						output.colorimetry().matrix(),
						video::VideoColorMatrix::Bt2020
					);
					assert_eq!(
						output.colorimetry().transfer().into_glib(),
						video::ffi::GST_VIDEO_TRANSFER_SMPTE2084
					);
					assert!(matches!(
						frame.format,
						crate::screen::RawFormat::P010 {
							transfer: 16,
							primaries: 9,
							matrix: 9,
							full_range: false,
							..
						}
					));
					let mut luma = frame.data[..(frame.width * frame.height * 2) as usize]
						.as_chunks::<2>()
						.0
						.iter()
						.map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]) >> 6);
					// The two format conversions can each add one code of Bayer dithering.
					assert!(
						luma.clone().all(|value| value.abs_diff(515) <= 2),
						"HDR crop must exclude surrounding pixels: crop={crop:?}"
					);
					assert!(
						luma.any(|value| value % 4 != 0),
						"HDR capture must retain precision beyond eight bits"
					);
				} else {
					assert!(matches!(frame.format, crate::screen::RawFormat::Bgra8));
				}
				break;
			}
		}
	}

	#[test]
	fn rgb_hdr_capture_negotiates_bt2100_pq_and_hlg_and_returns_to_sdr() {
		gst::init().unwrap();
		let source = app::AppSrc::builder()
			.is_live(true)
			.format(gst::Format::Time)
			.block(false)
			.build();
		source.set_max_bytes(MAX_RAW_BYTES as u64);
		let request = RequestSettings {
			source: super::super::SourceId::Portal,
			resolution: client_core::screen::Resolution::Source,
			fps: 30,
			cursor: false,
			audio: false,
		};
		let capture = Capture::new(
			request,
			source.clone().upcast(),
			Arc::new(AtomicBool::new(false)),
			Arc::new(AtomicBool::new(true)),
			Arc::new(AtomicBool::new(true)),
			|| true,
		)
		.unwrap();
		let mut timestamp = 0;
		for (format_name, colorimetry, expected_format, expected_transfer) in [
			// GStreamer numeric colorimetry is range:matrix:transfer:primaries:
			// 1:1:14:7 = full-range RGB + SMPTE2084 (PQ) + BT.2020,
			// 1:1:15:7 = full-range RGB + ARIB_STD_B67 (HLG) + BT.2020.
			(
				"RGBA64_LE",
				Some("1:1:14:7"),
				video::VideoFormat::P01010le,
				Some((video::ffi::GST_VIDEO_TRANSFER_SMPTE2084, 16_u8)),
			),
			(
				"RGBA64_LE",
				Some("1:1:15:7"),
				video::VideoFormat::P01010le,
				Some((video::ffi::GST_VIDEO_TRANSFER_ARIB_STD_B67, 18_u8)),
			),
			("BGRA", None, video::VideoFormat::Bgra, None),
		] {
			let mut builder = gst::Caps::builder("video/x-raw")
				.field("format", format_name)
				.field("width", 640_i32)
				.field("height", 360_i32)
				.field("framerate", gst::Fraction::new(30, 1));
			if let Some(colorimetry) = colorimetry {
				builder = builder.field("colorimetry", colorimetry);
			}
			let caps = builder.build();
			let info = video::VideoInfo::from_caps(&caps).unwrap();
			source.set_caps(Some(&caps));
			for _ in 0..3 {
				let pixels = vec![128_u8; info.size()];
				let mut buffer = gst::Buffer::from_mut_slice(pixels);
				let buffer_mut = buffer.get_mut().unwrap();
				buffer_mut.set_pts(gst::ClockTime::from_mseconds(timestamp));
				buffer_mut.set_duration(gst::ClockTime::from_mseconds(33));
				timestamp += 34;
				source.push_buffer(buffer).unwrap();
			}
			let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
			loop {
				assert!(
					!capture.failed(),
					"capture failed during RGB HDR/SDR negotiation"
				);
				assert!(
					std::time::Instant::now() < deadline,
					"capture did not negotiate {format_name} {colorimetry:?}"
				);
				let Some(sample) = capture
					.frames
					.try_pull_sample(gst::ClockTime::from_mseconds(100))
				else {
					continue;
				};
				let output = video::VideoInfo::from_caps(sample.caps().unwrap()).unwrap();
				if output.format() != expected_format {
					continue;
				}
				if let Some((gst_transfer, _)) = expected_transfer
					&& output.colorimetry().transfer().into_glib() != gst_transfer
				{
					continue;
				}
				let frame = raw(&sample).unwrap();
				assert_eq!((frame.width, frame.height), (640, 360));
				if let Some((gst_transfer, cicp_transfer)) = expected_transfer {
					assert_eq!(
						output.colorimetry().primaries(),
						video::VideoColorPrimaries::Bt2020
					);
					assert_eq!(
						output.colorimetry().matrix(),
						video::VideoColorMatrix::Bt2020
					);
					assert_eq!(output.colorimetry().transfer().into_glib(), gst_transfer);
					assert!(matches!(
						frame.format,
						crate::screen::RawFormat::P010 {
							transfer,
							primaries: 9,
							matrix: 9,
							full_range: false,
							..
						} if transfer == u32::from(cicp_transfer)
					));
				} else {
					assert!(matches!(frame.format, crate::screen::RawFormat::Bgra8));
				}
				break;
			}
		}
	}

	#[test]
	fn source_geometry_resolves_and_renegotiates_without_reopening_capture() {
		gst::init().unwrap();
		let source = gst::ElementFactory::make("appsrc")
			.property("is-live", true)
			.property("format", gst::Format::Time)
			.property("block", false)
			.build()
			.unwrap()
			.downcast::<app::AppSrc>()
			.unwrap();
		source.set_max_bytes(MAX_RAW_BYTES as u64);
		let request = RequestSettings {
			source: super::super::SourceId::Portal,
			resolution: client_core::screen::Resolution::Source,
			fps: 30,
			cursor: false,
			audio: false,
		};
		let capture = Capture::new(
			request,
			source.clone().upcast(),
			Arc::new(AtomicBool::new(false)),
			Arc::new(AtomicBool::new(true)),
			Arc::new(AtomicBool::new(true)),
			|| true,
		)
		.unwrap();
		assert!(capture.resolved.lock().unwrap().is_none());
		let mut timestamp = 0;
		for (width, height) in [(640, 480), (1280, 800), (480, 640), (321, 241)] {
			let info = video::VideoInfo::builder(video::VideoFormat::Bgra, width, height)
				.fps(gst::Fraction::new(30, 1))
				.build()
				.unwrap();
			source.set_caps(Some(&info.to_caps().unwrap()));
			for _ in 0..2 {
				let mut buffer = gst::Buffer::from_mut_slice(vec![128; info.size()]);
				buffer
					.get_mut()
					.unwrap()
					.set_pts(gst::ClockTime::from_mseconds(timestamp));
				buffer
					.get_mut()
					.unwrap()
					.set_duration(gst::ClockTime::from_mseconds(33));
				timestamp += 34;
				source.push_buffer(buffer).unwrap();
			}
			let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
			loop {
				assert!(
					std::time::Instant::now() < deadline,
					"resized capture did not renegotiate"
				);
				let sample = capture
					.frames
					.try_pull_sample(gst::ClockTime::from_mseconds(100));
				if let Some(sample) = sample {
					let frame = raw(&sample).unwrap();
					if (frame.width, frame.height) == (width / 2 * 2, height / 2 * 2) {
						let settings = capture.resolved.lock().unwrap().unwrap().settings;
						assert_eq!(
							(settings.width, settings.height),
							(frame.width, frame.height)
						);
						assert!(!capture.failed());
						break;
					}
				}
			}
		}
	}

	#[test]
	fn refresh_recaptures_an_idle_source_for_the_pending_keyframe() {
		gst::init().unwrap();
		let source = gst::parse::bin_from_description(
			"videotestsrc name=fixture is-live=true pattern=red ! \
			capsfilter caps=\"video/x-raw,format=BGRA,width=854,height=480,framerate=30/1\"",
			true,
		)
		.unwrap();
		let fixture = source.by_name("fixture").unwrap();
		let source = source.upcast::<gst::Element>();
		// Emit only the first picture of each capture session, then simulate a
		// damage-driven desktop with no updates or keepalive buffers.
		let delivered = Arc::new(AtomicBool::new(false));
		source.static_pad("src").unwrap().add_probe(
			gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM,
			move |_, info| {
				match &info.data {
					Some(gst::PadProbeData::Event(event))
						if matches!(event.view(), gst::EventView::StreamStart(_)) =>
					{
						delivered.store(false, Ordering::Release);
					}
					Some(gst::PadProbeData::Buffer(_))
						if delivered.swap(true, Ordering::AcqRel) =>
					{
						return gst::PadProbeReturn::Drop;
					}
					_ => {}
				}
				gst::PadProbeReturn::Ok
			},
		);
		let settings = Settings {
			source: super::super::SourceId::Portal,
			width: 854,
			height: 480,
			fps: 30,
			cursor: false,
			audio: false,
		};
		let capture = Capture::new(
			settings,
			source.clone(),
			Arc::new(AtomicBool::new(false)),
			Arc::new(AtomicBool::new(true)),
			Arc::new(AtomicBool::new(true)),
			|| true,
		)
		.unwrap();
		let old = raw(&capture
			.frames
			.try_pull_sample(gst::ClockTime::from_seconds(5))
			.unwrap())
		.unwrap();
		assert!(
			capture
				.frames
				.try_pull_sample(gst::ClockTime::from_mseconds(100))
				.is_none()
		);
		fixture.set_property_from_str("pattern", "blue");
		capture.request_frame().unwrap();
		let fresh = raw(&capture
			.frames
			.try_pull_sample(gst::ClockTime::from_seconds(5))
			.unwrap())
		.unwrap();
		assert_ne!(fresh.data, old.data);
		assert!(
			fresh
				.data
				.as_chunks::<4>()
				.0
				.iter()
				.all(|pixel| *pixel == [255, 0, 0, 255])
		);
		let mut latest = None;
		assert!(super::super::retain_screen_frame(&mut latest, Some(fresh), true, true).unwrap());
		assert!(super::super::retain_screen_frame(&mut latest, None, true, true).unwrap());
		assert!(!capture.failed());
	}

	#[test]
	fn source_crop_rejects_invalid_rectangles_and_resets_for_uncropped_frames() {
		assert_eq!(
			crop_edges(Some((160, 90, 320, 180)), (640, 360)),
			Ok([160, 160, 90, 90])
		);
		assert_eq!(crop_edges(Some((0, 0, 640, 360)), (640, 360)), Ok([0; 4]));
		assert_eq!(crop_edges(None, (640, 360)), Ok([0; 4]));
		for rect in [
			(0, 0, 0, 360),
			(0, 0, 640, 0),
			(320, 0, 640, 360),
			(0, 180, 640, 360),
			(u32::MAX, 0, 2, 360),
		] {
			assert!(crop_edges(Some(rect), (640, 360)).is_err());
		}
		assert!(crop_edges(None, (7681, 4320)).is_err());
		assert!(crop_edges(None, (7680, 4321)).is_err());
		assert_eq!(crop_edges(None, (7680, 4320)), Ok([0; 4]));
	}

	#[test]
	fn raw_capture_accepts_both_8k_axes_and_rejects_oversized_dimensions() {
		gst::init().unwrap();
		// Exercise the mapping/copy path at each maximum axis without retaining a
		// full 126.6 MiB picture in the default test harness.
		for (width, height) in [(7680, 2), (2, 4320), (2, 7680)] {
			let info = video::VideoInfo::builder(video::VideoFormat::Bgra, width, height)
				.build()
				.unwrap();
			let caps = info.to_caps().unwrap();
			let buffer = gst::Buffer::from_mut_slice(vec![19u8; info.size()]);
			let sample = gst::Sample::builder().caps(&caps).buffer(&buffer).build();
			let frame = raw(&sample).expect("bounded native 8K geometry");
			assert_eq!((frame.width, frame.height), (width, height));
			assert_eq!(frame.stride, width as usize * 4);
			assert_eq!(frame.data.len(), width as usize * height as usize * 4);
			assert!(frame.data.iter().all(|byte| *byte == 19));
		}
		for (width, height) in [(7681, 2), (2, 7681), (4321, 4321)] {
			let info = video::VideoInfo::builder(video::VideoFormat::Bgra, width, height)
				.build()
				.unwrap();
			let caps = info.to_caps().unwrap();
			let buffer = gst::Buffer::from_mut_slice(Vec::<u8>::new());
			let sample = gst::Sample::builder().caps(&caps).buffer(&buffer).build();
			assert!(raw(&sample).is_err());
		}
	}

	#[test]
	fn portal_crop_excludes_surrounding_pixels_from_preview_and_raw_frames() {
		gst::init().unwrap();
		let source = gst::parse::bin_from_description(
			"videotestsrc is-live=true ! capsfilter caps=\"video/x-raw,format=BGRA,width=640,height=360\"",
			true,
		)
		.unwrap()
		.upcast::<gst::Element>();
		source
			.static_pad("src")
			.unwrap()
			.add_probe(gst::PadProbeType::BUFFER, |_, info| {
				let Some(gst::PadProbeData::Buffer(buffer)) = &mut info.data else {
					return gst::PadProbeReturn::Drop;
				};
				let buffer = buffer.make_mut();
				{
					let mut map = buffer.map_writable().unwrap();
					assert_eq!(map.len(), 640 * 360 * 4);
					for (y, row) in map.as_chunks_mut::<{ 640 * 4 }>().0.iter_mut().enumerate() {
						for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
							pixel.copy_from_slice(
								if (160..480).contains(&x) && (90..270).contains(&y) {
									&[0, 255, 0, 255]
								} else {
									&[0, 0, 255, 255]
								},
							);
						}
					}
				}
				video::VideoCropMeta::add(buffer, (160, 90, 320, 180));
				gst::PadProbeReturn::Ok
			});
		let settings = Settings {
			source: super::super::SourceId::Display(1),
			width: 1280,
			height: 720,
			fps: 30,
			cursor: true,
			audio: false,
		};
		let ready = Arc::new(AtomicBool::new(false));
		let capture = Capture::new(
			settings,
			source,
			Arc::new(AtomicBool::new(false)),
			ready.clone(),
			Arc::new(AtomicBool::new(true)),
			|| true,
		)
		.unwrap();
		let preview = capture
			.preview
			.try_pull_sample(gst::ClockTime::from_seconds(5))
			.expect("cropped preview");
		assert!(!capture.failed());
		assert!(
			capture
				.frames
				.try_pull_sample(gst::ClockTime::ZERO)
				.is_none()
		);
		let preview = raw(&preview).unwrap();
		assert_eq!((preview.width, preview.height), (640, 360));
		assert!(
			preview
				.data
				.as_chunks::<4>()
				.0
				.iter()
				.all(|pixel| *pixel == [0, 255, 0, 255])
		);
		ready.store(true, Ordering::Release);
		let frame = capture
			.frames
			.try_pull_sample(gst::ClockTime::from_seconds(5))
			.expect("cropped raw frame");
		assert!(!capture.failed());
		let frame = raw(&frame).unwrap();
		assert_eq!((frame.width, frame.height), (320, 180));
		assert!(
			frame
				.data
				.as_chunks::<4>()
				.0
				.iter()
				.all(|pixel| *pixel == [0, 255, 0, 255])
		);
	}
}
