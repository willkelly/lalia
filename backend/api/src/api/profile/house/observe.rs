use super::*;

impl App {
    /// Inspect a stopped House in the loopback histories.
    pub fn open_house(
        dir: PathBuf,
        network: NetworkId,
        service: DeviceId,
    ) -> Result<SessionOpenDto, ApiError> {
        let mut profile = Profile::inspect_house(dir)?;
        profile.house_line(network, service)?;
        let keep = profile.house_limit(None).is_some();
        profile
            .start_house(
                None,
                Reach::Local {
                    port: Some(0),
                    peers: Vec::new(),
                },
                keep,
            )
            .map_err(OpenError::into_api)
    }
}
