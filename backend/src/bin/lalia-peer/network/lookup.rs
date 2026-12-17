//! Publish a home relay, never an exchanged address or a membership list.
//! A signed result is a hint, not permission to contact an arbitrary host.
use super::{operators, public};
use iroh::{
    Endpoint, EndpointId,
    address_lookup::{
        AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, EndpointData, EndpointInfo,
        Error, Item, PkarrPublisher, PkarrResolver,
    },
    endpoint::Builder,
};
use n0_future::{StreamExt, boxed::BoxStream};

pub(super) fn enable(builder: Builder) -> Builder {
    builder.address_lookup(Managed)
}

#[derive(Debug)]
struct Managed;

impl AddressLookupBuilder for Managed {
    fn into_address_lookup(
        self,
        endpoint: &Endpoint,
    ) -> Result<impl AddressLookup, AddressLookupBuilderError> {
        // Resolve signed records over HTTPS, not unauthenticated DNS answers.
        Ok(Approved {
            resolver: PkarrResolver::n0_dns().into_address_lookup(endpoint)?,
            publisher: PkarrPublisher::n0_dns().into_address_lookup(endpoint)?,
        })
    }
}

#[derive(Debug)]
struct Approved<R, P> {
    resolver: R,
    publisher: P,
}

fn approved(data: &EndpointData) -> EndpointData {
    let mut selected = EndpointData::default();
    if let Some(home) = operators()
        .iter()
        .chain(public())
        .find(|url| data.relay_urls().any(|hint| hint == *url))
    {
        selected.add_relay_url(home.clone());
    }
    selected
}

impl<R: AddressLookup, P: AddressLookup> AddressLookup for Approved<R, P> {
    fn publish(&self, data: &EndpointData) {
        // Also forward an empty update when the previous home goes away.
        self.publisher.publish(&approved(data));
    }

    fn resolve(&self, id: EndpointId) -> Option<BoxStream<Result<Item, Error>>> {
        let stream = self.resolver.resolve(id)?;
        Some(Box::pin(stream.filter_map(move |result| {
            let item = match result {
                Err(error) => return Some(Err(error)),
                Ok(item) if item.endpoint_id() == id => item,
                _ => return None,
            };
            // Reconstruct from the local set. Never forward an IP, arbitrary
            // transport address, user data or an unrecognized relay.
            let data = approved(&item);
            if !data.has_addrs() {
                return None;
            }
            let info = EndpointInfo::from_parts(id, data);
            Some(Ok(Item::new(info, item.provenance(), item.last_updated())))
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{EndpointAddr, SecretKey, address_lookup::MemoryLookup};

    #[derive(Debug, Default)]
    struct Recorder(std::sync::Mutex<Vec<EndpointData>>);

    impl AddressLookup for Recorder {
        fn publish(&self, data: &EndpointData) {
            self.0.lock().unwrap().push(data.clone());
        }
    }

    fn service(addr: EndpointAddr) -> Approved<MemoryLookup, Recorder> {
        Approved {
            resolver: MemoryLookup::from_endpoint_info([addr]),
            publisher: Recorder::default(),
        }
    }

    #[test]
    fn publisher_exposes_only_the_current_approved_relay() {
        let id = SecretKey::from_bytes(&[43; 32]).public();
        let service = service(EndpointAddr::new(id));
        let mut local = EndpointData::default().with_user_data("private".parse().unwrap());
        local.add_ip_addrs(vec![
            "127.0.0.1:8080".parse().unwrap(),
            "[::1]:8080".parse().unwrap(),
        ]);
        local.add_relay_url("https://untrusted.example/".parse().unwrap());
        for home in operators().iter().chain(public()) {
            let mut data = local.clone();
            data.add_relay_url(home.clone());
            service.publish(&data);
            service.publish(&local);
            let expected = EndpointData::from(EndpointAddr::new(id).with_relay_url(home.clone()));
            let mut sent = service.publisher.0.lock().unwrap();
            assert_eq!(*sent, [expected, EndpointData::default()]);
            sent.clear();
        }
    }

    #[tokio::test]
    async fn lookup_can_only_suggest_a_locally_selected_relay() {
        let id = SecretKey::from_bytes(&[43; 32]).public();
        let untrusted = EndpointAddr::new(id)
            .with_ip_addr("127.0.0.1:8080".parse().unwrap())
            .with_relay_url("https://untrusted.example/".parse().unwrap());
        assert!(
            service(untrusted.clone())
                .resolve(id)
                .unwrap()
                .next()
                .await
                .is_none()
        );
        for home in operators().iter().chain(public()) {
            let hint = untrusted.clone().with_relay_url(home.clone());
            let service = service(hint);
            let result = service.resolve(id).unwrap().next().await.unwrap().unwrap();
            assert_eq!(
                result.into_endpoint_addr(),
                EndpointAddr::new(id).with_relay_url(home.clone())
            );
        }
    }
}
