/// A name for one thing on screen: [kind] and the ids that single it out,
/// joined with colons, as in `msg:#dev:m1`.
///
/// Ids are opaque and may themselves hold colons (an incoming message is
/// `endpoint:id`), so a colon inside an id is written `%3A` and a percent
/// sign `%25`.  Different ids then never give the same name, and an id
/// with neither character appears as it is.
String ident(String kind, String a, [String? b, String? c]) => [
  kind,
  for (final part in [a, ?b, ?c])
    part.replaceAll('%', '%25').replaceAll(':', '%3A'),
].join(':');
