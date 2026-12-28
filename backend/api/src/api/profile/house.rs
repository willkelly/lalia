//! House pins the network before asking for admission. Neither a different
//! member's store nor a lost writer can be used as a fresh House.
use super::*;
use lalia_node::service::general;

impl Profile {
    pub(in crate::api) fn inspect_house(dir: PathBuf) -> Result<Self, ApiError> {
        Self::inspect_as(dir, Opening::House { keep: false })
    }

    /// Removing the line pauses new downloads. Even a crash between
    /// saving form 8 and creating the tables must keep the lock.
    pub(in crate::api) fn house_limit(&self, configured: Option<u64>) -> Option<u64> {
        configured.or_else(|| {
            self.saved
                .as_ref()
                .filter(|id| id.form == Some(HOUSE_FORM) || id.keep == Some(true))
                .map(|_| 0)
        })
    }

    pub(in crate::api) fn joined_house(&self) -> bool {
        self.has_roster
    }

    pub(in crate::api) fn stopped_house(
        mut self,
        network: NetworkId,
        service: DeviceId,
    ) -> Result<(Member, Writer), ApiError> {
        if !self.has_roster || self.house_limit(None).is_none() {
            return Err(io("House has not started keeping files."));
        }
        self.house_line(network, service)?;
        let id = self.saved.ok_or(ApiError::ProfileNotPrepared)?;
        let binding = id.binding.ok_or(ApiError::ProfileNotPrepared)?;
        Ok((id.member(binding), self.writer))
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
        if self.saved.is_none() {
            let mut id = Identity::new("House".into(), None)?;
            id.member = id.house_member(network);
            id.binding = Some(binding);
            id.save(&self.dir, false)?;
            self.saved = Some(id);
        }
        let id = self.saved.as_ref().ok_or(ApiError::ProfileNotPrepared)?;
        if id.binding != Some(binding)
            || id.member != id.house_member(network)
            || id.dev_signer.is_some()
        {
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
        keep: bool,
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
        self.try_open(
            id,
            binding,
            roster.map(Offer::from),
            reach,
            Opening::House { keep },
        )
    }
}

#[cfg(feature = "test-support")]
mod observe;
