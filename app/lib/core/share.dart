/// Draws the pictures of a stream that I watch.
abstract interface class PictureDevice {
  /// The id of a texture, or null if there is none. Everybody who shows the
  /// same stream gets the same one, and each closes it once.
  Future<int?> open(String device, BigInt stream);
  Future<void> close(int texture);
}
