use crate::Id;
use serde::{Deserialize, Serialize};

pub const MAX_REACTIONS: usize = 64;

fn null_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
	d: D,
) -> Result<T, D::Error> {
	Option::<T>::deserialize(d).map(Option::unwrap_or_default)
}

fn bounded_emoji_roles<'de, D: serde::Deserializer<'de>>(
	d: D,
) -> Result<Option<Vec<Id>>, D::Error> {
	struct Roles;
	impl<'de> serde::de::Visitor<'de> for Roles {
		type Value = Option<Vec<Id>>;
		fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
			f.write_str("optional bounded emoji role list")
		}
		fn visit_none<E>(self) -> Result<Self::Value, E> {
			Ok(None)
		}
		fn visit_unit<E>(self) -> Result<Self::Value, E> {
			Ok(None)
		}
		fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
			struct Seq;
			impl<'de> serde::de::Visitor<'de> for Seq {
				type Value = Vec<Id>;
				fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
					f.write_str("at most 256 role IDs")
				}
				fn visit_seq<A: serde::de::SeqAccess<'de>>(
					self,
					mut seq: A,
				) -> Result<Vec<Id>, A::Error> {
					let mut roles = Vec::new();
					while let Some(id) = seq.next_element::<Id>()? {
						if roles.len() == 256 {
							return Err(serde::de::Error::custom("emoji role limit exceeded"));
						}
						roles.push(id);
					}
					roles.shrink_to_fit();
					Ok(roles)
				}
			}
			d.deserialize_seq(Seq).map(Some)
		}
	}
	d.deserialize_option(Roles)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReactionEmoji {
	pub id: Option<Id>,
	pub name: Option<String>,
}
impl ReactionEmoji {
	pub fn valid(&self) -> bool {
		let valid_id = self.id.is_none_or(|id| id.0 != 0);
		let valid_name = self.name.as_ref().is_none_or(|name| {
			(!name.is_empty() || self.id.is_some())
				&& name.len() <= 128
				&& !name.chars().any(char::is_control)
		});
		valid_id && valid_name && (self.id.is_some() || self.name.is_some())
	}
	pub fn label(&self) -> String {
		match (self.id, self.name.as_deref().filter(|n| !n.is_empty())) {
			(Some(_), Some(name)) => format!(":{name}:"),
			(Some(_), None) => "Deleted emoji".into(),
			(_, name) => name.unwrap_or("Emoji").into(),
		}
	}
	pub fn same(&self, other: &Self) -> bool {
		if self.id.is_some() || other.id.is_some() {
			self.id == other.id
		} else {
			self.name == other.name
		}
	}
}

pub const MAX_BURST_COLORS: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReactionCountDetails {
	#[serde(default, deserialize_with = "null_default")]
	pub burst: u32,
	#[serde(default, deserialize_with = "null_default")]
	pub normal: u32,
}

pub fn valid_burst_color(color: &str) -> bool {
	matches!(color.len(), 4 | 7 | 9)
		&& color.starts_with('#')
		&& color[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Reaction {
	pub emoji: ReactionEmoji,
	pub count: u32,
	pub me: bool,
	#[serde(default, deserialize_with = "null_default")]
	pub me_burst: bool,
	#[serde(default, deserialize_with = "null_default")]
	pub count_details: ReactionCountDetails,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub burst_colors: Vec<String>,
}
impl Reaction {
	pub fn burst_count(&self) -> u32 {
		if self.count_details.burst > 0 || self.count_details.normal > 0 {
			self.count_details.burst
		} else if self.me_burst {
			1
		} else {
			0
		}
	}
	pub fn normal_count(&self) -> u32 {
		if self.count_details.burst > 0 || self.count_details.normal > 0 {
			self.count_details.normal
		} else if self.me_burst && !self.me {
			self.count.saturating_sub(1)
		} else {
			self.count
		}
	}
	pub fn has_burst(&self) -> bool {
		self.burst_count() > 0 || self.me_burst
	}
}
pub fn reaction_bytes(reactions: &[Reaction]) -> usize {
	std::mem::size_of_val(reactions)
		+ reactions
			.iter()
			.map(|r| {
				r.emoji.name.as_ref().map_or(0, String::capacity)
					+ r.burst_colors.capacity() * std::mem::size_of::<String>()
					+ r.burst_colors.iter().map(String::capacity).sum::<usize>()
			})
			.sum::<usize>()
}
pub fn valid_reactions(reactions: &[Reaction]) -> bool {
	reactions.len() <= MAX_REACTIONS
		&& reactions.iter().enumerate().all(|(index, r)| {
			r.emoji.valid()
				&& r.count > 0
				&& r.burst_colors.len() <= MAX_BURST_COLORS
				&& r.burst_colors.iter().all(|c| valid_burst_color(c))
				&& !reactions[..index]
					.iter()
					.any(|other| r.emoji.same(&other.emoji))
		})
}

/// Compact guild catalog; unknown role metadata never grants picker eligibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEmoji {
	pub id: Id,
	pub name: String,
	#[serde(default, deserialize_with = "null_default")]
	pub animated: bool,
	#[serde(default, deserialize_with = "null_default")]
	pub available: bool,
	#[serde(default, deserialize_with = "null_default")]
	pub managed: bool,
	#[serde(default, deserialize_with = "bounded_emoji_roles")]
	pub roles: Option<Vec<Id>>,
}
pub const MAX_GUILD_EMOJIS: usize = 1000;
pub const MAX_GUILD_EMOJI_BYTES: usize = 256 * 1024;
impl CustomEmoji {
	pub fn valid(&self) -> bool {
		self.id.0 != 0
			&& (2..=32).contains(&self.name.len())
			&& self
				.name
				.bytes()
				.all(|c| c.is_ascii_alphanumeric() || c == b'_')
			&& self
				.roles
				.as_ref()
				.is_none_or(|roles| roles.len() <= 256 && roles.iter().all(|id| id.0 != 0))
	}
	pub fn usable(&self) -> bool {
		self.valid()
			&& self.available
			&& !self.managed
			&& self.roles.as_ref().is_some_and(Vec::is_empty)
	}
	pub fn markup(&self) -> String {
		format!(
			"<{}:{}:{}>",
			if self.animated { "a" } else { "" },
			self.name,
			self.id
		)
	}
	pub fn heap_bytes(&self) -> usize {
		self.name.capacity()
			+ self
				.roles
				.as_ref()
				.map_or(0, |roles| roles.capacity() * std::mem::size_of::<Id>())
	}
}
pub fn custom_emoji_bytes(emojis: &Vec<CustomEmoji>) -> usize {
	emojis.capacity() * std::mem::size_of::<CustomEmoji>()
		+ emojis.iter().map(CustomEmoji::heap_bytes).sum::<usize>()
}
pub fn valid_custom_emojis(emojis: &Vec<CustomEmoji>) -> bool {
	let mut ids = std::collections::BTreeSet::new();
	emojis.len() <= MAX_GUILD_EMOJIS
		&& custom_emoji_bytes(emojis) <= MAX_GUILD_EMOJI_BYTES
		&& emojis
			.iter()
			.all(|emoji| emoji.valid() && ids.insert(emoji.id))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reaction_emoji_valid_rejects_zero_id_and_allows_empty_custom_name() {
		assert!(
			!ReactionEmoji {
				id: Some(Id(0)),
				name: None,
			}
			.valid()
		);
		assert!(
			!ReactionEmoji {
				id: Some(Id(0)),
				name: Some(String::new()),
			}
			.valid()
		);
		assert!(
			!ReactionEmoji {
				id: Some(Id(0)),
				name: Some("x".into()),
			}
			.valid()
		);
		assert!(
			!ReactionEmoji {
				id: None,
				name: None,
			}
			.valid()
		);
		assert!(
			!ReactionEmoji {
				id: None,
				name: Some(String::new()),
			}
			.valid()
		);
		assert!(
			ReactionEmoji {
				id: None,
				name: Some("👍".into()),
			}
			.valid()
		);
		assert!(
			ReactionEmoji {
				id: Some(Id(99)),
				name: None,
			}
			.valid()
		);
		assert!(
			ReactionEmoji {
				id: Some(Id(99)),
				name: Some(String::new()),
			}
			.valid()
		);
		assert!(
			ReactionEmoji {
				id: Some(Id(99)),
				name: Some("wave".into()),
			}
			.valid()
		);
	}
}
