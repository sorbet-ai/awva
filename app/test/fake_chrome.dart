// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// A window for the widget tests: it records what the header asks of it. `mac`: the OS draws its
// own buttons at the bar's left (the traffic lights), the header none.
import 'package:awva/src/window_chrome.dart';
import 'package:flutter/widgets.dart';

class FakeChrome extends ChangeNotifier implements WindowChrome {
  FakeChrome({this.mac = false});
  final bool mac;

  /// what was asked, in order: minimize, maximize, restore, close, drag, double click
  final calls = <String>[];
  bool _maximized = false, _fullScreen = false;

  /// the window's state changed from outside (a snap, a key, the OS's own button)
  void set({bool? maximized, bool? fullScreen}) {
    _maximized = maximized ?? _maximized;
    _fullScreen = fullScreen ?? _fullScreen;
    notifyListeners();
  }

  @override
  bool get drawsControls => !mac;

  @override
  double get leadingInset => mac && !_fullScreen ? NativeWindowChrome.macLeadingInset : 0;

  @override
  bool get maximized => _maximized;

  @override
  void minimize() => calls.add('minimize');

  @override
  void toggleMaximize() {
    calls.add(_maximized ? 'restore' : 'maximize');
    set(maximized: !_maximized);
  }

  @override
  void close() => calls.add('close');

  @override
  Widget dragArea({required Widget child}) => GestureDetector(
        key: const ValueKey('window drag area'),
        behavior: HitTestBehavior.translucent,
        onPanStart: (_) => calls.add('drag'),
        onDoubleTap: () {
          calls.add('double click');
          toggleMaximize();
        },
        child: child,
      );

  @override
  Widget maximizeArea({required Widget child}) => KeyedSubtree(key: const ValueKey('window maximize area'), child: child);

  /// where the OS says the pointer is (null: it doesn't say)
  @override
  Offset? pointer;

  @override
  Widget frame({required Widget child}) => child;
}
