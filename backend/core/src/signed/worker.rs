//! Private to the single-use recovery Worker instance. Only the host's
//! own previously verified checks enter through the separate binary ABI.
//! Neither the peer build nor the input JSON can populate this cache.
use super::*;
use std::{cell::RefCell, collections::BTreeSet};

const BATCH: usize = 256;

#[derive(Default)]
struct Checks {
    prior: BTreeSet<Digest>,
    used: BTreeSet<Digest>,
    remaining: usize,
    incomplete: bool,
}

thread_local! {
    static CHECKS: RefCell<Checks> = RefCell::new(Checks::default());
    static TRANSFER: RefCell<Vec<Digest>> = const { RefCell::new(Vec::new()) };
}

// The host copies up to two checkpoints: the committed view and work
// toward the next view. No pointers supplied by the host enter Rust.
#[unsafe(no_mangle)]
pub extern "C" fn recovery_checks(count: usize) -> *mut Digest {
    if count > (2 * 12 * 1024 * 1024) / size_of::<Digest>() {
        return std::ptr::null_mut();
    }
    TRANSFER.with_borrow_mut(|entries| {
        entries.resize(count, [0; 32]);
        entries.as_mut_ptr()
    })
}

pub(crate) fn start() {
    let prior = TRANSFER.with_borrow_mut(|entries| entries.drain(..).collect());
    CHECKS.set(Checks {
        prior,
        remaining: BATCH,
        ..Checks::default()
    });
}

pub(crate) fn verify_signature(
    key: &PublicKey,
    message: &[u8],
    sig: &Signature,
) -> Result<(), Error> {
    // The key and signature are fixed width. A record ID alone doesn't
    // cover the signature; never reuse a decision about a signer or role.
    let digest: Digest = Sha256::new()
        .chain_update(b"lalia/recovery/strict-ed25519\0")
        .chain_update(key)
        .chain_update(sig.to_bytes())
        .chain_update(message)
        .finalize()
        .into();
    check(digest, Error::Limit, || {
        verify_strict_signature(key, message, sig)
    })
}

// The prime-order point check is also expensive. Key uniqueness and
// certificate / account bindings are always checked by the roster.
pub(crate) fn recipient(
    key: Digest,
    validate: impl FnOnce() -> Result<(), crate::roster::Error>,
) -> Result<(), crate::roster::Error> {
    let digest = Sha256::new()
        .chain_update(b"lalia/recovery/canonical-x25519\0")
        .chain_update(key)
        .finalize()
        .into();
    check(digest, Error::Limit.into(), validate)
}

fn check<E>(digest: Digest, limit: E, validate: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
    CHECKS.with_borrow_mut(|checks| {
        if checks.used.contains(&digest) {
            return Ok(());
        }
        if !checks.prior.contains(&digest) {
            if checks.remaining == 0 {
                checks.incomplete = true;
                return Err(limit);
            }
            checks.remaining -= 1;
            validate()?;
        }
        checks.used.insert(digest);
        Ok(())
    })
}

// An exhausted slice must not return actor facts, even when the caller
// treated a proof error as a denial.
pub(crate) fn finish(reserved: bool) -> bool {
    let mut checks = CHECKS.take();
    // Two authenticated installations may alternate uploads with different
    // traversal orders. Keep prior successes in spare space while unfinished.
    // One MiB bounds this optimization, never the current proof. Completed
    // views and unreserved work include only checks reached by this proof.
    if reserved && checks.incomplete {
        for digest in checks.prior {
            if checks.used.len() >= 1024 * 1024 / size_of::<Digest>() {
                break;
            }
            checks.used.insert(digest);
        }
    }
    TRANSFER.with_borrow_mut(|entries| entries.extend(checks.used));
    checks.incomplete
}

#[unsafe(no_mangle)]
pub extern "C" fn recovery_checked() -> *const Digest {
    TRANSFER.with_borrow(|entries| entries.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn recovery_count() -> usize {
    TRANSFER.with_borrow(Vec::len)
}

#[test]
fn a_checkpoint_resumes_its_own_work_across_an_interleaved_step() {
    fn step(tag: u8, prior: Vec<Digest>, expected: usize, reserved: bool) -> Vec<Digest> {
        TRANSFER.set(prior);
        start();
        let mut fresh = 0;
        for i in 0..=BATCH {
            let mut id = [tag; 32];
            id[..size_of::<usize>()].copy_from_slice(&i.to_be_bytes());
            if check(id, (), || {
                fresh += 1;
                Ok(())
            })
            .is_err()
            {
                assert_eq!(i, BATCH);
                break;
            }
        }
        assert_eq!(finish(reserved), expected == BATCH);
        assert_eq!(fresh, expected);
        TRANSFER.take()
    }

    let first = step(1, vec![], BATCH, true);
    let other = step(2, first.clone(), BATCH, false);
    assert_eq!(other.len(), BATCH);
    let both = step(2, first, BATCH, true);
    assert_eq!(both.len(), BATCH * 2);
    assert_eq!(step(1, both.clone(), 1, true).len(), BATCH + 1);
    assert_eq!(step(2, both, 1, true).len(), BATCH + 1);
}

#[test]
fn only_successful_checks_of_exact_bytes_survive_a_step() {
    let writer = SigningKey::from_bytes(&[41; 32]);
    let key = writer.verifying_key().to_bytes();
    let other = SigningKey::from_bytes(&[42; 32]).verifying_key().to_bytes();
    let valid = writer.sign(b"first");
    // Still a canonical, valid-form signature from the same signer.
    let swapped = writer.sign(b"second");
    start();
    verify_signature(&key, b"first", &valid).unwrap();
    for _ in 0..2 {
        assert_eq!(
            verify_signature(&key, b"first", &swapped),
            Err(Error::InvalidSignature)
        );
        assert_eq!(
            verify_signature(&key, b"second", &valid),
            Err(Error::InvalidSignature)
        );
        assert_eq!(
            verify_signature(&other, b"first", &valid),
            Err(Error::InvalidSignature)
        );
        assert!(!finish(false));
        assert_eq!(recovery_count(), 1);
        start();
        verify_signature(&key, b"first", &valid).unwrap();
    }
    // Recipient-point validation and signature checking are separate
    // even if a byte string occurs in both roles.
    assert!(recipient(key, || Err(crate::roster::Error::InvalidProof)).is_err());
    assert!(!finish(false));
    assert_eq!(recovery_count(), 1);
}
