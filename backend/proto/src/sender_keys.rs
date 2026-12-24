//! Sender key storage, wrapping and payload encryption.
//!
//! Trust determines which readers may receive a new key. Opening a wrap checks
//! the key ID commitment before installation and never overwrites a held key.
//! Live nodes must supply fresh OS CSPRNG bytes for every `entropy` and
//! `nonce` argument; deterministic seeds are for tests only.

use std::collections::{BTreeMap, BTreeSet};

use curve25519_dalek::MontgomeryPoint;
use ed25519_dalek::SigningKey;
use minicbor::bytes::{ByteArray, ByteVec};
use minicbor::{Decode, Encode};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce as AeadNonce, UnboundKey};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::ids::{AudienceId, DeviceId, EventId, KeyId, NetworkId, Nonce, X25519Public};
use crate::roster::{AudienceKind, RosterState, audience_kind_of};
use crate::trust::{Control, Readers, Trust};
use crate::wire::{SignedEnvelope, WireError, encode};

pub const DOMAIN_KEY_WRAP: &str = "lalia/key-wrap/v1";
const KDF_KEY_ID_CONTEXT: &str = "lalia/key-id/v1";
const KDF_WRAP_CONTEXT: &str = "lalia/sender-key-wrap/v1";
const WRAP_NONCE: [u8; 12] = [0u8; 12]; // Ephemeral X25519 key is unique per wrap.

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SymmetricKey([u8; 32]);

impl SymmetricKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Cryptographic commitment preventing key-substitution attacks.
    pub fn key_id(&self) -> KeyId {
        let digest = blake3::derive_key(KDF_KEY_ID_CONTEXT, &self.0);
        let mut id = [0u8; 16];
        id.copy_from_slice(&digest[..16]);
        KeyId::from_bytes(id)
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct X25519Secret([u8; 32]);

impl X25519Secret {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn public_key(&self) -> X25519Public {
        let point = MontgomeryPoint::mul_base_clamped(self.0);
        X25519Public::from_bytes(point.to_bytes())
    }

    pub(crate) fn diffie_hellman(&self, peer_pub: X25519Public) -> Result<[u8; 32], CryptoError> {
        let shared = MontgomeryPoint(*peer_pub.as_bytes()).mul_clamped(self.0);
        let bytes = shared.to_bytes();
        if bytes.iter().all(|&b| b == 0) {
            return Err(CryptoError::LowOrderKey);
        }
        Ok(bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    Wire(WireError),
    LowOrderKey,
    EncryptFailed,
    DecryptFailed,
    UnauthorizedWrapper,
    UnauthorizedRecipient,
    KeyIdCommitmentMismatch,
    MissingKey,
    NotPendingConfirm,
}

impl From<WireError> for CryptoError {
    fn from(err: WireError) -> Self {
        Self::Wire(err)
    }
}

/// Wire body for one sealed sender-key wrap, safe for blind peers to replicate.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KeyWrapBody {
    #[n(0)]
    pub network_id: NetworkId,
    #[n(1)]
    pub audience_id: AudienceId,
    #[n(2)]
    pub sender_device: DeviceId,
    #[n(3)]
    pub key_id: KeyId,
    #[n(4)]
    pub recipient_device: DeviceId,
    #[n(5)]
    pub ephemeral_pub: X25519Public,
    #[n(6)]
    pub ciphertext: ByteVec,
    // Key `#[n(7)]` (`allowed_members`) was retired: audience membership is committed by `audience_id`.
}

#[derive(Encode)]
#[cbor(map)]
struct WrapAad {
    #[n(0)]
    network_id: NetworkId,
    #[n(1)]
    audience_id: AudienceId,
    #[n(2)]
    sender_device: DeviceId,
    #[n(3)]
    key_id: KeyId,
    #[n(4)]
    recipient_device: DeviceId,
    #[n(5)]
    wrapper_device: DeviceId,
}

#[derive(Encode)]
#[cbor(map)]
struct PayloadAad {
    #[n(0)]
    network_id: NetworkId,
    #[n(1)]
    audience_id: AudienceId,
    #[n(2)]
    sender_device: DeviceId,
    #[n(3)]
    key_id: KeyId,
    #[n(4)]
    event_id: EventId,
}

fn derive_wrap_key(
    shared_secret: &[u8; 32],
    ephemeral_pub: X25519Public,
    recipient_pub: X25519Public,
) -> [u8; 32] {
    let mut material = [0u8; 96];
    material[..32].copy_from_slice(shared_secret);
    material[32..64].copy_from_slice(ephemeral_pub.as_bytes());
    material[64..96].copy_from_slice(recipient_pub.as_bytes());
    blake3::derive_key(KDF_WRAP_CONTEXT, &material)
}

/// Seal a symmetric sender key to `recipient_pub`.
/// Caller MUST pass fresh OS CSPRNG bytes for `ephemeral_seed` in production.
#[allow(clippy::too_many_arguments)]
pub fn seal_key_wrap(
    wrapper_signing_key: &SigningKey,
    network_id: NetworkId,
    audience_id: AudienceId,
    sender_device: DeviceId,
    key_id: KeyId,
    key: &SymmetricKey,
    recipient_device: DeviceId,
    recipient_pub: X25519Public,
    ephemeral_seed: [u8; 32],
) -> Result<SignedEnvelope, CryptoError> {
    let eph = X25519Secret::from_bytes(ephemeral_seed);
    let eph_pub = eph.public_key();
    let shared = eph.diffie_hellman(recipient_pub)?;
    let wrap_key_bytes = derive_wrap_key(&shared, eph_pub, recipient_pub);
    let wrapper_device = DeviceId::from_bytes(wrapper_signing_key.verifying_key().to_bytes());
    let aad = encode(&WrapAad {
        network_id,
        audience_id,
        sender_device,
        key_id,
        recipient_device,
        wrapper_device,
    })?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, &wrap_key_bytes)
        .map_err(|_| CryptoError::EncryptFailed)?;
    let aead = LessSafeKey::new(unbound);
    let mut buf = key.as_bytes().to_vec();
    aead.seal_in_place_append_tag(
        AeadNonce::assume_unique_for_key(WRAP_NONCE),
        Aad::from(aad),
        &mut buf,
    )
    .map_err(|_| CryptoError::EncryptFailed)?;

    let body = KeyWrapBody {
        network_id,
        audience_id,
        sender_device,
        key_id,
        recipient_device,
        ephemeral_pub: eph_pub,
        ciphertext: ByteVec::from(buf),
    };
    Ok(SignedEnvelope::sign(
        wrapper_signing_key,
        DOMAIN_KEY_WRAP,
        &body,
    )?)
}

pub fn open_key_wrap(
    recipient_secret: &X25519Secret,
    recipient_device: DeviceId,
    envelope: &SignedEnvelope,
) -> Result<(KeyWrapBody, SymmetricKey), CryptoError> {
    envelope.check_size()?;
    let body: KeyWrapBody = envelope.verify_and_decode(DOMAIN_KEY_WRAP)?;
    open_verified_wrap(recipient_secret, recipient_device, envelope.signer, body)
}

fn open_verified_wrap(
    recipient_secret: &X25519Secret,
    recipient_device: DeviceId,
    wrapper_device: DeviceId,
    body: KeyWrapBody,
) -> Result<(KeyWrapBody, SymmetricKey), CryptoError> {
    if body.recipient_device != recipient_device {
        return Err(CryptoError::UnauthorizedRecipient);
    }
    let recipient_pub = recipient_secret.public_key();
    let shared = recipient_secret.diffie_hellman(body.ephemeral_pub)?;
    let wrap_key_bytes = derive_wrap_key(&shared, body.ephemeral_pub, recipient_pub);
    let aad = encode(&WrapAad {
        network_id: body.network_id,
        audience_id: body.audience_id,
        sender_device: body.sender_device,
        key_id: body.key_id,
        recipient_device,
        wrapper_device,
    })?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, &wrap_key_bytes)
        .map_err(|_| CryptoError::DecryptFailed)?;
    let aead = LessSafeKey::new(unbound);
    let mut buf = body.ciphertext.to_vec();
    let plain = aead
        .open_in_place(
            AeadNonce::assume_unique_for_key(WRAP_NONCE),
            Aad::from(aad),
            &mut buf,
        )
        .map_err(|_| CryptoError::DecryptFailed)?;
    let key_bytes: [u8; 32] = plain.try_into().map_err(|_| CryptoError::DecryptFailed)?;
    let sym = SymmetricKey::from_bytes(key_bytes);
    if sym.key_id() != body.key_id {
        return Err(CryptoError::KeyIdCommitmentMismatch);
    }
    Ok((body, sym))
}

/// Encrypt a payload under a sender key.
/// Caller MUST pass a unique 96-bit `nonce` (fresh CSPRNG or monotonic per-key counter) in production.
#[allow(
    clippy::too_many_arguments,
    reason = "each field that the ciphertext is bound to"
)]
pub fn encrypt_with_key(
    key: &SymmetricKey,
    network_id: NetworkId,
    audience_id: AudienceId,
    sender_device: DeviceId,
    key_id: KeyId,
    event_id: EventId,
    nonce: Nonce,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let aad = encode(&PayloadAad {
        network_id,
        audience_id,
        sender_device,
        key_id,
        event_id,
    })?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key.as_bytes())
        .map_err(|_| CryptoError::EncryptFailed)?;
    let aead = LessSafeKey::new(unbound);
    let mut buf = plaintext.to_vec();
    aead.seal_in_place_append_tag(
        AeadNonce::assume_unique_for_key(*nonce.as_bytes()),
        Aad::from(aad),
        &mut buf,
    )
    .map_err(|_| CryptoError::EncryptFailed)?;
    Ok(buf)
}

#[allow(
    clippy::too_many_arguments,
    reason = "each field that the ciphertext is bound to"
)]
pub fn decrypt_with_key(
    key: &SymmetricKey,
    network_id: NetworkId,
    audience_id: AudienceId,
    sender_device: DeviceId,
    key_id: KeyId,
    event_id: EventId,
    nonce: Nonce,
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let aad = encode(&PayloadAad {
        network_id,
        audience_id,
        sender_device,
        key_id,
        event_id,
    })?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key.as_bytes())
        .map_err(|_| CryptoError::DecryptFailed)?;
    let aead = LessSafeKey::new(unbound);
    let mut buf = ciphertext.to_vec();
    let plain = aead
        .open_in_place(
            AeadNonce::assume_unique_for_key(*nonce.as_bytes()),
            Aad::from(aad),
            &mut buf,
        )
        .map_err(|_| CryptoError::DecryptFailed)?;
    Ok(plain.to_vec())
}

fn step_seed(base: &[u8; 32], counter: &mut u64) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(base);
    hasher.update(&counter.to_le_bytes());
    *counter = counter.wrapping_add(1);
    *hasher.finalize().as_bytes()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenderKeyIgnoreReason {
    WrapForOtherRecipient(DeviceId),
    KeyAlreadyInstalled(AudienceId, DeviceId, KeyId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenderKeyEffect {
    EmitWrap(SignedEnvelope),
    KeyRolled {
        audience_id: AudienceId,
        key_id: KeyId,
    },
    KeyInstalled {
        audience_id: AudienceId,
        sender_device: DeviceId,
        key_id: KeyId,
    },
    /// A4/T1: One recipient's encryption key could not be wrapped (e.g. low-order public key);
    /// skipped so valid recipients still receive the rolled key and removals are never blocked.
    RecipientKeySkipped {
        audience_id: AudienceId,
        recipient_device: DeviceId,
        reason: CryptoError,
    },
    Ignored(SenderKeyIgnoreReason),
    Rejected(CryptoError),
}

/// Durable representation of one sender key for SQLite persistence.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PersistedSenderKey {
    #[n(0)]
    pub audience_id: AudienceId,
    #[n(1)]
    pub sender_device: DeviceId,
    #[n(2)]
    pub key_id: KeyId,
    #[n(3)]
    pub key_bytes: ByteArray<32>,
    #[n(4)]
    pub is_outbound: bool,
    // Retired field 5 (`wrapped_to`): ignore on input, never emit or reuse.
    // Keys `#[n(6)]` and `#[n(7)]` (`key_scopes`) were retired: audience IDs commit to kind & members.
}

/// Complete durable key-book snapshot persisted to SQLite so sender keys, spent
/// device approvals, and confirmed private-audience devices survive restarts.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PersistedKeyBook {
    #[n(0)]
    pub keys: Vec<PersistedSenderKey>,
    #[n(1)]
    pub revoked_approvals: Option<Vec<DeviceId>>,
    #[n(2)]
    pub confirmed_private_devices: Option<Vec<(AudienceId, DeviceId)>>,
    /// Devices approved only after their approver was seen removed.
    #[n(3)]
    pub refused_approvals: Option<Vec<DeviceId>>,
}

/// Sender keys for an active member or bridge device.
#[derive(Clone)]
pub struct SenderKeyState {
    device_id: DeviceId,
    signing_key: SigningKey,
    enc_secret: X25519Secret,
    outbound: BTreeMap<AudienceId, KeyId>,
    keys: BTreeMap<(AudienceId, DeviceId, KeyId), SymmetricKey>,
    /// Devices ever observed as revoked so a one-time `PrincipalApproved` signature never
    /// auto-reshares post-removal DM/Personal keys even across restarts or hostile reactivation.
    revoked_approvals: BTreeSet<DeviceId>,
    /// `(audience_id, device_id)` pairs explicitly confirmed (or previously trusted) for a
    /// private DM or Personal audience.
    confirmed_private_devices: BTreeSet<(AudienceId, DeviceId)>,
    seed_counter: u64,
}

impl SenderKeyState {
    pub fn new_device(signing_key: SigningKey, enc_secret: X25519Secret) -> Self {
        let device_id = DeviceId::from_bytes(signing_key.verifying_key().to_bytes());
        Self {
            device_id,
            signing_key,
            enc_secret,
            outbound: BTreeMap::new(),
            keys: BTreeMap::new(),
            revoked_approvals: BTreeSet::new(),
            confirmed_private_devices: BTreeSet::new(),
            seed_counter: 0,
        }
    }

    pub fn device_id(&self) -> DeviceId {
        self.device_id
    }

    pub fn current_outbound_key_id(&self, audience_id: AudienceId) -> Option<KeyId> {
        self.outbound.get(&audience_id).copied()
    }

    /// On the sync path, the authority commit already retired a key on
    /// reader loss. Only a new key needs wraps in the command transaction.
    pub fn ensure_sync_key(
        &mut self,
        trust: &Trust,
        audience: AudienceId,
        readers: &Readers,
        entropy: [u8; 32],
    ) -> Vec<SenderKeyEffect> {
        if !trust.rights(self.device_id, audience).writes {
            return vec![SenderKeyEffect::Rejected(CryptoError::UnauthorizedWrapper)];
        }
        if self.outbound.contains_key(&audience) {
            return Vec::new();
        }
        roll_to(self, audience, trust.roster(), entropy, readers)
    }

    /// Seal one missing tuple selected by the store's Share page. The
    /// caller supplies fresh OS randomness for each tuple.
    pub fn share_wrap(
        &self,
        trust: &Trust,
        audience: AudienceId,
        (reader, sender, id): (DeviceId, DeviceId, KeyId),
        entropy: [u8; 32],
    ) -> Result<SignedEnvelope, CryptoError> {
        let roster = trust.roster();
        if !trust.rights(self.device_id, audience).writes
            || !roster.is_known_device(sender)
            || !trust.wrap_roles(audience, self.device_id, sender, reader)
        {
            return Err(CryptoError::UnauthorizedWrapper);
        }
        let key = self
            .keys
            .get(&(audience, sender, id))
            .ok_or(CryptoError::MissingKey)?;
        let recipient = roster
            .device_enc_key(reader)
            .ok_or(CryptoError::UnauthorizedRecipient)?;
        seal_key_wrap(
            &self.signing_key,
            roster.network_id(),
            audience,
            sender,
            id,
            key,
            reader,
            recipient,
            entropy,
        )
    }

    /// The store selected this wrap for opening. Apply the same authority
    /// as on receipt; opening must never turn into a saved confirmation.
    pub fn open_sync_wrap(
        &mut self,
        trust: &Trust,
        audience: AudienceId,
        envelope: &SignedEnvelope,
    ) -> SenderKeyEffect {
        self.open_for(trust, audience, envelope, None)
    }

    /// Borrow a foreground reader for this opening only. It never replaces
    /// the device key or becomes part of the exported book.
    pub fn open_for(
        &mut self,
        trust: &Trust,
        audience: AudienceId,
        envelope: &SignedEnvelope,
        reader: Option<(DeviceId, &X25519Secret)>,
    ) -> SenderKeyEffect {
        if let Some((id, secret)) = reader {
            let roster = trust.roster();
            if trust.body(audience).is_none()
                || !trust.rights(id, audience).reads
                || roster
                    .active_principal(self.device_id)
                    .and_then(|owner| roster.check_reader(owner, id, secret.public_key()))
                    .is_err()
            {
                return SenderKeyEffect::Rejected(CryptoError::UnauthorizedRecipient);
            }
        }
        let Ok(control) = trust.control(audience, envelope) else {
            return SenderKeyEffect::Rejected(CryptoError::UnauthorizedWrapper);
        };
        let Control::Wrap(body) = control.body() else {
            return SenderKeyEffect::Rejected(CryptoError::UnauthorizedWrapper);
        };
        if !trust.rights(self.device_id, audience).reads || !trust.effective(&control) {
            return SenderKeyEffect::Rejected(CryptoError::UnauthorizedWrapper);
        }
        let (id, secret) = reader.unwrap_or((self.device_id, &self.enc_secret));
        install_wrap(&mut self.keys, id, secret, control.signer(), body.clone())
    }

    /// Export keys, spent approvals and confirmed private-audience devices.
    pub fn export_persisted_key_book(&self) -> PersistedKeyBook {
        PersistedKeyBook {
            keys: self.export_persisted_keys(),
            revoked_approvals: Some(self.revoked_approvals.iter().copied().collect()),
            confirmed_private_devices: Some(
                self.confirmed_private_devices.iter().copied().collect(),
            ),
            refused_approvals: None,
        }
    }

    /// Restore a durable key book from SQLite on startup.
    pub fn restore_persisted_key_book(&mut self, book: PersistedKeyBook) {
        self.restore_persisted_keys(book.keys);
        if let Some(revoked) = book.revoked_approvals {
            self.revoked_approvals.extend(revoked);
        }
        if let Some(confirmed) = book.confirmed_private_devices {
            self.confirmed_private_devices.extend(confirmed);
        }
    }

    /// Export all held sender keys for SQLite persistence.
    pub fn export_persisted_keys(&self) -> Vec<PersistedSenderKey> {
        self.keys
            .iter()
            .map(|(&(audience_id, sender_device, key_id), sym)| {
                let is_outbound = sender_device == self.device_id
                    && self.outbound.get(&audience_id) == Some(&key_id);
                PersistedSenderKey {
                    audience_id,
                    sender_device,
                    key_id,
                    key_bytes: ByteArray::from(*sym.as_bytes()),
                    is_outbound,
                }
            })
            .collect()
    }

    /// Restore previously persisted sender keys from SQLite on startup.
    pub fn restore_persisted_keys(&mut self, records: Vec<PersistedSenderKey>) {
        for rec in records {
            let sym = SymmetricKey::from_bytes(*rec.key_bytes);
            if sym.key_id() != rec.key_id {
                continue;
            }
            self.keys
                .insert((rec.audience_id, rec.sender_device, rec.key_id), sym);
            if rec.is_outbound && rec.sender_device == self.device_id {
                self.outbound.insert(rec.audience_id, rec.key_id);
            }
        }
    }

    pub fn has_key(&self, audience_id: AudienceId, sender_device: DeviceId, key_id: KeyId) -> bool {
        self.keys
            .contains_key(&(audience_id, sender_device, key_id))
    }

    pub fn encrypt_payload(
        &self,
        network_id: NetworkId,
        audience_id: AudienceId,
        event_id: EventId,
        nonce: Nonce,
        plaintext: &[u8],
    ) -> Result<(KeyId, Vec<u8>), CryptoError> {
        let &key_id = self
            .outbound
            .get(&audience_id)
            .ok_or(CryptoError::MissingKey)?;
        let key = self
            .keys
            .get(&(audience_id, self.device_id, key_id))
            .ok_or(CryptoError::MissingKey)?;
        let ct = encrypt_with_key(
            key,
            network_id,
            audience_id,
            self.device_id,
            key_id,
            event_id,
            nonce,
            plaintext,
        )?;
        Ok((key_id, ct))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "each field that the ciphertext is bound to"
    )]
    pub fn decrypt_payload(
        &self,
        network_id: NetworkId,
        audience_id: AudienceId,
        sender_device: DeviceId,
        key_id: KeyId,
        event_id: EventId,
        nonce: Nonce,
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let key = self
            .keys
            .get(&(audience_id, sender_device, key_id))
            .ok_or(CryptoError::MissingKey)?;
        decrypt_with_key(
            key,
            network_id,
            audience_id,
            sender_device,
            key_id,
            event_id,
            nonce,
            ciphertext,
        )
    }
}

fn roll_to(
    state: &mut SenderKeyState,
    audience_id: AudienceId,
    roster: &RosterState,
    entropy: [u8; 32],
    readers: &Readers,
) -> Vec<SenderKeyEffect> {
    let mut sym = SymmetricKey::from_bytes(step_seed(&entropy, &mut state.seed_counter));
    let mut key_id = sym.key_id();
    while state
        .keys
        .contains_key(&(audience_id, state.device_id, key_id))
    {
        sym = SymmetricKey::from_bytes(step_seed(&entropy, &mut state.seed_counter));
        key_id = sym.key_id();
    }

    let mut effects = Vec::new();
    for &recipient in &readers.eligible {
        if let Some(pub_key) = roster.device_enc_key(recipient) {
            let eph = step_seed(&entropy, &mut state.seed_counter);
            match seal_key_wrap(
                &state.signing_key,
                roster.network_id(),
                audience_id,
                state.device_id,
                key_id,
                &sym,
                recipient,
                pub_key,
                eph,
            ) {
                Ok(w) => effects.push(SenderKeyEffect::EmitWrap(w)),
                Err(e) => {
                    effects.push(SenderKeyEffect::RecipientKeySkipped {
                        audience_id,
                        recipient_device: recipient,
                        reason: e,
                    });
                }
            }
        }
    }
    state.outbound.insert(audience_id, key_id);
    state
        .keys
        .insert((audience_id, state.device_id, key_id), sym);
    effects.push(SenderKeyEffect::KeyRolled {
        audience_id,
        key_id,
    });
    effects
}

pub(crate) fn wrap_roles(
    roster: &RosterState,
    signer: DeviceId,
    audience: AudienceId,
    sender: DeviceId,
    recipient: Option<DeviceId>,
) -> Result<(), CryptoError> {
    match audience_kind_of(audience) {
        AudienceKind::Dm | AudienceKind::Personal => {
            // Accept any device in the roster (active or revoked) whose owner is an
            // ORIGINAL committed member of this DM or Personal audience.
            let Some(orig_members) = roster.audience_original_members(audience) else {
                return Err(CryptoError::UnauthorizedWrapper);
            };
            let Some(signer_member) = roster.device_owner(signer) else {
                return Err(CryptoError::UnauthorizedWrapper);
            };
            if !orig_members.contains(&signer_member) {
                return Err(CryptoError::UnauthorizedWrapper);
            }
            if let Some(sender_member) = roster.device_owner(sender)
                && !orig_members.contains(&sender_member)
            {
                return Err(CryptoError::UnauthorizedWrapper);
            }
            if let Some(target_device) = recipient
                && !roster
                    .device_owner(target_device)
                    .is_some_and(|m| orig_members.contains(&m))
            {
                return Err(CryptoError::UnauthorizedRecipient);
            }
        }
        AudienceKind::Channel => {
            if roster.is_blind_peer(signer) || roster.pinned_fido2_reader(signer).is_some() {
                return Err(CryptoError::UnauthorizedWrapper);
            }
            if let Some(signer_member) = roster.device_owner(signer)
                && roster.is_device_active(signer)
                && let Some(aud_members) = roster.audience_members(audience)
                && !aud_members.contains(&signer_member)
            {
                return Err(CryptoError::UnauthorizedWrapper);
            }
        }
        AudienceKind::Unknown(_) => {
            return Err(CryptoError::UnauthorizedWrapper);
        }
    }
    Ok(())
}

fn install_wrap(
    keys: &mut BTreeMap<(AudienceId, DeviceId, KeyId), SymmetricKey>,
    target_device: DeviceId,
    target_secret: &X25519Secret,
    signer: DeviceId,
    body: KeyWrapBody,
) -> SenderKeyEffect {
    if body.recipient_device != target_device {
        return SenderKeyEffect::Ignored(SenderKeyIgnoreReason::WrapForOtherRecipient(
            body.recipient_device,
        ));
    }
    let key_slot = (body.audience_id, body.sender_device, body.key_id);
    if keys.contains_key(&key_slot) {
        return SenderKeyEffect::Ignored(SenderKeyIgnoreReason::KeyAlreadyInstalled(
            body.audience_id,
            body.sender_device,
            body.key_id,
        ));
    }
    match open_verified_wrap(target_secret, target_device, signer, body) {
        Ok((opened, sym)) => {
            keys.entry(key_slot).or_insert(sym);
            SenderKeyEffect::KeyInstalled {
                audience_id: opened.audience_id,
                sender_device: opened.sender_device,
                key_id: opened.key_id,
            }
        }
        Err(e) => SenderKeyEffect::Rejected(e),
    }
}
