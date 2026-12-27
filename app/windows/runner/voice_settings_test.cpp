#include "voice_settings.h"

#include <windows.h>
#include <aclapi.h>

#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <thread>

namespace {
namespace fs = std::filesystem;
constexpr char kName[] = " 🎧 \"USB\" = [x];%";

void Check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "Windows voice settings: %s\n", what);
  std::exit(1);
}

void Choose(VoicePanel& panel) {
  VoiceMenu menu;
  menu.generation = 1;
  menu.outputs[1] = {"speaker", "", "Desk", true, false};
  menu.inputs[2] = {kName, "", " 🎙 \"Mic\"", false, false, "", true};
  panel.publish(menu);
  Check(panel.apply(1, panel.read().revision, 1, 2), "choose devices");
}

void Choose(const fs::path& file) {
  VoicePanel panel;
  VoiceIni{file.native()}.recall(panel);
  Choose(panel);
}

void Restart(const fs::path& file) {
  VoicePanel panel;
  VoiceIni{file.native()}.recall(panel);
  VoiceChoice choice;
  panel.take(choice);
  Check(choice.output && choice.output->name == "speaker" && choice.input &&
            choice.input->name == kName && choice.input->label == " 🎙 \"Mic\"" &&
            choice.input->headset,
        "choices after restart");
}

void Preserved(const fs::path& file) {
  std::ifstream in(file, std::ios::binary);
  std::wstring text(fs::file_size(file) / sizeof(wchar_t), L'\0');
  in.read(reinterpret_cast<char*>(text.data()),
          static_cast<std::streamsize>(text.size() * sizeof(wchar_t)));
  Check(in.good() && text.find(L"future=left") != text.npos &&
            text.find(L"; keep this") != text.npos &&
            text.find(L"[other]\r\nvalue=right") != text.npos,
        "lost an unknown key, comment or section");
}

void Changes(const fs::path& file) {
  constexpr wchar_t data[] = L"\xfeff[microphone]\r\nfuture=left\r\n"
                             L"; keep this\r\n[other]\r\nvalue=right\r\n";
  std::ofstream out(file, std::ios::binary);
  out.write(reinterpret_cast<const char*>(data), sizeof(data) - sizeof(wchar_t));
  out.close();
  Check(out.good(), "write disposable INI");
  Choose(file);
  Restart(file);
  Preserved(file);
  VoicePanel panel;
  const auto read = VoiceIni{file.native()}.recall(panel);
  Check(!!read, "read before changing gain");
  panel.learned(kName, 21.5f);
  panel.write_down(read);
  Preserved(file);
  VoicePanel next;
  VoiceIni{file.native()}.recall(next);
  Check(next.gain(kName) == 21.5f, "gain with escaped name");
}

void FirstSave(const fs::path& file) {
  VoicePanel panel;
  const auto read = VoiceIni{file.native()}.recall(panel);
  const auto folder = file.parent_path();
  Check(read && !fs::exists(folder), "read should leave missing folder alone");
  Check(LoadLibraryExW(LALIA_TEST_CORE, nullptr, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                      LOAD_LIBRARY_SEARCH_SYSTEM32) != nullptr,
        "load core for profile permissions");
  panel.learned(kName, 12.5f);
  panel.write_down(read);
  VoicePanel next;
  VoiceIni{file.native()}.recall(next);
  Check(next.gain(kName) == 12.5f, "first gain after restart");

  PSECURITY_DESCRIPTOR descriptor = nullptr;
  Check(GetNamedSecurityInfoW(folder.c_str(), SE_FILE_OBJECT,
                              DACL_SECURITY_INFORMATION, nullptr, nullptr,
                              nullptr, nullptr, &descriptor) == ERROR_SUCCESS,
        "read profiles folder permissions");
  SECURITY_DESCRIPTOR_CONTROL control = 0;
  DWORD revision = 0;
  Check(GetSecurityDescriptorControl(descriptor, &control, &revision) &&
            (control & SE_DACL_PROTECTED),
        "profiles folder inherited the parent's permissions");
  LocalFree(descriptor);
}

void Locked(const fs::path& file) {
  const auto held = CreateFileW(file.c_str(), GENERIC_READ, 0, nullptr,
                                OPEN_EXISTING, 0, nullptr);
  Check(held != INVALID_HANDLE_VALUE, "deny sharing");
  VoicePanel panel;
  VoiceIni ini{file.native()};
  const auto read = ini.recall(panel);
  VoiceChoice choice;
  panel.take(choice);
  Check(!choice.output && !choice.input && !panel.gain(kName) && !read,
        "failed read offered a choice, gain or write");
  CloseHandle(held);
  panel.learned(kName, 1.f);
  Check(ini.recall(panel) && panel.gain(kName) == 21.5f,
        "first successful read missed the saved gain");
  panel.learned(kName, 2.f);
  Check(ini.recall(panel) && panel.gain(kName) == 2.f,
        "later call lost its learned gain");
  Restart(file);
}

void Damaged(const fs::path& file, const std::string& contents) {
  std::ofstream out(file, std::ios::binary);
  out << contents;
  out.close();
  Check(out.good(), "damage disposable INI");
  VoicePanel panel;
  const auto read = VoiceIni{file.native()}.recall(panel);
  VoiceChoice choice;
  panel.take(choice);
  Check(read && !choice.output && !choice.input && !panel.gain("old"),
        "damaged file did not give defaults and allow saving");
  Check(fs::file_size(file) == contents.size(), "changed damaged INI on read");
  Choose(panel);
  Restart(file);
  VoicePanel next;
  VoiceIni{file.native()}.recall(next);
  Check(!next.gain("old"), "kept an unmarked gain");
}

void LongName(const fs::path& file) {
  const auto data = L"\xfeff[speaker]\r\nname=" + std::wstring(32768, L'x') + L"\r\n";
  std::ofstream out(file, std::ios::binary);
  out.write(reinterpret_cast<const char*>(data.data()),
            static_cast<std::streamsize>(data.size() * sizeof(wchar_t)));
  out.close();
  Check(out.good(), "write overlong name");
  VoicePanel panel;
  const auto read = VoiceIni{file.native()}.recall(panel);
  VoiceChoice choice;
  panel.take(choice);
  Check(read && !choice.output, "overlong name kept or blocked saving");
  Choose(panel);
  Restart(file);
}

void Together(const fs::path& file) {
  VoicePanel panel;
  const auto read = VoiceIni{file.native()}.recall(panel);
  Check(!!read, "open for two writers");
  std::mutex mutex;
  std::condition_variable both;
  int ready = 0;
  const auto write = [&](int i) {
    auto settings = read();
    Check(!!settings, "read before simultaneous edit");
    std::unique_lock<std::mutex> lock(mutex);
    ++ready;
    both.notify_one();
    both.wait(lock, [&] { return ready == 2; });
    lock.unlock();
    settings->gain(i ? "Left" : "left", i ? 8.f : 4.f);
    Check(settings->save(), "simultaneous edit");
  };
  std::thread other(write, 1);
  write(0);
  other.join();
  VoicePanel next;
  VoiceIni{file.native()}.recall(next);
  Check(next.gain("Left") == 8 && next.gain("left") == 4, "lost one writer");
}
}  // namespace

void VoiceSettingsTest() {
  const auto root = fs::temp_directory_path() /
                    (L"lalia-état-" + std::to_wstring(GetCurrentProcessId()));
  Check(fs::create_directory(root), "disposable local folder");
  const auto folder = root / L"lalia-profiles";
  const auto file = folder / L"microphones.ini";
  FirstSave(file);
  Choose(file);
  Restart(file);
  Damaged(file, "");
  Damaged(file, "\xff");
  Damaged(file, "\xff\xfe[");
  Damaged(file, "[speaker]\r\nname=old\r\n[gain]\r\nold=2\r\n");
  LongName(file);
  const auto other = folder / L"other.ini";
  Changes(other);
  Locked(other);
  Together(other);
  Check(fs::remove(other) && fs::remove(file) && fs::remove(folder) &&
            fs::remove(root),
        "clean up settings");
  std::puts("Windows voice settings: choices, gains and simultaneous edits passed");
}
