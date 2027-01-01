#ifndef RUNNER_TASKBAR_H_
#define RUNNER_TASKBAR_H_

#include <windows.h>

// The window can have a count before Explorer has made its button.
class Taskbar {
 public:
  void Set(HWND window, int count);
  bool Created(HWND window, UINT message);

 private:
  const UINT created_ = RegisterWindowMessageW(L"TaskbarButtonCreated");
  int count_ = 0;
  bool ready_ = false;
};

#endif  // RUNNER_TASKBAR_H_
