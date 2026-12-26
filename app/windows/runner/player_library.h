#pragma once

#include <windows.h>

#include "player_channel.h"

class MediaBus;
class Pictures;

inline constexpr UINT kPlayerMessage = WM_APP + 2;

// Use the voice worker's bus. The channel must go before Pictures and Flutter.
std::unique_ptr<PlayerChannel> RegisterPlayer(
    flutter::BinaryMessenger* messenger, HWND window, Pictures& pictures,
    std::shared_ptr<MediaBus> bus);
