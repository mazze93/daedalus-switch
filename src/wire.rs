// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! OpenSSH wire formats, read-only: what a touch proof must check in bytes, not in a `.pub`.
//!
//! - `PROTOCOL.key`: an `openssh-key-v1` file carries its public key *unencrypted* in the
//!   header, even when the private part has a passphrase. That, not the `.pub` beside it, says
//!   what kind of key the file is.
//! - `PROTOCOL.sshsig` / `PROTOCOL.u2f`: an armored signature carries the signer's public key,
//!   and an `sk-` signature carries the authenticator's flags byte. Bit 0x01 is "user present".
//!   `ssh-keygen -Y verify` does not check it (OpenSSH 10.6p2 `sig_verify`); a presence gate must.

pub const USER_PRESENT: u8 = 0x01;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub public_key: Vec<u8>,
    pub namespace: String,
    pub sig_type: String,
    /// Present only for `sk-` signatures.
    pub flags: Option<u8>,
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("base64 length is not a multiple of 4".into());
    }
    let chunks = clean.len() / 4;
    let mut out = Vec::with_capacity(chunks * 3);
    for (index, chunk) in clean.chunks(4).enumerate() {
        let mut values = [0u8; 4];
        let mut pad = 0;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                if index + 1 != chunks || i < 2 {
                    return Err("misplaced base64 padding".into());
                }
                pad += 1;
            } else if pad > 0 {
                return Err("data after base64 padding".into());
            } else {
                values[i] = ALPHABET.iter().position(|&a| a == c).ok_or("invalid base64 character")? as u8;
            }
        }
        let n = (u32::from(values[0]) << 18)
            | (u32::from(values[1]) << 12)
            | (u32::from(values[2]) << 6)
            | u32::from(values[3]);
        out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - pad]);
    }
    Ok(out)
}

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.data.len() < n {
            return Err(format!("truncated: wanted {n} bytes, {} left", self.data.len()));
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn string(&mut self) -> Result<&'a [u8], String> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn text(&mut self) -> Result<String, String> {
        String::from_utf8(self.string()?.to_vec()).map_err(|_| "string is not UTF-8".to_string())
    }
}

fn armored(text: &str, begin: &str, end: &str) -> Result<Vec<u8>, String> {
    let body: String = text.lines().skip_while(|l| l.trim() != begin).skip(1).take_while(|l| l.trim() != end).collect();
    if body.is_empty() {
        return Err(format!("no {begin} block"));
    }
    base64_decode(&body)
}

/// The public key blob in an `openssh-key-v1` private key file's (always unencrypted) header.
pub fn key_file_public(text: &str) -> Result<Vec<u8>, String> {
    let blob = armored(text, "-----BEGIN OPENSSH PRIVATE KEY-----", "-----END OPENSSH PRIVATE KEY-----")?;
    let mut r = Reader { data: &blob };
    if r.take(15)? != b"openssh-key-v1\0" {
        return Err("not an openssh-key-v1 file".into());
    }
    let _cipher = r.string()?;
    let _kdf = r.string()?;
    let _kdf_options = r.string()?;
    if r.u32()? != 1 {
        return Err("expected exactly one key".into());
    }
    Ok(r.string()?.to_vec())
}

/// The key type named inside a public key blob, e.g. `sk-ssh-ed25519@openssh.com`.
pub fn blob_type(blob: &[u8]) -> Result<String, String> {
    Reader { data: blob }.text()
}

/// Parse an armored `-----BEGIN SSH SIGNATURE-----` block.
pub fn parse_sshsig(text: &str) -> Result<Signature, String> {
    let blob = armored(text, "-----BEGIN SSH SIGNATURE-----", "-----END SSH SIGNATURE-----")?;
    let mut r = Reader { data: &blob };
    if r.take(6)? != b"SSHSIG" {
        return Err("bad SSHSIG magic".into());
    }
    if r.u32()? != 1 {
        return Err("unsupported sshsig version".into());
    }
    let public_key = r.string()?.to_vec();
    let namespace = r.text()?;
    let _reserved = r.string()?;
    let _hash = r.string()?;
    let signature = r.string()?;
    if !r.data.is_empty() {
        return Err("trailing bytes after sshsig".into());
    }
    let mut s = Reader { data: signature };
    let sig_type = s.text()?;
    let _raw = s.string()?;
    let flags = if sig_type.starts_with("sk-") {
        let f = s.take(1)?[0];
        let _counter = s.u32()?;
        Some(f)
    } else {
        None
    };
    if !s.data.is_empty() {
        return Err("trailing bytes inside signature".into());
    }
    Ok(Signature { public_key, namespace, sig_type, flags })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn b64(data: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                out.push(if i <= chunk.len() { A[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }

    fn put(buf: &mut Vec<u8>, s: &[u8]) {
        buf.extend_from_slice(&(s.len() as u32).to_be_bytes());
        buf.extend_from_slice(s);
    }

    /// A public key blob of `kind` with distinguishable key bytes.
    pub fn public_blob(kind: &str, tag: u8) -> Vec<u8> {
        let mut b = Vec::new();
        put(&mut b, kind.as_bytes());
        put(&mut b, &[tag; 32]);
        if kind.starts_with("sk-") {
            put(&mut b, b"ssh:");
        }
        b
    }

    /// An `openssh-key-v1` file whose header carries `public` (private part irrelevant here).
    pub fn key_file(public: &[u8]) -> String {
        let mut blob = b"openssh-key-v1\0".to_vec();
        put(&mut blob, b"none");
        put(&mut blob, b"none");
        put(&mut blob, b"");
        blob.extend_from_slice(&1u32.to_be_bytes());
        put(&mut blob, public);
        put(&mut blob, b"opaque private section");
        format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n", b64(&blob))
    }

    /// A structurally valid armored sshsig by `public`, with `flags` for sk types.
    pub fn signature(public: &[u8], sig_type: &str, flags: u8) -> String {
        let mut sig = Vec::new();
        put(&mut sig, sig_type.as_bytes());
        put(&mut sig, &[7; 64]);
        if sig_type.starts_with("sk-") {
            sig.push(flags);
            sig.extend_from_slice(&9u32.to_be_bytes());
        }
        let mut blob = b"SSHSIG".to_vec();
        blob.extend_from_slice(&1u32.to_be_bytes());
        put(&mut blob, public);
        put(&mut blob, b"daedalus-presence");
        put(&mut blob, b"");
        put(&mut blob, b"sha512");
        put(&mut blob, &sig);
        format!("-----BEGIN SSH SIGNATURE-----\n{}\n-----END SSH SIGNATURE-----\n", b64(&blob))
    }

    #[test]
    fn base64_round_trips_and_rejects_garbage() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            assert_eq!(base64_decode(&b64(data)).unwrap(), data);
        }
        assert!(base64_decode("Zm9=YmFy").is_err());
        assert!(base64_decode("Zm9!").is_err());
    }

    #[test]
    fn key_file_type_comes_from_the_file_not_a_pub() {
        let sk = public_blob("sk-ssh-ed25519@openssh.com", 1);
        assert_eq!(blob_type(&key_file_public(&key_file(&sk)).unwrap()).unwrap(), "sk-ssh-ed25519@openssh.com");
        let plain = public_blob("ssh-ed25519", 2);
        assert_eq!(blob_type(&key_file_public(&key_file(&plain)).unwrap()).unwrap(), "ssh-ed25519");
        assert!(key_file_public("not a key").is_err());
    }

    #[test]
    fn signatures_carry_their_key_and_the_presence_bit() {
        let sk = public_blob("sk-ssh-ed25519@openssh.com", 1);
        let s = parse_sshsig(&signature(&sk, "sk-ssh-ed25519@openssh.com", 0x01)).unwrap();
        assert_eq!(
            (s.flags, s.public_key.clone(), s.namespace.as_str()),
            (Some(0x01), sk.clone(), "daedalus-presence")
        );
        assert_eq!(parse_sshsig(&signature(&sk, "sk-ssh-ed25519@openssh.com", 0x00)).unwrap().flags, Some(0));
        assert_eq!(parse_sshsig(&signature(&sk, "ssh-ed25519", 0)).unwrap().flags, None);
        assert!(parse_sshsig("").is_err());
    }
}

#[cfg(test)]
mod real_format {
    //! Against bytes OpenSSH itself wrote: an ordinary key and signature made at test time in
    //! the gitignored target/ dir. Skipped (with a note) when ssh-keygen is unavailable.
    use super::*;
    use std::process::Command;

    #[test]
    fn real_openssh_key_and_signature_parse() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/wire-real");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("k");
        let made = Command::new("/usr/bin/ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "t", "-f"])
            .arg(&key)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("note: /usr/bin/ssh-keygen unavailable; real-format test skipped");
            return;
        }
        let msg = dir.join("m");
        std::fs::write(&msg, "x").unwrap();
        assert!(
            Command::new("/usr/bin/ssh-keygen")
                .args(["-q", "-Y", "sign", "-n", "daedalus-presence", "-f"])
                .arg(&key)
                .arg(&msg)
                .status()
                .unwrap()
                .success()
        );
        let public = key_file_public(&std::fs::read_to_string(&key).unwrap()).unwrap();
        assert_eq!(blob_type(&public).unwrap(), "ssh-ed25519");
        let sig = parse_sshsig(&std::fs::read_to_string(dir.join("m.sig")).unwrap()).unwrap();
        assert_eq!(sig.public_key, public, "the signature names the key file's own public key");
        assert_eq!(sig.flags, None);
    }
}
