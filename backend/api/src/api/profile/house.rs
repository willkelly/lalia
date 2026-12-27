//! House pins the network before asking for admission. Neither a different
//! member's store nor a lost writer can be used as a fresh House.
use super::*;
use lalia_node::service::{HouseLine, general};

impl Profile {
    pub(in crate::api) fn joined_house(&self) -> bool {
        self.has_roster
    }

    pub(in crate::api) fn house_line(
        &mut self,
        network: NetworkId,
        service: DeviceId,
    ) -> Result<HouseLine, ApiError> {
        if self.lost {
            return Err(ApiError::DatabaseLost);
        }
        let binding = Binding {
            network,
            service,
            general: Some(general(network)),
        };
        let member = |id: &Identity| {
            let device = SigningKey::from_bytes(&id.signing).verifying_key();
            HouseLine::member(network, DeviceId::from_bytes(device.to_bytes()))
        };
        if self.saved.is_none() {
            let mut id = Identity::new("House".into(), None)?;
            id.member = member(&id);
            id.binding = Some(binding);
            id.save(&self.dir, false)?;
            self.saved = Some(id);
        }
        let id = self.saved.as_ref().ok_or(ApiError::ProfileNotPrepared)?;
        if id.binding != Some(binding) || id.member != member(id) || id.dev_signer.is_some() {
            return Err(io("House: network or profile does not match."));
        }
        Ok(HouseLine::new(
            network,
            id.enrollment(network, "House".into())?,
        ))
    }

    pub(in crate::api) fn start_house(
        self,
        roster: Option<SignedEnvelope>,
        reach: Reach,
    ) -> Result<SessionOpenDto, OpenError> {
        let id = self.saved.clone().ok_or(ApiError::ProfileNotPrepared)?;
        let binding = id.binding.ok_or(ApiError::ProfileNotPrepared)?;
        if let Some(offer) = &roster {
            if id.check_offer(binding, offer, true)? {
                return Err(io("House needs an ordinary member.").into());
            }
        } else if !self.has_roster {
            return Err(ApiError::ProfileNotJoined.into());
        }
        self.try_open(id, binding, roster.map(Offer::from), reach)
    }
}
