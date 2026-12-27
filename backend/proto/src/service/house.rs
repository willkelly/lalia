use super::{
    Access, Answer, BridgeLine, Change, DeviceEnrollmentProof, DeviceId, DeviceKind, Login,
    MemberId, NetworkId, Refusal, Request, Role, Service, X25519Public, found, wire,
};
use std::fmt;

/// The public request copied from House to the holder of the network key.
#[derive(Clone, Debug)]
pub struct HouseLine {
    network: NetworkId,
    request: Request,
}

impl HouseLine {
    /// A replacement device gets a fresh membership, even with the same name.
    pub fn member(network: NetworkId, device: DeviceId) -> MemberId {
        let mut hash = blake3::Hasher::new_derive_key("lalia/house/member/v1");
        hash.update(network.as_bytes());
        hash.update(device.as_bytes());
        MemberId::from_bytes(*hash.finalize().as_bytes())
    }

    pub fn new(network: NetworkId, request: Request) -> Self {
        Self { network, request }
    }

    pub fn network(&self) -> NetworkId {
        self.network
    }

    pub fn change(&self, network: NetworkId) -> Result<Change, Refusal> {
        if self.network != network || self.request.name != "House" {
            return Err(Refusal::Wrong);
        }
        Ok(Change::LetHouseIn {
            device: self.request.device,
            key: self.request.key,
            proof: self.request.proof.clone(),
        })
    }

    /// Check the same rules locally. The key holder signs only the question.
    pub fn ask(&self, service: &Service) -> Result<Answer, Refusal> {
        let change = self.change(service.state.network_id())?;
        let request = &self.request;
        match service.house(request.device, request.key, request.proof.clone())? {
            Answer::Holds => Ok(Answer::Holds),
            Answer::Sign(_) => service.by_key(Some(change)).map(Answer::Sign),
        }
    }

    /// Check the proof before asking for the network key. As at first login,
    /// there is no roster yet to check it against. Discard the unsigned body.
    pub fn read(text: &str) -> Option<Self> {
        let rest = text.trim().strip_prefix("house-")?;
        let (values, check) = rest.split_once('-')?;
        if values.len() > 512
            || !values.len().is_multiple_of(2)
            || !values.bytes().all(|b| b.is_ascii_hexdigit())
            || check != BridgeLine::check("house", values)
        {
            return None;
        }
        let bytes = (0..values.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&values[i..i + 2], 16).ok())
            .collect::<Option<Vec<_>>>()?;
        let (network, request): (NetworkId, Request) = wire::decode(&bytes).ok()?;
        if request.name != "House" || wire::encode(&(network, &request)).ok()? != bytes {
            return None;
        }
        let member = Self::member(network, request.device);
        found(network, member, request.clone()).ok()?;
        Some(Self::new(network, request))
    }
}

impl Service {
    pub(super) fn house(
        &self,
        device: DeviceId,
        key: X25519Public,
        proof: DeviceEnrollmentProof,
    ) -> Result<Answer, Refusal> {
        let member = HouseLine::member(self.state.network_id(), device);
        let login = Login {
            member,
            access: Access::Role,
        };
        // Never attach a device to an existing account, even on a collision.
        // A repeat confirms the enrollment even if the name has changed.
        if let Some(person) = self.person(member) {
            if !person.active {
                return Err(Refusal::PersonRemoved);
            }
            let record = self.record(device).map_err(|_| Refusal::DeviceTaken)?;
            if !record.active {
                return Err(Refusal::DeviceRemoved);
            }
            if person.role != Role::Member
                || !self.state.is_device_active(device)
                || !matches!(&record.kind, DeviceKind::MemberDevice {
                    member_id, enc_key, enrollment_proof: Some(stored), ..
                } if *member_id == member && *enc_key == key && stored == &proof)
            {
                return Err(Refusal::DeviceTaken);
            }
            return Ok(Answer::Holds);
        }
        if self.record(device).is_ok() {
            return Err(Refusal::DeviceTaken);
        }
        self.join(
            &login,
            Request {
                name: "House".into(),
                device,
                key,
                proof,
            },
        )
    }
}

impl fmt::Display for HouseLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = wire::encode(&(self.network, &self.request)).map_err(|_| fmt::Error)?;
        let values: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        write!(f, "house-{values}-{}", BridgeLine::check("house", &values))
    }
}
