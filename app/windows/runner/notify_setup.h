#ifndef RUNNER_NOTIFY_SETUP_H_
#define RUNNER_NOTIFY_SETUP_H_

#include <guiddef.h>

namespace notify {

inline constexpr wchar_t kApp[] = L"org.lalia.lalia";
inline constexpr GUID kActivator = {
    0xf51c74a9, 0x059b, 0x4733, {0xa4, 0xab, 0x90, 0x21, 0xfa, 0x76, 0x4f, 0xe3}};

enum class Action { status, enable, repair, remove };
// A moved shortcut is usable. Only explicit repair changes its target.
enum class Link { absent, installed, moved, unavailable, damaged };

// Call with COM initialized. This checks registration, not permission.
Link Setup(Action action) noexcept;

}  // namespace notify

#endif  // RUNNER_NOTIFY_SETUP_H_
