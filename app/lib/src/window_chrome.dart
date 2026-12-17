// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The window around the screen (DESIGN.md, "The window's bar"): the app's window has no title bar
// of the OS's; the screen's header is the bar. What the header needs of the window is
// [WindowChrome]; [NativeWindowChrome] is the app's own window, through window_manager (the title
// bar hidden, the frame the OS's: its resize edges, snapping, shadow and system menu stay).
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/widgets.dart';
import 'package:nativeapi/nativeapi.dart' show DisplayManager;
import 'package:window_manager/window_manager.dart' as wm;

/// The window, as the header sees it. It notifies when [maximized] or [leadingInset] changes.
abstract class WindowChrome implements Listenable {
  /// the header draws minimize, maximize and close itself (Windows, Linux); false where the OS
  /// draws its own over the bar (macOS's traffic lights)
  bool get drawsControls;

  /// the room the OS's own buttons take at the bar's left (macOS; none in full screen)
  double get leadingInset;

  bool get maximized;

  void minimize();

  /// maximize, or back to the size before
  void toggleMaximize();

  /// asks the window to close, as the OS's own close button does
  void close();

  /// [child] as a piece of title bar: a drag moves the window, a double click is the OS's title
  /// bar double click (maximize), a right click its window menu
  Widget dragArea({required Widget child});

  /// [child] as the window's maximize button for the OS (Windows 11 opens its snap layouts on it)
  Widget maximizeArea({required Widget child});

  /// where the OS's pointer is, in the screen's coordinates; null where it isn't known. The
  /// maximize button asks: over it the OS takes the pointer for itself (Windows: the snap
  /// layouts), and Flutter is told the pointer left while it rests there.
  Offset? get pointer;

  /// [child], the whole screen, with what the window's edge needs where the OS gives the window
  /// no frame of its own (Linux: resize handles along the edges)
  Widget frame({required Widget child});
}

/// The app's own window.
class NativeWindowChrome extends ChangeNotifier implements WindowChrome {
  NativeWindowChrome._(this._window) {
    _maximized = _window.isMaximized;
    _fullScreen = _window.isFullScreen;
    _window.addListener(_onEvent);
  }

  /// the traffic lights' room on macOS: the runner (MainFlutterWindow.swift) puts the first 20 in,
  /// 20 apart and 14 wide; then the window's gutter
  static const double macLeadingInset = 20 + 2 * 20 + 14 + 16;

  /// Hides the OS's title bar of the app's window and answers it; null when there is no window
  /// to be found. The screen then fills the window: [size] is the screen's at the start,
  /// [minimumSize] its least. To call before the first frame, so the window is never shown with
  /// both bars.
  static NativeWindowChrome? attach({required Size size, required Size minimumSize}) {
    final window = wm.WindowManager.instance.getCurrent();
    if (window == null) return null;
    window.titleBarStyle = wm.TitleBarStyle.hidden;
    // (macOS: a hidden title bar hides the traffic lights with it; the bar keeps them)
    if (Platform.isMacOS) window.isWindowControlButtonsVisible = true;
    window.contentSize = size.toNative();
    // (the least is the window's, with what frame the OS keeps around the screen: Windows'
    // resize borders at the sides and the bottom)
    final outer = window.size, inner = window.contentSize;
    window.minimumSize = Size(
      minimumSize.width + math.max(0, outer.width - inner.width),
      minimumSize.height + math.max(0, outer.height - inner.height),
    ).toNative();
    return NativeWindowChrome._(window);
  }

  final wm.Window _window;
  bool _maximized = false, _fullScreen = false;

  void _onEvent(wm.WindowEvent event) {
    switch (event) {
      case wm.WindowMaximizedEvent() || wm.WindowRestoredEvent() || wm.WindowEnteredFullScreenEvent() || wm.WindowExitedFullScreenEvent():
        final maximized = _window.isMaximized, fullScreen = _window.isFullScreen;
        if (maximized == _maximized && fullScreen == _fullScreen) return;
        _maximized = maximized;
        _fullScreen = fullScreen;
        notifyListeners();
      default:
        break;
    }
  }

  @override
  bool get drawsControls => !Platform.isMacOS;

  @override
  double get leadingInset => Platform.isMacOS && !_fullScreen ? macLeadingInset : 0;

  @override
  bool get maximized => _maximized;

  @override
  void minimize() => _window.minimize();

  @override
  void toggleMaximize() => _window.isMaximized ? _window.unmaximize() : _window.maximize();

  @override
  void close() => _window.close();

  @override
  Widget dragArea({required Widget child}) => wm.DragToMoveArea(window: _window, child: child);

  @override
  Widget maximizeArea({required Widget child}) => wm.MaximizeButtonArea(window: _window, child: child);

  @override
  Offset? get pointer {
    if (!Platform.isWindows) return null;
    final at = DisplayManager.instance.getCursorPosition(), origin = _window.contentBounds;
    return Offset(at.x - origin.x, at.y - origin.y);
  }

  // (Windows and macOS keep the OS's frame and its resize edges under a hidden title bar)
  @override
  Widget frame({required Widget child}) => !Platform.isLinux
      ? child
      : ListenableBuilder(
          listenable: this,
          builder: (context, _) => wm.DragToResizeArea(window: _window, enableResizeEdges: _maximized || _fullScreen ? const [] : null, child: child),
        );
}
