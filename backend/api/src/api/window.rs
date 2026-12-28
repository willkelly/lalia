//! Read a requested window and remember what was sent.
use super::*;

impl From<ChatStatus> for StatusDto {
    fn from(status: ChatStatus) -> Self {
        let (state, done, total, text) = match status {
            ChatStatus::Ready { .. } => (StateDto::Ready, 0, 0, None),
            ChatStatus::Denied => (StateDto::NoAccess, 0, 0, None),
            ChatStatus::Preparing { done, total, .. } => (StateDto::Preparing, done, total, None),
            ChatStatus::Stalled {
                done, total, error, ..
            } => (StateDto::Stalled, done, total, Some(error)),
        };
        Self {
            state,
            done,
            total,
            text,
        }
    }
}

impl WindowRequestDto {
    pub(super) fn parse(&self) -> Result<Parsed, NotParsed> {
        let chat = parse_hex32("chat_id", &self.chat_id_hex).map_err(NotParsed::Other)?;
        let item = self.item.as_ref().map(hex::decode).transpose();
        let at = self
            .at
            .as_ref()
            .map(|at| parse_place(at).ok_or(NotParsed::Position));
        Ok(Parsed {
            chat: AudienceId::from_bytes(chat),
            item: item.map_err(|e| NotParsed::Other(format!("invalid item: {e}")))?,
            at: at.transpose()?,
        })
    }
}

impl WindowDto {
    fn new(request: &WindowRequestDto, status: StatusDto) -> Self {
        Self {
            chat_id_hex: request.chat_id_hex.clone(),
            feature: request.feature,
            item: request.item.clone(),
            limit: request.limit,
            at: request.at.clone(),
            status,
            rows: None,
            older: 0,
            has_older: false,
            has_newer: false,
            arrival: 0,
        }
    }
}

impl SessionRuntime {
    /// The one place that names every feature.
    pub(super) fn read_window(
        &self,
        request: &WindowRequestDto,
        address: &Parsed,
    ) -> Result<WindowDto, WindowReadError> {
        match request.feature {
            FeatureDto::Chat => self.read::<ChatFeature>(request, address),
            FeatureDto::Notes => self.read::<NotesFeature>(request, address),
            FeatureDto::Personal => self.read::<PersonalFeature>(request, address),
            // They come with the frame, whole.
            FeatureDto::Folders => Err(WindowReadError::Store("no window".into())),
        }
    }

    /// The newest rows, or half of them before the position and half from it
    /// on. The writer is released between pages.
    fn read<F: View>(
        &self,
        request: &WindowRequestDto,
        address: &Parsed,
    ) -> Result<WindowDto, WindowReadError> {
        let mut wanted = request.limit as usize;
        if F::LABEL == FeatureLabel::Chat {
            wanted = wanted.min(MOST_MESSAGES);
        }
        let limit = wanted.max(2);
        let (mut before, mut after) = (VecDeque::new(), Vec::new());
        let (start, half) = match &address.at {
            None => (WindowPart::Newest, wanted.max(1)),
            Some(at) => (WindowPart::Before(at), limit / 2),
        };
        // A row that moved between two pages stands where it was seen last.
        let page =
            |part: WindowPart<'_>, count: usize, before: &mut VecDeque<_>, after: &mut Vec<_>| {
                let count = count.min(MAX_WINDOW_PAGE_SIZE);
                let item = address.item.as_deref();
                let mut read =
                    (self.node).window_with_names::<F>(address.chat, item, part, count)?;
                let rows = std::mem::take(&mut read.page.rows).into_iter();
                let rows: Vec<_> = rows
                    .zip(&read.page.places)
                    .map(|(row, at)| {
                        let (network, me) = (self.network_id, self.member_id);
                        item_row::<F>(row, at, &read, network, me, item.is_some())
                    })
                    .collect();
                let new: HashSet<_> = rows.iter().map(|row| &row.id).collect();
                before.retain(|row: &ItemRowDto| !new.contains(&row.id));
                after.retain(|row: &ItemRowDto| !new.contains(&row.id));
                Ok::<_, WindowReadError>((read.page, rows))
            };
        let mut part = start;
        // Later pages can only know more, so the first one speaks for all.
        let mut arrival = i64::MAX;
        let mut cursor;
        let mut status;
        let has_older = loop {
            let (read, rows) = page(part, half - before.len(), &mut before, &mut after)?;
            arrival = arrival.min(read.arrival);
            rows.into_iter()
                .rev()
                .for_each(|row| before.push_front(row));
            (status, cursor) = (read.status, read.older_cursor);
            match &cursor {
                Some(older) if before.len() < half => part = WindowPart::Before(older),
                _ => break read.has_more,
            }
        };
        let mut has_newer = false;
        let mut next = address.at.clone();
        while let Some(at) = next.take() {
            let count = limit - half - after.len();
            let (read, rows) = page(WindowPart::From(&at), count, &mut before, &mut after)?;
            after.extend(rows);
            (status, has_newer) = (read.status, read.has_more);
            next = read.newer_cursor.filter(|_| after.len() < limit - half);
        }
        if matches!(status, ChatStatus::Denied) {
            before.clear();
            after.clear();
        }
        let older = before.len() as u32;
        before.extend(after);
        Ok(WindowDto {
            rows: Some(before.into()),
            older,
            has_older,
            has_newer,
            arrival,
            ..WindowDto::new(request, status.into())
        })
    }

    pub(super) fn windows(
        &self,
        requests: BTreeMap<Address, (WindowRequestDto, Result<Parsed, NotParsed>)>,
        channels: &Channels,
        watched: &mut BTreeMap<Address, WatchedWindow>,
        taken: bool,
    ) -> (Vec<WindowDto>, Option<String>) {
        let mut store_error = None;
        let mut before = std::mem::take(watched);
        let mut windows = Vec::new();
        for (address, (request, parsed)) in requests {
            let token = parsed.as_ref().ok().map(|p| channels.tokens[&p.chat]);
            let old = before.remove(&address);
            let (now, same) = match old {
                Some(old)
                    if token.is_some()
                        && old.token == token
                        && (old.window.limit, &old.window.at) == (request.limit, &request.at) =>
                {
                    (old, true)
                }
                old => {
                    let now = self.watched(&request, parsed, token, &mut store_error);
                    let same = old.is_some_and(|old| old.rows == now.rows);
                    (now, same)
                }
            };
            windows.push(WindowDto {
                rows: (!taken || !same).then(|| now.rows.clone()),
                ..now.window.clone()
            });
            watched.insert(address, now);
        }
        (windows, store_error)
    }

    fn watched(
        &self,
        request: &WindowRequestDto,
        parsed: Result<Parsed, NotParsed>,
        token: Option<TimelineToken>,
        store_error: &mut Option<String>,
    ) -> WatchedWindow {
        let read = parsed.and_then(|address| {
            self.read_window(request, &address).map_err(|e| {
                let error = e.to_string();
                store_error.get_or_insert_with(|| error.clone());
                NotParsed::Other(error)
            })
        });
        let (token, mut window) = match read {
            Ok(read) => (token, read),
            Err(error) => {
                let (state, text) = match error {
                    NotParsed::Position => (StateDto::BadPosition, None),
                    NotParsed::Other(error) => (StateDto::Failed, Some(error)),
                };
                let status = StatusDto {
                    state,
                    done: 0,
                    total: 0,
                    text,
                };
                (None, WindowDto::new(request, status))
            }
        };
        WatchedWindow {
            token,
            rows: window.rows.take().unwrap_or_default(),
            window,
        }
    }
}
