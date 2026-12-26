#include <glib.h>
#include <glib/gstdio.h>

#include <cerrno>
#include <utility>

#include "../../../backend/voice/apm.h"
#include "voice_devices.h"

namespace {
constexpr char kGains[] = "gain", kSpeaker[] = "speaker",
               kMicrophone[] = "microphone";
constexpr auto kKeep = static_cast<GKeyFileFlags>(G_KEY_FILE_KEEP_COMMENTS |
                                                  G_KEY_FILE_KEEP_TRANSLATIONS);

std::optional<VoiceDevice> saved_device(GKeyFile* saved, const char* group) {
  const auto text = [&](const char* key) {
    g_autofree char* value = g_key_file_get_string(saved, group, key, nullptr);
    return std::string(value ? value : "");
  };
  const auto name = text("name"), label = text("label");
  if (name.empty()) return std::nullopt;
  VoiceDevice device{name, "", label.empty() ? name : label, false, false};
  device.headset = g_key_file_get_boolean(saved, group, "headset", nullptr);
  return device;
}

class KeyFile final : public VoiceSettings {
 public:
  explicit KeyFile(std::string file) : file_(std::move(file)) {}
  ~KeyFile() override { g_key_file_unref(saved_); }

  bool load() {
    if (file_.empty()) return false;
    g_autoptr(GError) error = nullptr;
    if (g_key_file_load_from_file(saved_, file_.c_str(), kKeep, &error))
      return true;
    // Rebuild malformed bytes as before. A dangling link gives ENOENT
    // too, so only create a file if its entry is missing.
    GStatBuf info;
    if (g_error_matches(error, G_FILE_ERROR, G_FILE_ERROR_NOENT) &&
        g_lstat(file_.c_str(), &info) < 0 && errno == ENOENT)
      return true;
    if (g_error_matches(error, G_KEY_FILE_ERROR, G_KEY_FILE_ERROR_PARSE))
      return true;
    g_warning("voice: could not read the devices and gains before saving");
    return false;
  }

  void set(const char* group, const char* key,
           const std::string& value) override {
    g_key_file_set_string(saved_, group, key, value.c_str());
  }

  bool remove_all(const char* group, const char* field) override {
    g_auto(GStrv) keys = g_key_file_get_keys(saved_, group, nullptr, nullptr);
    for (char** key = keys; key && *key; ++key) {
      if (!g_str_equal(*key, field)) continue;
      if (g_key_file_remove_key(saved_, group, field, nullptr)) continue;
      // GLib lists repeated keys but removes only the last occurrence.
      // Reload to expose the earlier choice before it can come back.
      g_autofree char* data = g_key_file_to_data(saved_, nullptr, nullptr);
      if (!g_key_file_load_from_data(saved_, data, -1, kKeep, nullptr) ||
          !g_key_file_remove_key(saved_, group, field, nullptr)) {
        g_warning("voice: could not update the devices and gains");
        return false;
      }
    }
    return true;
  }

  void gain(const std::string& source, float db) override {
    g_autofree char* key = g_uri_escape_string(source.c_str(), nullptr, FALSE);
    if (*key) g_key_file_set_double(saved_, kGains, key, db);
  }

  bool save() override {
    g_autofree char* folder = g_path_get_dirname(file_.c_str());
    g_autofree char* data = g_key_file_to_data(saved_, nullptr, nullptr);
    if (data && g_mkdir_with_parents(folder, 0700) == 0 &&
        g_file_set_contents_full(file_.c_str(), data, -1,
                                 G_FILE_SET_CONTENTS_CONSISTENT, 0600, nullptr))
      return true;
    g_warning("voice: the devices and gains were not saved");
    return false;
  }

 private:
  const std::string file_;
  GKeyFile* saved_ = g_key_file_new();
};

VoiceSettings::Read reader(const std::string& file) {
  return [file]() -> std::unique_ptr<VoiceSettings> {
    auto keys = std::make_unique<KeyFile>(file);
    if (!keys->load()) return nullptr;
    return keys;
  };
}
}  // namespace

void VoicePanel::recall(const std::string& file) {
  g_autoptr(GKeyFile) saved = g_key_file_new();
  g_key_file_load_from_file(saved, file.c_str(), G_KEY_FILE_NONE, nullptr);
  recall({saved_device(saved, kSpeaker), saved_device(saved, kMicrophone)},
         reader(file));
}

void VoicePanel::remember(const std::string& file) {
  g_autoptr(GKeyFile) saved = g_key_file_new();
  if (!g_key_file_load_from_file(saved, file.c_str(), G_KEY_FILE_NONE, nullptr))
    return;
  g_auto(GStrv) keys = g_key_file_get_keys(saved, kGains, nullptr, nullptr);
  for (char** key = keys; key && *key; ++key) {
    g_autoptr(GError) error = nullptr;
    const auto gain = g_key_file_get_double(saved, kGains, *key, &error);
    g_autofree char* source = g_uri_unescape_string(*key, nullptr);
    if (!error && source && gain >= 0 && gain <= LALIA_VOICE_MOST_GAIN_DB)
      learned(source, static_cast<float>(gain));
  }
}

void VoicePanel::write_down(const std::string& file) {
  write_down(reader(file));
}
