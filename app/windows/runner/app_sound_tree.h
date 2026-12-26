#pragma once

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace app_sound {

struct Identity {
  uint32_t pid = 0;
  uint64_t created = 0;  // GetProcessTimes, unchanged FILETIME ticks.

  bool operator==(const Identity& other) const {
    return pid == other.pid && created == other.created;
  }
  explicit operator bool() const { return pid && created; }
};

struct Process {
  Identity id;
  uint32_t parent;
  std::wstring image;  // The snapshot's executable filename, even without access.
  bool lalia;
  bool window = false;
  bool stream = false;
  bool plays = false;
  bool host = false;
};

struct App {
  Identity root;
  bool plays;
};

// A snapshot is replaced as a whole on a session or device event.
// The PID of an exited parent can already belong to a different program.
class Tree {
 public:
  std::map<uint32_t, Process> processes;

  const Process* find(uint32_t pid) const {
    const auto at = processes.find(pid);
    return at == processes.end() ? nullptr : &at->second;
  }

  // A hosted top-level window may have a child HWND belonging to a
  // completely separate application. Do not authorize the host from it.
  bool owns(const Process& owner, uint32_t child) const {
    const Process* p = find(child);
    return p && p->id && below(*p, owner.id.pid);
  }

  // Only the selected process needs a verified lifetime. A missing parent
  // ends the chain. A silent or inaccessible Lalia still rules out a tree.
  bool allowed(Identity root) const {
    const Process* app = find(root.pid);
    if (!root || !app || !(app->id == root) || app->host || app->image.empty())
      return false;
    for (const auto& entry : processes) {
      const auto& p = entry.second;
      if (p.lalia && (below(p, root.pid) || below(*app, p.id.pid))) return false;
    }
    return true;
  }

  // Offer a visible program even if its launcher also plays. Only All
  // apps needs disjoint trees, so it never records a child twice.
  std::vector<App> apps(bool disjoint = false) const {
    std::map<uint32_t, App> roots;
    for (const auto& entry : processes) {
      const auto& source = entry.second;
      if (!source.stream || !source.id) continue;
      const Process* root = &source;
      for (auto p = &source; p; p = parent(*p)) {
        if (p->window) {
          root = p;
          break;
        }
      }
      if (allowed(root->id)) roots[root->id.pid] = {root->id, false};
    }
    std::vector<App> result;
    for (const auto& [pid, app] : roots) {
      if (disjoint) {
        auto covered = [&roots, self = pid](uint32_t ancestor) {
          return ancestor != self && roots.count(ancestor);
        };
        if (in_chain(*find(pid), covered)) continue;
      }
      result.push_back({app.root, playing(app.root)});
    }
    return result;
  }

  bool playing(Identity root) const {
    for (const auto& entry : processes) {
      const auto& process = entry.second;
      if (process.plays && process.id && below(process, root.pid)) return true;
    }
    return false;
  }

 private:
  const Process* parent(const Process& child) const {
    const auto* p = find(child.parent);
    return p && p->id && p->id.created < child.id.created ? p : nullptr;
  }

  bool below(const Process& child, uint32_t pid) const {
    return in_chain(child, [pid](uint32_t id) { return id == pid; });
  }

  // Toolhelp retains parent IDs even where we cannot read process times.
  // Keep those links for Lalia exclusion and avoiding overlapping taps.
  // Stop at a proven reuse and bound the walk in case unknown IDs cycle.
  template <class Match>
  bool in_chain(const Process& child, Match match) const {
    auto p = &child;
    uint64_t latest = child.id.created;
    for (auto left = processes.size(); p && left; --left) {
      if (p->id.created) {
        if (latest && p->id.created > latest) break;
        latest = p->id.created;
      }
      if (match(p->id.pid)) return true;
      p = find(p->parent);
    }
    return false;
  }
};

inline bool same_ascii(std::wstring_view text, std::wstring_view lower) {
  if (text.size() != lower.size()) return false;
  for (size_t i = 0; i < text.size(); ++i) {
    const auto c = text[i];
    if ((c >= L'A' && c <= L'Z' ? c + (L'a' - L'A') : c) != lower[i])
      return false;
  }
  return true;
}

struct Snapshot {
  uint32_t own;
  uint32_t session;
  uint64_t latest;
  Tree tree;
  bool changed = false;

  // A process opened by PID may have replaced the one in the snapshot.
  // Its filename and parent belong to the earlier process.
  void add(Identity id, uint32_t parent, std::wstring file,
           std::optional<uint32_t> session_id, bool exited) {
    if (!id.pid || exited || (session_id && *session_id != session)) return;
    if (id.created > latest) {
      changed = true;
      return;
    }
    if (!session_id) id.created = 0;
    const bool lalia = id.pid == own ||
                       same_ascii(std::wstring_view(file).substr(0, 5), L"lalia");
    tree.processes.emplace(id.pid, Process{id, parent, std::move(file), lalia});
  }
};

template <class Read, class Cancelled>
bool read_tree(Tree& out, Read read, Cancelled cancelled) {
  while (!cancelled()) {
    Snapshot snapshot{};
    if (!read(snapshot)) return false;
    if (snapshot.changed) continue;
    out = std::move(snapshot.tree);
    return true;
  }
  return false;
}

// A label is only for display. Identity always stays in the offer key.
class Labels {
 public:
  void add(uint32_t pid, const std::wstring& file, std::wstring description) {
    const auto first = description.find_first_not_of(L" \t\r\n");
    if (first == std::wstring::npos) {
      description = file;
      if (file.size() > 4 &&
          same_ascii(std::wstring_view(file).substr(file.size() - 4), L".exe"))
        description.resize(file.size() - 4);
    } else {
      description.resize(description.find_last_not_of(L" \t\r\n") + 1);
      description.erase(0, first);
    }
    ++counts_[description];
    labels_.emplace(pid, std::move(description));
  }

  std::wstring name(uint32_t pid) const {
    const auto& label = labels_.at(pid);
    if (counts_.at(label) == 1) return label;
    return label + L" (" + std::to_wstring(pid) + L")";
  }

 private:
  std::map<std::wstring, size_t> counts_;
  std::map<uint32_t, std::wstring> labels_;
};

// Once chosen, a process is never replaced by a new one with the same
// number, even when both run the same program.
inline bool matches(const std::optional<Identity>& picked, uint32_t window,
                    Identity root) {
  return root && picked && picked->pid == window && *picked == root;
}

}  // namespace app_sound
