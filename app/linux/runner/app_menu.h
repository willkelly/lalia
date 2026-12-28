#pragma once

enum class MenuAction { status, add, remove, refresh };

// Returns an AppMenuState name. Only add can create an entry. The runner
// supplies /proc/self/exe; no path comes from the method channel.
const char* app_menu(const char* program, MenuAction action);
