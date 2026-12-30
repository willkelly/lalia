import 'package:flutter/material.dart';

import '../core/protocol.dart'
    show CatalogMetadata, CatalogPage, CatalogRow, CatalogPublication;
import 'file_card.dart';
import 'ident.dart';
import 'model.dart';
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

const _heading = TextStyle(fontSize: 16, fontWeight: FontWeight.w600);

Widget _button(
  String id,
  String label,
  VoidCallback? press, {
  bool autofocus = false,
}) => Semantics(
  identifier: id,
  container: true,
  child: OffButton(
    off: press == null,
    label: label,
    child: TextButton(
      autofocus: autofocus,
      onPressed: press,
      child: Text(label),
    ),
  ),
);

Widget _message(BuildContext context, String text, {bool warning = false}) =>
    Semantics(
      liveRegion: true,
      child: Text(
        text,
        style: TextStyle(
          color: warning ? Look.of(context).amber : Look.of(context).aqua,
        ),
      ),
    );

String _failure(String reason) => switch (reason) {
  'unsupported' => 'Check the peer’s version.',
  'rejected' => 'Check the pairing and allowed chats.',
  'deferred' => 'Ask the peer to check storage and reopen the profile.',
  _ => 'Check the connection.',
};

class CatalogScreen extends StatelessWidget {
  const CatalogScreen({super.key, required this.store, required this.dialog});
  final Store store;
  final CatalogDialog dialog;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final d = dialog;
    final p = d.page(s);
    final edit = d.edit;
    // Give each page and review its own scroll position and keyboard
    // focus. Even at large text sizes the buttons scroll with the text.
    return SingleChildScrollView(
      key: ValueKey((d.offset, edit?.id, edit?.review)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          if (s.coreStopped != null)
            _message(
              context,
              'Lalia stopped. Reopen the profile to check your catalog.',
              warning: true,
            )
          else if (d.sent != null)
            _message(
              context,
              edit == null ? 'Loading catalog…' : 'Saving on this device…',
            )
          else ...[
            if (d.error case final error?)
              _message(context, error, warning: true),
            if (d.notice case final notice?) _message(context, notice),
            if (edit != null && p != null) ...[
              Text(
                edit.unlist
                    ? 'Unlist this title?'
                    : edit.review
                    ? 'Review listing'
                    : edit.original == null
                    ? 'New listing'
                    : 'Edit listing',
                style: _heading,
              ),
              Text(
                'Audience: ${d.chat} · Paired device ${d.remote}',
                style: Look.of(context).detail,
              ),
              if (edit.review)
                ..._review(context, s, edit)
              else
                _Editor(store: store, dialog: d, edit: edit),
            ] else ...[
              Wrap(
                spacing: 6,
                children: [
                  _button(
                    'catalog-files',
                    'Shared files',
                    () => store.dispatch(CatalogFiles(d)),
                  ),
                  _button(
                    'catalog-refresh',
                    'Refresh',
                    () => store.dispatch(BrowseCatalog(d, 0)),
                    autofocus: true,
                  ),
                  if (!s.core.textOnly &&
                      p != null &&
                      !s.catalogDrafts.containsKey(d.chat))
                    _button(
                      'catalog-new',
                      'List a title',
                      () => store.dispatch(StartListing(d)),
                    ),
                ],
              ),
              if (s.catalogDrafts[d.chat] case final draft?)
                ..._draft(context, p, draft),
              if (p != null) ..._browse(context, s, p),
            ],
          ],
        ],
      ),
    );
  }

  List<Widget> _draft(
    BuildContext context,
    CatalogPage? page,
    CatalogEdit draft,
  ) {
    final d = dialog;
    final row = page == null ? null : d.current(page, draft.id);
    final existing = draft.original != null;
    return [
      const Text('Unpublished draft', style: _heading),
      Text(
        'One draft per chat. Publish or discard this draft before starting '
        'another edit or listing a new title. You can still unlist titles.',
        style: Look.of(context).detail,
      ),
      SelectableText(
        [
          for (final field in draft.metadata.labels.entries)
            '${field.key}: ${field.value}',
          if (draft.metadata.offerId case final id?) 'Offer ID: $id',
        ].join('\n'),
      ),
      if (existing && page != null && row == null)
        const Text(
          'The original listing isn’t on this page. You can use this draft '
          'for a new listing.',
        )
      else if (existing && row != null && row.metadata != draft.original)
        Text('Currently saved: ${row.metadata.labels.values.join(' · ')}'),
      Wrap(
        spacing: 8,
        children: [
          if (page != null && d.canResume(draft, row))
            _button(
              'catalog-resume',
              'Resume draft',
              () => store.dispatch(ResumeListing(d)),
            ),
          if (page != null && !d.canResume(draft, row))
            _button(
              'catalog-as-new',
              'Use as new listing',
              () => store.dispatch(ResumeListing(d, asNew: true)),
            ),
          _button(
            'catalog-discard',
            'Discard draft',
            () => store.dispatch(LeaveListing(d, discard: true)),
          ),
        ],
      ),
    ];
  }

  List<Widget> _browse(BuildContext context, UiState s, CatalogPage p) {
    final look = Look.of(context);
    final d = dialog;
    final failures = p.handoffTotal;
    return [
      Text(
        'Listed only · Browsing never transfers a file. Downloading, playing '
        'or keeping a copy needs separate access.'
        '${s.online ? '' : ' Offline · Showing saved listings.'}',
        style: look.detail,
      ),
      if (p.skipped > 0)
        _message(
          context,
          'Skipped ${p.skipped} ${p.skipped == 1 ? 'entry' : 'entries'}: '
          'missing, unreadable or duplicated.',
          warning: true,
        ),
      if (failures > 0) ...[
        _message(
          context,
          'Delivery failures: $failures (including unlistings). '
          'Reconnect to retry. Do not republish.',
          warning: true,
        ),
        for (final failure in p.failures)
          Text(
            '${failure.id} · ${_failure(failure.reason)}',
            style: look.detail,
          ),
      ],
      Wrap(
        spacing: 8,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(
            p.total == 0
                ? 'No titles listed.'
                : p.offset >= p.total
                ? '${p.total} titles · Delivery failures only on this page'
                : '${p.offset + 1}–${(p.offset + p.limit).clamp(0, p.total)} of ${p.total} titles',
          ),
          if (p.offset > 0)
            _button(
              'catalog-previous',
              'Previous',
              () => store.dispatch(BrowseCatalog(d, p.offset - p.limit)),
            ),
          if (p.hasNext)
            _button(
              'catalog-next',
              'Next',
              () => store.dispatch(BrowseCatalog(d, p.offset + p.limit)),
            ),
        ],
      ),
      for (final row in p.rows) _listing(context, s, row),
    ];
  }

  Widget _listing(BuildContext context, UiState s, CatalogRow row) {
    final look = Look.of(context);
    final d = dialog;
    final data = row.metadata;
    final file = s.linkedFile(row);
    String name(String kind) =>
        ident('catalog-$kind', row.chat, row.owner, row.id);
    final owner = row.mine && row.owner == s.core.localEndpoint
        ? 'You'
        : s.memberName(row.owner);
    return Semantics(
      key: ValueKey(name('row')),
      identifier: name('row'),
      container: true,
      explicitChildNodes: true,
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: look.panel,
          borderRadius: BorderRadius.circular(Lalia.radius),
        ),
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(data.title, style: _heading),
              Text('$owner · Listed only', style: look.detail),
              for (final field in data.labels.entries.skip(1))
                Text('${field.key}: ${field.value}'),
              if (row.failure case final reason?)
                _message(
                  context,
                  'Not delivered. ${_failure(reason)} Reconnect to retry.',
                  warning: true,
                ),
              if (data.offerId == null)
                Text('No file linked', style: look.detail)
              else if (file == null || file.access != 'open')
                Text(switch (file?.access) {
                  'revoked' => 'File offer withdrawn',
                  'expired' => 'File offer expired',
                  _ => 'Linked file unavailable',
                }, style: look.detail)
              else
                Text(
                  'Separate offer: ${file.filename} · ${byteSize(file.blob.size)}',
                  style: look.detail,
                ),
              Wrap(
                spacing: 6,
                children: [
                  if (file?.access == 'open')
                    _button(
                      name('file'),
                      'View file offer',
                      () => store.dispatch(CatalogFiles(d, row)),
                    ),
                  if (!s.core.textOnly &&
                      d.may(row, 'publish') &&
                      !s.catalogDrafts.containsKey(d.chat))
                    _button(
                      name('edit'),
                      'Edit',
                      () => store.dispatch(StartListing(d, row: row)),
                    ),
                  if (!s.core.textOnly && d.may(row, 'unlist'))
                    _button(
                      name('unlist'),
                      'Unlist',
                      () => store.dispatch(
                        StartListing(d, row: row, unlist: true),
                      ),
                    ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }

  List<Widget> _review(BuildContext context, UiState s, CatalogEdit edit) {
    final d = dialog;
    final problem = d.problem(s, edit);
    return [
      for (final field in edit.metadata.labels.entries)
        Text('${field.key}: ${field.value}'),
      if (edit.metadata.offerId case final id?) ...[
        for (final f in d.offers(s).where((f) => f.id == id))
          Text('Separate offer: ${f.filename} · ${byteSize(f.blob.size)}'),
        Text('Offer ID: $id'),
      ],
      Text('Listing ID: ${edit.id}', style: Look.of(context).detail),
      Text(
        edit.unlist
            ? 'Remove this listing when the peer receives the change. '
                  'Separate file offers and saved copies remain.'
            : 'Listed only. ${edit.original == null ? '' : 'This replaces all previous fields. '}'
                  'The peer can see these details even while you are offline. '
                  'No file is uploaded or access granted.',
      ),
      if (edit.unlist && s.catalogDrafts[d.chat]?.id == edit.id)
        const Text('You’ll keep your draft and can use it for a new listing.'),
      if (problem != null) _message(context, problem, warning: true),
      Wrap(
        spacing: 8,
        children: [
          _button(
            'catalog-back',
            edit.unlist ? 'Cancel' : 'Back to editing',
            () => store.dispatch(LeaveListing(d)),
            autofocus: true,
          ),
          _button(
            'catalog-confirm',
            edit.unlist ? 'Confirm unlisting' : 'Publish',
            problem == null ? () => store.dispatch(ConfirmListing(d)) : null,
          ),
        ],
      ),
    ];
  }
}

/// Fields stay private to this window. A file can only be picked from
/// this device's existing open offers in the chosen conversation.
class _Editor extends StatefulWidget {
  const _Editor({
    required this.store,
    required this.dialog,
    required this.edit,
  });
  final Store store;
  final CatalogDialog dialog;
  final CatalogEdit edit;

  @override
  State<_Editor> createState() => _EditorState();
}

class _EditorState extends State<_Editor> {
  late final _values = widget.edit.metadata.labels;
  late String? _offer = widget.edit.metadata.offerId;
  bool _choosing = false;

  void _change(VoidCallback change) {
    setState(change);
    widget.store.dispatch(DraftListing(widget.dialog, _data));
  }

  CatalogMetadata get _data => (
    title: _values['Title'] ?? '',
    edition: _values['Edition'],
    episode: _values['Episode'],
    category: _values['Category'],
    offerId: _offer,
  );

  @override
  Widget build(BuildContext context) {
    final d = widget.dialog;
    final s = widget.store.state;
    final offers = d.offers(s);
    final data = _data;
    final problem = d.problem(s, widget.edit.withMetadata(data));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        Text(
          'Use labels, not paths. Only the title is required.',
          style: Look.of(context).detail,
        ),
        for (final name in const ['Title', 'Edition', 'Episode', 'Category'])
          Semantics(
            identifier: 'catalog-${name.toLowerCase()}',
            container: true,
            child: TextFormField(
              initialValue: _values[name],
              autofocus: name == 'Title',
              minLines: 1,
              maxLines: 3,
              decoration: InputDecoration(labelText: name),
              textInputAction: TextInputAction.next,
              onChanged: (value) => _change(() {
                if (value.isEmpty) {
                  _values.remove(name);
                } else {
                  _values[name] = value;
                }
              }),
            ),
          ),
        if (_offer != null) ...[
          for (final f in offers.where((f) => f.id == _offer))
            Text('Linked: ${f.filename} · ${byteSize(f.blob.size)}'),
          _button(
            'catalog-remove-link',
            'Remove link',
            () => _change(() => _offer = null),
          ),
        ] else if (offers.isNotEmpty) ...[
          _button(
            'catalog-link',
            _choosing ? 'Hide offers' : 'Link a shared file',
            () => setState(() => _choosing = !_choosing),
          ),
          if (_choosing)
            for (final f in offers)
              _button(
                ident('catalog-offer', f.id),
                '${f.filename} · ${byteSize(f.blob.size)} · ${f.id}',
                () => _change(() {
                  _offer = f.id;
                  _choosing = false;
                }),
              ),
        ],
        if (problem != null &&
            (s.catalogDrafts.containsKey(d.chat) ||
                widget.edit.original != null))
          _message(context, problem, warning: true),
        Wrap(
          spacing: 8,
          children: [
            _button(
              'catalog-cancel',
              s.catalogDrafts.containsKey(d.chat) ? 'Keep draft' : 'Cancel',
              () => widget.store.dispatch(LeaveListing(d)),
            ),
            _button(
              'catalog-review',
              'Review',
              problem == null
                  ? () => widget.store.dispatch(ReviewListing(d, data))
                  : null,
            ),
          ],
        ),
      ],
    );
  }
}
