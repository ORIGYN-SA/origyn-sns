//! What a candid message's types name, read from its header alone, before any value.
//!
//! Candid decodes a `nat` or an `int` in full, in time quadratic in its length, and only then
//! charges the decoding quota for it, so the quotas cannot bound one; the byte cap can. A
//! class whose argument has neither, and whose byte cap is far over an ingress message's, has
//! its header read here first, and an argument whose types name either is refused before
//! candid decodes it.

/// A header that does not parse as candid's: candid refuses it too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// The type codes of `nat` and `int`.
const NAT: i64 = -3;
const INT: i64 = -4;

/// The opcodes of the type table's entries, each one byte.
const OPT: u8 = 0x6e;
const VEC: u8 = 0x6d;
const RECORD: u8 = 0x6c;
const VARIANT: u8 = 0x6b;
const FUNC: u8 = 0x6a;
const SERVICE: u8 = 0x69;

/// A future type has an opcode below this one, then a length and that many opaque bytes.
const FUTURE_BELOW: i64 = -24;

/// Whether the type table or the argument types of the candid message `bytes` name `nat` or
/// `int` anywhere. Reads the header as candid's parser does, each byte once; a type unused by
/// any value counts too.
pub fn names_nat_or_int(bytes: &[u8]) -> Result<bool, Unreadable> {
    let mut header = Header { bytes, at: 0 };
    header.magic()?;
    for _ in 0..header.leb()? {
        match header.byte()? {
            OPT | VEC => {
                if header.number()? {
                    return Ok(true);
                }
            }
            RECORD | VARIANT => {
                for _ in 0..header.leb()? {
                    header.leb()?;
                    if header.number()? {
                        return Ok(true);
                    }
                }
            }
            FUNC => {
                for _ in 0..2 {
                    for _ in 0..header.leb()? {
                        if header.number()? {
                            return Ok(true);
                        }
                    }
                }
                let annotations = header.byte()?;
                header.skip(u64::from(annotations))?;
            }
            SERVICE => {
                for _ in 0..header.leb()? {
                    let name = header.leb()?;
                    header.skip(name)?;
                    if header.number()? {
                        return Ok(true);
                    }
                }
            }
            _ => {
                header.at -= 1;
                if header.sleb()? >= FUTURE_BELOW {
                    return Err(Unreadable);
                }
                let length = header.leb()?;
                header.skip(length)?;
            }
        }
    }
    for _ in 0..header.leb()? {
        if header.number()? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The header of a message, read from its start. Every read takes at least one byte, so a
/// count larger than the message runs out of bytes instead of looping.
struct Header<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Header<'_> {
    fn magic(&mut self) -> Result<(), Unreadable> {
        if self.bytes.starts_with(b"DIDL") {
            self.at = 4;
            Ok(())
        } else {
            Err(Unreadable)
        }
    }

    fn byte(&mut self) -> Result<u8, Unreadable> {
        let byte = *self.bytes.get(self.at).ok_or(Unreadable)?;
        self.at += 1;
        Ok(byte)
    }

    fn skip(&mut self, length: u64) -> Result<(), Unreadable> {
        let left = self.bytes.len() - self.at;
        match usize::try_from(length) {
            Ok(length) if length <= left => {
                self.at += length;
                Ok(())
            }
            _ => Err(Unreadable),
        }
    }

    /// An unsigned LEB128 of at most 64 bits, as candid reads one.
    fn leb(&mut self) -> Result<u64, Unreadable> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            if shift == 63 && byte > 1 {
                return Err(Unreadable);
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    /// A signed LEB128 of at most 64 bits, as candid reads one.
    fn sleb(&mut self) -> Result<i64, Unreadable> {
        let mut value = 0i64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            if shift == 63 && byte != 0x00 && byte != 0x7f {
                return Err(Unreadable);
            }
            value |= i64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1 << shift;
                }
                return Ok(value);
            }
        }
    }

    /// A type: a table index or a primitive's code. True for `nat` and `int`.
    fn number(&mut self) -> Result<bool, Unreadable> {
        let code = self.sleb()?;
        Ok(code == NAT || code == INT)
    }
}

#[cfg(test)]
mod tests;
