part of 'model.dart';

typedef _CatalogAudience = ({String chat, String local, String remote});

extension CatalogState on UiState {
  bool get hasCatalog =>
      core.catalog != null &&
      core.catalogError == null &&
      core.localEndpoint?.isNotEmpty == true &&
      core.remoteEndpoint?.isNotEmpty == true &&
      core.localEndpoint != core.remoteEndpoint;

  // On the paired driver the directory is the configured chat list.
  // File and watch eligibility are independent of catalog availability.
  bool catalogIn(String id) =>
      id != safeChannel.id &&
      chat(id) != null &&
      (hasCatalog || core.catalogError != null);

  FileRow? linkedFile(CatalogRow row) {
    final id = row.metadata.offerId;
    if (id == null) return null;
    return file((chat: row.chat, sender: row.owner, id: id));
  }
}

/// The page itself lives only in the current snapshot. A pending browse
/// pins its requested offset and the revision we left, never its rows.
class CatalogDialog extends Dialog {
  const CatalogDialog._(
    this._audience, {
    this.offset = 0,
    this.limit = 25,
    this.revision,
    this.sent,
    this.edit,
    this.error,
    this.notice,
  });

  final _CatalogAudience _audience;
  String get chat => _audience.chat;
  String get remote => _audience.remote;
  final int offset;
  final int limit;
  final String? revision;
  final int? sent;
  final CatalogEdit? edit;
  final String? error;
  final String? notice;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'catalog',
    'chat': chat,
    'offset': offset,
    'limit': limit,
    'revision': ?revision,
    'sent': ?sent,
    'error': ?error,
    'notice': ?notice,
    if (edit case final e?)
      'edit': {
        'id': e.id,
        'review': e.review,
        'unlist': e.unlist,
        if (e.review) ...e.metadata.toJson(),
      },
  };

  bool _samePair(UiState s) =>
      s.hasCatalog &&
      s.coreStopped == null &&
      s.chat(chat) != null &&
      s.core.localEndpoint == _audience.local &&
      s.core.remoteEndpoint == remote;

  CatalogPage? page(UiState s) {
    final p = s.core.catalog;
    if (!_samePair(s) ||
        p == null ||
        p.chat != chat ||
        p.offset != offset ||
        p.limit != limit ||
        p.revision != revision ||
        sent != null) {
      return null;
    }
    return p;
  }

  bool may(CatalogRow row, String op) =>
      row.mine &&
      row.owner == _audience.local &&
      row.chat == chat &&
      row.controls.contains(op);

  CatalogRow? current(CatalogPage p, String id) =>
      p.rows.where((r) => r.owner == _audience.local && r.id == id).firstOrNull;

  bool canResume(CatalogEdit draft, CatalogRow? row) =>
      draft.original == null ? row == null : row != null && may(row, 'publish');

  String get saved => edit!.unlist
      ? 'Unlisted on this device.'
      : 'Listing saved on this device.';

  Iterable<FileRow> offers(UiState s) => s
      .filesOf(chat)
      .where(
        (f) =>
            f.outgoing &&
            f.sender == _audience.local &&
            f.recipient == remote &&
            f.access == 'open' &&
            validCatalogOffer(f.id),
      );

  String? problem(UiState s, CatalogEdit e) {
    if (s.core.textOnly) return 'Catalog changes are paused in safe mode.';
    final p = page(s);
    if (p == null) return 'This page is no longer available.';
    final row = current(p, e.id);
    if (row?.metadata != e.original ||
        (row != null && !may(row, e.unlist ? 'unlist' : 'publish'))) {
      return 'This listing changed. Check the saved version before continuing.';
    }
    if (!validCatalogId(e.id)) return 'Invalid listing ID.';
    if (e.unlist) return null;
    if (e.metadata.offerId case final id?
        when !offers(s).any((f) => f.id == id)) {
      return 'The linked offer is unavailable. Remove the link or choose another file.';
    }
    return e.metadata.problem;
  }

  CatalogDialog _show({
    CatalogEdit? edit,
    int? sent,
    String? error,
    String? notice,
    String? revision,
  }) => CatalogDialog._(
    _audience,
    offset: offset,
    limit: limit,
    revision: revision ?? this.revision,
    edit: edit,
    sent: sent,
    error: error,
    notice: notice,
  );
}

class CatalogEdit {
  const CatalogEdit._(
    this.id,
    this.original,
    this.metadata, {
    this.review = false,
    this.unlist = false,
  });
  final String id;
  final CatalogMetadata? original;
  final CatalogMetadata metadata;
  final bool review;
  final bool unlist;

  CatalogEdit withMetadata(CatalogMetadata data, {bool review = false}) =>
      CatalogEdit._(id, original, data, review: review);
}

sealed class CatalogEvent extends UiEvent {
  const CatalogEvent();
}

class ShowCatalog extends CatalogEvent {
  const ShowCatalog(this.chat);
  final String chat;
}

/// Decisions apply only to the view that offered them, including the
/// exact metadata the person saw at confirmation.
sealed class CatalogChoice extends CatalogEvent {
  const CatalogChoice(this.from);
  final CatalogDialog from;
}

class BrowseCatalog extends CatalogChoice {
  const BrowseCatalog(super.from, this.offset);
  final int offset;
}

class CatalogFiles extends CatalogChoice {
  const CatalogFiles(super.from, [this.listing]);
  final CatalogRow? listing;
}

class StartListing extends CatalogChoice {
  const StartListing(super.from, {this.row, this.unlist = false});
  final CatalogRow? row;
  final bool unlist;
}

class DraftListing extends CatalogChoice {
  const DraftListing(super.from, this.metadata);
  final CatalogMetadata metadata;
}

class ResumeListing extends CatalogChoice {
  const ResumeListing(super.from, {this.asNew = false});
  final bool asNew;
}

class LeaveListing extends CatalogChoice {
  const LeaveListing(super.from, {this.discard = false});
  final bool discard;
}

class ReviewListing extends CatalogChoice {
  const ReviewListing(super.from, this.metadata);
  final CatalogMetadata metadata;
}

class ConfirmListing extends CatalogChoice {
  const ConfirmListing(super.from);
}

void _browse(
  UiState s,
  List<Effect> effects,
  CatalogDialog d,
  int offset, {
  String? notice,
  String? error,
}) {
  s.dialog = CatalogDialog._(
    d._audience,
    offset: offset,
    limit: d.limit,
    sent: s.nextSeq,
    revision: offset == 0 ? null : d.revision,
    notice: notice,
    error: error,
  );
  _send(
    s,
    effects,
    Command.catalogBrowse(d.chat, offset: offset, limit: d.limit),
  );
}

void _catalogEvent(UiState s, CatalogEvent event, List<Effect> effects) {
  if (s.coreStopped != null || !s.hasCatalog) return;
  if (event is ShowCatalog) {
    final chat = event.chat;
    final files = s.dialog;
    if (files is! FilesDialog || !s.catalogIn(chat) || files.chat != chat) {
      return;
    }
    if (s.catalogWaiting case final waiting?) {
      if (waiting.chat == chat && waiting._samePair(s)) {
        s.catalogWaiting = null;
        s.dialog = waiting;
      }
      return;
    }
    s.catalogNotice = null;
    final d = CatalogDialog._((
      chat: chat,
      local: s.core.localEndpoint!,
      remote: s.core.remoteEndpoint!,
    ), limit: s.core.catalog!.limit);
    _browse(s, effects, d, 0);
    return;
  }
  if (event is! CatalogChoice) return;
  final d = s.dialog;
  if (d is! CatalogDialog || d.sent != null || !d._samePair(s)) return;
  // A push may have replaced the visible page between pointer down and
  // activation. Recheck the row below; never retarget a confirmation.
  final from = event.from;
  if (from != d &&
      (from._audience != d._audience ||
          from.offset != d.offset ||
          !(event is StartListing ||
              event is CatalogFiles ||
              event is DraftListing && from.edit == d.edit))) {
    return;
  }
  final p = d.page(s);
  final edit = d.edit;
  final draft = s.catalogDrafts[d.chat];
  switch (event) {
    case BrowseCatalog(:final offset):
      if (edit != null || offset < 0) return;
      if (offset == 0 ||
          p != null &&
              (offset == p.offset - p.limit ||
                  offset == p.offset + p.limit && p.hasNext)) {
        _browse(s, effects, d, offset);
      }
    case CatalogFiles(:final listing):
      if (edit != null) return;
      if (listing == null) {
        s.dialog = FilesDialog(d.chat);
      } else if (p != null && _currentRow(p, listing) != null) {
        final f = s.linkedFile(listing);
        if (f == null || f.access != 'open') {
          s.dialog = d._show(error: 'The file offer is no longer open.');
          return;
        }
        s.dialog = FilesDialog(
          d.chat,
          first: (chat: f.chat, sender: f.sender, id: f.id),
        );
      } else {
        s.dialog = d._show(error: 'The listing changed. Check it again.');
      }
    case StartListing(:final row, :final unlist):
      if (s.core.textOnly) return;
      // Unlisting needs confirmation but no editor or draft slot.
      if (p == null || edit != null || (!unlist && draft != null)) return;
      if (row == null) {
        if (unlist) return;
      } else {
        final current = _currentRow(p, row);
        final op = unlist ? 'unlist' : 'publish';
        if (current == null || !d.may(row, op) || !d.may(current, op)) {
          s.dialog = d._show(error: 'The listing changed. Check it again.');
          return;
        }
      }
      s.dialog = d._show(
        edit: CatalogEdit._(
          row?.id ?? _newId(s),
          row?.metadata,
          row?.metadata ??
              (
                title: '',
                edition: null,
                episode: null,
                category: null,
                offerId: null,
              ),
          review: unlist,
          unlist: unlist,
        ),
      );
    case DraftListing(:final metadata):
      if (edit == null || edit.review) return;
      s.catalogDrafts[d.chat] = edit.withMetadata(metadata);
    case ResumeListing(:final asNew):
      if (p == null || edit != null || draft == null) return;
      final row = d.current(p, draft.id);
      if (!asNew && !d.canResume(draft, row)) return;
      final resumed = asNew
          ? CatalogEdit._(_newId(s), null, draft.metadata)
          : CatalogEdit._(draft.id, row?.metadata, draft.metadata);
      s.catalogDrafts[d.chat] = resumed;
      s.dialog = d._show(edit: resumed);
    case LeaveListing(:final discard):
      if (discard) s.catalogDrafts.remove(d.chat);
      s.dialog = d._show(
        edit: !discard && edit != null && edit.review && !edit.unlist
            ? edit.withMetadata(edit.metadata)
            : null,
      );
    case ReviewListing(:final metadata):
      if (edit == null || edit.review) return;
      final reviewed = edit.withMetadata(metadata, review: true);
      if (d.problem(s, reviewed) == null) {
        s.catalogDrafts[d.chat] = edit.withMetadata(metadata);
        s.dialog = d._show(edit: reviewed);
      }
    case ConfirmListing():
      if (edit == null || !edit.review || d.problem(s, edit) != null) return;
      s.dialog = d._show(edit: edit, sent: s.nextSeq);
      _send(
        s,
        effects,
        edit.unlist
            ? Command.catalogUnlist(d.chat, edit.id)
            : Command.catalogPublish(d.chat, edit.id, edit.metadata),
      );
  }
}

CatalogRow? _currentRow(CatalogPage p, CatalogRow row) => p.rows
    .where(
      (r) =>
          r.chat == row.chat &&
          r.owner == row.owner &&
          r.id == row.id &&
          r.metadata == row.metadata,
    )
    .firstOrNull;

void _catalogLost(UiState s, CatalogDialog d) {
  final seq = d.sent;
  if (seq == null || d.edit == null || s.chat(d.chat) == null) return;
  // A late answer can explain this write, but no longer owns the draft:
  // the person can edit it or start a different one as soon as we reopen.
  if (s.coreStopped == null) s.catalogUnconfirmed = (seq: seq, chat: d.chat);
  s.catalogNotice =
      '${d.chat} · Could not confirm the change. Check the list before trying again.';
}

void _catalogLate(UiState s, CatalogDialog d, Snapshot receipt) {
  s.catalogWaiting = null;
  if (s.core.localEndpoint != d._audience.local ||
      s.core.remoteEndpoint != d.remote ||
      s.chat(d.chat) == null) {
    return;
  }
  if (receipt.error case final code?) {
    s.lastError = catalogErrorText(code);
  } else if (d.edit != null) {
    if (!d.edit!.unlist) s.catalogDrafts.remove(d.chat);
    s.catalogNotice = '${d.chat} · ${d.saved}';
  }
}

void _catalogSnapshot(
  UiState s,
  CatalogDialog d,
  List<Effect> effects,
  Snapshot snap,
) {
  final p = s.core.catalog;
  if (s.chat(d.chat) == null ||
      s.core.localEndpoint != d._audience.local ||
      s.core.remoteEndpoint != d.remote) {
    s.dialog = null;
    return;
  }
  if (!d._samePair(s) || p == null) {
    s.dialog = FilesDialog(d.chat);
    if (d.sent != null && snap.seq == d.sent) {
      _catalogLate(s, d, snap);
    } else {
      _catalogLost(s, d);
    }
    return;
  }
  if (d.sent != null && snap.seq != d.sent) return;
  final refusal = d.sent != null && snap.error != null
      ? catalogErrorText(snap.error!)
      : null;
  // A refused browse still shows the core's previous chat and offset.
  // Don't enable that page, even if an unrelated snapshot follows.
  if (refusal != null && d.edit == null) {
    s.dialog = CatalogDialog._(d._audience, limit: d.limit, error: refusal);
    return;
  }
  if (d.sent == null && d.revision == null) return;
  if (refusal != null &&
      (snap.error == 'conflicting_listing' ||
          snap.error == 'unknown_listing')) {
    _browse(s, effects, d, 0, error: refusal);
    return;
  }
  final saved = d.sent != null && d.edit != null && refusal == null;
  if (saved && !d.edit!.unlist) s.catalogDrafts.remove(d.chat);
  final notice = saved ? d.saved : d.notice;
  if (p.chat != d.chat || p.offset != d.offset || p.limit != d.limit) {
    s.dialog = CatalogDialog._(
      d._audience,
      limit: d.limit,
      notice: notice,
      error: refusal ?? 'The catalog page changed. Refresh to continue.',
    );
    return;
  }
  if (p.offset > 0 &&
      (p.revision != d.revision || p.offset >= max(p.total, p.handoffTotal))) {
    final prefix = refusal ?? notice;
    _browse(
      s,
      effects,
      d,
      0,
      notice:
          '${prefix == null ? '' : '$prefix '}Catalog changed. Showing the first page.',
    );
  } else if (d.sent != null || p.revision != d.revision) {
    s.dialog = d._show(
      revision: p.revision,
      edit: saved ? null : d.edit,
      notice: notice,
      error: refusal ?? d.error,
    );
  }
}

String catalogErrorText(String code) => switch (code) {
  'invalid_listing' ||
  'invalid_command' => 'Check the labels and the linked offer.',
  'wrong_peer' ||
  'not_allowed' ||
  'invalid_page' => 'Check that both devices allow this chat.',
  'unknown_listing' => 'Not saved. This listing no longer exists.',
  'conflicting_listing' =>
    'Not saved. The stored version conflicted with your change. Check it before editing again.',
  'catalog_full' =>
    'Catalog full. Edit an existing title. Unlisting does not free a slot.',
  'exhausted' => 'This listing can no longer change. Use a new listing.',
  'reopen' => 'Restart Lalia and check the saved listing before trying again.',
  'invalid_snapshot' =>
    'This catalog page could not be read. Check the peer version and refresh.',
  'storage' =>
    'Catalog unavailable. Check this device’s storage and reopen the profile.',
  'catalog_handoff_failed' =>
    'Saved here. Check the peer and reconnect to retry delivery.',
  _ => 'Could not complete the catalog request. Refresh and check the listing.',
};
