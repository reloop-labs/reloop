//! The few lib0 encodings the y-websocket protocol uses (`writeVarUint`,
//! `writeVarUint8Array`, `writeVarString`), written out so the frame parser
//! never hands attacker bytes to anything that allocates on a length it has
//! not checked against the input.

/// Reads lib0 values from a frame. Every read is bounds-checked; lengths
/// larger than what is left fail instead of allocating.
pub struct Reader<'a> {
	buf: &'a [u8],
	pos: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
	/// The frame ended in the middle of a value.
	Truncated,
	/// A varint longer than 64 bits (lib0 itself stops at 53).
	Overflow,
	/// A string that is not UTF-8.
	Utf8,
}

impl<'a> Reader<'a> {
	pub fn new(buf: &'a [u8]) -> Self {
		Self { buf, pos: 0 }
	}

	pub fn remaining(&self) -> usize {
		self.buf.len() - self.pos
	}

	pub fn var_uint(&mut self) -> Result<u64, ReadError> {
		let mut value: u64 = 0;
		let mut shift = 0u32;
		loop {
			let byte = *self.buf.get(self.pos).ok_or(ReadError::Truncated)?;
			self.pos += 1;
			if shift >= 64 || (shift == 63 && byte & 0x7e != 0) {
				return Err(ReadError::Overflow);
			}
			value |= u64::from(byte & 0x7f) << shift;
			if byte & 0x80 == 0 {
				return Ok(value);
			}
			shift += 7;
		}
	}

	/// `readVarUint8Array`: a varint length, then that many bytes.
	pub fn var_bytes(&mut self) -> Result<&'a [u8], ReadError> {
		let len = self.var_uint()?;
		let len = usize::try_from(len).map_err(|_| ReadError::Truncated)?;
		if len > self.remaining() {
			return Err(ReadError::Truncated);
		}
		let bytes = &self.buf[self.pos..self.pos + len];
		self.pos += len;
		Ok(bytes)
	}

	/// `readVarString`: UTF-8 bytes with a varint length.
	pub fn var_str(&mut self) -> Result<&'a str, ReadError> {
		std::str::from_utf8(self.var_bytes()?).map_err(|_| ReadError::Utf8)
	}
}

pub fn write_var_uint(out: &mut Vec<u8>, mut value: u64) {
	while value > 0x7f {
		out.push(0x80 | (value & 0x7f) as u8);
		value >>= 7;
	}
	out.push(value as u8);
}

pub fn write_var_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
	write_var_uint(out, bytes.len() as u64);
	out.extend_from_slice(bytes);
}

pub fn write_var_str(out: &mut Vec<u8>, value: &str) {
	write_var_bytes(out, value.as_bytes());
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn var_uint_matches_lib0() {
		// Vectors from lib0's `encoding.writeVarUint`.
		let cases: [(u64, &[u8]); 6] = [
			(0, &[0]),
			(1, &[1]),
			(127, &[127]),
			(128, &[128, 1]),
			(300, &[172, 2]),
			(4_294_967_295, &[255, 255, 255, 255, 15]),
		];
		for (value, bytes) in cases {
			let mut out = Vec::new();
			write_var_uint(&mut out, value);
			assert_eq!(out, bytes, "{value}");
			assert_eq!(Reader::new(bytes).var_uint(), Ok(value));
		}
	}

	#[test]
	fn reads_never_run_past_the_frame() {
		assert_eq!(Reader::new(&[]).var_uint(), Err(ReadError::Truncated));
		assert_eq!(Reader::new(&[0x80]).var_uint(), Err(ReadError::Truncated));
		assert_eq!(
			Reader::new(&[0xff; 11]).var_uint(),
			Err(ReadError::Overflow)
		);
		// Claims 2^32 bytes, has 1.
		assert_eq!(
			Reader::new(&[255, 255, 255, 255, 15, 1]).var_bytes(),
			Err(ReadError::Truncated)
		);
		assert_eq!(
			Reader::new(&[2, 0xff, 0xfe]).var_str(),
			Err(ReadError::Utf8)
		);
		let mut out = Vec::new();
		write_var_str(&mut out, "héllo");
		assert_eq!(Reader::new(&out).var_str(), Ok("héllo"));
	}
}
