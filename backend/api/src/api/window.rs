//! Read a requested window and remember what was sent.
use super::*;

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

    pub(super) fn watched(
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
