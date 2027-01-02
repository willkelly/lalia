//! What the app shows of the channels, the devices and the ways to them.
use super::*;

impl SessionRuntime {
    pub(super) fn build_channels_view(
        &self,
        snapshot: Channels,
        store_error: Option<String>,
    ) -> ChannelsViewDto {
        let directory = &snapshot.directory;
        let channel_alert = snapshot.list.channel_alert;
        let channels = snapshot
            .list
            .channels
            .into_iter()
            .map(|c| ChannelViewDto {
                id_hex: hex::encode(c.audience_id.as_bytes()),
                name: c.name,
                kind: c.kind.to_owned(),
                person_hex: c.person.map(|m| hex::encode(m.as_bytes())),
                archived: c.archived,
                unread_count: match c.summary.unread {
                    UnreadCount::Known(n) => Some(u32::try_from(n).unwrap_or(u32::MAX)),
                    UnreadCount::Unknown | UnreadCount::None => None,
                },
                status: c.status.into(),
                own_alert: channel_alert.and(c.summary.alert).map(Into::into),
                alert: channel_alert
                    .map(|channels| level(c.audience_id, c.summary.alert, channels).into()),
                dimmed: c.summary.dimmed,
                needs_newer: c.summary.needs_newer,
                newest_message: c.newest_message,
                empty: c.empty,
                unconfirmed: c.unconfirmed,
                unconfirmed_at_leave: c.unconfirmed_at_leave,
            })
            .collect();
        let named_device = |(a, d): (AudienceId, DeviceId)| AudienceDeviceDto {
            audience_id_hex: hex::encode(a.as_bytes()),
            device_hex: hex::encode(d.as_bytes()),
            name: directory.device_name(d),
        };
        let pending_readers = snapshot
            .list
            .pending_readers
            .into_iter()
            .map(named_device)
            .collect();
        let waiting = snapshot
            .list
            .waiting
            .into_iter()
            .map(named_device)
            .collect();
        let own = self.node.device_id();
        let network_names = directory
            .devices()
            .map(|(dev, mem, active)| NetworkNameDto {
                device_hex: hex::encode(dev.as_bytes()),
                keeps_files: snapshot.keeping.contains(&dev),
                code: device_code(dev),
                confirmed: directory.roster().is_confirmed(dev),
                approved_by_hex: match directory.roster().device_provenance(dev) {
                    Some(DeviceProvenance::PrincipalApproved { approver, .. }) => {
                        Some(hex::encode(approver.as_bytes()))
                    }
                    _ => None,
                },
                member_active: directory.roster().is_member_active(mem),
                founder: directory.roster().is_founder(mem),
                manages: directory.roster().manages(dev),
                admin: directory.roster().is_admin(mem) && !directory.roster().is_founder(mem),
                can_remove: directory.roster().removes(own, mem),
                can_set_admin: directory.roster().sets_role(own, mem),
                member_id_hex: hex::encode(mem.as_bytes()),
                display_name: directory.member_name(mem).map(str::to_owned),
                active,
            })
            .collect();
        let damaged_chats = u32::try_from(snapshot.list.damaged).unwrap_or(u32::MAX);
        let online = !snapshot.routes.is_empty();
        let routes = snapshot
            .routes
            .into_iter()
            .map(|(dev, path)| PeerRouteDto {
                device_hex: hex::encode(dev.as_bytes()),
                status: "online".to_owned(),
                path: match path {
                    Route::Direct => "direct",
                    Route::Relay(_) => "relay",
                    Route::Unknown => "unknown",
                }
                .to_owned(),
            })
            .collect();
        ChannelsViewDto {
            online,
            relay_refusals: snapshot.relay_refusals,
            local_endpoint: hex::encode(self.node.device_id().as_bytes()),
            network_id_hex: hex::encode(self.network_id.as_bytes()),
            default_chat_id_hex: self.default_chat_id_hex(directory),
            personal_chat_id_hex: hex::encode(
                derive_personal_replica_id(self.network_id, self.member_id).as_bytes(),
            ),
            waiting_for_marks: snapshot.list.waiting_for_marks,
            first_sync: snapshot.list.first_sync.map(|s| FirstSyncDto {
                done: s.done,
                total: s.total,
                waiting: s.waiting,
            }),
            discord_me: snapshot.list.discord_me.map(|id| id.to_string()),
            channels,
            channel_alert: channel_alert.map(Into::into),
            can_manage_channels: self.can_manage_channels(directory),
            can_rename_channels: self.can_rename_channels(directory),
            pending_readers,
            waiting,
            damaged_chats,
            network_names,
            routes,
            last_error: store_error.or(snapshot.problem),
        }
    }

    /// Decided with the list of chats, so both say the same.
    pub(super) fn alerts(
        &self,
        alerts: &mut Alerts,
        channels: &mut Channels,
        looking_at: &BTreeSet<AudienceId>,
    ) -> AlertsDto {
        // Without it there is no count either, and nothing is decided.
        let of_channels = (channels.list.channel_alert).unwrap_or(AlertLevel::Mentions);
        let now = channels.list.channels.iter_mut().map(|c| Now {
            chat: c.audience_id,
            gone: matches!(c.status, ChatStatus::Denied),
            level: level(c.audience_id, c.summary.alert, of_channels),
            looking: looking_at.contains(&c.audience_id),
            unread: c.unread.take(),
        });
        let chats = alerts.step(now.collect(), channels.list.discord_me);
        let read = |alert: Alert| {
            // The same checked read as for a window. It can fail, or the
            // message can be gone since: then only the text is missing.
            let window = (self.node)
                .window_with_names::<ChatFeature>(
                    alert.chat,
                    Some(&alert.item),
                    WindowPart::Newest,
                    1,
                )
                .ok();
            let row = window.and_then(|mut window| {
                let row = window.page.rows.pop()?;
                Some(item_row::<ChatFeature>(
                    row,
                    window.page.places.last()?,
                    &window,
                    self.network_id,
                    self.member_id,
                    false,
                ))
            });
            let row = row.filter(|row| row.status == RowStatusDto::Shown);
            let (author, body) = row
                .map(|row| (row.author_device_hex, row.body))
                .unwrap_or_default();
            let (text, channels, outside) = body
                .chat
                .map(|chat| (chat.text, chat.channels, chat.outside))
                .unwrap_or_default();
            AlertDto {
                chat_id_hex: hex::encode(alert.chat.as_bytes()),
                number: alert.number,
                count: u32::try_from(alert.count).unwrap_or(u32::MAX),
                item: hex::encode(&alert.item),
                author_device_hex: author,
                outside_name: outside.map(|o| o.name.unwrap_or_default()),
                text,
                channels,
            }
        };
        AlertsDto {
            rings: alerts.rings,
            chats: chats.into_iter().map(read).collect(),
        }
    }
}
