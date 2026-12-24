#pragma once

#include <flutter_linux/flutter_linux.h>

// The channel `lalia/notify` between the app and the desktop.
void register_notifications(FlView* view, GApplication* application);
void close_notifications(FlView* view);
