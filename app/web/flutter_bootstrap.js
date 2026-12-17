{{flutter_js}}
{{flutter_build_config}}
// Nothing is asked of anyone but the server the page came from. The
// defaults are Google's: a CDN for the renderer, which the build also
// puts in canvaskit/, and a font server for any character the bundled
// fonts lack. There is no switch for the second, so the engine is given
// a base URL that answers at once without the network and holds no font,
// and such a character draws as a box.
_flutter.loader.load({
  config: {
    canvasKitBaseUrl: "canvaskit/",
    fontFallbackBaseUrl: "data:,",
  },
  serviceWorkerSettings: {
    serviceWorkerVersion: {{flutter_service_worker_version}},
  },
});
