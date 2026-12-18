// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The screen's header (DESIGN.md, "Layout"): the mark, the engine and preset pickers, MIDI, the
// level, the theme, settings.
part of 'screen.dart';

class _Header extends StatelessWidget {
  const _Header({required this.k, required this.onSettings, this.chrome});
  final Controller k;
  final VoidCallback onSettings;

  /// the window, where the header is its title bar (the standalone app); null: a header only
  final WindowChrome? chrome;

  @override
  Widget build(BuildContext context) {
    final w = chrome;
    // (the window's state is in the bar: the room of the OS's buttons, maximize or restore)
    return w == null ? _bar(context) : ListenableBuilder(listenable: w, builder: (context, _) => _bar(context));
  }

  Widget _bar(BuildContext context) {
    final c = AwvaTheme.of(context);
    final s = k.sound;
    final w = chrome;
    final controls = w != null && w.drawsControls;
    // the window's own buttons end the row and reach the window's edge themselves; the OS's own
    // (macOS) take their room at the left
    final bar = Padding(
      padding: EdgeInsets.only(left: math.max(AwvaSize.s4, w?.leadingInset ?? 0), right: controls ? 0 : AwvaSize.s4),
      child: LayoutBuilder(builder: (context, box) {
        // a narrow window (the 720 minimum): the pickers give way first, never the level and the
        // buttons; the MIDI word goes, its dot stays; where the window's own buttons (or the OS's)
        // leave under 640 px, the level's figure goes too, its ribbon stays
        final narrow = box.maxWidth < 900;
        final gap = narrow ? AwvaSize.s3 : AwvaSize.s5, gapLevel = narrow ? AwvaSize.s2 : AwvaSize.s5, gapButtons = narrow ? AwvaSize.s2 : AwvaSize.s3;
        final gapWindow = narrow ? AwvaSize.s2 : AwvaSize.s4;
        final tight = box.maxWidth - (controls ? gapWindow + _WindowControls.width : 0) < 640;
        return Row(children: [
          // (the logo is a piece of the bar: a drag on it moves the window)
          IgnorePointer(child: Image.asset('assets/logo/awva.png', height: 22, filterQuality: FilterQuality.medium)),
          SizedBox(width: gap),
          // the pickers share what the rest of the row leaves, the engine's (a title and maybe a
          // chip) three fifths of it, each 240 px at most; the bar after them is bare
          Expanded(
            child: LayoutBuilder(builder: (context, box) {
              final left = math.max(0.0, box.maxWidth - AwvaSize.s2 - 2 * 32);
              final pickEngine = (left * 0.6).clamp(72.0, 240.0), pickPreset = (left * 0.4).clamp(72.0, 240.0);
              return Row(children: [
                Builder(
                  builder: (anchor) => _Picker(
                    title: s?.engineTitle ?? 'No engine',
                    detail: s == null || s.engineBuiltin ? null : s.engineLabel,
                    maxWidth: pickEngine,
                    onTap: () => _engineMenu(anchor),
                  ),
                ),
                const SizedBox(width: AwvaSize.s2),
                AwvaButton(onTap: s == null || s.presets.isEmpty ? null : () => k.step(-1), icon: Icons.chevronLeft, tooltip: 'previous preset'),
                Builder(
                  builder: (anchor) => _Picker(
                    title: s == null ? '' : (s.presets.isEmpty ? 'Default' : s.presetName),
                    maxWidth: pickPreset,
                    onTap: s == null || s.presets.isEmpty ? null : () => _presetMenu(anchor),
                  ),
                ),
                AwvaButton(onTap: s == null || s.presets.isEmpty ? null : () => k.step(1), icon: Icons.chevronRight, tooltip: 'next preset'),
              ]);
            }),
          ),
          // (a bare stretch of bar always: with long names the pickers take all they are given)
          SizedBox(width: gap),
          IgnorePointer(
            child: ValueListenableBuilder<bool>(
              valueListenable: k.midiActive,
              builder: (_, on, _) => Row(children: [
                Dot(on ? c.blue : (k.ports.any((p) => p.state == 'open') ? c.text3 : c.bg3)),
                if (!narrow) ...[const SizedBox(width: 6), Text('MIDI', style: AwvaType.small(c.text2))],
              ]),
            ),
          ),
          SizedBox(width: gapLevel),
          ValueListenableBuilder<Status>(
            valueListenable: k.status,
            builder: (_, st, _) => LevelControl(
              db: st.masterDb,
              peakL: st.peakL,
              peakR: st.peakR,
              limiting: st.reductionDb > 0.5,
              showValue: !tight,
              onChanged: k.setMaster,
            ),
          ),
          SizedBox(width: gapButtons),
          AwvaButton(
            onTap: () => k.setTheme(switch (k.theme) {
              ThemeChoice.system => c.dark ? ThemeChoice.light : ThemeChoice.dark,
              ThemeChoice.light => ThemeChoice.dark,
              ThemeChoice.dark => ThemeChoice.light,
            }),
            icon: Icons.theme,
            tooltip: 'light or dark',
          ),
          AwvaButton(onTap: onSettings, icon: Icons.settings, tooltip: 'settings'),
          if (controls) ...[SizedBox(width: gapWindow), _WindowControls(chrome: w)],
        ]);
      }),
    );
    return SizedBox(
      height: AwvaSize.header,
      // the bar under its controls: wherever no control is (the logo, the gaps), it is the
      // window's title bar
      child: w == null ? bar : Stack(fit: StackFit.expand, children: [w.dragArea(child: const SizedBox.expand()), bar]),
    );
  }

  void _engineMenu(BuildContext anchor) {
    final items = <MenuItem>[const MenuItem(title: 'built in', heading: true)];
    for (final e in k.engines.where((e) => e.builtin)) {
      items.add(MenuItem(
        title: e.title,
        detail: e.ok ? '' : e.error,
        selected: e.key == k.sound?.engineKey,
        enabled: e.ok,
        onTap: () => k.selectEngine(e.key),
      ));
    }
    final packages = k.engines.where((e) => !e.builtin).toList();
    items.add(const MenuItem(title: 'your engines', heading: true));
    if (packages.isEmpty) items.add(const MenuItem(title: 'None yet', enabled: false));
    for (final e in packages) {
      items.add(MenuItem(
        title: e.label,
        detail: e.ok ? '' : e.error,
        trailing: e.ok ? e.title : '',
        selected: e.key == k.sound?.engineKey,
        enabled: e.ok,
        onTap: () => k.selectEngine(e.key),
      ));
    }
    items.add(MenuItem(title: 'Rescan your engines', trailing: 'Ctrl+R', onTap: k.rescan));
    showMenuAt(anchor, items, width: 300);
  }

  void _presetMenu(BuildContext anchor) {
    final s = k.sound!;
    showMenuAt(anchor, [
      for (var i = 0; i < s.presets.length; i++)
        MenuItem(
          title: s.presets[i].name,
          trailing: s.presets[i].factory ? '' : 'file',
          selected: i == s.preset,
          onTap: () => k.selectPreset(i),
        ),
    ], width: 280);
  }
}

double _textWidth(String s, TextStyle style) =>
    (TextPainter(text: TextSpan(text: s, style: style), maxLines: 1, textDirection: TextDirection.ltr)..layout()).width;

class _Picker extends StatefulWidget {
  const _Picker({required this.title, this.detail, required this.onTap, this.maxWidth = 260});
  final String title;
  final String? detail;
  final VoidCallback? onTap;

  /// the whole picker's width at most: its title ellipsizes (and then its chip)
  final double maxWidth;
  @override
  State<_Picker> createState() => _PickerState();
}

class _PickerState extends State<_Picker> {
  bool _hover = false;
  @override
  Widget build(BuildContext context) {
    final c = AwvaTheme.of(context);
    // the room inside (the padding, the chevron): the chip its text's width up to 45 % of it, the
    // title the rest, 220 at most
    final inner = widget.maxWidth - 20 - (widget.onTap != null ? 20 : 0);
    final chipMax = widget.detail == null ? 0.0 : math.min(_textWidth(widget.detail!, AwvaType.small(c.butter)) + 12, inner * 0.45);
    final titleMax = math.min(220.0, inner - (widget.detail == null ? 0 : chipMax + 8)).clamp(24.0, 220.0);
    return AwvaFocus(
      label: widget.title,
      enabled: widget.onTap != null,
      onPress: widget.onTap,
      child: MouseRegion(
      cursor: widget.onTap != null ? SystemMouseCursors.click : SystemMouseCursors.basic,
      onEnter: (_) => setState(() => _hover = true),
      onExit: (_) => setState(() => _hover = false),
      child: GestureDetector(
        onTap: widget.onTap,
        // (the width is the window's, at once: only the fill eases)
        child: ConstrainedBox(
          constraints: BoxConstraints(maxWidth: widget.maxWidth),
          child: AnimatedContainer(
          duration: AwvaSize.quick,
          height: 34,
          padding: const EdgeInsets.symmetric(horizontal: 10),
          decoration: BoxDecoration(color: _hover && widget.onTap != null ? c.bg2 : null, borderRadius: BorderRadius.circular(AwvaSize.radiusSmall)),
          child: Row(mainAxisSize: MainAxisSize.min, children: [
            ConstrainedBox(
              constraints: BoxConstraints(maxWidth: titleMax),
              child: Text(widget.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: AwvaType.title(c.text1)),
            ),
            if (widget.detail != null) ...[
              const SizedBox(width: 8),
              Container(
                constraints: BoxConstraints(maxWidth: chipMax),
                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
                decoration: BoxDecoration(color: c.butter.withValues(alpha: 0.18), borderRadius: BorderRadius.circular(4)),
                child: Text(widget.detail!, maxLines: 1, overflow: TextOverflow.ellipsis, style: AwvaType.small(c.butter)),
              ),
            ],
            if (widget.onTap != null) ...[const SizedBox(width: 4), AwvaIcon(Icons.chevronDown, color: c.text3)],
          ]),
          ),
        ),
      ),
      ),
    );
  }
}

/// The window's own buttons where the app draws them (Windows, Linux): minimize, maximize (or
/// restore), close, as the header's other buttons (a quiet fill on hover; close in `error`). Each
/// takes the pointer over the header's whole height, and close out to the window's corner. They
/// are not Tab stops, as the OS's are not: Alt+Space and Alt+F4 are theirs.
class _WindowControls extends StatelessWidget {
  const _WindowControls({required this.chrome});
  final WindowChrome chrome;

  /// three buttons of 32, and the gutter under close
  static const double width = 3 * 32 + AwvaSize.s2;

  @override
  Widget build(BuildContext context) {
    return Row(mainAxisSize: MainAxisSize.min, children: [
      _WindowButton(icon: Icons.windowMinimize, label: 'minimize', onTap: chrome.minimize),
      chrome.maximizeArea(
        child: _WindowButton(
          icon: chrome.maximized ? Icons.windowRestore : Icons.windowMaximize,
          label: chrome.maximized ? 'restore' : 'maximize',
          onTap: chrome.toggleMaximize,
          pointer: () => chrome.pointer,
        ),
      ),
      _WindowButton(icon: Icons.close, label: 'close', onTap: chrome.close, closes: true, trailing: AwvaSize.s2),
    ]);
  }
}

class _WindowButton extends StatefulWidget {
  const _WindowButton({required this.icon, required this.label, required this.onTap, this.closes = false, this.trailing = 0, this.pointer});
  final IconPainter icon;
  final String label;
  final VoidCallback onTap;
  final bool closes;

  /// room at its right that is the button's too (the window's edge)
  final double trailing;

  /// where the OS's pointer is, for a button the OS takes the pointer over (maximize: Windows
  /// tells Flutter the pointer left while it rests on the button, for its snap layouts): the
  /// button stays lit until the pointer is really off it
  final Offset? Function()? pointer;
  @override
  State<_WindowButton> createState() => _WindowButtonState();
}

class _WindowButtonState extends State<_WindowButton> {
  bool _hover = false, _down = false;
  Timer? _resting;

  bool _stillOver() {
    final at = widget.pointer?.call();
    final box = context.findRenderObject();
    return at != null && box is RenderBox && box.hasSize && (box.localToGlobal(Offset.zero) & box.size).contains(at);
  }

  void _exit() {
    if (_stillOver()) {
      _resting ??= Timer.periodic(const Duration(milliseconds: 80), (_) {
        if (mounted && _stillOver()) return;
        _resting?.cancel();
        _resting = null;
        if (mounted) setState(() => _hover = _down = false);
      });
      return;
    }
    setState(() => _hover = _down = false);
  }

  @override
  void dispose() {
    _resting?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = AwvaTheme.of(context);
    final fg = widget.closes && _hover ? c.error : (_hover ? c.text1 : c.text2);
    final bg = !_hover ? const Color(0x00000000) : (widget.closes ? c.error.withValues(alpha: _down ? 0.24 : 0.14) : (_down ? c.bg3 : c.bg2));
    return Semantics(
      button: true,
      label: widget.label,
      child: MouseRegion(
        onEnter: (_) => setState(() => _hover = true),
        onExit: (_) => _exit(),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTapDown: (_) => setState(() => _down = true),
          onTapCancel: () => setState(() => _down = false),
          onTapUp: (_) => setState(() => _down = false),
          onTap: widget.onTap,
          child: SizedBox(
            width: 32 + widget.trailing,
            height: AwvaSize.header,
            child: Align(
              alignment: Alignment.centerLeft,
              child: AnimatedContainer(
                duration: AwvaSize.quick,
                width: 32,
                height: 32,
                alignment: Alignment.center,
                decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(AwvaSize.radiusSmall)),
                child: AwvaIcon(widget.icon, color: fg),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
