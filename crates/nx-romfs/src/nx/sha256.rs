use sha2::Digest;

// The vendored sha2 backend uses software on ARM64. Use the importer's
// CPU-dispatched implementation for import and the per-file hashes required on mount.
#[path = "../../../archives/src/sha256_raw.rs"]
mod sha256_raw;

fn force_portable() -> bool {
    std::env::var_os("NX_SHA_PORTABLE")
        .is_some_and(|v| !v.is_empty() && !v.as_encoded_bytes().starts_with(b"0"))
}

// The stand-alone importer needs a core-only fallback. In the NX reader and writer
// we can keep the faster sha2 software implementation on older phones.
// Both states fit on the stack, independent of the NCA size.
pub(super) enum Sha256 {
    Accelerated(sha256_raw::Sha256),
    Standard(sha2::Sha256),
}

impl Sha256 {
    pub(super) fn new() -> Self {
        if sha256_raw::hardware() {
            Self::Accelerated(sha256_raw::Sha256::new())
        } else {
            Self::Standard(sha2::Sha256::new())
        }
    }

    pub(super) fn update(&mut self, data: &[u8]) {
        match self {
            Self::Accelerated(state) => state.update(data),
            Self::Standard(state) => state.update(data),
        }
    }

    pub(super) fn finalize(self) -> [u8; 32] {
        match self {
            Self::Accelerated(mut state) => state.finalize(),
            Self::Standard(state) => state.finalize().into(),
        }
    }

    pub(super) fn digest(data: &[u8]) -> [u8; 32] {
        if sha256_raw::hardware() {
            sha256_raw::Sha256::digest(data)
        } else {
            sha2::Sha256::digest(data).into()
        }
    }
}

#[test]
fn payload_hash_matches_sha2_at_padding_and_block_boundaries() {
    if force_portable() {
        assert!(matches!(Sha256::new(), Sha256::Standard(_)));
    }
    let data = (0..131074usize)
        .map(|i| ((i * 73) >> 2) as u8)
        .collect::<Vec<_>>();
    for len in [0, 1, 55, 56, 63, 64, 65, 65535, 65536, 65537, 131073] {
        let bytes = &data[1..1 + len];
        let reference: [u8; 32] = sha2::Sha256::digest(bytes).into();
        assert_eq!(Sha256::digest(bytes), reference);
        let mut hash = Sha256::new();
        for piece in bytes.chunks(511) {
            hash.update(piece);
        }
        assert_eq!(hash.finalize(), reference);
    }
}
