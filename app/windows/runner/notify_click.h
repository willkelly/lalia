#ifndef RUNNER_NOTIFY_CLICK_H_
#define RUNNER_NOTIFY_CLICK_H_

#include <optional>
#include <string>
#include <string_view>

namespace notify {

enum class From { activator, toast, dismissal, failure };
struct Click {
  std::string session, token;
  From from;
};

inline bool Opaque(std::string_view value) {
  constexpr auto alphabet =
      "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_";
  return value.size() == 16 && value.find_first_not_of(alphabet) == value.npos;
}

inline std::optional<Click> Parse(std::wstring_view app, std::wstring_view args,
                                  unsigned inputs) {
  if (app != L"org.lalia.lalia" || inputs || args.size() != 33 ||
      args[16] != L':') return {};
  std::string text;
  for (const auto c : args) {
    if (c > 127) return {};
    text += static_cast<char>(c);
  }
  Click click{text.substr(0, 16), text.substr(17), From::activator};
  if (!Opaque(click.session) || !Opaque(click.token)) return {};
  return click;
}

}  // namespace notify

#endif  // RUNNER_NOTIFY_CLICK_H_
