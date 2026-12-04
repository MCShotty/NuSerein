const LEB128_MAX_SIZE: usize = 10;

pub fn leb128_size(value: u64) -> usize {
	let mut size: usize = 0;
	let mut value = value;
	while value >= 0x80 {
		size += 1;
		value >>= 7;
	}
	size + 1
}

pub fn read_leb128(slice: &[u8]) -> Option<(u64, usize)> {
	let mut value = 0u64;
	let mut shift = 0;
	let mut size = 0;

	for &byte in slice.iter().take(LEB128_MAX_SIZE) {
		if shift == 63 && (byte & 0x7E) != 0 {
			return None;
		}
		value |= ((byte & 0x7F) as u64) << shift;
		size += 1;
		if byte & 0x80 == 0 {
			return Some((value, size));
		}
		shift += 7;
	}

	None
}

pub fn write_leb128(mut value: u64, buffer: &mut [u8]) -> usize {
	let mut size = 0;
	while value >= 0x80 {
		buffer[size] = 0x80 | (value & 0x7F) as u8;
		size += 1;
		value >>= 7;
	}
	buffer[size] = value as u8;
	size += 1;
	size
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn read_leb128_rejects_overlong_and_high_bit_overflow_without_panicking() {
		assert_eq!(read_leb128(&[0x80; 11]), None);
		let mut overflow = [0x80u8; 10];
		overflow[9] = 0x02;
		assert_eq!(read_leb128(&overflow), None);

		let mut max_plus_overflow = [0xFFu8; 10];
		max_plus_overflow[9] = 0x02;
		assert_eq!(read_leb128(&max_plus_overflow), None);

		let mut unterminated_tenth = [0xFFu8; 10];
		unterminated_tenth[9] = 0x81;
		assert_eq!(read_leb128(&unterminated_tenth), None);
	}

	#[test]
	fn leb128_round_trips_u64_max_and_boundaries() {
		let mut max_bytes = [0xFFu8; 10];
		max_bytes[9] = 0x01;
		assert_eq!(read_leb128(&max_bytes), Some((u64::MAX, 10)));

		for expected in [0u64, 1, 127, 128, 16_384, 1u64 << 63, u64::MAX] {
			let mut buffer = [0u8; LEB128_MAX_SIZE];
			let written = write_leb128(expected, &mut buffer);
			assert_eq!(written, leb128_size(expected));
			assert_eq!(read_leb128(&buffer), Some((expected, written)));
		}
	}
}
