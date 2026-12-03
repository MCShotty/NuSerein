//! Login snapshots degrade per element: one malformed channel, DM, contact or member row is
//! dropped (and reported as a startup warning) instead of rejecting the whole account.
use serde::{
	Deserialize, Deserializer,
	de::{SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::marker::PhantomData;

/// `#[serde(default)]` covers an absent field; this also maps an explicit `null` to the default.
pub(crate) fn null_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
	d: D,
) -> Result<T, D::Error> {
	Option::<T>::deserialize(d).map(Option::unwrap_or_default)
}

/// Permission bit strings; some payloads send the same value as a JSON number.
pub(crate) fn text_or_number<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
	struct Text;
	impl<'de> Visitor<'de> for Text {
		type Value = String;
		fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
			f.write_str("a bounded string or unsigned integer")
		}
		fn visit_borrowed_str<E: serde::de::Error>(self, value: &'de str) -> Result<String, E> {
			self.visit_str(value)
		}
		fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<String, E> {
			if value.len() > 39 {
				return Err(E::custom("Numeric text exceeds 39 bytes"));
			}
			Ok(value.to_owned())
		}
		fn visit_string<E: serde::de::Error>(self, mut value: String) -> Result<String, E> {
			if value.len() > 39 {
				return Err(E::custom("Numeric text exceeds 39 bytes"));
			}
			value.shrink_to_fit();
			Ok(value)
		}
		fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<String, E> {
			Ok(value.to_string())
		}
	}
	d.deserialize_any(Text)
}

pub(crate) fn bounded_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
	d: D,
) -> Result<Vec<T>, D::Error> {
	crate::permissions::List::<T, N>::deserialize(d).map(|list| list.0)
}

pub(crate) fn opt_bounded_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
	d: D,
) -> Result<Option<Vec<T>>, D::Error> {
	Option::<crate::permissions::List<T, N>>::deserialize(d).map(|opt| opt.map(|list| list.0))
}

pub(crate) fn patch_bounded_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
	d: D,
) -> Result<model::Patch<Vec<T>>, D::Error> {
	Option::<crate::permissions::List<T, N>>::deserialize(d)
		.map(|opt| opt.map_or(model::Patch::Null, |list| model::Patch::Value(list.0)))
}

/// Reads at most `N` elements and drains any trailing elements with `IgnoredAny` without allocating.
#[derive(Clone)]
pub(crate) struct Truncated<T, const N: usize> {
	pub(crate) items: Vec<T>,
	pub(crate) truncated: bool,
}
impl<T, const N: usize> Default for Truncated<T, N> {
	fn default() -> Self {
		Self {
			items: Vec::new(),
			truncated: false,
		}
	}
}
impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Truncated<T, N> {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Items<T, const N: usize>(PhantomData<T>);
		impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Items<T, N> {
			type Value = Truncated<T, N>;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("a bounded list")
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut out = Truncated::default();
				for _ in 0..N {
					match seq.next_element()? {
						Some(item) => out.items.push(item),
						None => {
							out.items.shrink_to_fit();
							return Ok(out);
						}
					}
				}
				while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
					out.truncated = true;
				}
				out.items.shrink_to_fit();
				Ok(out)
			}
		}
		d.deserialize_seq(Items::<T, N>(PhantomData))
	}
}

pub(crate) fn truncating_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
	d: D,
) -> Result<Vec<T>, D::Error> {
	Truncated::<T, N>::deserialize(d).map(|list| list.items)
}

pub(crate) fn opt_truncating_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
	d: D,
) -> Result<Option<Vec<T>>, D::Error> {
	Option::<Truncated<T, N>>::deserialize(d).map(|opt| opt.map(|list| list.items))
}

pub(crate) fn recipients<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<crate::UserDto>, D::Error> {
	Lossy::<crate::UserDto, 64, true>::deserialize(d).map(|rows| rows.items)
}

/// Maximum estimated heap + struct budget for auxiliary voice/member wire collections.
pub(crate) const MAX_AUX_BYTES: usize = 64 * 1024 * 1024;

/// Positions are kept: a malformed element becomes `None`, so index-aligned lists
/// (`merged_members`) still line up. More than `N` elements is an error unless `TRUNCATE`.
/// Elements are split as borrowed raw values, so only use it on borrowed JSON input.
pub(crate) struct Slots<T, const N: usize, const TRUNCATE: bool = false> {
	pub(crate) items: Vec<Option<T>>,
	pub(crate) truncated: bool,
}
impl<T, const N: usize, const TRUNCATE: bool> Default for Slots<T, N, TRUNCATE> {
	fn default() -> Self {
		Self {
			items: Vec::new(),
			truncated: false,
		}
	}
}
impl<'de, T: Deserialize<'de>, const N: usize, const TRUNCATE: bool> Deserialize<'de>
	for Slots<T, N, TRUNCATE>
{
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Elements<T, const N: usize, const TRUNCATE: bool>(PhantomData<T>);
		impl<'de, T: Deserialize<'de>, const N: usize, const TRUNCATE: bool> Visitor<'de>
			for Elements<T, N, TRUNCATE>
		{
			type Value = Slots<T, N, TRUNCATE>;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("a bounded list")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(Slots::default())
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(Slots::default())
			}
			fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut slots = Slots::default();
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					if slots.items.len() == N {
						if TRUNCATE {
							slots.truncated = true;
							continue;
						}
						return Err(serde::de::Error::custom("List capacity exceeded"));
					}
					slots.items.push(serde_json::from_str(raw.get()).ok());
				}
				Ok(slots)
			}
		}
		d.deserialize_option(Elements::<T, N, TRUNCATE>(PhantomData))
	}
}

/// Malformed elements are dropped directly without allocating placeholder slots;
/// `skipped` reports that anything was lost.
pub(crate) struct Lossy<T, const N: usize, const TRUNCATE: bool = false> {
	pub(crate) items: Vec<T>,
	pub(crate) skipped: bool,
}
impl<T, const N: usize, const TRUNCATE: bool> Default for Lossy<T, N, TRUNCATE> {
	fn default() -> Self {
		Self {
			items: Vec::new(),
			skipped: false,
		}
	}
}
impl<'de, T: Deserialize<'de>, const N: usize, const TRUNCATE: bool> Deserialize<'de>
	for Lossy<T, N, TRUNCATE>
{
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Elements<T, const N: usize, const TRUNCATE: bool>(PhantomData<T>);
		impl<'de, T: Deserialize<'de>, const N: usize, const TRUNCATE: bool> Visitor<'de>
			for Elements<T, N, TRUNCATE>
		{
			type Value = Lossy<T, N, TRUNCATE>;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("a bounded lossy list")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(Lossy::default())
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(Lossy::default())
			}
			fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut out = Lossy::default();
				let mut seen = 0usize;
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					if seen == N {
						if TRUNCATE {
							out.skipped = true;
							continue;
						}
						return Err(serde::de::Error::custom("List capacity exceeded"));
					}
					seen += 1;
					match serde_json::from_str(raw.get()) {
						Ok(item) => out.items.push(item),
						Err(_) => out.skipped = true,
					}
				}
				out.items.shrink_to_fit();
				Ok(out)
			}
		}
		d.deserialize_option(Elements::<T, N, TRUNCATE>(PhantomData))
	}
}

/// Streaming lossy `VoiceMemberDto` list: drops malformed rows (setting `skipped`) and
/// silently skips identity-less `{}` rows so empty objects never allocate vector capacity.
pub(crate) struct VoiceMembers<const N: usize, const TRUNCATE: bool = false> {
	pub(crate) items: Vec<crate::VoiceMemberDto>,
	pub(crate) skipped: bool,
}
impl<const N: usize, const TRUNCATE: bool> Default for VoiceMembers<N, TRUNCATE> {
	fn default() -> Self {
		Self {
			items: Vec::new(),
			skipped: false,
		}
	}
}
impl<'de, const N: usize, const TRUNCATE: bool> Deserialize<'de> for VoiceMembers<N, TRUNCATE> {
	fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		struct Elements<const N: usize, const TRUNCATE: bool>;
		impl<'de, const N: usize, const TRUNCATE: bool> Visitor<'de> for Elements<N, TRUNCATE> {
			type Value = VoiceMembers<N, TRUNCATE>;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("a bounded voice member list")
			}
			fn visit_unit<E>(self) -> Result<Self::Value, E> {
				Ok(VoiceMembers::default())
			}
			fn visit_none<E>(self) -> Result<Self::Value, E> {
				Ok(VoiceMembers::default())
			}
			fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
				d.deserialize_seq(self)
			}
			fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
				let mut out = VoiceMembers::default();
				let mut seen = 0usize;
				let mut bytes = 0usize;
				while let Some(raw) = seq.next_element::<&'de RawValue>()? {
					if seen == N {
						if TRUNCATE {
							out.skipped = true;
							continue;
						}
						return Err(serde::de::Error::custom("Voice member capacity exceeded"));
					}
					seen += 1;
					match serde_json::from_str::<crate::VoiceMemberDto>(raw.get()) {
						Ok(member) if member.has_identity() => {
							bytes = bytes.saturating_add(member.estimated_bytes());
							if bytes > MAX_AUX_BYTES {
								return Err(serde::de::Error::custom(
									"Voice member byte budget exceeded",
								));
							}
							out.items.push(member);
						}
						Ok(_) => {}
						Err(_) => out.skipped = true,
					}
				}
				out.items.shrink_to_fit();
				Ok(out)
			}
		}
		d.deserialize_option(Elements::<N, TRUNCATE>)
	}
}

/// Strict streaming `VoiceMemberDto` list: fails on malformed rows or `> N` wire elements,
/// and drops identity-less `{}` rows on the stack without allocating.
pub(crate) fn strict_voice_members<'de, D: Deserializer<'de>, const N: usize>(
	d: D,
) -> Result<Vec<crate::VoiceMemberDto>, D::Error> {
	struct Strict<const N: usize>;
	impl<'de, const N: usize> Visitor<'de> for Strict<N> {
		type Value = Vec<crate::VoiceMemberDto>;
		fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
			f.write_str("a bounded voice member array")
		}
		fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
			let mut items = Vec::new();
			let mut seen = 0usize;
			let mut bytes = 0usize;
			while let Some(member) = seq.next_element::<crate::VoiceMemberDto>()? {
				if seen == N {
					return Err(serde::de::Error::custom("Voice member capacity exceeded"));
				}
				seen += 1;
				if member.has_identity() {
					bytes = bytes.saturating_add(member.estimated_bytes());
					if bytes > MAX_AUX_BYTES {
						return Err(serde::de::Error::custom(
							"Voice member byte budget exceeded",
						));
					}
					items.push(member);
				}
			}
			items.shrink_to_fit();
			Ok(items)
		}
	}
	d.deserialize_seq(Strict::<N>)
}

/// Bounded 2D `merged_members` array for direct `ReadySupplemental` deserialization.
pub(crate) fn bounded_merged_members<'de, D: Deserializer<'de>>(
	d: D,
) -> Result<Vec<Vec<crate::VoiceMemberDto>>, D::Error> {
	struct Outer;
	impl<'de> Visitor<'de> for Outer {
		type Value = Vec<Vec<crate::VoiceMemberDto>>;
		fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
			f.write_str("bounded merged member groups")
		}
		fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
			struct Row<'a> {
				total_items: &'a mut usize,
				total_bytes: &'a mut usize,
			}
			impl<'de> Visitor<'de> for Row<'_> {
				type Value = Vec<crate::VoiceMemberDto>;
				fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
					f.write_str("a bounded merged member group")
				}
				fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
					let mut row = Vec::new();
					let mut seen = 0usize;
					while let Some(member) = seq.next_element::<crate::VoiceMemberDto>()? {
						if seen == model::account::MAX_ENTRIES {
							return Err(serde::de::Error::custom(
								"Merged member group capacity exceeded",
							));
						}
						seen += 1;
						if member.has_identity() {
							*self.total_items += 1;
							*self.total_bytes =
								self.total_bytes.saturating_add(member.estimated_bytes());
							if *self.total_items > model::account::MAX_ENTRIES
								|| *self.total_bytes > MAX_AUX_BYTES
							{
								return Err(serde::de::Error::custom(
									"Merged member aggregate capacity exceeded",
								));
							}
							row.push(member);
						}
					}
					row.shrink_to_fit();
					Ok(row)
				}
			}
			impl<'de> serde::de::DeserializeSeed<'de> for Row<'_> {
				type Value = Vec<crate::VoiceMemberDto>;
				fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
					d.deserialize_seq(self)
				}
			}
			let mut groups = Vec::new();
			let mut total_items = 0usize;
			let mut total_bytes = 0usize;
			while let Some(group) = seq.next_element_seed(Row {
				total_items: &mut total_items,
				total_bytes: &mut total_bytes,
			})? {
				if groups.len() == model::account::MAX_ENTRIES + 1 {
					return Err(serde::de::Error::custom(
						"Merged member outer capacity exceeded",
					));
				}
				groups.push(group);
			}
			groups.shrink_to_fit();
			Ok(groups)
		}
	}
	d.deserialize_seq(Outer)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[derive(Deserialize)]
	struct Row {
		id: u8,
		#[serde(default, deserialize_with = "null_default")]
		flag: bool,
	}
	#[derive(Deserialize)]
	struct Rows {
		#[serde(default)]
		rows: Lossy<Row, 3>,
		#[serde(default)]
		slots: Slots<Row, 3>,
		#[serde(default)]
		capped: Lossy<Row, 1, true>,
	}

	#[test]
	fn drops_only_malformed_elements_and_keeps_positions_in_slots() {
		let rows: Rows = serde_json::from_slice(
			br#"{"rows":[{"id":1,"flag":null},{"id":"bad"},{"id":3}],"slots":[{"id":"bad"},{"id":2}],"capped":[{"id":1},{"id":2}]}"#,
		)
		.unwrap();
		assert_eq!(
			rows.rows.items.iter().map(|r| r.id).collect::<Vec<_>>(),
			[1, 3]
		);
		assert!(rows.rows.skipped && !rows.rows.items[0].flag);
		assert!(rows.slots.items[0].is_none() && rows.slots.items[1].is_some());
		assert!(rows.capped.skipped && rows.capped.items.len() == 1);
		let rows: Rows = serde_json::from_slice(br#"{"rows":null}"#).unwrap();
		assert!(rows.rows.items.is_empty() && !rows.rows.skipped);
		assert!(
			serde_json::from_slice::<Rows>(br#"{"rows":[{"id":1},{"id":2},{"id":3},{"id":4}]}"#)
				.is_err()
		);
	}

	#[test]
	fn text_or_number_rejects_oversized_strings_before_allocation() {
		#[derive(Deserialize)]
		struct Bits {
			#[serde(deserialize_with = "text_or_number")]
			value: String,
		}
		let ok: Bits = serde_json::from_slice(br#"{"value":1024}"#).unwrap();
		assert_eq!(ok.value, "1024");
		let max: Bits =
			serde_json::from_slice(format!(r#"{{"value":"{}"}}"#, "9".repeat(39)).as_bytes())
				.unwrap();
		assert_eq!(max.value.len(), 39);
		assert!(
			serde_json::from_slice::<Bits>(
				format!(r#"{{"value":"{}"}}"#, "9".repeat(40)).as_bytes()
			)
			.is_err()
		);
	}
}
