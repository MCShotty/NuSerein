//! Bounded group icon encoding shared by the native picker and HTTP boundary.
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[derive(serde::Deserialize)]
pub struct MembersDto {
	pub id: model::Id,
	#[serde(rename = "type")]
	pub kind: u8,
	#[serde(default)]
	pub guild_id: Option<model::Id>,
	pub owner_id: model::Id,
	#[serde(deserialize_with = "crate::lossy::bounded_vec::<_, _, 9>")]
	pub recipients: Vec<crate::UserDto>,
}

pub const MAX_GROUP_ICON_PNG_BYTES: usize = 256 * 1024;
pub const MAX_ICON_DATA_URI: usize = 22 + 4 * MAX_GROUP_ICON_PNG_BYTES.div_ceil(3);
pub const MAX_ANIMATED_IMAGE_BYTES: usize = model::server_settings::MAX_GIF_IMAGE_BYTES;
pub const MAX_ANIMATED_IMAGE_DATA_URI: usize = model::server_settings::MAX_GIF_DATA_URI;

fn valid_png(png: &[u8], edge: u32) -> bool {
	(1..=512).contains(&edge)
		&& png.len() >= 33
		&& png.len() <= MAX_GROUP_ICON_PNG_BYTES
		&& png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
		&& [16, 20].into_iter().all(|offset| {
			(1..=edge).contains(&u32::from_be_bytes(
				png[offset..offset + 4].try_into().unwrap(),
			))
		})
}

fn valid_gif(gif: &[u8], max_bytes: usize, max_edge: u32) -> bool {
	(1..=4096).contains(&max_edge)
		&& gif.len() >= 14
		&& gif.len() <= max_bytes
		&& (gif.starts_with(b"GIF87a") || gif.starts_with(b"GIF89a"))
		&& gif.last() == Some(&0x3b)
		&& [6, 8].into_iter().all(|offset| {
			(1..=max_edge).contains(&u32::from(u16::from_le_bytes(
				gif[offset..offset + 2].try_into().unwrap(),
			)))
		})
}

pub fn icon_data_uri(png: &[u8]) -> Option<String> {
	image_data_uri(png, 256)
}

/// Native Guide/profile artwork uses the same byte bound with an explicit prepared edge.
pub fn image_data_uri(png: &[u8], edge: u32) -> Option<String> {
	valid_png(png, edge).then(|| {
		let mut uri = format!("data:image/png;base64,{}", STANDARD.encode(png));
		uri.shrink_to_fit();
		uri
	})
}

/// Animated GIF data URI for user avatars/banners and server icons, bounded by bytes and canvas.
pub fn gif_data_uri(gif: &[u8]) -> Option<String> {
	valid_gif(gif, MAX_ANIMATED_IMAGE_BYTES, 4096).then(|| {
		let mut uri = format!("data:image/gif;base64,{}", STANDARD.encode(gif));
		uri.shrink_to_fit();
		uri
	})
}

pub fn valid_icon_data_uri(uri: &str) -> bool {
	valid_image_data_uri(uri, 256)
}

pub fn valid_image_data_uri(uri: &str, edge: u32) -> bool {
	uri.len() <= MAX_ICON_DATA_URI
		&& uri
			.strip_prefix("data:image/png;base64,")
			.is_some_and(|data| STANDARD.decode(data).is_ok_and(|png| valid_png(&png, edge)))
}

pub fn valid_gif_data_uri(uri: &str) -> bool {
	uri.len() <= MAX_ANIMATED_IMAGE_DATA_URI
		&& uri
			.strip_prefix("data:image/gif;base64,")
			.is_some_and(|data| {
				STANDARD
					.decode(data)
					.is_ok_and(|gif| valid_gif(&gif, MAX_ANIMATED_IMAGE_BYTES, 4096))
			})
}

/// Server icons accept prepared PNGs up to 512 px or bounded animated GIFs up to 2 MiB.
pub fn valid_server_icon_data_uri(uri: &str) -> bool {
	valid_image_data_uri(uri, 512) || valid_gif_data_uri(uri)
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn group_icon_encoding_is_bounded_and_requires_png_dimensions() {
		let mut png =
			b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x80\0\0\0\x80\0\0\0\0\0\0\0\0\0".to_vec();
		let uri = icon_data_uri(&png).unwrap();
		assert!(valid_icon_data_uri(&uri));
		assert!(!valid_icon_data_uri("data:image/png;base64,bad!"));
		png[18] = 2;
		assert!(icon_data_uri(&png).is_none());
		assert!(icon_data_uri(&vec![0; MAX_GROUP_ICON_PNG_BYTES + 1]).is_none());
	}
	#[test]
	fn guide_artwork_accepts_512_pixels_without_weakening_group_icon_bounds() {
		let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
		png.extend_from_slice(&512u32.to_be_bytes());
		png.extend_from_slice(&170u32.to_be_bytes());
		png.resize(33, 0);
		assert!(icon_data_uri(&png).is_none());
		let uri = image_data_uri(&png, 512).unwrap();
		assert!(valid_image_data_uri(&uri, 512));
		assert!(!valid_icon_data_uri(&uri));
		assert!(image_data_uri(&png, 513).is_none());
		png[16..20].copy_from_slice(&513u32.to_be_bytes());
		assert!(image_data_uri(&png, 512).is_none());
	}
	#[test]
	fn server_icon_accepts_bounded_gif_without_weakening_group_icon_png_bound() {
		let mut gif = b"GIF89a".to_vec();
		gif.extend_from_slice(&128u16.to_le_bytes());
		gif.extend_from_slice(&128u16.to_le_bytes());
		gif.extend_from_slice(&[0, 0, 0, 0x3b]);
		let uri = gif_data_uri(&gif).unwrap();
		assert!(uri.starts_with("data:image/gif;base64,"));
		assert!(valid_gif_data_uri(&uri));
		assert!(valid_server_icon_data_uri(&uri));
		assert!(!valid_icon_data_uri(&uri));
		let mut bad_trailer = gif.clone();
		*bad_trailer.last_mut().unwrap() = 0x00;
		assert!(gif_data_uri(&bad_trailer).is_none());
		let mut huge = b"GIF89a".to_vec();
		huge.extend_from_slice(&4097u16.to_le_bytes());
		huge.extend_from_slice(&128u16.to_le_bytes());
		huge.extend_from_slice(&[0, 0, 0, 0x3b]);
		assert!(gif_data_uri(&huge).is_none());
	}
}
