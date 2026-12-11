//! The native reader belongs to this app and never participates in voice transmission.
use crate::Desktop;
use eframe::egui;

impl Desktop {
	pub(crate) fn sync_message_speech(&mut self, ctx: &egui::Context) {
		if self.messaging.streamer_mode_disables_sounds() {
			if let Some(speaker) = &self.message_speaker {
				let _ = speaker.replace(None);
			}
			self.message_speech_target = None;
			self.pending_auto_tts = None;
			let _ = self.messaging.take_message_speech();
			self.messaging.finish_message_speech(None);
			return;
		}
		let rate = self.messaging.notification_options.tts_rate_percent;
		if let Some((generation, channel, message)) = self.message_speech_target
			&& !self
				.messaging
				.message_speech_allowed(&self.state, generation, channel, message)
		{
			if let Some(speaker) = &self.message_speaker {
				let _ = speaker.replace(None);
			}
			self.message_speech_target = None;
			self.messaging.finish_message_speech(None);
		}
		if let Some(request) = self.messaging.take_message_speech() {
			if self.fixture_only || self.state.demo {
				self.messaging.finish_message_speech(Some(
					"System speech is disabled in this synthetic preview.",
				));
				return;
			}
			if request.text.is_some()
				&& !self.messaging.message_speech_allowed(
					&self.state,
					request.generation,
					request.channel,
					request.message,
				) {
				return;
			}
			if self.message_speaker.is_none() && request.text.is_some() {
				let wake = ctx.clone();
				match platform::message_speech::Speaker::new(move || wake.request_repaint()) {
					Ok(speaker) => self.message_speaker = Some(speaker),
					Err(error) => {
						self.messaging.finish_message_speech(Some(error));
						return;
					}
				}
			}
			self.message_speech_target = request
				.text
				.as_ref()
				.map(|_| (request.generation, request.channel, request.message));
			if let Some(speaker) = &self.message_speaker
				&& let Err(error) = speaker.replace_with_rate(request.text, rate)
			{
				self.message_speech_target = None;
				self.messaging.finish_message_speech(Some(error));
			}
		} else if let Some((generation, text)) = self.pending_auto_tts.take()
			&& !self.fixture_only
			&& !self.state.demo
			&& generation == self.state.generation
			&& self.message_speech_target.is_none()
		{
			if self.message_speaker.is_none() {
				let wake = ctx.clone();
				if let Ok(speaker) =
					platform::message_speech::Speaker::new(move || wake.request_repaint())
				{
					self.message_speaker = Some(speaker);
				}
			}
			if let Some(speaker) = &self.message_speaker {
				let _ = speaker.replace_with_rate(Some(text), rate);
			}
		}
		if let Some(result) = self
			.message_speaker
			.as_ref()
			.and_then(|speaker| speaker.poll())
		{
			self.message_speech_target = None;
			self.messaging.finish_message_speech(result.err());
		}
	}
}
