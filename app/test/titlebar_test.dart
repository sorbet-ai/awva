// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The header as the window's title bar (DESIGN.md, "The window's bar"), at the three window sizes
// of sizes_test.dart, in both themes, with long names: where the app draws the window's buttons
// (Windows, Linux) and where the OS draws its own (macOS). No overflow; the buttons reach the
// window's corner and ask the window for what they say; the bar between the controls drags the
// window and maximizes it on a double click; the controls keep their own clicks; the settings
// panel leaves the bar free.
import 'package:awva/src/controller.dart';
import 'package:awva/src/screen.dart';
import 'package:awva/src/theme.dart';
import 'package:awva/src/widgets.dart';
import 'package:awva/src/window_chrome.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import 'fake_backend.dart';
import 'fake_chrome.dart';

const sizes = [Size(720, 440), Size(1040, 640), Size(1400, 900)];

Future<void> _fonts() async {
  final loader = FontLoader('DM Sans')..addFont(rootBundle.load('assets/fonts/DMSans.ttf'));
  await loader.load();
}

Future<(FakeBackend, FakeChrome)> _pump(WidgetTester t, Size size, {Brightness b = Brightness.light, bool mac = false, bool longNames = true}) async {
  t.view.physicalSize = size;
  t.view.devicePixelRatio = 1;
  addTearDown(t.view.reset);
  final core = FakeBackend(engine: 'va');
  if (longNames) {
    final s = core.soundMap;
    (s['engine'] as Map)['title'] = 'Bowed Strings, the long edition of the title';
    (s['engine'] as Map)['label'] = 'strings v12 (fitted against the 2026 recordings)';
    (s['engine'] as Map)['builtin'] = false;
    ((s['presets'] as List)[s['preset'] as int] as Map)['name'] = 'a preset with a very long name indeed, longer than the column';
  }
  final chrome = FakeChrome(mac: mac);
  await t.pumpWidget(AwvaApp(controller: Controller(core, poll: false), brightness: b, chrome: chrome));
  // the logo decoded (its width counts in the bar)
  await t.runAsync(() => precacheImage(const AssetImage('assets/logo/awva.png'), t.element(find.byType(MainScreen))));
  await t.pumpAndSettle();
  return (core, chrome);
}

/// a point of the bar where no control is: between the preset's arrows and MIDI
Offset _bare(WidgetTester t) {
  final next = t.getRect(find.bySemanticsLabel('next preset')), level = t.getRect(find.byType(LevelControl));
  expect(level.left - next.right, greaterThan(24), reason: 'the bar keeps a bare stretch to take the window by');
  return Offset(next.right + 8, AwvaSize.header / 2);
}

void main() {
  setUpAll(_fonts);

  for (final size in sizes) {
    final at = '${size.width.toInt()}x${size.height.toInt()}';
    for (final (theme, b) in [('light', Brightness.light), ('dark', Brightness.dark)]) {
      testWidgets('$at $theme: the bar with the window\'s buttons (Windows, Linux)', (t) async {
        final (_, chrome) = await _pump(t, size, b: b);
        expect(t.takeException(), isNull, reason: 'no overflow');
        // one bar: the logo, the pickers and the window's buttons in the header's 56 px
        final buttons = [for (final l in ['minimize', 'maximize', 'close']) t.getRect(find.bySemanticsLabel(l))];
        for (final r in buttons) {
          expect((r.top, r.bottom), (0, AwvaSize.header), reason: 'a window button takes the bar\'s whole height');
        }
        expect(buttons[0].right, buttons[1].left);
        expect(buttons[1].right, buttons[2].left);
        expect(buttons[2].right, size.width, reason: 'close reaches the window\'s corner');
        expect(t.getRect(find.bySemanticsLabel('settings')).right, lessThan(buttons[0].left), reason: 'the app\'s buttons, then the window\'s');
        expect(t.getRect(find.byType(Image)).left, AwvaSize.s4);
        // the maximize button is the one the OS is told of (Windows 11's snap layouts)
        expect(find.descendant(of: find.byKey(const ValueKey('window maximize area')), matching: find.bySemanticsLabel('maximize')), findsOneWidget);

        // the very corner closes; each button asks the window
        await t.tapAt(Offset(size.width - 1, 1));
        await t.tap(find.bySemanticsLabel('minimize'));
        await t.tap(find.bySemanticsLabel('maximize'));
        await t.pumpAndSettle();
        expect(chrome.calls, ['close', 'minimize', 'maximize']);
        expect(find.bySemanticsLabel('maximize'), findsNothing);
        await t.tap(find.bySemanticsLabel('restore'));
        await t.pumpAndSettle();
        expect(chrome.calls.last, 'restore');
        // maximized from outside (a snap, Win+Up): the button follows
        chrome.set(maximized: true);
        await t.pumpAndSettle();
        expect(find.bySemanticsLabel('restore'), findsOneWidget);
        expect(t.takeException(), isNull);
      });

      testWidgets('$at $theme: the bar beside the OS\'s own buttons (macOS)', (t) async {
        final (_, chrome) = await _pump(t, size, b: b, mac: true);
        expect(t.takeException(), isNull, reason: 'no overflow');
        for (final l in ['minimize', 'maximize', 'restore', 'close']) {
          expect(find.bySemanticsLabel(l), findsNothing, reason: 'the traffic lights are the OS\'s');
        }
        expect(t.getRect(find.byType(Image)).left, NativeWindowChrome.macLeadingInset, reason: 'the logo after the traffic lights');
        expect(t.getRect(find.bySemanticsLabel('settings')).right, size.width - AwvaSize.s4);
        // full screen: the traffic lights are gone, the logo takes the gutter
        chrome.set(fullScreen: true);
        await t.pumpAndSettle();
        expect(t.getRect(find.byType(Image)).left, AwvaSize.s4);
        expect(t.takeException(), isNull);
      });
    }

    testWidgets('$at: the bar moves the window; its controls keep their clicks', (t) async {
      final (core, chrome) = await _pump(t, size);
      // the logo and the bare bar: a drag moves the window, a double click maximizes it
      final logo = t.getCenter(find.byType(Image));
      await t.dragFrom(logo, const Offset(40, 20));
      expect(chrome.calls, ['drag']);
      final bare = _bare(t);
      await t.dragFrom(bare, const Offset(-30, 10));
      expect(chrome.calls, ['drag', 'drag']);
      await t.tapAt(bare);
      await t.pump(kDoubleTapMinTime);
      await t.tapAt(bare);
      await t.pumpAndSettle();
      expect(chrome.calls.sublist(2), ['double click', 'maximize']);
      chrome.calls.clear();

      // a control: its click at once (no wait for a second one), and no drag of the window
      await t.tap(find.bySemanticsLabel('next preset'));
      await t.pump();
      expect(core.calls.where((c) => c.startsWith('preset ')), isNotEmpty, reason: 'a click on a control is the control\'s, at once: ${core.calls}');
      await t.drag(find.descendant(of: find.byType(LevelControl), matching: find.byType(CustomPaint)), const Offset(30, 0));
      await t.pumpAndSettle();
      expect(core.calls.where((c) => c.startsWith('master ')), isNotEmpty);
      expect(chrome.calls, isEmpty, reason: 'a drag on the level is the level\'s');

      // the settings panel sits under the bar: the window's buttons stay in reach
      await t.tap(find.bySemanticsLabel('settings'));
      await t.pumpAndSettle();
      expect(find.text('Settings'), findsOneWidget);
      expect(t.getRect(find.text('Settings')).top, greaterThan(AwvaSize.header));
      await t.tap(find.bySemanticsLabel('minimize'));
      await t.dragFrom(_bare(t), const Offset(20, 20));
      expect(chrome.calls, ['minimize', 'drag']);
      expect(find.text('Settings'), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.text('Settings'), findsNothing);
      expect(t.takeException(), isNull);
    });
  }

  testWidgets('the window\'s buttons are not Tab stops (Alt+Space and Alt+F4 are theirs)', (t) async {
    await _pump(t, const Size(1040, 640), longNames: false);
    final stops = <String>{};
    for (var i = 0; i < 40; i++) {
      await t.sendKeyEvent(LogicalKeyboardKey.tab);
      await t.pump();
      stops.add(FocusManager.instance.primaryFocus?.debugLabel ?? '?');
    }
    expect(stops, containsAll(['level', 'light or dark', 'settings']));
    expect(stops.intersection({'minimize', 'maximize', 'close'}), isEmpty);
  });

  testWidgets('maximize stays lit while the OS holds the pointer over it (Windows\' snap layouts)', (t) async {
    final (_, chrome) = await _pump(t, const Size(1040, 640), longNames: false);
    Color? fill(String label) =>
        (t.widget<AnimatedContainer>(find.descendant(of: find.bySemanticsLabel(label), matching: find.byType(AnimatedContainer))).decoration as BoxDecoration).color;
    final at = t.getCenter(find.bySemanticsLabel('maximize'));
    final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: at + const Offset(-200, 100));
    await mouse.moveTo(at);
    await t.pumpAndSettle();
    expect(fill('maximize'), AwvaColors.light.bg2);
    // Flutter is told the pointer left, the OS says it rests on the button
    chrome.pointer = at;
    await mouse.removePointer();
    await t.pump(const Duration(milliseconds: 300));
    expect(fill('maximize'), AwvaColors.light.bg2, reason: 'lit while the pointer rests on it');
    // really off it
    chrome.pointer = at + const Offset(-200, 100);
    await t.pump(const Duration(milliseconds: 100));
    await t.pumpAndSettle();
    expect(fill('maximize'), const Color(0x00000000));
    // minimize has no such hold
    final at2 = t.getCenter(find.bySemanticsLabel('minimize'));
    final mouse2 = await t.createGesture(kind: PointerDeviceKind.mouse);
    await mouse2.addPointer(location: at2);
    await t.pumpAndSettle();
    expect(fill('minimize'), AwvaColors.light.bg2);
    chrome.pointer = at2;
    await mouse2.removePointer();
    await t.pumpAndSettle();
    expect(fill('minimize'), const Color(0x00000000));
  });

  testWidgets('no window (the screen alone): a header without the window\'s buttons or a drag area', (t) async {
    t.view.physicalSize = const Size(1040, 640);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);
    await t.pumpWidget(AwvaApp(controller: Controller(FakeBackend(), poll: false), brightness: Brightness.light));
    await t.pumpAndSettle();
    expect(find.bySemanticsLabel('close'), findsNothing);
    expect(find.byKey(const ValueKey('window drag area')), findsNothing);
    expect(t.getRect(find.bySemanticsLabel('settings')).right, 1040 - AwvaSize.s4);
  });
}
