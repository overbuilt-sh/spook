# 11. Web Crypto

Sites use `crypto.subtle` for logins, to encrypt messages and to check what they download. Mistakes in cryptography
are silent, so none of the mathematics should be ours, and what we use should have been examined by others.

## Where the algorithms come from

[AWS-LC](https://github.com/aws/aws-lc), through `aws-lc-rs`, does everything that it can. It encrypts our connections
already, descends from BoringSSL, has versions validated for FIPS 140-3 (ours is the ordinary one), and
[parts of it are formally verified](https://github.com/awslabs/aws-lc-verification). We know of no public audit of all
of it. Another library only does what it cannot:

| Algorithm | AWS-LC | Something else |
|---|---|---|
| SHA-1, SHA-2, SHA-3, HMAC, HKDF, PBKDF2 | all | |
| AES-CBC, AES-CTR | all | |
| ECDSA, ECDH, Ed25519, X25519 | all | |
| ChaCha20-Poly1305, ML-DSA | all | |
| AES-GCM | initial vectors of 12 bytes, which nearly everyone uses | `aes-gcm` for other lengths |
| AES-KW | keys of 128 and 256 bits | `aes-kw` for 192 bits |
| RSA | keys of 2048 to 8192 bits | `rsa` for shorter keys, exponents above 33 bits, signatures of SHA-1, and to make keys of unusual lengths or with the exponent 3 |
| ML-KEM | all but making keys | `ml-kem` to make both keys from a seed, which `aws-lc-rs` does not offer |
| AES-OCB | | `ocb3` |
| Argon2 | | `argon2` |
| cSHAKE, TurboSHAKE, KT128, KT256 | | `cshake`, `keccak` with `sponge-cursor`, `k12` |

What is known about the others:

- `aes-gcm` and the `aes` crate below it were each audited by NCC Group, without significant findings.
- `aes-kw` names no audit. It is a short loop around `aes`.
- `rsa` was audited in 2019, but says itself that much has changed since. Before version 0.10 it was open to timing
  attacks (RUSTSEC-2023-0071). We use 0.10, which fixed that, and blind every operation with a private key.

- `ml-kem`, `ocb3`, `argon2` and the hashes were not audited, as far as they say. They are of the same authors as the
  others, and tests compare them with the vectors of the standards. `ml-kem` only turns seeds into keys. What is
  encapsulated is made and opened by AWS-LC.

We do without `p256`, `p384`, `p521` and `ecdsa`, which say that they were never audited, and without the dalek crates,
as AWS-LC has their curves too. One of them only checks our tests.

## Two libraries for one algorithm

This is only safe if nobody can tell from outside, and if the choice tells nothing. It depends on lengths, public
exponents and hashes, never on anything secret: see `is_common` in `rsa_keys.rs`, and `common` and `wrapping` in
`aes_modes.rs`. Tests let both libraries do the same and compare: what one encrypts or signs, the other must read, and
both must refuse the same mistakes.

AWS-LC could also check signatures of some RSA keys below 2048 bits, but not with every hash, and it cannot use such
keys for anything else. All operations with those stay with one library, so that the rule is easy to follow.

## What we put together ourselves

These are made of whole operations of the libraries:

- A counter in AES-CTR that is full starts over by encrypting the rest separately.
- Short tags of AES-GCM are the start of the long one, compared in constant time.
- AWS-LC makes no ECDSA signatures of SHA-1. A hash is a number there, so it gets that of SHA-1 with zeros in front, as
  if it were SHA-256.
- Signatures of Ed25519 with points of small order are refused, as the specification asks, by comparing with the list of
  all of them.

- KMAC is cSHAKE of the key, the text and lengths, as NIST defines it.
- TurboSHAKE is the permutation of `keccak` with the padding of its RFC. The crate for it wants to know a parameter when
  it is compiled that pages can choose.
- ML-KEM together with a curve is what the draft
  [Concrete Hybrid PQ/T KEMs](https://datatracker.ietf.org/doc/draft-irtf-cfrg-concrete-hybrid-kems/) says: both secrets,
  what was sent for the curve, its public key and a label in one SHA3-256. The draft can still change.

## Keys that scripts may not extract

- They stay in Rust. Scripts hold an object that refers to them, and errors have fixed messages.
- `unwrapKey` decrypts and reads the key without running any script. Otherwise a page that replaces `JSON.parse`, or adds
  accessors to `Object.prototype`, would see it.
- Copies, also those sent to workers and other windows, still may not be extracted.
- IndexedDB stores them **unencrypted**, as part of the record they are in. The site needs them back after a restart, and a
  key to encrypt them with would have to be next to them. The directory of the profile can only be read by the user, as
  for cookies, which are worth as much. Without a profile, as in private windows, databases are only in memory.
- After a key is deleted, its bytes can stay in unused parts of the file until something else is written there.

## How it is made

- `crates/crypto` knows nothing of JavaScript. It has the parameters, the rules for keys and uses, and the formats:
  raw ones, SPKI, PKCS#8 and JWK.
- Everything runs on up to four threads of the page or worker that asked. Making an RSA key or stretching a
  password takes long, and must hold up neither the page nor other pages.

## What to know

- Initial vectors for AES-GCM can have 1 to 16, 20, 24, 32, 64 or 128 bytes. `aes-gcm` needs to know the length when it
  is compiled.
- RSA keys have 1024 to 8192 bits. New ones have the exponent 3 or 65537.
- Those of AES-OCB can have 6 to 15 bytes. Its standard allows shorter ones, but `ocb3` refuses them because of
  [an attack](https://eprint.iacr.org/2023/326).
- Argon2 can use 2 GiB of memory, and only one key is made at a time, so that no page can take all there is. Its nonce
  needs at least 8 bytes, and associated data can have at most 32.
- Private keys of ML-DSA and ML-KEM need their seed. Files that only have the long form are refused, as the specification
  asks.
- SHA-3 is only for `digest`, not for other algorithms that take a hash.
- Ed448 and X448 are missing, as their crates are not finished, and so is SLH-DSA.
