//! Provider GIF results relayed by the service: bounded strings, fixed hosts, static previews.

pub const GIF_PAGE_SIZE: usize = 50;
pub const GIF_CATEGORIES: usize = 32;
pub const MAX_GIF_BYTES: usize = 96 * 1024;
pub const MAX_GIF_FAVORITES: usize = 100;
const MAX_URL: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gif {
	pub id: String,
	pub title: String,
	/// Provider page address; this is the text sent when the GIF is chosen.
	pub url: String,
	/// Allowed image preview, provider video clip or Discord-hosted favorite media.
	/// Anything but an image preview plays through the bounded embed media pipeline.
	pub preview: String,
	pub width: u32,
	pub height: u32,
}
impl Gif {
	pub fn bytes(&self) -> usize {
		size_of::<Self>()
			+ self.id.capacity()
			+ self.title.capacity()
			+ self.url.capacity()
			+ self.preview.capacity()
	}
	pub fn valid(&self) -> bool {
		(1..=64).contains(&self.id.len())
			&& self
				.id
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
			&& self.title.len() <= 256
			&& !self.title.chars().any(char::is_control)
			&& valid_gif_favorite_url(&self.url)
			&& valid_gif_favorite_source(&self.preview)
			&& (1..=4096).contains(&self.width)
			&& (1..=4096).contains(&self.height)
			&& self.bytes() <= 4608
	}
}

fn has_dot_dot_segment(path: &str) -> bool {
	path.split('/').any(|segment| {
		segment == ".."
			|| segment.eq_ignore_ascii_case("%2e%2e")
			|| segment.eq_ignore_ascii_case("%2e.")
			|| segment.eq_ignore_ascii_case(".%2e")
	})
}

fn has_extension(url: &str, extensions: &[&str]) -> bool {
	let path = url.split(['?', '#']).next().unwrap_or(url);
	extensions.iter().any(|extension| {
		path.len() >= extension.len()
			&& path
				.get(path.len() - extension.len()..)
				.is_some_and(|tail| tail.eq_ignore_ascii_case(extension))
	})
}

/// Admitted Discord external media proxy host (`images-ext-1.discordapp.net`, etc.).
pub fn is_discord_images_ext_host(host: &str) -> bool {
	host.strip_prefix("images-ext-")
		.and_then(|rest| rest.strip_suffix(".discordapp.net"))
		.is_some_and(|digits| {
			(1..=2).contains(&digits.len())
				&& digits.bytes().all(|b| b.is_ascii_digit())
				&& digits != "0"
				&& digits != "00"
		})
}

fn https_path(url: &str, hosts: &[&str], allow_query: bool) -> bool {
	url.len() <= MAX_URL
		&& url
			.bytes()
			.all(|b| b.is_ascii_graphic() && b != b'\\' && b != b'#' && (allow_query || b != b'?'))
		&& hosts.iter().any(|host| {
			url.strip_prefix("https://")
				.and_then(|rest| rest.strip_prefix(host))
				.and_then(|rest| rest.strip_prefix('/'))
				.is_some_and(|rest| {
					let path = rest.split('?').next().unwrap_or(rest);
					!path.is_empty() && !path.starts_with('/') && !has_dot_dot_segment(path)
				})
		})
}

/// KLIPY results and previously saved Tenor favorites may be shared.
pub fn valid_gif_url(url: &str) -> bool {
	https_path(
		url,
		&[
			"klipy.com",
			"static.klipy.com",
			"static1.klipy.com",
			"static2.klipy.com",
			"tenor.com",
			"media.tenor.com",
			"media1.tenor.com",
		],
		false,
	)
}

/// Allow only provider media hosts and supported image formats.
pub fn valid_gif_preview(url: &str) -> bool {
	https_path(
		url,
		&[
			"media.tenor.com",
			"media1.tenor.com",
			"c.tenor.com",
			"static.klipy.com",
			"static1.klipy.com",
			"static2.klipy.com",
			"media.giphy.com",
			"media0.giphy.com",
			"media1.giphy.com",
			"media2.giphy.com",
			"media3.giphy.com",
			"media4.giphy.com",
			"i.giphy.com",
			"i.imgur.com",
		],
		true,
	) && has_extension(url, &[".png", ".gif", ".jpg", ".jpeg", ".webp"])
}

/// Retain synchronized video metadata without enabling network preview decoding.
pub fn valid_gif_video_source(url: &str) -> bool {
	https_path(
		url,
		&[
			"media.tenor.com",
			"media1.tenor.com",
			"c.tenor.com",
			"static.klipy.com",
			"static1.klipy.com",
			"static2.klipy.com",
			"media.giphy.com",
			"media0.giphy.com",
			"media1.giphy.com",
			"media2.giphy.com",
			"media3.giphy.com",
			"media4.giphy.com",
			"i.giphy.com",
			"i.imgur.com",
		],
		true,
	) && has_extension(url, &[".mp4", ".webm", ".mov"])
}

/// Discord attachment or proxied media, as stored by GIFs favorited from messages.
/// Signed attachment queries are kept verbatim; they are part of the address.
pub fn valid_discord_media_url(url: &str) -> bool {
	if url.len() > MAX_URL
		|| !url
			.bytes()
			.all(|b| b.is_ascii_graphic() && b != b'\\' && b != b'#')
	{
		return false;
	}
	let Some((host, rest)) = url
		.strip_prefix("https://")
		.and_then(|rest| rest.split_once('/'))
	else {
		return false;
	};
	if !matches!(host, "cdn.discordapp.com" | "media.discordapp.net")
		&& !is_discord_images_ext_host(host)
	{
		return false;
	}
	let path = rest.split('?').next().unwrap_or(rest);
	(path.starts_with("attachments/") || path.starts_with("external/"))
		&& !path.ends_with('/')
		&& !has_dot_dot_segment(path)
}

/// A favorite may share any bounded HTTPS page. This does not authorize fetching it;
/// previews still require an admitted provider or Discord media source.
pub fn valid_gif_favorite_url(url: &str) -> bool {
	if url.len() > MAX_URL
		|| !url
			.bytes()
			.all(|b| b.is_ascii_graphic() && b != b'\\' && b != b'#')
	{
		return false;
	}
	let Some((host, path)) = url
		.strip_prefix("https://")
		.and_then(|rest| rest.split_once('/'))
	else {
		return false;
	};
	!path.is_empty()
		&& host.contains('.')
		&& host.split('.').all(|label| {
			!label.is_empty()
				&& !label.starts_with('-')
				&& !label.ends_with('-')
				&& label
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || b == b'-')
		})
}

/// Media a favorite may display.
pub fn valid_gif_favorite_source(url: &str) -> bool {
	valid_gif_preview(url) || valid_gif_video_source(url) || valid_discord_media_url(url)
}

/// Discord's favorite format: 2 for a video clip, 1 for an image.
pub fn gif_source_is_video(url: &str) -> bool {
	has_extension(url, &[".mp4", ".webm", ".mov"])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GifCategory {
	/// Opens a search for this name.
	pub name: String,
	/// Artwork on an allowed media host, shown behind the name.
	pub preview: Option<String>,
}
impl GifCategory {
	pub fn valid(&self) -> bool {
		(1..=64).contains(&self.name.len())
			&& !self.name.trim().is_empty()
			&& !self.name.chars().any(char::is_control)
			&& self.preview.as_deref().is_none_or(valid_gif_preview)
	}
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GifPage {
	pub gifs: Vec<Gif>,
	/// Trending categories, shown as tiles on the picker home.
	pub categories: Vec<GifCategory>,
}
impl GifPage {
	pub fn bytes(&self) -> usize {
		self.gifs.capacity() * size_of::<Gif>()
			+ self
				.gifs
				.iter()
				.map(|gif| gif.bytes() - size_of::<Gif>())
				.sum::<usize>()
			+ self.categories.capacity() * size_of::<GifCategory>()
			+ self
				.categories
				.iter()
				.map(|category| {
					category.name.capacity() + category.preview.as_ref().map_or(0, String::capacity)
				})
				.sum::<usize>()
	}
	pub fn valid(&self) -> bool {
		self.gifs.len() <= GIF_PAGE_SIZE
			&& self.categories.len() <= GIF_CATEGORIES
			&& self.bytes() <= MAX_GIF_BYTES
			&& self.gifs.iter().all(Gif::valid)
			&& self
				.gifs
				.iter()
				.enumerate()
				.all(|(i, gif)| self.gifs[..i].iter().all(|other| other.id != gif.id))
			&& self.categories.iter().all(GifCategory::valid)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn gif(id: &str) -> Gif {
		Gif {
			id: id.into(),
			title: "Synthetic wave".into(),
			url: "https://tenor.com/view/synthetic-wave-gif-1".into(),
			preview: "https://media.tenor.com/synthetic/AAAAe/wave.png".into(),
			width: 498,
			height: 280,
		}
	}

	#[test]
	fn gif_hosts_and_pages_are_bounded() {
		assert!(gif("a1").valid());
		let mut klipy = gif("klipy-1");
		klipy.url = "https://klipy.com/gifs/synthetic-wave".into();
		for host in ["static.klipy.com", "static1.klipy.com", "static2.klipy.com"] {
			for extension in ["png", "gif", "jpg", "jpeg", "webp"] {
				klipy.preview = format!("https://{host}/synthetic/wave.{extension}");
				assert!(klipy.valid());
			}
		}
		assert!(!valid_gif_preview(
			"https://static.klipy.com.evil.test/x.gif"
		));
		assert!(!valid_gif_preview("https://static.klipy.com/x.mp4"));
		assert!(!valid_gif_url("https://klipy.com.evil.test/gifs/x"));
		assert!(valid_gif_url("https://media.tenor.com/x/tenor.gif"));
		for url in [
			"http://tenor.com/view/x",
			"https://tenor.com.evil.example/view/x",
			"https://tenor.com//x",
			"https://tenor.com/view/x?y=1",
			"https://tenor.com/view/x#frag",
			"https://tenor.com/../x",
			"https://tenor.com/",
			"https://example.com/tenor.com/x",
			"https://tenor.com/view/x y",
		] {
			assert!(!valid_gif_url(url), "{url}");
		}
		assert!(valid_gif_preview("https://media.tenor.com/x/tenor.gif"));
		assert!(!valid_gif_preview("https://tenor.com/view/x.png"));
		let mut wrong = gif("a1");
		wrong.width = 0;
		assert!(!wrong.valid());
		let mut wrong = gif("a1");
		wrong.title = "bad\u{7}".into();
		assert!(!wrong.valid());
		assert!(!gif("").valid());
		assert!(!gif("a/1").valid());

		let page = GifPage {
			gifs: (0..GIF_PAGE_SIZE).map(|i| gif(&format!("g{i}"))).collect(),
			categories: ["happy", "dance"]
				.map(|name| GifCategory {
					name: name.into(),
					preview: Some(format!("https://static.klipy.com/synthetic/{name}.gif")),
				})
				.into(),
		};
		assert!(page.valid());
		assert!(page.bytes() <= MAX_GIF_BYTES);
		let mut duplicate = page.clone();
		duplicate.gifs[1].id = "g0".into();
		assert!(!duplicate.valid());
		let mut oversized = page.clone();
		oversized.gifs.push(gif("extra"));
		assert!(!oversized.valid());
		let mut blank = page.clone();
		blank.categories.push(GifCategory {
			name: "   ".into(),
			preview: None,
		});
		assert!(!blank.valid());
		let mut foreign = page.clone();
		foreign.categories[0].preview = Some("https://example.com/x.gif".into());
		assert!(!foreign.valid());
	}
	#[test]
	fn video_favorite_metadata_is_bounded_and_never_admitted_as_an_image_preview() {
		let mut favorite = gif("discord-video");
		favorite.preview = "https://media.tenor.com/synthetic/video.mp4".into();
		assert!(favorite.valid());
		assert!(!valid_gif_preview(&favorite.preview));
		favorite.preview = "https://media.tenor.com.evil.invalid/synthetic/video.mp4".into();
		assert!(!favorite.valid());
		favorite.preview.clear();
		assert!(!favorite.valid());
		favorite = gif("bounded");
		favorite.title.reserve(8192);
		assert!(!favorite.valid());
	}

	#[test]
	fn tenor_subdomains_case_insensitive_extensions_long_urls_and_double_dot_filenames_are_allowed()
	{
		assert!(valid_gif_url("https://media1.tenor.com/m/abc/tenor.gif"));
		assert!(valid_gif_preview(
			"https://media1.tenor.com/m/abc/tenor.WEBP?itemid=1"
		));
		assert!(valid_gif_preview(
			"https://media.tenor.com/m/abc/poster.JPG"
		));
		assert!(valid_gif_video_source(
			"https://media1.tenor.com/m/abc/clip.MP4?v=1"
		));
		assert!(valid_gif_video_source(
			"https://media.tenor.com/m/abc/clip.WEBM"
		));
		assert!(gif_source_is_video(
			"https://media1.tenor.com/m/abc/clip.MP4?v=1"
		));
		assert!(valid_discord_media_url(
			"https://cdn.discordapp.com/attachments/1/2/wait..what.GIF?ex=1&is=2&hm=3"
		));
		assert!(!valid_discord_media_url(
			"https://cdn.discordapp.com/attachments/1/../secret.gif"
		));
		assert!(!valid_discord_media_url(
			"https://cdn.discordapp.com/attachments/1/%2e%2e/secret.gif"
		));
		assert!(valid_discord_media_url(
			"https://images-ext-3.discordapp.net/external/abcdefghijklmnop/https/media.giphy.com/media/1/giphy.mp4"
		));
		assert!(!is_discord_images_ext_host("images-ext-0.discordapp.net"));
		assert!(!is_discord_images_ext_host("images-ext-100.discordapp.net"));
		assert!(is_discord_images_ext_host("images-ext-12.discordapp.net"));
		let long_signed = format!(
			"https://cdn.discordapp.com/attachments/1/2/{}.gif?ex=1&is=2&hm=3",
			"a".repeat(600)
		);
		assert!(valid_discord_media_url(&long_signed));
		let mut long_fav = gif("long-fav");
		long_fav.url = long_signed.clone();
		long_fav.preview = long_signed;
		assert!(long_fav.valid());
		assert!(valid_gif_preview(
			"https://media.giphy.com/media/1/giphy.gif"
		));
		assert!(valid_gif_preview(
			"https://media2.giphy.com/media/1/giphy.webp?cid=1"
		));
		assert!(valid_gif_preview("https://i.imgur.com/abc123.gif"));
		assert!(valid_gif_video_source(
			"https://media.giphy.com/media/1/giphy.mp4"
		));
		assert!(valid_gif_video_source(
			"https://media4.giphy.com/media/1/giphy.mp4"
		));
		assert!(valid_gif_video_source("https://i.giphy.com/1.mp4"));
		assert!(valid_gif_video_source("https://i.imgur.com/abc123.mp4"));
		assert!(!valid_gif_video_source(
			"https://media.giphy.com.evil.test/media/1/giphy.mp4"
		));
		assert!(!valid_gif_video_source("https://imgur.com/abc123.mp4"));
	}
}
