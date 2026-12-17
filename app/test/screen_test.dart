// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The screen: what it shows and what it sends the core, and its screenshots in both themes
// (goldens: `flutter test --update-goldens` writes them; test/goldens/*.png).
import 'dart:io';

import 'package:awva/src/controller.dart';
import 'package:awva/src/screen.dart';
import 'package:awva/src/widgets.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import 'fake_backend.dart';
import 'fake_chrome.dart';

Future<void> _fonts() async {
  final loader = FontLoader('DM Sans')..addFont(rootBundle.load('assets/fonts/DMSans.ttf'));
  await loader.load();
}

Future<FakeBackend> _pump(WidgetTester t,
    {Brightness b = Brightness.light, String engine = 'bowed', Size size = const Size(1040, 640), void Function(FakeBackend)? setup, bool window = false}) async {
  t.view.physicalSize = size;
  t.view.devicePixelRatio = 1;
  final core = FakeBackend(engine: engine);
  setup?.call(core);
  final k = Controller(core, poll: false);
  await t.pumpWidget(AwvaApp(controller: k, brightness: b, chrome: window ? FakeChrome() : null));
  await t.runAsync(() async {
    final ctx = t.element(find.byType(MainScreen));
    await precacheImage(const AssetImage('assets/logo/awva.png'), ctx);
  });
  await t.pumpAndSettle();
  return core;
}

void main() {
  setUpAll(_fonts);

  testWidgets('the header shows the engine and preset; the heroes are knobs', (t) async {
    await _pump(t);
    expect(find.text('Bowed Strings'), findsOneWidget);
    expect(find.text('cello'), findsNWidgets(2)); // (the picker and the sound's name)
    expect(find.byType(Knob), findsNWidgets(8));
    expect(find.text('force hi'), findsOneWidget);
  });

  testWidgets('a knob drag sets the parameter in the core', (t) async {
    final core = await _pump(t);
    await t.drag(find.byType(Knob).first, const Offset(0, -60));
    await t.pumpAndSettle();
    expect(core.calls.where((c) => c.startsWith('param 2 ')), isNotEmpty);
  });

  testWidgets('a wheel turn over a knob turns the knob, not the page', (t) async {
    final core = await _pump(t, size: const Size(1040, 420)); // (short: the sound scrolls)
    final page = t.state<ScrollableState>(find.byType(Scrollable).first).position;
    expect(page.maxScrollExtent, greaterThan(0));
    final p = TestPointer(1, PointerDeviceKind.mouse);
    await t.sendEventToBinding(p.hover(t.getCenter(find.byType(Knob).first)));
    await t.sendEventToBinding(p.scroll(const Offset(0, 60)));
    await t.pumpAndSettle();
    expect(core.calls.where((c) => c.startsWith('param 2 ')), isNotEmpty);
    expect(page.pixels, 0);
    // (beside the knobs the wheel scrolls the page)
    await t.sendEventToBinding(p.hover(t.getTopLeft(find.byType(Knob).first) - const Offset(40, 0)));
    await t.sendEventToBinding(p.scroll(const Offset(0, 60)));
    await t.pumpAndSettle();
    expect(page.pixels, greaterThan(0));
  });

  testWidgets('a wheel turn over the level sets the level', (t) async {
    final core = await _pump(t);
    final p = TestPointer(1, PointerDeviceKind.mouse);
    await t.sendEventToBinding(p.hover(t.getCenter(find.byType(LevelControl))));
    await t.sendEventToBinding(p.scroll(const Offset(0, -60)));
    await t.pump();
    expect(core.calls, contains('master -17'));
  });

  testWidgets('the next preset button selects the next preset', (t) async {
    final core = await _pump(t);
    await t.tap(find.bySemanticsLabel('next preset'));
    expect(core.calls, contains('preset 3'));
  });

  testWidgets('the engine menu lists built-ins and packages, a refused one with its reason', (t) async {
    final core = await _pump(t);
    await t.tap(find.text('Bowed Strings'));
    await t.pumpAndSettle();
    expect(find.text('clarinet v3 (fit)'), findsOneWidget);
    expect(find.textContaining('built for a different awva'), findsOneWidget);
    await t.tap(find.text('Virtual Analog'));
    await t.pumpAndSettle();
    expect(core.calls, contains('engine builtin:va'));
  });

  testWidgets('Ctrl+R and the engine menu scan the engines again', (t) async {
    final core = await _pump(t);
    await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyR);
    await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    expect(core.calls.where((c) => c == 'rescan'), hasLength(1));
    await t.tap(find.text('Bowed Strings'));
    await t.pumpAndSettle();
    await t.tap(find.text('Rescan your engines'));
    await t.pumpAndSettle();
    expect(core.calls.where((c) => c == 'rescan'), hasLength(2));
  });

  testWidgets('exclusive output: asked of the core, the buffer chosen', (t) async {
    final core = await _pump(t, size: const Size(1040, 900));
    await t.tap(find.bySemanticsLabel('settings'));
    await t.pumpAndSettle();
    expect(find.text('key to sound'), findsOneWidget);
    await t.tap(find.text('Exclusive'));
    await t.pumpAndSettle();
    expect(core.calls, contains('audio exclusive -1'));
    await t.tap(find.text('256'));
    expect(core.calls, contains('audio exclusive 256'));
  });

  testWidgets('a Bluetooth output: no buffer choices, the buffer the app set; a fallback to shared in the footer', (t) async {
    final core = await _pump(t,
        size: const Size(1040, 900),
        setup: (c) => c
          ..device = 'Headphones (Bluetooth)'
          ..bus = 'bluetooth'
          ..mode = 'exclusive'
          ..buffer = 960
          ..learned = 960);
    await t.tap(find.bySemanticsLabel('settings'));
    await t.pumpAndSettle();
    expect(find.text('buffer 960 frames'), findsOneWidget);
    expect(find.text('256'), findsNothing);
    expect(find.text('smallest'), findsNothing);
    core
      ..plays = 'shared'
      ..buffer = 480
      ..learned = -1
      ..audioMessage = 'Bluetooth output: exclusive mode glitched up to 960 frames, playing shared';
    await t.tap(find.text('Restart audio')); // (the state read again)
    await t.pumpAndSettle();
    expect(find.text('Bluetooth output: exclusive mode glitched up to 960 frames, playing shared'), findsNWidgets(2)); // (the footer and settings)
    await t.tap(find.text('Try exclusive again'));
    expect(core.calls, contains('audio exclusive -1'));
  });

  testWidgets('the output: the system default or a device, each with its bus; a missing one says so', (t) async {
    final core = await _pump(t, size: const Size(1040, 900));
    await t.tap(find.bySemanticsLabel('settings'));
    await t.pumpAndSettle();
    await t.tap(find.text('System default'));
    await t.pumpAndSettle();
    expect(find.text('USB'), findsOneWidget);
    expect(find.text('Bluetooth'), findsOneWidget);
    expect(find.text('wired'), findsOneWidget);
    await t.tap(find.text('USB DAC'));
    await t.pumpAndSettle();
    expect(core.calls, contains('output dac'));
    expect(find.text('USB DAC'), findsNWidgets(2)); // (the picker, and the device playing)
    core.notice = "Buds isn't connected: playing the default";
    await t.tap(find.text('Restart audio')); // (the state read again)
    await t.pumpAndSettle();
    expect(find.text("Buds isn't connected: playing the default"), findsNWidgets(2)); // (the footer and settings)
  });

  testWidgets('the theme follows the OS, and the choice is kept by the core', (t) async {
    final core = await _pump(t, b: Brightness.dark);
    await t.tap(find.bySemanticsLabel('light or dark'));
    await t.pumpAndSettle();
    expect(core.settings['theme'], 'light');
  });

  // (the goldens are Windows renders: another OS rasterises the type differently; the app's are in
  // its window, the header its title bar with the window's buttons, the plugin's size is the screen
  // alone)
  group('screenshots', skip: !Platform.isWindows, () {
    for (final (name, b) in [('light', Brightness.light), ('dark', Brightness.dark)]) {
      testWidgets('main, $name', (t) async {
        await _pump(t, b: b, window: true);
        await expectLater(find.byType(AwvaApp), matchesGoldenFile('goldens/main_$name.png'));
      });
      testWidgets('every parameter, $name', (t) async {
        await _pump(t, b: b, engine: 'va', size: const Size(1040, 900), window: true);
        await t.tap(find.text('Every parameter'));
        await t.pumpAndSettle();
        await expectLater(find.byType(AwvaApp), matchesGoldenFile('goldens/params_$name.png'));
      });
      testWidgets('settings, $name', (t) async {
        await _pump(t, b: b, size: const Size(1040, 900), window: true);
        await t.tap(find.bySemanticsLabel('settings'));
        await t.pumpAndSettle();
        await expectLater(find.byType(AwvaApp), matchesGoldenFile('goldens/settings_$name.png'));
      });
      testWidgets('engines, $name', (t) async {
        await _pump(t, b: b, window: true);
        await t.tap(find.text('Bowed Strings'));
        await t.pumpAndSettle();
        await expectLater(find.byType(AwvaApp), matchesGoldenFile('goldens/engines_$name.png'));
      });
      testWidgets('plugin size, $name', (t) async {
        await _pump(t, b: b, size: const Size(760, 480));
        await expectLater(find.byType(AwvaApp), matchesGoldenFile('goldens/compact_$name.png'));
      });
    }
  });
}
