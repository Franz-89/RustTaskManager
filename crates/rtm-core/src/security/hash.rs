//! SHA-256 of a file through Windows CNG (BCrypt), streamed in 1 MiB chunks.

use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::NTSTATUS,
    Security::Cryptography::{
        BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_HASH_LENGTH, BCRYPT_OBJECT_LENGTH,
        BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash,
        BCryptFinishHash, BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider,
    },
};

const CHUNK: usize = 1024 * 1024;

fn check(status: NTSTATUS) -> io::Result<()> {
    if status >= 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("CNG error 0x{status:08X}")))
    }
}

struct Algorithm(BCRYPT_ALG_HANDLE);

impl Drop for Algorithm {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful BCryptOpenAlgorithmProvider.
        unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
    }
}

struct Hash(BCRYPT_HASH_HANDLE);

impl Drop for Hash {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful BCryptCreateHash.
        unsafe { BCryptDestroyHash(self.0) };
    }
}

fn property_u32(algorithm: &Algorithm, name: windows_sys::core::PCWSTR) -> io::Result<u32> {
    let mut value = 0_u32;
    let mut written = 0_u32;
    // SAFETY: the output buffer is a writable u32 and its size is passed.
    check(unsafe {
        BCryptGetProperty(
            algorithm.0,
            name,
            (&mut value as *mut u32).cast(),
            size_of::<u32>() as u32,
            &mut written,
            0,
        )
    })?;
    Ok(value)
}

/// The SHA-256 of everything `reader` yields.
fn sha256_reader(reader: &mut impl Read) -> io::Result<[u8; 32]> {
    let mut raw: BCRYPT_ALG_HANDLE = null_mut();
    // SAFETY: the output handle is writable; the algorithm id is a static string.
    check(unsafe { BCryptOpenAlgorithmProvider(&mut raw, BCRYPT_SHA256_ALGORITHM, null(), 0) })?;
    let algorithm = Algorithm(raw);
    let object_len = property_u32(&algorithm, BCRYPT_OBJECT_LENGTH)? as usize;
    let digest_len = property_u32(&algorithm, BCRYPT_HASH_LENGTH)? as usize;
    if digest_len != 32 {
        return Err(io::Error::other("unexpected SHA-256 digest length"));
    }
    let mut object = vec![0_u8; object_len];
    let mut handle: BCRYPT_HASH_HANDLE = null_mut();
    // SAFETY: `object` outlives the hash handle (declared before `hash` below is
    // dropped first); the secret is absent for an unkeyed hash.
    check(unsafe {
        BCryptCreateHash(
            algorithm.0,
            &mut handle,
            object.as_mut_ptr(),
            object_len as u32,
            null(),
            0,
            0,
        )
    })?;
    let hash = Hash(handle);

    let mut chunk = vec![0_u8; CHUNK];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        // SAFETY: the pointer and length describe the initialized part of `chunk`.
        check(unsafe { BCryptHashData(hash.0, chunk.as_ptr(), read as u32, 0) })?;
    }
    let mut digest = [0_u8; 32];
    // SAFETY: the output buffer holds the 32 digest bytes checked above.
    check(unsafe { BCryptFinishHash(hash.0, digest.as_mut_ptr(), 32, 0) })?;
    drop(hash);
    drop(object);
    Ok(digest)
}

/// The SHA-256 of an in-memory byte slice.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    sha256_reader(&mut io::Cursor::new(data)).expect("CNG SHA-256 on in-memory slice failed")
}

/// The SHA-256 of a file, read in 1 MiB chunks.
pub fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    sha256_reader(&mut File::open(path)?)
}

/// Lowercase hexadecimal form of a digest.
pub fn sha256_hex(digest: &[u8; 32]) -> String {
    use std::fmt::Write;
    digest.iter().fold(String::with_capacity(64), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(bytes: &[u8]) -> String {
        sha256_hex(&sha256_reader(&mut &bytes[..]).unwrap())
    }

    #[test]
    fn known_vectors() {
        assert_eq!(
            hex_of(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_of(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn data_larger_than_one_chunk_matches_the_known_digest() {
        // One million 'a' (NIST vector), spanning no chunk boundary, then 2.5
        // chunks of zeros to cross boundaries; compare chunked and one-shot paths.
        let million = vec![b'a'; 1_000_000];
        assert_eq!(
            hex_of(&million),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
        let zeros = vec![0_u8; CHUNK * 5 / 2];
        struct Dribble<'a>(&'a [u8]);
        impl Read for Dribble<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.0.len().min(buf.len()).min(777_777);
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        assert_eq!(
            sha256_reader(&mut Dribble(&zeros)).unwrap(),
            sha256_reader(&mut &zeros[..]).unwrap()
        );
    }

    #[test]
    fn sha256_of_abc() {
        assert_eq!(
            sha256_hex(&sha256_bytes(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn file_hash_matches_in_memory_hash() {
        let path = std::env::temp_dir().join(format!("rtm-sha-{}.tmp", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        let digest = sha256_file(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            sha256_hex(&digest),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(sha256_file(Path::new(r"C:\no\such\file.bin")).is_err());
    }
}
