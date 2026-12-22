//! A fixed hash for names of on-disk cache entries.

/// 64-bit FNV-1a (<http://www.isthe.com/chongo/tech/comp/fnv/>): a fixed, documented hash,
/// so every ferros build computes the same name (unlike `std`'s `DefaultHasher`, whose
/// output may change between Rust releases).
pub(crate) struct Fnv1a(u64);

impl Default for Fnv1a
{
    fn default() -> Self
    {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv1a
{
    pub(crate) fn write(&mut self, bytes: &[u8])
    {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(crate) fn finish(&self) -> u64
    {
        self.0
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    /// The published FNV-1a 64 test vectors: a key is the same in every build.
    #[test]
    fn fnv1a_matches_its_reference_values()
    {
        let digest = |bytes: &[u8]| {
            let mut hash = Fnv1a::default();
            hash.write(bytes);
            hash.finish()
        };
        assert_eq!(digest(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(digest(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(digest(b"foobar"), 0x8594_4171_f739_67e8);
    }
}
