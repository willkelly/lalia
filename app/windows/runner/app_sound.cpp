#include "app_sound.h"

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>

#include <algorithm>
#include <atomic>
#include <mutex>
#include <thread>
#include <variant>

#include "app_loopback.h"

namespace {
using namespace app_sound;
using Value = flutter::EncodableValue;
using List = flutter::EncodableList;
using Result = flutter::MethodResult<Value>;

std::mutex picker_lock;
struct Selection {
  Identity id;
  std::shared_ptr<Event> ended;
};
Selection picked;

Selection selection() {
  std::lock_guard<std::mutex> lock(picker_lock);
  return picked;
}

int64_t integer(const Value* value) {
  return value && (std::holds_alternative<int32_t>(*value) ||
                   std::holds_alternative<int64_t>(*value))
             ? value->LongValue()
             : 0;
}

std::string utf8(const std::wstring& value) {
  const int length = static_cast<int>(value.size());
  const int size =
      WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, value.data(), length,
                          nullptr, 0, nullptr, nullptr);
  std::string text(size, '\0');
  if (!size ||
      !WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, value.data(), length,
                           text.data(), size, nullptr, nullptr))
    return {};
  return text;
}

// The current core owns the line and its functions. Retain that module
// throughout the lifetime of every callback, as on Linux.
using Take = bool (*)(uint64_t, uint64_t, LaliaLine*);
Take take_function() {
  HMODULE core = nullptr;
  if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN, L"lalia_api.dll",
                          &core))
    return nullptr;
  return reinterpret_cast<Take>(
      reinterpret_cast<void*>(GetProcAddress(core, "lalia_take_app_sound")));
}

struct Apartment {
  const HRESULT status = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  ~Apartment() {
    if (SUCCEEDED(status)) CoUninitialize();
  }
};

// The key goes to the local core and back unchanged. A stale click can
// never resolve to a fresh process by name, including a same-image restart.
struct Offer {
  std::string name;
  std::string key;
  App app;
  std::shared_ptr<Event> window;
};

}  // namespace

extern "C" void lalia_picked_window(uint32_t pid, uint64_t created) {
  std::lock_guard<std::mutex> lock(picker_lock);
  if (picked.ended) picked.ended->signal();
  picked = {};
  if (pid && created) picked = {{pid, created}, std::make_shared<Event>()};
}

class AppSound::Channel {
 public:
  explicit Channel(flutter::BinaryMessenger* messenger)
      : methods_(messenger, "lalia/app_sound",
                 &flutter::StandardMethodCodec::GetInstance()) {
    methods_.SetMethodCallHandler([this](const auto& call, auto result) {
      if (call.method_name() == "apps") {
        const auto window = integer(call.arguments());
        const auto owner = selection();
        if (!take_) take_ = take_function();
        if (!take_ || !cancelled_.value) return result->NotImplemented();
        if (looking_.exchange(true)) return result->Error("busy");
        if (look_.joinable()) look_.join();
        {
          std::lock_guard<std::mutex> lock(lock_);
          listed_ = false;
          offers_.clear();
        }
        // The UI serializes looks. Keep device enumeration off its thread.
        auto reply = std::shared_ptr<Result>(std::move(result));
        try {
          look_ = std::thread([this, window, owner, reply] {
            Apartment com;
            if (FAILED(com.status) || !supported(cancelled_.value)) {
              looking_ = false;
              return reply->NotImplemented();
            }
            Sources sources;
            if (!sources.read([this] { return cancelled_.signaled(); }) ||
                sources.changes->dirty.signaled()) {
              looking_ = false;
              return reply->Error("server");
            }
            auto rows = list(sources.tree, window, owner);
            looking_ = false;
            reply->Success(rows);
          });
        } catch (const std::system_error&) {
          looking_ = false;
          reply->Error("server");
        }
        return;
      }
      if (call.method_name() != "record") return result->NotImplemented();
      const auto* args = std::get_if<List>(call.arguments());
      if (!args || !start(*args)) return result->Error("refused");
      result->Success();
    });
  }

  ~Channel() {
    methods_.SetMethodCallHandler(nullptr);
    cancelled_.signal();
    finish();
    if (look_.joinable()) look_.join();
  }

 private:
  Value list(const Tree& tree, int64_t window, const Selection& owner) {
    auto apps = tree.apps();
    std::stable_partition(apps.begin(), apps.end(),
                          [](const App& app) { return app.plays; });
    Labels labels;
    std::vector<Offer> offers;
    for (const auto& app : apps) {
      const auto& id = app.root;
      std::shared_ptr<Event> lifetime;
      if (window == id.pid) {
        if (!owner.ended || owner.ended->signaled() ||
            !matches(owner.id, static_cast<uint32_t>(window), id))
          continue;
        lifetime = owner.ended;
      }
      const auto& image = tree.find(id.pid)->image;
      const auto file = utf8(image);
      if (file.empty()) continue;
      const Owner process(id.pid);
      if (!process.live(id)) continue;
      labels.add(id.pid, image, process.description());
      const auto key = file + ":" + std::to_string(id.pid) + ":" +
                       std::to_string(id.created);
      offers.push_back({{}, key, app, lifetime});
    }
    List rows;
    for (auto& offer : offers) {
      offer.name = utf8(labels.name(offer.app.root.pid));
      if (offer.name.empty()) continue;
      // On Windows a match orders the menu. Only a click starts a tree.
      rows.emplace_back(List{Value(offer.name), Value(offer.key),
                             Value(offer.app.plays), Value(bool(offer.window))});
    }
    std::lock_guard<std::mutex> lock(lock_);
    offers_ = std::move(offers);
    listed_ = true;
    return Value(std::move(rows));
  }

  bool start(const List& args) {
    if (args.size() != 4 || !take_) return false;
    const auto session = integer(&args[0]);
    const auto number = integer(&args[1]);
    const auto* name = std::get_if<std::string>(&args[2]);
    const auto* key = std::get_if<std::string>(&args[3]);
    if (!session || number <= 0 || !name || !key) return false;
    std::optional<Identity> choice;
    std::shared_ptr<Event> lifetime;
    LaliaLine line{};
    {
      std::lock_guard<std::mutex> lock(lock_);
      if (!listed_) return false;
      if (!name->empty() || !key->empty()) {
        for (const auto& offer : offers_) {
          if (offer.name.empty() || *name != offer.name || *key != offer.key)
            continue;
          lifetime = offer.window;
          if (lifetime && lifetime->signaled()) return false;
          choice = offer.app.root;
        }
        if (!choice) return false;
      }
      if (!take_(session, number, &line)) return false;
      listed_ = false;
      offers_.clear();
    }
    finish();
    line_ = line;
    try {
      thread_ = std::thread([line, number, choice, lifetime] {
        Apartment com;
        if (FAILED(com.status)) return line.stop(line.end);
        record(line, number, choice, lifetime.get());
      });
    } catch (const std::system_error&) {
      finish();
    }
    return true;
  }

  void finish() {
    if (!line_) return;
    line_->stop(line_->end);
    if (thread_.joinable()) thread_.join();
    line_->drop(line_->end);
    line_.reset();
  }

  flutter::MethodChannel<Value> methods_;
  Take take_ = nullptr;
  std::atomic<bool> looking_{false};
  Event cancelled_;
  std::mutex lock_;
  std::vector<Offer> offers_;
  bool listed_ = false;
  std::thread look_, thread_;
  std::optional<LaliaLine> line_;
};

AppSound::AppSound(flutter::BinaryMessenger* messenger)
    : channel_(std::make_unique<Channel>(messenger)) {}
AppSound::~AppSound() = default;
