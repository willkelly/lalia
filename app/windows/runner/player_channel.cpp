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
  Message message{std::move(*fields), nullptr};
  // Only the DLL can supply this address. Take it before checking for a
  // window or pending call: close can have overtaken a successful open.
  const auto address = Number(message.fields, "texture");
  if (address > 0)
    message.feed.reset(reinterpret_cast<const LaliaFeed*>(address));
  message.fields.erase(Value("texture"));
  std::lock_guard<std::mutex> lock(mutex_);
  if (!wake_ || (waiting_.empty() && !wake_())) return false;
  waiting_.push_back(std::move(message));
  return true;
}

PlayerChannel::PlayerChannel(flutter::BinaryMessenger* messenger,
                             PlayerInbox& inbox, std::function<bool()> wake,
                             Call call, Show show, Hide hide)
    : messenger_(messenger),
      methods_(messenger, "lalia/player",
               &flutter::StandardMethodCodec::GetInstance()),
      events_(messenger, kEvents, &flutter::StandardMethodCodec::GetInstance()),
      inbox_(inbox),
      call_(std::move(call)),
      show_(std::move(show)),
      hide_(std::move(hide)) {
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
  const bool opening = name == "open";
  if (!opening && name != "close" && name != "target" && name != "volume")
    return result->NotImplemented();
  const auto* args = std::get_if<Map>(method.arguments());
  if (!args) return result->Error("invalid");
  const auto id = Number(*args, "player");
  if (id <= 0) return result->Error("invalid");
  if (opening) {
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
  if (opening) players_[id] = -1;
  pending_.emplace(number, Request{id, opening, std::move(result)});
}

void PlayerChannel::Deliver(PlayerInbox::Message message) {
  auto& fields = message.fields;
  const auto number = Number(fields, "call");
  if (!fields.erase(Value("call"))) {
    const auto id = Number(fields, "player");
    // The control loop answers open before emitting any events for it.
    // An earlier event for a reused id belongs to the previous player.
    const auto slot = players_.find(id);
    if (!listening_ || slot == players_.end() || slot->second < 0) return;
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
  auto& [id, opening, result] = request.mapped();
  if (const auto it = fields.find(Value("refused")); it != fields.end()) {
    if (opening) Remove(id);
    const auto* code = std::get_if<std::string>(&it->second);
    const auto detail = fields.count(Value("sound")) ? "sound" : "format";
    return result->Error(code ? *code : "unknown", "", fields[Value(detail)]);
  }
  if (!opening) return result->Success();
  const bool valid = message.feed && Number(fields, "width") > 0 &&
                     Number(fields, "height") > 0 &&
                     Number(fields, "duration_ms") >= 0;
  const auto texture = valid ? show_(message.feed.release()) : -1;
  if (texture < 0) {
    Remove(id);
    Send("close", Player(id), 0);
    return result->Error(valid ? "texture" : "playback");
  }
  players_.at(id) = texture;
  fields[Value("texture")] = Value(texture);
  result->Success(Value(std::move(fields)));
}

void PlayerChannel::Remove(int64_t player) {
  auto slot = players_.extract(player);
  if (slot && slot.mapped() >= 0) hide_(slot.mapped());
  for (auto it = pending_.begin(); it != pending_.end();) {
    if (it->second.opening && it->second.player == player) {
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
