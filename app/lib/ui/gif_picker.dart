import 'dart:math';

import 'package:flutter/material.dart';
import 'package:http/http.dart' as http;

import 'klipy.dart';
import 'store.dart';
import 'theme.dart';

/// Own a route so typing and Escape belong to search, never to the chat.
Future<KlipyGif?> pickGif(BuildContext context, Store store) {
  final anchor = context.findRenderObject();
  final origin = anchor is RenderBox
      ? anchor.localToGlobal(Offset.zero)
      : Offset.zero;
  return showDialog<KlipyGif>(
    context: context,
    barrierColor: Colors.transparent,
    builder: (context) {
      final size = MediaQuery.sizeOf(context);
      final left = min(max(origin.dx, 8.0), max(8.0, size.width - 408));
      final bottom = min(
        max(8.0, size.height - origin.dy + 14),
        max(8.0, size.height - 380),
      );
      return Dialog(
        backgroundColor: Lalia.dialog,
        alignment: Alignment.bottomLeft,
        shape: const RoundedRectangleBorder(
          side: BorderSide(color: Lalia.dialogLine),
          borderRadius: Lalia.tileCorners,
        ),
        insetPadding: EdgeInsets.fromLTRB(
          left,
          8,
          8,
          MediaQuery.viewInsetsOf(context).bottom > 0 ? 8 : bottom,
        ),
        clipBehavior: Clip.antiAlias,
        child: SizedBox(width: 400, height: 372, child: _Picker(store: store)),
      );
    },
  );
}

class _Picker extends StatefulWidget {
  const _Picker({required this.store});

  final Store store;

  @override
  State<_Picker> createState() => _PickerState();
}

class _PickerState extends State<_Picker> {
  final _input = TextEditingController();
  http.Client? _client;
  Future<List<KlipyGif>>? _results;

  @override
  void initState() {
    super.initState();
    widget.store.addListener(_check);
    _search();
  }

  void _check() {
    if (!widget.store.externalMedia && _client != null) {
      _client?.close();
      _client = null;
      setState(() => _results = null);
    }
  }

  void _search() {
    final source = widget.store.klipy;
    if (!source.configured || !widget.store.externalMedia) return;
    _client?.close();
    final client = _client = source.client();
    _results = source.search(client, _input.text.trim());
  }

  @override
  void dispose() {
    widget.store.removeListener(_check);
    _input.dispose();
    _client?.close();
    super.dispose();
  }

  Widget _grid(BuildContext context, AsyncSnapshot<List<KlipyGif>> result) {
    if (result.connectionState != ConnectionState.done) {
      return const Center(child: CircularProgressIndicator());
    }
    final items = result.data;
    if (items == null) {
      return Center(
        child: OutlinedButton(
          onPressed: () => setState(_search),
          child: const Text('Couldn’t load GIFs. Retry'),
        ),
      );
    }
    if (items.isEmpty) return const Center(child: Text('No GIFs found'));
    return GridView.builder(
      cacheExtent: 0,
      padding: EdgeInsets.zero,
      gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
        maxCrossAxisExtent: 136,
        mainAxisSpacing: 4,
        crossAxisSpacing: 4,
      ),
      itemCount: items.length,
      itemBuilder: (_, i) {
        final gif = items[i];
        return Semantics(
          button: true,
          label: 'Insert ${gif.title}',
          child: InkWell(
            onTap: () => Navigator.pop(context, gif),
            child: KlipyImage(
              key: ValueKey(gif.thumbnail),
              source: widget.store.klipy,
              url: gif.thumbnail,
            ),
          ),
        );
      },
    );
  }

  @override
  Widget build(BuildContext context) {
    final enabled = widget.store.klipy.configured && widget.store.externalMedia;
    return Padding(
      padding: const EdgeInsets.all(12),
      child: Column(
        spacing: 8,
        children: [
          TextField(
            enabled: enabled,
            autofocus: enabled,
            controller: _input,
            textInputAction: TextInputAction.search,
            onSubmitted: (_) => setState(_search),
            decoration: InputDecoration(
              hintText: 'Search KLIPY',
              isDense: true,
              suffixIcon: IconButton(
                tooltip: 'Search GIFs',
                onPressed: enabled ? () => setState(_search) : null,
                icon: const Icon(Icons.search),
              ),
            ),
          ),
          Expanded(
            child: enabled
                ? FutureBuilder(future: _results, builder: _grid)
                : Center(
                    child: Text(
                      widget.store.externalMedia
                          ? 'GIF search isn’t set up on this device.'
                          : 'Enable external previews & GIFs in Settings.',
                      textAlign: TextAlign.center,
                      style: const TextStyle(color: Lalia.soft),
                    ),
                  ),
          ),
          const Text(
            'Powered by KLIPY',
            style: TextStyle(fontSize: 12, color: Lalia.dim),
          ),
        ],
      ),
    );
  }
}

/// Load from the provider directly and discard the image on leaving the view.
class KlipyImage extends StatefulWidget {
  const KlipyImage({
    required super.key,
    required this.source,
    required this.url,
  });
  final Klipy source;
  final String url;

  @override
  State<KlipyImage> createState() => _KlipyImageState();
}

class _KlipyImageState extends State<KlipyImage> {
  late final _client = widget.source.client();
  MemoryImage? _image;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final bytes = await widget.source.media(_client, widget.url);
      if (mounted) setState(() => _image = MemoryImage(bytes));
    } on Exception {
      if (mounted) setState(() => _failed = true);
    } finally {
      _client.close();
    }
  }

  @override
  void dispose() {
    _client.close();
    _image?.evict();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    const failed = Center(child: Icon(Icons.broken_image_outlined));
    if (_failed) return failed;
    final image = _image;
    if (image == null) return const ColoredBox(color: Lalia.panel);
    return Image(
      image: image,
      fit: BoxFit.contain,
      errorBuilder: (_, _, _) => failed,
    );
  }
}
