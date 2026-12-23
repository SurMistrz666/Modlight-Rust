//! Not upstream: the SHA-256 of whole files, with the processor's own instructions on ARM
//! too. The `sha2` crate leaves them unused there (measured on an M-series Mac: 480 MB a
//! second, here 3,000), and an upload of 512 MB waited a second for its sum. Tokens, keys
//! and signatures stay with `sha2`: they are a few bytes each.

use ring::digest;

/// A sum being taken, piece by piece.
pub struct FileHash(digest::Context);

impl FileHash {
    pub fn new() -> FileHash {
        FileHash(digest::Context::new(&digest::SHA256))
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The sum as the library keeps it: 64 lowercase hexadecimal digits.
    pub fn finish(self) -> String {
        hex::encode(self.0.finish())
    }

    /// Of bytes that are all there.
    pub fn of(bytes: &[u8]) -> String {
        hex::encode(digest::digest(&digest::SHA256, bytes))
    }
}

impl Default for FileHash {
    fn default() -> FileHash {
        FileHash::new()
    }
}

impl std::io::Write for FileHash {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sums already in the database were made with `sha2`: these are the same ones,
    /// however the bytes come in.
    #[test]
    fn the_sums_are_those_of_sha2() {
        use sha2::Digest;
        assert_eq!(FileHash::of(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let bytes: Vec<u8> = (0..300_007u32).map(|i| (i.wrapping_mul(31) >> 3) as u8).collect();
        let want = hex::encode(sha2::Sha256::digest(&bytes));
        assert_eq!(FileHash::of(&bytes), want);
        let mut pieces = FileHash::new();
        for piece in bytes.chunks(4093) {
            pieces.update(piece);
        }
        assert_eq!(pieces.finish(), want);
        let mut copied = FileHash::default();
        std::io::copy(&mut bytes.as_slice(), &mut copied).unwrap();
        assert_eq!(copied.finish(), want);
        assert_eq!(FileHash::new().finish(), FileHash::of(b""));
    }
}
