use std::{
    io::{Read, Write},
    num::NonZero,
    ops::Deref,
};

use crate::{
    WritingError,
    ser::{NetworkReadExt, NetworkWriteExt, ReadingError},
};

pub type VarLongType = i64;

/**
 * A variable-length long type used by the Minecraft network protocol.
 */
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VarLong(pub VarLongType);

impl VarLong {
    pub const MAX_SIZE: NonZero<usize> = NonZero::new(10).expect("10 is non-zero");

    #[must_use]
    #[inline]
    pub const fn new(value: VarLongType) -> Self {
        Self(value)
    }

    /// Returns the exact number of bytes this `VarLong` will write when
    /// [`Encode::encode`] is called, assuming no error occurs.
    #[must_use]
    #[inline]
    pub const fn written_size(&self) -> usize {
        match self.0 as u64 {
            0 => 1,
            n => (63 - n.leading_zeros() as usize) / 7 + 1,
        }
    }

    #[inline]
    pub fn encode(&self, write: &mut impl Write) -> Result<(), WritingError> {
        let mut val = self.0 as u64;

        while val > 0x7F {
            write.write_u8((val as u8) | 0x80)?;
            val >>= 7;
        }

        write.write_u8(val as u8)?;
        Ok(())
    }

    #[inline]
    pub fn decode(read: &mut impl Read) -> Result<Self, ReadingError> {
        let mut val = 0;
        for i in 0..Self::MAX_SIZE.get() {
            let byte = read.get_u8()?;
            // Reject encodings that set payload bits beyond bit 63 in the final byte.
            if i == Self::MAX_SIZE.get() - 1 && byte & 0x7E != 0 {
                return Err(ReadingError::TooLarge("VarLong".to_string()));
            }
            val |= (i64::from(byte) & 0x7F) << (i * 7);
            if byte & 0x80 == 0 {
                return Ok(Self(val));
            }
        }
        Err(ReadingError::TooLarge("VarLong".to_string()))
    }
}
macro_rules! gen_from {
    ($ty: ty) => {
        impl From<$ty> for VarLong {
            fn from(value: $ty) -> Self {
                VarLong(value.into())
            }
        }
    };
}

gen_from!(u8);
gen_from!(u32);
gen_from!(i64);

impl From<usize> for VarLong {
    fn from(value: usize) -> Self {
        Self(value as i64)
    }
}

impl From<VarLong> for i64 {
    fn from(value: VarLong) -> Self {
        value.0
    }
}

impl AsRef<i64> for VarLong {
    fn as_ref(&self) -> &i64 {
        &self.0
    }
}

impl Deref for VarLong {
    type Target = i64;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(test)]
mod overflow_tests {
    use super::*;

    #[test]
    fn rejects_overflowing_final_byte() {
        let mut too_big = vec![0x80; 9];
        too_big.push(0x02);
        assert!(VarLong::decode(&mut &too_big[..]).is_err());
        let mut max_ok = vec![0xFF; 9];
        max_ok.push(0x01);
        assert_eq!(VarLong::decode(&mut &max_ok[..]).unwrap().0, -1);
    }
}
