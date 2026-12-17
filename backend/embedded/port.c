// Use the installed SDK's declarations for both the layout and the tags.
#include <dart_native_api.h>
#include <dart_version.h>

_Static_assert(DART_API_DL_MAJOR_VERSION == 2, "check Dart port compatibility");

typedef bool (*Post)(Dart_Port, Dart_CObject *);

bool lalia_post_record(Post post, Dart_Port port, const uint8_t *bytes, intptr_t len) {
  // kTypedData copies bytes before post returns. No external finalizer.
  Dart_CObject message = {
    .type = Dart_CObject_kTypedData,
    .value.as_typed_data = {Dart_TypedData_kUint8, len, bytes},
  };
  return post(port, &message);
}

bool lalia_post_credit(Post post, Dart_Port port, int64_t count) {
  Dart_CObject message = {.type = Dart_CObject_kInt64, .value.as_int64 = count};
  return post(port, &message);
}

void lalia_post_end(Post post, Dart_Port port, bool ok) {
  Dart_CObject message = {.type = Dart_CObject_kBool, .value.as_bool = ok};
  post(port, &message);
}
