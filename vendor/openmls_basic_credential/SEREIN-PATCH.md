# Native DAVE provider compatibility

Based on crates.io `openmls_basic_credential 0.5.0`, OpenMLS revision `6b85f0edc560b4fe0f5b9266092947a774614f3f`, archive SHA-256 `983e8be1457dd6f316f409292cec334af3b57b49a19deadc925c83c3c35e15b6`. `Cargo.toml.orig` and the MIT license record upstream provenance.

Keep the OpenMLS 0.8 trait and wire types, but use the current RustCrypto P-256 (`0.14`) and `ed25519-dalek` (`3.0`) public APIs (same raw private scalar/seed, public key and signature formats). The RustCrypto provider also uses the updated `hpke-rs` stack; it does not implement its own HPKE or curve operations. No DAVE ciphersuite or application protocol logic changes.

Call each scheme's own `Signer` trait (`signature` 3) explicitly without relying on development features.
