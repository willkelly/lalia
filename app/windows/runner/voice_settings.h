#pragma once

#include "voice_devices.h"

std::wstring VoiceIniPath();

struct VoiceIni {
  std::wstring file;
  bool first = true;

  VoiceSettings::Read recall(VoicePanel& panel);
};
