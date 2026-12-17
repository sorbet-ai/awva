// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  override func awakeFromNib() {
    // the command line reaches Dart's main (--no-audio, --hidden, ...)
    let project = FlutterDartProject()
    project.dartEntrypointArguments = Array(CommandLine.arguments.dropFirst())
    let flutterViewController = FlutterViewController(project: project)
    self.contentViewController = flutterViewController
    self.setContentSize(NSSize(width: 1040, height: 640))
    self.contentMinSize = NSSize(width: 720, height: 440)
    self.center()

    RegisterGeneratedPlugins(registry: flutterViewController)

    // The window's bar is the app's own (the screen's header, DESIGN.md "The window's bar"): the
    // content fills the window under a transparent title bar with no title, from the first
    // moment (Dart's window_manager call says the same once it runs), and the traffic lights sit
    // in that bar.
    self.styleMask.insert(.fullSizeContentView)
    self.titlebarAppearsTransparent = true
    self.titleVisibility = .hidden
    watchTrafficLights()

    // --hidden (smoke runs on someone's machine): the window is invisible and off-screen and takes
    // no clicks; the app has no Dock icon or focus. The window is not ordered out: with no visible
    // window AppKit would quit the app at once (applicationShouldTerminateAfterLastWindowClosed).
    if CommandLine.arguments.contains("--hidden") {
      NSApp.setActivationPolicy(.prohibited)
      self.alphaValue = 0
      self.ignoresMouseEvents = true
      self.setFrameOrigin(NSPoint(x: -32000, y: -32000))
    }

    super.awakeFromNib()
    placeTrafficLights()
  }

  /// the app's bar (the header's height) and where the first traffic light starts in it; the
  /// lights keep AppKit's spacing. Dart's side of it: NativeWindowChrome.macLeadingInset.
  private static let barHeight: CGFloat = 56
  private static let trafficLightsLeft: CGFloat = 20
  private static let trafficLightsSpacing: CGFloat = 20
  private var placing = false

  private var trafficLights: [NSButton] {
    [.closeButton, .miniaturizeButton, .zoomButton].compactMap { standardWindowButton($0) }
  }

  /// The traffic lights, centred in the bar's height. AppKit lays its title bar out again when
  /// the window resizes, changes its key or main state, or leaves full screen, and puts them back
  /// in its own 28 pt bar: every such change places them again.
  private func placeTrafficLights() {
    // (full screen: the title bar is AppKit's own, shown on demand; the header takes no room for it)
    if placing || styleMask.contains(.fullScreen) { return }
    let lights = trafficLights
    guard lights.count == 3, let bar = lights[0].superview, let container = bar.superview else { return }
    placing = true
    defer { placing = false }
    // the title bar's container is as high as the app's bar, at the window's top
    var frame = container.frame
    frame.size.height = MainFlutterWindow.barHeight
    frame.origin.y = self.frame.height - MainFlutterWindow.barHeight
    if container.frame != frame { container.frame = frame }
    // the bar's middle line, from the window's top, in the title bar view's own coordinates
    // (whatever height AppKit gives that view inside the container)
    let middle = bar.convert(NSPoint(x: 0, y: self.frame.height - MainFlutterWindow.barHeight / 2), from: nil).y
    for (i, light) in lights.enumerated() {
      let origin = NSPoint(
        x: MainFlutterWindow.trafficLightsLeft + CGFloat(i) * MainFlutterWindow.trafficLightsSpacing,
        y: (middle - light.frame.height / 2).rounded())
      if light.frame.origin != origin { light.setFrameOrigin(origin) }
    }
  }

  private func watchTrafficLights() {
    let center = NotificationCenter.default
    for name in [
      NSWindow.didResizeNotification, NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification,
      NSWindow.didBecomeMainNotification, NSWindow.didResignMainNotification,
      NSWindow.didExitFullScreenNotification, NSWindow.didChangeBackingPropertiesNotification,
    ] {
      center.addObserver(self, selector: #selector(windowChanged(_:)), name: name, object: self)
    }
    // AppKit moving a light or the title bar itself (any layout of its own)
    var views: [NSView] = trafficLights
    if let bar = views.first?.superview {
      views.append(bar)
      if let container = bar.superview { views.append(container) }
    }
    for view in views {
      view.postsFrameChangedNotifications = true
      center.addObserver(self, selector: #selector(windowChanged(_:)), name: NSView.frameDidChangeNotification, object: view)
    }
  }

  @objc private func windowChanged(_ note: Notification) {
    placeTrafficLights()
  }
}
