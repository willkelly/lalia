// The same edit on each desktop. No file format or user directories here.
#include <cmath>
#include <cstdio>
#include <cstdlib>

#include "voice_devices.h"

namespace {
void check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "voice settings: %s\n", what);
  std::exit(1);
}

struct Data {
  std::map<std::string, std::multimap<std::string, std::string>> groups;
  std::map<std::string, float> gains;
  bool writable = true;
};

class Copy final : public VoiceSettings {
 public:
  explicit Copy(Data& data) : file_(data), copy_(data) {}
  void set(const char* group, const char* key,
           const std::string& value) override {
    remove_all(group, key);
    copy_.groups[group].emplace(key, value);
  }
  bool remove_all(const char* group, const char* key) override {
    copy_.groups[group].erase(key);
    return true;
  }
  void gain(const std::string& source, float db) override {
    copy_.gains[source] = db;
  }
  bool save() override {
    if (!file_.writable) return false;
    file_ = copy_;
    return true;
  }

 private:
  Data& file_;
  Data copy_;
};
}  // namespace

int main() {
  Data file;
  bool readable = false;
  const auto read = [&]() -> std::unique_ptr<VoiceSettings> {
    if (!readable) return nullptr;
    return std::make_unique<Copy>(file);
  };
  VoiceMenu menu;
  menu.generation = 1;
  menu.outputs[1] = {"card", "", "Card", true, false};
  menu.outputs[2] = {"usb = [x]", "", "USB", true, false};
  menu.inputs[3] = {"laptop", "", "Laptop", false, false};
  menu.inputs[4] = {"耳 = [x]", "", "Écouteurs", false, false, "", true};
  VoicePanel panel;
  panel.recall({}, read);
  panel.publish(menu);
  check(panel.apply(1, panel.read().revision, kNoDevice, 4), "choose input");
  panel.learned("near", 7);
  panel.write_down(read);
  check(file.groups.empty() && file.gains.empty(),
        "overwrote unreadable settings");
  VoiceChoice wanted;
  panel.take(wanted);
  readable = true;
  panel.recall({menu.outputs[1], menu.inputs[3]}, read);
  panel.take(wanted);
  check(wanted.output && wanted.output->name == "card" && wanted.input &&
            wanted.input->headset,
        "lost dirty input or ignored clean output");

  auto& mic = file.groups["microphone"];
  mic.emplace("label[fr]", "Casque");
  mic.emplace("future", "右");
  file.groups["other"].emplace("keep", "左");
  menu.output = 1;
  menu.input = 4;
  panel.publish(menu);
  check(panel.apply(1, panel.read().revision, 2, 4), "choose output");
  const auto& saved = file.groups.at("microphone");
  check(saved.count("name") && saved.find("name")->second == "耳 = [x]" &&
            saved.count("label") &&
            saved.find("label")->second == "Écouteurs" &&
            saved.count("headset") && saved.find("headset")->second == "true",
        "did not save both sides after recovery");
  panel.take(wanted);
  panel.recall({}, read);
  panel.take(wanted);
  check(!wanted.output && !wanted.input, "dirty after successful save");

  // A second window that hasn't recalled our input changes just its speaker.
  VoicePanel other;
  other.recall({}, read);
  VoiceMenu first = menu;
  first.output = first.input = kNoDevice;
  other.publish(first);
  check(other.apply(1, other.read().revision, 1, kNoDevice), "other speaker");
  const auto& unchanged = file.groups.at("microphone");
  check(unchanged.count("name") && unchanged.find("name")->second == "耳 = [x]",
        "an unchanged side was overwritten");
  other.learned("耳 = [x]", 21.5f);
  other.learned("far", 48);
  other.learned("far", NAN);
  other.write_down(read);
  file.groups["speaker"].emplace("name", "old");
  file.groups["speaker"].emplace("extra", "new");
  menu.output = 2;
  panel.publish(menu);
  check(panel.apply(1, panel.read().revision, kNoDevice, kNoDevice), "reset");
  panel.write_down(read);
  const auto& speaker = file.groups.at("speaker");
  const auto& input = file.groups.at("microphone");
  check(speaker.size() == 1 && speaker.count("extra") && input.size() == 2 &&
            input.count("label[fr]") && input.count("future") &&
            file.groups.at("other").count("keep"),
        "lost fields or revived device");
  check(file.gains.at("耳 = [x]") == 21.5f && file.gains.at("near") == 7 &&
            file.gains.at("far") == 30,
        "lost a gain from another window");
  file.writable = false;
  panel.take(wanted);
  menu.output = menu.input = kNoDevice;
  panel.publish(menu);
  check(panel.apply(1, panel.read().revision, 1, 3), "choose on write failure");
  panel.recall({}, read);
  panel.take(wanted);
  check(wanted.output && wanted.input, "lost choice after write failure");
  std::puts("voice settings: ok");
}
