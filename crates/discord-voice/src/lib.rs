//! Discord DM and guild voice media. No bot manager, relay, or key persistence.
mod activity;
pub mod audio;
pub use audio::recording;
pub mod camera;
mod capture;
mod connection_diagnostics;
mod crypto;
mod diagnostics;
mod effects;
mod jitter;
mod mixer;
pub mod screen;
mod stream_playout;
mod stream_sync;
mod timer;
mod transport;
mod video;
pub mod video_capabilities;
mod video_encode;
pub(crate) use platform::video::ffmpeg as video_gpu;
mod video_receive;
mod video_sps;
pub use crypto::Identity;
pub use effects::{Effects, MAX_CLIP_SAMPLES};
pub use transport::{
	DISCONNECTED_BY_DISCORD, run, run_stream, run_with_identity, watch_stream,
	watch_stream_controlled, watch_stream_on_adapter, watch_stream_with_hardware,
};
pub use video_receive::{RemoteFrame, RemotePicture, VideoSink};
pub mod camera_video;

pub type Frame = [f32; 960];
/// Microphone PCM retains the privacy generation under which its callback began.
#[derive(Clone, Copy, Debug)]
pub struct CapturedFrame {
	pub generation: u64,
	pub pcm: Frame,
}
/// Allocation-free mixer attenuation (ducking) policy passed to the voice transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attenuation {
	/// Ducking percentage (`0..=100`). Zero disables attenuation.
	pub percent: u8,
	/// Duck remote voice and stream audio while the local user speaks.
	pub when_i_speak: bool,
	/// Duck stream audio and soundboard effects while other participants speak.
	pub when_others_speak: bool,
	/// Duck non-priority speakers and stream audio while a Priority Speaker speaks.
	pub priority_speaker: bool,
}
impl Default for Attenuation {
	fn default() -> Self {
		Self {
			percent: 0,
			when_i_speak: false,
			when_others_speak: true,
			priority_speaker: true,
		}
	}
}
#[derive(Clone, Copy)]
pub struct Controls {
	pub muted: bool,
	/// Separate from mute: only a current, explicitly accepted Stage speaker can send PCM.
	pub stage_speaker: bool,
	/// Current Audio::capture_generation(); rejects PCM queued before a privacy transition.
	pub capture_generation: u64,
	/// Local indicator threshold; independent of received participants.
	pub activity_threshold_db: i16,
	/// True when transmitting with Priority Speaker speaking flag (`MICROPHONE | PRIORITY`).
	pub priority_speaking: bool,
	/// Allocation-free audio ducking policy applied in the call mixer.
	pub attenuation: Attenuation,
	/// Zero means off; a new value invalidates frames from the previous camera instance.
	pub camera: u64,
	/// Immutable outgoing camera settings negotiated when the call starts.
	pub video: model::voice_settings::VideoSettings,
	/// Renderer-selected physical GPU for incoming media; unidentified means software.
	pub video_adapter: Option<model::VideoAdapter>,
	pub deafened: bool,
	/// Session-only playback percentages (0–200); zero user IDs are unused.
	pub user_volumes: [(u64, u16); 64],
	/// Watched stream playback percentage, independently muted with zero.
	pub stream_volume: u16,
	/// Participants whose incoming video decoding is locally disabled; zero entries are unused.
	pub disabled_video_users: [u64; 64],
	/// When true, drops all incoming call camera video and signals MEDIA_SINK_WANTS `{"any": 0}`.
	pub disable_incoming_video: bool,
}
impl Default for Controls {
	fn default() -> Self {
		Self {
			muted: false,
			stage_speaker: false,
			capture_generation: 0,
			activity_threshold_db: -45,
			priority_speaking: false,
			attenuation: Attenuation::default(),
			camera: 0,
			video: Default::default(),
			video_adapter: None,
			deafened: false,
			user_volumes: [(0, 100); 64],
			stream_volume: 100,
			disabled_video_users: [0; 64],
			disable_incoming_video: false,
		}
	}
}
pub enum Status {
	/// Advisory latest-value information; hosts must not queue it with call-control events.
	Diagnostics(std::sync::Arc<model::voice_diagnostics::ConnectionSnapshot>),
	Connecting,
	Discovering,
	TransportReady,
	CameraAvailable(bool),
	Securing,
	WaitingForPeer,
	Ready {
		privacy_code: String,
	},
	RemoteAudio,
	RemoteVideoFailed {
		user: u64,
		error: &'static str,
	},
	/// Latest active user IDs, zero-padded to the 64-participant limit.
	Speaking(Box<[u64; 64]>),
}

#[cfg(test)]
mod test_mls;

#[cfg(test)]
mod test_hpke;
