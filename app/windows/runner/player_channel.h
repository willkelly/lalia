#pragma once

#include <flutter/method_channel.h>
#include <flutter/standard_message_codec.h>

#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

#include "../../../backend/screen/feed.h"

// The library's control loop outlives the window. Only the inbox is shared
// with that loop. A posted Windows message carries no pointer or ownership.
class PlayerInbox {
 public:
  bool Post(const uint8_t* bytes, size_t size);

 private:
  friend class PlayerChannel;
  struct Release {
    void operator()(const LaliaFeed* feed) const { feed->release(feed); }
  };
  struct Message {
    flutter::EncodableMap fields;
    std::unique_ptr<const LaliaFeed, Release> picture, subtitles;
  };
  const flutter::StandardMessageCodec& codec_ =
      flutter::StandardMessageCodec::GetInstance();
  std::mutex mutex_;
  std::function<bool()> wake_;
  std::vector<Message> waiting_;
  int64_t next_call_ = 0;  // Only on the platform thread, across windows.
};

class PlayerChannel {
 public:
  using Call = std::function<bool(const uint8_t*, size_t)>;
  // Takes the feed even on failure (a negative id).
  using Show = std::function<int64_t(const LaliaFeed*)>;
  using Hide = std::function<void(int64_t)>;
  using Reading = std::function<void(std::vector<std::string>)>;

  PlayerChannel(flutter::BinaryMessenger* messenger, PlayerInbox& inbox,
                std::function<bool()> wake, Call call, Show show, Hide hide,
                Reading reading);
  ~PlayerChannel();
  void Receive();
  void Sleep();

 private:
  using Result = std::unique_ptr<flutter::MethodResult<>>;
  enum class Reply { Empty, Open, Tracks };
  struct Request {
    int64_t player;
    Reply reply;
    Result result;
  };
  struct Textures {
    int64_t picture = -1;
    int64_t subtitles = -1;
  };
  void Handle(const flutter::MethodCall<>& method, Result result);
  bool Send(const std::string& method, flutter::EncodableMap fields,
            int64_t number);
  void Deliver(PlayerInbox::Message message);
  void Remove(int64_t player);
  void CloseAll();

  flutter::BinaryMessenger* const messenger_;
  flutter::MethodChannel<> methods_;
  flutter::MethodChannel<> events_;
  PlayerInbox& inbox_;
  const Call call_;
  const Show show_;
  const Hide hide_;
  const Reading reading_;
  bool listening_ = false;
  std::map<int64_t, Request> pending_;
  std::map<int64_t, Textures> players_;
};
