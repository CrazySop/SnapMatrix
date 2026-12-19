use std::fs;
use std::io;
use std::path::Path;

const MAGIC: &[u8] = b"SNAPINSTv1";

pub struct Payload<'a> {
    pub stub: &'a [u8],
    pub main: &'a [u8],
    pub studio: &'a [u8],
}

// Detect truncated downloads and corrupt payloads. This is not a signature.
fn fnv64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "安装包不完整或已损坏，请使用完整的 SnapMatrix-Setup-x64.exe。",
    )
}

fn append(stub: &mut Vec<u8>, main: &[u8], studio: &[u8]) {
    let start = stub.len();
    for bytes in [main, studio] {
        stub.extend((bytes.len() as u64).to_le_bytes());
        stub.extend(bytes);
    }
    stub.extend(fnv64(&stub[start..]).to_le_bytes());
    stub.extend(MAGIC);
    // The trailing length counts from main_len through MAGIC inclusive.
    stub.extend(((stub.len() - start) as u64).to_le_bytes());
}

fn take_image(bytes: &[u8]) -> io::Result<(&[u8], &[u8])> {
    let (len, rest) = bytes.split_first_chunk().ok_or_else(invalid)?;
    let size = usize::try_from(u64::from_le_bytes(*len)).map_err(|_| invalid())?;
    rest.split_at_checked(size)
        .filter(|(image, _)| !image.is_empty())
        .ok_or_else(invalid)
}

pub fn parse(bytes: &[u8]) -> io::Result<Payload<'_>> {
    let (bytes, len) = bytes.split_last_chunk().ok_or_else(invalid)?;
    let len = usize::try_from(u64::from_le_bytes(*len)).map_err(|_| invalid())?;
    let start = bytes
        .len()
        .checked_sub(len)
        .filter(|&n| n > 0)
        .ok_or_else(invalid)?;
    let (stub, trailer) = bytes.split_at(start);
    let (body, expected) = trailer
        .strip_suffix(MAGIC)
        .and_then(<[u8]>::split_last_chunk)
        .ok_or_else(invalid)?;
    if fnv64(body) != u64::from_le_bytes(*expected) {
        return Err(invalid());
    }
    let (main, rest) = take_image(body)?;
    let (studio, rest) = take_image(rest)?;
    if !rest.is_empty() {
        return Err(invalid());
    }
    Ok(Payload { stub, main, studio })
}

pub fn pack(exe: &Path, main: &Path, studio: &Path, out: &Path) -> io::Result<()> {
    let mut stub = fs::read(exe)?;
    if let Ok(old) = parse(&stub) {
        stub.truncate(old.stub.len());
    }
    let main = fs::read(main)?;
    let studio = fs::read(studio)?;
    if main.is_empty() || studio.is_empty() {
        return Err(invalid());
    }
    append(&mut stub, &main, &studio);
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(out, stub)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailer_roundtrip_rejects_corruption_and_untrusted_lengths() {
        let mut bytes = b"MZstub".to_vec();
        append(&mut bytes, b"main", b"studio");
        let data = parse(&bytes).unwrap();
        assert_eq!(data.stub, b"MZstub");
        assert_eq!(data.main, b"main");
        assert_eq!(data.studio, b"studio");
        for end in 0..bytes.len() {
            assert!(parse(&bytes[..end]).is_err());
        }
        for index in [14, bytes.len() - 9, bytes.len() - 1] {
            let mut damaged = bytes.clone();
            damaged[index] ^= 1;
            assert!(parse(&damaged).is_err());
        }
        bytes[6..14].copy_from_slice(&u64::MAX.to_le_bytes());
        let end = bytes.len() - 8 - MAGIC.len() - 8;
        let check = fnv64(&bytes[6..end]);
        bytes[end..end + 8].copy_from_slice(&check.to_le_bytes());
        assert!(parse(&bytes).is_err());
    }
}
