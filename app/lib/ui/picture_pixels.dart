part of 'message_picture.dart';

class _PicturePixelsState extends State<PicturePixels> {
  _Pixels? _pixels;
  Object? _asked;

  @override
  void initState() {
    super.initState();
    _ask();
  }

  @override
  void didUpdateWidget(PicturePixels old) {
    super.didUpdateWidget(old);
    if (old.file.hash != widget.file.hash || old.store != widget.store) {
      _pixels?.codec.dispose();
      _pixels = null;
      _ask();
    } else if (old.side != widget.side ||
        old.state != widget.state && _pixels == null) {
      _ask();
    } else if (!_here(widget.state)) {
      _asked = null;
      _pixels?.codec.dispose();
    }
  }

  Future<void> _ask() async {
    final asked = _asked = Object();
    final Store(:core, :dispatch) = widget.store;
    final file = widget.file;
    if (core is! PictureStore || !_here(widget.state)) return;
    final Picture? picture;
    try {
      picture = await core.picture(file, side: widget.side);
    } on Exception {
      return; // Unreadable now. The next state asks again.
    }
    if (asked != _asked) {
      picture?.motion?.dispose();
    } else if (picture == null) {
      if (_pixels == null) dispatch(NotAPicture(file.hash));
    } else {
      _pixels?.codec.dispose();
      final pixels = _Pixels(_Codec(picture));
      setState(() => _pixels = pixels);
    }
  }

  @override
  void dispose() {
    _asked = null;
    _pixels?.codec.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final pixels = _pixels;
    if (pixels == null) return const RawImage();
    final image = Image(
      image: pixels,
      fit: BoxFit.contain,
      excludeFromSemantics: true,
      gaplessPlayback: true,
    );
    if (pixels.codec.frameCount == 1) return image;
    return ListenableBuilder(
      listenable: widget.store,
      child: image,
      builder: (context, child) {
        final s = widget.store.state;
        return TickerMode(
          enabled:
              !s.windowHidden &&
              s.coreStopped == null &&
              !s.drawerOpen &&
              (s.dialog == null || widget.large),
          child: child!,
        );
      },
    );
  }
}

// A view owns its stream. Never put it in the global image cache.
class _Pixels extends ImageProvider<_Pixels> {
  _Pixels(this.codec);
  final _Codec codec;
  late final _stream = MultiFrameImageStreamCompleter(
    codec: SynchronousFuture(codec),
    scale: 1,
  );

  @override
  Future<_Pixels> obtainKey(ImageConfiguration configuration) =>
      SynchronousFuture(this);

  @override
  void resolveStreamForKey(
    ImageConfiguration configuration,
    ImageStream stream,
    _Pixels key,
    ImageErrorListener handleError,
  ) => stream.setCompleter(_stream);
}

class _Frame implements ui.FrameInfo {
  _Frame(this.image, this.duration);
  @override
  final ui.Image image;
  @override
  final Duration duration;
}

class _Codec implements ui.Codec {
  _Codec(Picture picture)
    : _first = picture.frame,
      _motion = picture.motion,
      frameCount = picture.motion == null ? 1 : 2;

  PictureFrame? _first;
  PictureMotion? _motion;
  Future<ui.FrameInfo>? _pending;

  // Flutter needs only the distinction between still and moving. The
  // decoder knows when to repeat and when to stop.
  @override
  final int frameCount;
  @override
  int get repetitionCount => -1;

  @override
  void dispose() {
    _first = null;
    _motion?.dispose();
    _motion = null;
  }

  // A listener can return while the previous request is still outstanding.
  @override
  Future<ui.FrameInfo> getNextFrame() =>
      _pending ??= _read().whenComplete(() => _pending = null);

  Future<ui.FrameInfo> _read() async {
    ui.ImmutableBuffer? buffer;
    ui.ImageDescriptor? pixels;
    ui.Codec? codec;
    try {
      final frame = _first ?? await _motion?.next();
      _first = null;
      if (frame != null) {
        buffer = await ui.ImmutableBuffer.fromUint8List(frame.rgba);
        pixels = ui.ImageDescriptor.raw(
          buffer,
          width: frame.width,
          height: frame.height,
          pixelFormat: ui.PixelFormat.rgba8888,
        );
        codec = await pixels.instantiateCodec();
        return _Frame((await codec.getNextFrame()).image, frame.delay);
      }
    } on Exception {
      // A damaged frame or a file that has gone ends playback too.
    } finally {
      codec?.dispose();
      pixels?.dispose();
      buffer?.dispose();
    }
    dispose();
    // Ended: Flutter keeps the last picture while the next is outstanding.
    return Completer<ui.FrameInfo>().future;
  }
}
