#include "player_channel.h"

#include <flutter/standard_method_codec.h>

#include <utility>
#include <variant>

namespace {
using Map = flutter::EncodableMap;
using Value = flutter::EncodableValue;
constexpr char kEvents[] = "lalia/player/events";

int64_t Number(const Map& fields, const char* key) {
  auto it = fields.find(Value(key));
  return it == fields.end() ? -1 : it->second.TryGetLongValue().value_or(-1);
}

Map Player(int64_t id) { return {{Value("player"), Value(id)}}; }
}  // namespace

bool PlayerInbox::Post(const uint8_t* bytes, size_t size) {
  auto value = codec_.DecodeMessage(bytes, size);
  auto* fields = std::get_if<Map>(value.get());
  if (!fields) return false;
  Message message{std::move(*fields), nullptr, nullptr};
  // Close can overtake either reply. Take ownership before checking for a
  // window or pending call, and never pass an address through to Dart.
  auto take = [&](const char* key, auto& feed) {
    const auto address = Number(message.fields, key);
    if (address > 0) feed.reset(reinterpret_cast<const LaliaFeed*>(address));
    message.fields.erase(Value(key));
  };
  take("texture", message.picture);
  take("subtitle_texture", message.subtitles);
  std::lock_guard<std::mutex> lock(mutex_);
  if (!wake_ || (waiting_.empty() && !wake_())) return false;
  waiting_.push_back(std::move(message));
  return true;
}

PlayerChannel::PlayerChannel(flutter::BinaryMessenger* messenger,
                             PlayerInbox& inbox, std::function<bool()> wake,
                             Call call, Show show, Hide hide, Reading reading)
    : messenger_(messenger),
      methods_(messenger, "lalia/player",
               &flutter::StandardMethodCodec::GetInstance()),
      events_(messenger, kEvents, &flutter::StandardMethodCodec::GetInstance()),
      inbox_(inbox),
      call_(std::move(call)),
      show_(std::move(show)),
      hide_(std::move(hide)),
      reading_(std::move(reading)) {
  methods_.SetMethodCallHandler([this](const auto& method, auto result) {
    Handle(method, std::move(result));
  });
  events_.SetMethodCallHandler([this](const auto& method, auto result) {
    if (method.method_name() == "listen") {
      listening_ = true;
    } else if (method.method_name() == "cancel") {
      listening_ = false;
      CloseAll();
    } else {
      return result->NotImplemented();
    }
    result->Success();
  });
  std::lock_guard<std::mutex> lock(inbox_.mutex_);
  inbox_.wake_ = std::move(wake);
}

PlayerChannel::~PlayerChannel() {
  methods_.SetMethodCallHandler(nullptr);
  events_.SetMethodCallHandler(nullptr);
  std::vector<PlayerInbox::Message> abandoned;
  {
    std::lock_guard<std::mutex> lock(inbox_.mutex_);
    inbox_.wake_ = nullptr;
    abandoned.swap(inbox_.waiting_);
  }
  CloseAll();
}

void PlayerChannel::Receive() {
  std::vector<PlayerInbox::Message> messages;
  {
    std::lock_guard<std::mutex> lock(inbox_.mutex_);
    messages.swap(inbox_.waiting_);
  }
  for (auto& message : messages) Deliver(std::move(message));
}

bool PlayerChannel::Send(const std::string& method, Map fields,
                         int64_t number) {
  fields[Value("method")] = Value(method);
  fields[Value("call")] = Value(number);
  const auto bytes = inbox_.codec_.EncodeMessage(Value(std::move(fields)));
  return call_(bytes->data(), bytes->size());
}

void PlayerChannel::Handle(const flutter::MethodCall<>& method, Result result) {
  const auto& name = method.method_name();
  if (name == "readingFaces") {
    const auto* list = std::get_if<flutter::EncodableList>(method.arguments());
    if (!list) return result->Error("invalid");
    size_t room = 16 << 20;
    std::vector<std::string> files;
    for (const auto& item : *list) {
      const auto* bytes = std::get_if<std::vector<uint8_t>>(&item);
      if (!bytes || bytes->empty() || bytes->size() > room)
        return result->Error("invalid");
      room -= bytes->size();
      files.emplace_back(reinterpret_cast<const char*>(bytes->data()), bytes->size());
    }
    reading_(std::move(files));
    return result->Success();
  }
  const auto reply = name == "open" ? Reply::Open
                     : name == "subtitleTracks" ? Reply::Tracks
                                                : Reply::Empty;
  if (reply == Reply::Empty && name != "close" && name != "target" &&
      name != "volume" && name != "subtitle")
    return result->NotImplemented();
  const auto* args = std::get_if<Map>(method.arguments());
  if (!args) return result->Error("invalid");
  const auto id = Number(*args, "player");
  if (id <= 0) return result->Error("invalid");
  if (reply == Reply::Open) {
    if (!listening_) return result->Error("closed");
    if (players_.count(id) || players_.size() >= 2)
      return result->Error("busy");
  } else if (name == "close") {
    if (!players_.count(id)) return result->Success();
    Remove(id);
  } else if (!players_.count(id)) {
    return result->Error("closed");
  }

  // FlatMap accepts only these scalar types. Keep a wrong type as null
  // for the native argument checks. Let the player decide stale revisions.
  Map fields;
  for (const auto& [key, value] : *args) {
    if (!std::holds_alternative<std::string>(key)) continue;
    if (std::holds_alternative<bool>(value) || value.TryGetLongValue() ||
        std::holds_alternative<std::string>(value))
      fields[key] = value;
    else
      fields[key] = Value();
  }
  const auto number = ++inbox_.next_call_;
  if (!Send(name, std::move(fields), number)) return result->NotImplemented();
  if (reply == Reply::Open) players_.try_emplace(id);
  pending_.emplace(number, Request{id, reply, std::move(result)});
}

void PlayerChannel::Deliver(PlayerInbox::Message message) {
  auto& fields = message.fields;
  const auto number = Number(fields, "call");
  if (!fields.erase(Value("call"))) {
    const auto id = Number(fields, "player");
    // The control loop answers open before emitting any events for it.
    // An earlier event for a reused id belongs to the previous player.
    const auto slot = players_.find(id);
    if (!listening_ || slot == players_.end() || slot->second.picture < 0)
      return;
    if (fields[Value("event")] == Value("error")) Remove(id);
    const Value event(std::move(fields));
    const auto envelope =
        flutter::StandardMethodCodec::GetInstance().EncodeSuccessEnvelope(
            &event);
    messenger_->Send(kEvents, envelope->data(), envelope->size());
    return;
  }
  auto request = pending_.extract(number);
  if (!request) return;
  auto& [id, reply, result] = request.mapped();
  if (const auto it = fields.find(Value("refused")); it != fields.end()) {
    if (reply == Reply::Open) Remove(id);
    const auto* code = std::get_if<std::string>(&it->second);
    const auto detail = fields.count(Value("sound")) ? "sound" : "format";
    return result->Error(code ? *code : "unknown", "", fields[Value(detail)]);
  }
  if (reply == Reply::Empty) return result->Success();
  auto& slot = players_.at(id);
  if (reply == Reply::Tracks) {
    if (slot.subtitles >= 0) return result->Error("busy");
    if (message.subtitles) slot.subtitles = show_(message.subtitles.release());
    if (slot.subtitles < 0) fields = {{Value("subtitles"), Value(0)}};
    fields[Value("subtitle_texture")] = Value(slot.subtitles);
    return result->Success(Value(std::move(fields)));
  }
  const bool valid = message.picture && Number(fields, "width") > 0 &&
                     Number(fields, "height") > 0 &&
                     Number(fields, "duration_ms") >= 0;
  const auto texture = valid ? show_(message.picture.release()) : -1;
  if (texture < 0) {
    Remove(id);
    Send("close", Player(id), 0);
    return result->Error(valid ? "texture" : "playback");
  }
  slot.picture = texture;
  fields[Value("texture")] = Value(texture);
  result->Success(Value(std::move(fields)));
}

void PlayerChannel::Remove(int64_t player) {
  auto slot = players_.extract(player);
  if (slot) {
    if (slot.mapped().subtitles >= 0) hide_(slot.mapped().subtitles);
    if (slot.mapped().picture >= 0) hide_(slot.mapped().picture);
  }
  for (auto it = pending_.begin(); it != pending_.end();) {
    if (it->second.reply != Reply::Empty && it->second.player == player) {
      it->second.result->Error("closed");
      it = pending_.erase(it);
    } else {
      ++it;
    }
  }
}

void PlayerChannel::CloseAll() {
  while (!players_.empty()) {
    const auto id = players_.begin()->first;
    Remove(id);
    Send("close", Player(id), 0);
  }
  for (auto& entry : pending_) entry.second.result->Error("closed");
  pending_.clear();
}

void PlayerChannel::Sleep() {
  if (!players_.empty()) Send("sleep", {}, 0);
}
